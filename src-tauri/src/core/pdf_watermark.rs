use crate::core::config::{TileMode, VisibleWatermark};
use crate::core::font::{font, LINE_HEIGHT_BASE};
use crate::core::layout::{calculate_layout, LayoutItem, LayoutResult};
use ab_glyph::{Font, FontRef, Outline, OutlineCurve, ScaleFont};
use lopdf::content::{Content, Operation};
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream, StringFormat};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

const GRAPHICS_STATE_RESOURCE_PREFIX: &str = "SWMGS";
const FONT_RESOURCE_PREFIX: &str = "SWMFont";
const PDF_FONT_NAME: &str = "NotoSansSC-Regular";

pub fn add_pdf_watermark(
    input_path: &str,
    output_path: &str,
    config: &VisibleWatermark,
) -> Result<(), String> {
    let input = Path::new(input_path);
    let output = Path::new(output_path);
    if let (Ok(input), Ok(output)) = (input.canonicalize(), output.canonicalize()) {
        if input == output {
            return Err("The output PDF must not overwrite the input file".to_string());
        }
    }

    if !config.enabled || config.text.is_empty() {
        std::fs::copy(input_path, output_path).map_err(|e| e.to_string())?;
        return Ok(());
    }

    let mut doc = Document::load(input_path).map_err(|e| format!("Failed to load PDF: {}", e))?;

    let font = font().map_err(|e| e.to_string())?;
    let (font_id, glyph_map) = ensure_cid_font(&mut doc, font, &config.text)?;
    let gs_id = ensure_ext_gstate(&mut doc, config.opacity)?;

    let pages = doc.get_pages();
    let page_ids: Vec<(u32, ObjectId)> = pages.into_iter().collect();

    for (page_number, page_id) in page_ids {
        let content = build_page_content(&mut doc, page_id, config, font_id, gs_id, &glyph_map)?;
        if content.is_empty() {
            continue;
        }
        add_isolated_page_contents(&mut doc, page_id, content).map_err(|e| {
            format!(
                "Failed to add PDF watermark content to page {}: {}",
                page_number, e
            )
        })?;
    }

    doc.save(output_path)
        .map_err(|e| format!("Failed to save PDF: {}", e))?;

    Ok(())
}

fn build_page_content(
    doc: &mut Document,
    page_id: ObjectId,
    config: &VisibleWatermark,
    font_id: ObjectId,
    gs_id: ObjectId,
    glyph_map: &PdfGlyphMap,
) -> Result<Vec<u8>, String> {
    let (page_x, page_y, page_width, page_height) = page_size(doc, page_id)?;
    let layout = calculate_layout(
        page_width.round() as u32,
        page_height.round() as u32,
        config,
    )?;
    if layout.items.is_empty() || layout.text.is_empty() {
        return Ok(Vec::new());
    }

    let font = font().map_err(|e| e.to_string())?;
    let (font_name, gs_name) = set_page_resources(doc, page_id, font_id, gs_id)?;
    let content = build_content_ops(
        &layout,
        config,
        (page_x, page_y, page_height),
        font,
        glyph_map,
        (&font_name, &gs_name),
    );

    let content_bytes = content.encode().map_err(|e| e.to_string())?;
    Ok(content_bytes)
}

fn add_isolated_page_contents(
    doc: &mut Document,
    page_id: ObjectId,
    watermark_content: Vec<u8>,
) -> Result<(), String> {
    let existing_contents = doc.get_page_contents(page_id);
    let mut contents = Vec::with_capacity(existing_contents.len() + 3);

    let begin_guard_id = doc.add_object(Object::Stream(Stream::new(
        Dictionary::new(),
        b"q\n".to_vec(),
    )));
    contents.push(Object::Reference(begin_guard_id));
    contents.extend(existing_contents.into_iter().map(Object::Reference));

    let end_guard_id = doc.add_object(Object::Stream(Stream::new(
        Dictionary::new(),
        b"\nQ\n".to_vec(),
    )));
    contents.push(Object::Reference(end_guard_id));

    let watermark_id = doc.add_object(Object::Stream(Stream::new(
        Dictionary::new(),
        watermark_content,
    )));
    contents.push(Object::Reference(watermark_id));

    doc.get_dictionary_mut(page_id)
        .map_err(|e| e.to_string())?
        .set("Contents", Object::Array(contents));
    Ok(())
}

/// 读取页面树继承后的 MediaBox（点），返回 (左下 x, 左下 y, 宽度, 高度)。
fn page_size(doc: &Document, page_id: ObjectId) -> Result<(f32, f32, f32, f32), String> {
    let media_box = inherited_page_value(doc, page_id, b"MediaBox")?
        .ok_or_else(|| "PDF page has no MediaBox".to_string())?;
    let rect = media_box.as_array().map_err(|e| e.to_string())?;
    if rect.len() < 4 {
        return Err("Invalid MediaBox".to_string());
    }
    let x = rect[0].as_float().map_err(|e| e.to_string())?;
    let y = rect[1].as_float().map_err(|e| e.to_string())?;
    let width = rect[2].as_float().map_err(|e| e.to_string())? - x;
    let height = rect[3].as_float().map_err(|e| e.to_string())? - y;
    if width <= 0.0 || height <= 0.0 {
        return Err("Invalid MediaBox dimensions".to_string());
    }
    Ok((x, y, width, height))
}

fn inherited_page_value(
    doc: &Document,
    page_id: ObjectId,
    key: &[u8],
) -> Result<Option<Object>, String> {
    let mut current = Some(page_id);
    let mut visited = HashSet::new();
    while let Some(object_id) = current {
        if !visited.insert(object_id) {
            return Err("Invalid PDF page tree: parent cycle".to_string());
        }
        let page = doc.get_dictionary(object_id).map_err(|e| e.to_string())?;
        if let Ok(value) = page.get(key) {
            let value = match value {
                Object::Reference(reference) => doc
                    .get_object(*reference)
                    .map_err(|e| e.to_string())?
                    .clone(),
                _ => value.clone(),
            };
            return Ok(Some(value));
        }
        current = match page.get(b"Parent") {
            Ok(parent) => Some(parent.as_reference().map_err(|e| e.to_string())?),
            Err(_) => None,
        };
    }
    Ok(None)
}

struct PdfGlyphMap {
    char_to_cid: HashMap<char, u16>,
    cid_to_gid: Vec<(u16, u16)>,
    cid_to_unicode: Vec<(u16, char)>,
}

impl PdfGlyphMap {
    fn new(font: &FontRef, text: &str) -> Result<Self, String> {
        let characters: BTreeSet<char> = text.chars().collect();
        if characters.len() > u8::MAX as usize {
            return Err("PDF watermark text contains more than 255 unique characters".to_string());
        }

        let mut char_to_cid = HashMap::with_capacity(characters.len());
        let mut cid_to_gid = Vec::with_capacity(characters.len());
        let mut cid_to_unicode = Vec::with_capacity(characters.len());
        for (index, ch) in characters.into_iter().enumerate() {
            let glyph_id = font.glyph_id(ch);
            let cid = u16::try_from(index + 1)
                .map_err(|_| "PDF watermark has too many unique characters".to_string())?;
            char_to_cid.insert(ch, cid);
            cid_to_gid.push((cid, glyph_id.0));
            cid_to_unicode.push((cid, ch));
        }
        Ok(Self {
            char_to_cid,
            cid_to_gid,
            cid_to_unicode,
        })
    }

    fn encode_text(&self, text: &str) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(text.chars().count());
        for ch in text.chars() {
            let cid = self.char_to_cid[&ch];
            bytes.push(cid as u8);
        }
        bytes
    }
}

/// Embed each used glyph as a vector CharProc so PDF readers need no external font support.
fn ensure_cid_font(
    doc: &mut Document,
    font: &FontRef,
    text: &str,
) -> Result<(ObjectId, PdfGlyphMap), String> {
    let upem = font.units_per_em().unwrap_or(1000.0);
    let scale = 1000.0 / upem;
    let glyph_map = PdfGlyphMap::new(font, text)?;
    let mut char_procs = Dictionary::new();
    let mut widths = vec![Object::Integer(0)];
    let mut font_bbox = [
        f32::INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
    ];
    let scaled = font.as_scaled(ab_glyph::PxScale::from(font.height_unscaled()));

    for (cid, gid) in &glyph_map.cid_to_gid {
        let width = scaled.h_advance(ab_glyph::GlyphId(*gid)) * scale;
        let outline = font.outline(ab_glyph::GlyphId(*gid));
        let bounds = outline
            .as_ref()
            .map(|outline| outline.bounds)
            .unwrap_or_default();
        let bbox = [
            bounds.min.x * scale,
            bounds.max.y * scale,
            bounds.max.x * scale,
            bounds.min.y * scale,
        ];
        if outline.is_some() {
            font_bbox[0] = font_bbox[0].min(bbox[0]);
            font_bbox[1] = font_bbox[1].min(bbox[1]);
            font_bbox[2] = font_bbox[2].max(bbox[2]);
            font_bbox[3] = font_bbox[3].max(bbox[3]);
        }
        widths.push(Object::Real(width));
        let char_proc = build_char_proc(width, bbox, outline.as_ref(), scale)?;
        let char_proc_id =
            doc.add_object(Object::Stream(Stream::new(Dictionary::new(), char_proc)));
        char_procs.set(
            format!("g{cid}").into_bytes(),
            Object::Reference(char_proc_id),
        );
    }

    if !font_bbox[0].is_finite() {
        font_bbox = [0.0; 4];
    }

    let cmap_id = doc.add_object(Object::Stream(Stream::new(
        dictionary! {
            "Type" => "CMap",
            "CMapName" => "ScorpionWatermark-ToUnicode",
        },
        build_to_unicode_cmap(&glyph_map.cid_to_unicode),
    )));
    let font_id = doc.add_object(Object::Dictionary(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type3",
        "Name" => PDF_FONT_NAME,
        "FontBBox" => Object::Array(font_bbox.into_iter().map(Object::Real).collect()),
        "FontMatrix" => Object::Array(vec![
            Object::Real(0.001),
            Object::Integer(0),
            Object::Integer(0),
            Object::Real(0.001),
            Object::Integer(0),
            Object::Integer(0),
        ]),
        "CharProcs" => Object::Dictionary(char_procs),
        "Encoding" => type3_encoding(&glyph_map),
        "FirstChar" => 0,
        "LastChar" => glyph_map.cid_to_gid.len() as i64,
        "Widths" => Object::Array(widths),
        "Resources" => Object::Dictionary(Dictionary::new()),
        "ToUnicode" => Object::Reference(cmap_id),
    }));
    Ok((font_id, glyph_map))
}

fn type3_encoding(glyph_map: &PdfGlyphMap) -> Object {
    let mut differences = Vec::with_capacity(glyph_map.cid_to_unicode.len() * 2);
    for (cid, _) in &glyph_map.cid_to_unicode {
        differences.push(Object::Integer(*cid as i64));
        differences.push(Object::Name(format!("g{cid}").into_bytes()));
    }
    Object::Dictionary(dictionary! {
        "Type" => "Encoding",
        "Differences" => Object::Array(differences),
    })
}

fn build_char_proc(
    width: f32,
    bbox: [f32; 4],
    outline: Option<&Outline>,
    scale: f32,
) -> Result<Vec<u8>, String> {
    let mut content = Content {
        operations: vec![Operation::new(
            "d1",
            vec![
                Object::Real(width),
                Object::Integer(0),
                Object::Real(bbox[0]),
                Object::Real(bbox[1]),
                Object::Real(bbox[2]),
                Object::Real(bbox[3]),
            ],
        )],
    };

    if let Some(outline) = outline {
        let mut current = None;
        let mut start = None;
        for curve in &outline.curves {
            let (from, to) = match curve {
                OutlineCurve::Line(from, to) => (from, to),
                OutlineCurve::Quad(from, _, to) => (from, to),
                OutlineCurve::Cubic(from, _, _, to) => (from, to),
            };
            if current != Some(from) {
                content.operations.push(Operation::new(
                    "m",
                    vec![Object::Real(from.x * scale), Object::Real(from.y * scale)],
                ));
                start = Some(from);
            }
            match curve {
                OutlineCurve::Line(_, to) => content.operations.push(Operation::new(
                    "l",
                    vec![Object::Real(to.x * scale), Object::Real(to.y * scale)],
                )),
                OutlineCurve::Quad(from, control, to) => {
                    let control1 = (
                        from.x + (control.x - from.x) * (2.0 / 3.0),
                        from.y + (control.y - from.y) * (2.0 / 3.0),
                    );
                    let control2 = (
                        to.x + (control.x - to.x) * (2.0 / 3.0),
                        to.y + (control.y - to.y) * (2.0 / 3.0),
                    );
                    content.operations.push(Operation::new(
                        "c",
                        vec![
                            Object::Real(control1.0 * scale),
                            Object::Real(control1.1 * scale),
                            Object::Real(control2.0 * scale),
                            Object::Real(control2.1 * scale),
                            Object::Real(to.x * scale),
                            Object::Real(to.y * scale),
                        ],
                    ));
                }
                OutlineCurve::Cubic(_, control1, control2, to) => {
                    content.operations.push(Operation::new(
                        "c",
                        vec![
                            Object::Real(control1.x * scale),
                            Object::Real(control1.y * scale),
                            Object::Real(control2.x * scale),
                            Object::Real(control2.y * scale),
                            Object::Real(to.x * scale),
                            Object::Real(to.y * scale),
                        ],
                    ));
                }
            }
            if start == Some(to) {
                content.operations.push(Operation::new("h", vec![]));
                start = None;
            }
            current = Some(to);
        }
    }
    content.operations.push(Operation::new("f", vec![]));
    content.encode().map_err(|error| error.to_string())
}

/// Generate a one-byte ToUnicode CMap for the Type 3 glyph codes.
fn build_to_unicode_cmap(glyphs: &[(u16, char)]) -> Vec<u8> {
    let mut out = String::from("/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n");
    out.push_str("/CIDSystemInfo\n<< /Registry (Adobe)\n/Ordering (UCS)\n/Supplement 0\n>> def\n");
    out.push_str("/CMapName /ScorpionWatermark-ToUnicode def\n");
    out.push_str("/CMapType 2 def\n");
    out.push_str("1 begincodespacerange\n<00> <FF>\nendcodespacerange\n");
    for chunk in glyphs.chunks(100) {
        out.push_str(&format!("{} beginbfchar\n", chunk.len()));
        for (cid, ch) in chunk {
            out.push_str(&format!("<{cid:02X}> <{}>\n", unicode_utf16be_hex(*ch)));
        }
        out.push_str("endbfchar\n");
    }
    out.push_str("endcmap\n");
    out.push_str("CMapName currentdict /CMap defineresource pop\n");
    out.push_str("end\n");

    out.into_bytes()
}

fn ensure_ext_gstate(doc: &mut Document, opacity: f32) -> Result<ObjectId, String> {
    let gs_id = doc.add_object(Object::Dictionary(dictionary! {
        "Type" => "ExtGState",
        "ca" => opacity.clamp(0.0, 1.0),
        "CA" => opacity.clamp(0.0, 1.0),
    }));
    Ok(gs_id)
}

fn set_page_resources(
    doc: &mut Document,
    page_id: ObjectId,
    font_id: ObjectId,
    gs_id: ObjectId,
) -> Result<(Vec<u8>, Vec<u8>), String> {
    let mut resources = inherited_page_resources(doc, page_id)?;

    let mut fonts = resource_dictionary(doc, &resources, b"Font")?;
    let font_name = unique_resource_name(&fonts, FONT_RESOURCE_PREFIX);
    fonts.set(font_name.clone(), Object::Reference(font_id));
    resources.set("Font", Object::Dictionary(fonts));

    let mut graphics_states = resource_dictionary(doc, &resources, b"ExtGState")?;
    let gs_name = unique_resource_name(&graphics_states, GRAPHICS_STATE_RESOURCE_PREFIX);
    graphics_states.set(gs_name.clone(), Object::Reference(gs_id));
    resources.set("ExtGState", Object::Dictionary(graphics_states));

    doc.get_dictionary_mut(page_id)
        .map_err(|e| e.to_string())?
        .set("Resources", Object::Dictionary(resources));
    Ok((font_name, gs_name))
}

fn inherited_page_resources(doc: &Document, page_id: ObjectId) -> Result<Dictionary, String> {
    let mut current = Some(page_id);
    let mut visited = HashSet::new();
    while let Some(object_id) = current {
        if !visited.insert(object_id) {
            return Err("Invalid PDF page tree: parent cycle".to_string());
        }
        if let Some(resources) = inherited_page_value(doc, object_id, b"Resources")? {
            return resolve_dictionary(doc, &resources);
        }
        let page = doc.get_dictionary(object_id).map_err(|e| e.to_string())?;
        current = match page.get(b"Parent") {
            Ok(parent) => Some(parent.as_reference().map_err(|e| e.to_string())?),
            Err(_) => None,
        };
    }
    Ok(Dictionary::new())
}

fn resolve_dictionary(doc: &Document, object: &Object) -> Result<Dictionary, String> {
    match object {
        Object::Dictionary(dictionary) => Ok(dictionary.clone()),
        Object::Reference(object_id) => doc
            .get_object(*object_id)
            .map_err(|e| e.to_string())?
            .as_dict()
            .map_err(|e| e.to_string())
            .cloned(),
        _ => Err("Invalid PDF resource dictionary".to_string()),
    }
}

fn resource_dictionary(
    doc: &Document,
    resources: &Dictionary,
    key: &[u8],
) -> Result<Dictionary, String> {
    match resources.get(key) {
        Ok(resource) => resolve_dictionary(doc, resource),
        Err(_) => Ok(Dictionary::new()),
    }
}

fn unique_resource_name(resources: &Dictionary, prefix: &str) -> Vec<u8> {
    let mut index = 1;
    loop {
        let name = format!("{prefix}{index}").into_bytes();
        if !resources.has(&name) {
            return name;
        }
        index += 1;
    }
}

fn build_content_ops(
    layout: &LayoutResult,
    config: &VisibleWatermark,
    page_geometry: (f32, f32, f32),
    font: &FontRef,
    glyph_map: &PdfGlyphMap,
    resource_names: (&[u8], &[u8]),
) -> Content {
    let mut content = Content {
        operations: Vec::new(),
    };
    let (page_x, page_y, page_height) = page_geometry;
    let (font_name, gs_name) = resource_names;
    let line_height = layout.font_size * (LINE_HEIGHT_BASE + config.line_spacing.max(0.0));
    let upem = font.units_per_em().unwrap_or(1000.0);
    let ascent = font.ascent_unscaled() / upem;
    let block_height = if layout.text_height > 0.0 {
        layout.text_height
    } else {
        line_height
    };

    let items: Vec<&LayoutItem> = if config.mode == TileMode::Tile {
        layout.items.iter().collect()
    } else {
        layout.items.iter().take(1).collect()
    };

    let font_size = layout.font_size;
    let text_width = layout.text_width;

    for item in items {
        let block_top_td = item.y - block_height / 2.0;
        let center_x = page_x + item.x;
        let center_y = page_y + page_height - item.y;
        let phi = -config.angle.to_radians();
        let cos_phi = phi.cos();
        let sin_phi = phi.sin();

        for (i, line) in layout.lines.iter().enumerate() {
            let line_top_td = block_top_td + i as f32 * line_height;
            let baseline_td = line_top_td + font_size * ascent;
            let local_x = -text_width / 2.0;
            let local_y = item.y - baseline_td;
            let e = center_x + (cos_phi * local_x - sin_phi * local_y);
            let f = center_y + (sin_phi * local_x + cos_phi * local_y);

            let color = parse_color(&config.color);
            content.operations.push(Operation::new("q", vec![]));
            content.operations.push(Operation::new(
                "rg",
                vec![
                    Object::Real(color[0] as f32 / 255.0),
                    Object::Real(color[1] as f32 / 255.0),
                    Object::Real(color[2] as f32 / 255.0),
                ],
            ));
            content
                .operations
                .push(Operation::new("gs", vec![Object::Name(gs_name.to_vec())]));
            let mut actual_text = vec![0xFE, 0xFF];
            for unit in line.encode_utf16() {
                actual_text.extend_from_slice(&unit.to_be_bytes());
            }
            let properties = dictionary! {
                "ActualText" => Object::String(actual_text, StringFormat::Hexadecimal),
            };
            content.operations.push(Operation::new(
                "BDC",
                vec![
                    Object::Name(b"Span".to_vec()),
                    Object::Dictionary(properties),
                ],
            ));
            content.operations.push(Operation::new("BT", vec![]));
            content.operations.push(Operation::new(
                "Tf",
                vec![Object::Name(font_name.to_vec()), Object::Real(font_size)],
            ));
            content.operations.push(Operation::new(
                "Tm",
                vec![
                    Object::Real(cos_phi),
                    Object::Real(sin_phi),
                    Object::Real(-sin_phi),
                    Object::Real(cos_phi),
                    Object::Real(e),
                    Object::Real(f),
                ],
            ));
            content.operations.push(Operation::new(
                "Tj",
                vec![Object::String(
                    glyph_map.encode_text(line),
                    StringFormat::Hexadecimal,
                )],
            ));
            content.operations.push(Operation::new("ET", vec![]));
            content.operations.push(Operation::new("EMC", vec![]));
            content.operations.push(Operation::new("Q", vec![]));
        }
    }

    content
}

fn parse_color(hex: &str) -> [u8; 3] {
    let hex = hex.trim_start_matches('#');
    if hex.len() != 6 {
        return [0, 0, 0];
    }
    [
        u8::from_str_radix(&hex[0..2], 16).unwrap_or(0),
        u8::from_str_radix(&hex[2..4], 16).unwrap_or(0),
        u8::from_str_radix(&hex[4..6], 16).unwrap_or(0),
    ]
}

fn unicode_utf16be_hex(ch: char) -> String {
    ch.encode_utf16(&mut [0u16; 2])
        .iter()
        .map(|unit| format!("{unit:04X}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{Document, Object};

    fn build_test_pdf(path: &str) {
        let mut doc = Document::new();
        let original_font_id = doc.add_object(Object::Dictionary(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
        }));
        let content_id = doc.add_object(Object::Stream(Stream::new(
            dictionary! {},
            b"BT /F1 12 Tf 72 720 Td (OriginalContent) Tj ET".to_vec(),
        )));
        let pages_id = doc.new_object_id();
        let page_id = doc.add_object(Object::Dictionary(dictionary! {
            "Type" => "Page",
            "Parent" => Object::Reference(pages_id),
            "Resources" => dictionary! {
                "Font" => dictionary! {
                    "F1" => Object::Reference(original_font_id),
                    "SWMFont1" => Object::Reference(original_font_id),
                },
                "ExtGState" => dictionary! {
                    "SWMGS1" => dictionary! { "Type" => "ExtGState", "ca" => 1.0 },
                },
            },
            "Contents" => Object::Reference(content_id),
        }));
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => Object::Array(vec![Object::Reference(page_id)]),
                "Count" => 1,
                "MediaBox" => Object::Array(vec![
                    Object::Real(0.0),
                    Object::Real(0.0),
                    Object::Real(595.0),
                    Object::Real(842.0),
                ]),
            }),
        );
        let catalog_id = doc.add_object(Object::Dictionary(dictionary! {
            "Type" => "Catalog",
            "Pages" => Object::Reference(pages_id),
        }));
        doc.trailer.set("Root", Object::Reference(catalog_id));
        doc.save(path).unwrap();
    }

    fn test_config(text: &str) -> VisibleWatermark {
        VisibleWatermark {
            enabled: true,
            text: text.to_string(),
            mode: TileMode::Tile,
            angle: -45.0,
            opacity: 0.5,
            font_size: 36.0,
            font_size_ratio: 3.0,
            line_spacing: 0.5,
            block_gap_ratio: 1.0,
            color: "#000000".to_string(),
            stroke_color: None,
            stroke_width: 0.0,
            shadow: None,
            position: None,
            custom_xy: None,
        }
    }

    #[test]
    fn test_add_pdf_watermark_appends_and_preserves_content() {
        let dir = std::env::temp_dir();
        let input = dir.join("wm_pdf_in.pdf");
        let output = dir.join("wm_pdf_out.pdf");

        build_test_pdf(input.to_str().unwrap());

        add_pdf_watermark(
            input.to_str().unwrap(),
            output.to_str().unwrap(),
            &test_config("机密文件"),
        )
        .expect("add_pdf_watermark should succeed");

        let doc = Document::load(output.to_str().unwrap()).expect("output PDF should be loadable");
        let page_id = *doc.get_pages().values().next().expect("should have a page");
        let content = doc
            .get_page_content(page_id)
            .expect("should read page content");
        let content_str = String::from_utf8_lossy(&content);

        assert!(
            content_str.contains("OriginalContent"),
            "original page content must be preserved, got: {}",
            content_str
        );
        assert!(
            content_str.contains("Tj") && content_str.contains("BDC"),
            "watermark glyphs should retain their Unicode text, got: {}",
            content_str
        );
        assert!(
            content.starts_with(b"q\n"),
            "original page graphics state must be isolated"
        );

        let content_ops =
            Content::decode(&content).expect("page content should be valid PDF operators");
        let text_operation_count = content_ops
            .operations
            .iter()
            .filter(|operation| operation.operator == "Tj")
            .count();
        let expected_layout =
            calculate_layout(595, 842, &test_config("机密文件")).expect("layout should succeed");
        assert_eq!(
            text_operation_count,
            expected_layout.items.len() * expected_layout.lines.len() + 1,
            "every tiled layout item and text line must be rendered"
        );
        assert!(
            text_operation_count > 2,
            "PDF watermark must be tiled in addition to original page text"
        );
        let content_ids = doc.get_page_contents(page_id);
        assert!(
            content_ids.len() >= 4,
            "guard and watermark streams must be added"
        );
        assert_eq!(
            doc.get_object(content_ids[0])
                .unwrap()
                .as_stream()
                .unwrap()
                .content,
            b"q\n",
            "original page content must start inside a saved graphics state"
        );
        assert_eq!(
            doc.get_object(content_ids[content_ids.len() - 2])
                .unwrap()
                .as_stream()
                .unwrap()
                .content,
            b"\nQ\n",
            "watermark content must follow restoration of the original graphics state"
        );

        let page = doc.get_dictionary(page_id).unwrap();
        let resources = page.get(b"Resources").unwrap().as_dict().unwrap();
        let fonts = resources.get(b"Font").unwrap().as_dict().unwrap();
        assert!(
            fonts.has(b"F1"),
            "original PDF font resource must be preserved"
        );
        assert!(
            fonts.has(b"SWMFont1"),
            "pre-existing watermark-like font must be preserved"
        );
        let watermark_font = fonts.get(b"SWMFont2").unwrap().as_reference().unwrap();
        let watermark_font = doc.get_object(watermark_font).unwrap().as_dict().unwrap();
        assert_eq!(
            watermark_font.get(b"Subtype").unwrap().as_name().unwrap(),
            b"Type3",
            "watermark glyphs should use a self-contained vector font"
        );
        let font_bbox = watermark_font.get(b"FontBBox").unwrap().as_array().unwrap();
        assert!(
            font_bbox[0].as_float().unwrap() < font_bbox[2].as_float().unwrap()
                && font_bbox[1].as_float().unwrap() < font_bbox[3].as_float().unwrap(),
            "Type 3 font bounds must use ordered PDF coordinates"
        );
        let char_procs = watermark_font.get(b"CharProcs").unwrap().as_dict().unwrap();
        let char_proc_id = char_procs.get(b"g1").unwrap().as_reference().unwrap();
        let char_proc = doc.get_object(char_proc_id).unwrap().as_stream().unwrap();
        assert!(char_proc.content.windows(2).any(|window| window == b"d1"));
        assert!(char_proc.content.windows(1).any(|window| window == b"f"));
        let to_unicode_id = watermark_font
            .get(b"ToUnicode")
            .unwrap()
            .as_reference()
            .unwrap();
        let to_unicode = doc.get_object(to_unicode_id).unwrap().as_stream().unwrap();
        let to_unicode = String::from_utf8_lossy(&to_unicode.content);
        let glyph_map = PdfGlyphMap::new(font().unwrap(), "机密文件").unwrap();
        let char_code = glyph_map.char_to_cid[&'机'];
        assert!(to_unicode.contains(&format!("<{char_code:02X}> <673A>")));
    }

    #[test]
    fn test_text_matrix_positions_text_around_tile_center() {
        let mut config = test_config("X");
        config.mode = TileMode::Single;
        config.angle = 0.0;
        let layout = LayoutResult {
            items: vec![LayoutItem {
                x: 100.0,
                y: 200.0,
                rotation: 0.0,
            }],
            font_size: 20.0,
            text_width: 50.0,
            block_gap: 0.0,
            text_height: 20.0,
            text: "X".to_string(),
            lines: vec!["X".to_string()],
            font_auto_shrunk: false,
            missing_glyphs: vec![],
        };
        let font = font().unwrap();
        let content = build_content_ops(
            &layout,
            &config,
            (0.0, 0.0, 500.0),
            font,
            &PdfGlyphMap::new(font, "X").unwrap(),
            (b"WMFont", b"WMGS"),
        );
        let text_matrix = content
            .operations
            .iter()
            .find(|operation| operation.operator == "Tm")
            .expect("watermark should have a text matrix");

        assert_eq!(
            text_matrix.operands[4].as_float().unwrap(),
            75.0,
            "unrotated text must start half a line width left of its tile center"
        );
        let ascent = font.ascent_unscaled() / font.units_per_em().unwrap_or(1000.0);
        let expected_y = 500.0 - (190.0 + 20.0 * ascent);
        assert!(
            (text_matrix.operands[5].as_float().unwrap() - expected_y).abs() < 0.001,
            "PDF baseline must use the top-down layout coordinate converted to PDF space"
        );
    }

    #[test]
    fn test_add_pdf_watermark_copies_when_disabled() {
        let dir = std::env::temp_dir();
        let input = dir.join("wm_pdf_in_disabled.pdf");
        let output = dir.join("wm_pdf_out_disabled.pdf");

        build_test_pdf(input.to_str().unwrap());

        let mut config = test_config("机密文件");
        config.enabled = false;

        add_pdf_watermark(input.to_str().unwrap(), output.to_str().unwrap(), &config)
            .expect("disabled watermark should copy file");

        let original = std::fs::read(&input).unwrap();
        let result = std::fs::read(&output).unwrap();
        assert_eq!(
            original, result,
            "disabled watermark should produce a plain copy"
        );
    }

    #[test]
    fn test_add_pdf_watermark_refuses_to_overwrite_source() {
        let input = std::env::temp_dir().join("wm_pdf_in_no_overwrite.pdf");
        build_test_pdf(input.to_str().unwrap());
        let original = std::fs::read(&input).unwrap();

        for enabled in [true, false] {
            let mut config = test_config("机密文件");
            config.enabled = enabled;
            let error = add_pdf_watermark(input.to_str().unwrap(), input.to_str().unwrap(), &config)
                .expect_err("PDF export must not overwrite its source");
            assert!(error.contains("must not overwrite"));
            assert_eq!(std::fs::read(&input).unwrap(), original);
        }
    }
}
