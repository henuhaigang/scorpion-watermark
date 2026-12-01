use crate::core::config::{TileMode, VisibleWatermark};
use crate::core::font::{font, LINE_HEIGHT_BASE};
use crate::core::layout::{calculate_layout, LayoutItem, LayoutResult};
use ab_glyph::{Font, FontRef};
use lopdf::content::{Content, Operation};
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream, StringFormat};

pub fn add_pdf_watermark(
    input_path: &str,
    output_path: &str,
    config: &VisibleWatermark,
) -> Result<(), String> {
    if !config.enabled || config.text.is_empty() {
        std::fs::copy(input_path, output_path).map_err(|e| e.to_string())?;
        return Ok(());
    }

    let mut doc = Document::load(input_path).map_err(|e| format!("Failed to load PDF: {}", e))?;

    let font = font().map_err(|e| e.to_string())?;
    let font_id = ensure_cid_font(&mut doc, font, &config.text)?;
    let gs_id = ensure_ext_gstate(&mut doc, config.opacity)?;

    let pages = doc.get_pages();
    let page_ids: Vec<(u32, ObjectId)> = pages.into_iter().collect();

    for (page_number, page_id) in page_ids {
        let content = build_page_content(&mut doc, page_id, config, font_id, gs_id)?;
        if content.is_empty() {
            continue;
        }
        doc.add_page_contents(page_id, content)
            .map_err(|e| format!("Failed to add PDF watermark content to page {}: {}", page_number, e))?;
    }

    doc.save(output_path).map_err(|e| format!("Failed to save PDF: {}", e))?;

    Ok(())
}

fn build_page_content(
    doc: &mut Document,
    page_id: ObjectId,
    config: &VisibleWatermark,
    font_id: ObjectId,
    gs_id: ObjectId,
) -> Result<Vec<u8>, String> {
    let (page_width, page_height) = page_size(doc, page_id)?;
    let layout = calculate_layout(page_width.round() as u32, page_height.round() as u32, config)?;
    if layout.items.is_empty() || layout.text.is_empty() {
        return Ok(Vec::new());
    }

    let font = font().map_err(|e| e.to_string())?;
    let content = build_content_ops(&layout, config, page_height, font);

    let page_dict = doc.get_dictionary_mut(page_id).map_err(|e| e.to_string())?;
    set_page_resources(page_dict, font_id, gs_id)?;

    let content_bytes = content.encode().map_err(|e| e.to_string())?;
    Ok(content_bytes)
}

/// 读取页面的 MediaBox（点），返回 (宽度, 高度)。
fn page_size(doc: &Document, page_id: ObjectId) -> Result<(f32, f32), String> {
    let page = doc.get_dictionary(page_id).map_err(|e| e.to_string())?;
    let media_box = page
        .get(b"MediaBox")
        .map_err(|_| "PDF page has no MediaBox".to_string())?;
    let rect = media_box.as_array().map_err(|e| e.to_string())?;
    if rect.len() < 4 {
        return Err("Invalid MediaBox".to_string());
    }
    let width = rect[2].as_float().map_err(|e| e.to_string())? - rect[0].as_float().map_err(|e| e.to_string())?;
    let height = rect[3].as_float().map_err(|e| e.to_string())? - rect[1].as_float().map_err(|e| e.to_string())?;
    Ok((width, height))
}

/// 注册一份 CID 字体（基于项目内置 TTF）以及对应的 CMap，返回字体对象 ID。
fn ensure_cid_font(doc: &mut Document, font: &FontRef, text: &str) -> Result<ObjectId, String> {
    let cmap_id = doc.add_object(Object::Stream(Stream::new(
        dictionary! {
            "Type" => "CMap",
            "CMapName" => "Adobe-Identity-UCS",
        },
        build_cmap(text, font),
    )));
    let font_id = doc.add_object(Object::Dictionary(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type0",
        "BaseFont" => "WatermarkSC",
        "Encoding" => "Identity-H",
        "ToUnicode" => Object::Reference(cmap_id),
    }));
    Ok(font_id)
}

/// 生成 ToUnicode CMap：代码点（UTF-16BE 单码元）→ 字形 ID。
fn build_cmap(text: &str, font: &FontRef) -> Vec<u8> {
    let mut entries: Vec<(u16, u16)> = Vec::new();
    let mut seen: std::collections::HashSet<char> = std::collections::HashSet::new();

    for ch in text.chars() {
        if !seen.insert(ch) {
            continue;
        }
        let gid = font.glyph_id(ch).0;
        let unit = ch as u16;
        if !entries.iter().any(|(u, _)| *u == unit) {
            entries.push((unit, gid));
        }
    }

    let mut out = String::from("/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n");
    out.push_str("/CIDSystemInfo\n<< /Registry (Adobe)\n/Ordering (UCS)\n/Supplement 0\n>> def\n");
    out.push_str("/CMapName /Adobe-Identity-UCS def\n");
    out.push_str("/CMapType 2 def\n");
    out.push_str("1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n");
    out.push_str("2 beginbfrange\n");
    for (unit, gid) in entries {
        out.push_str(&format!("<{unit:04X}> <{unit:04X}> [<{gid:04X}>]\n"));
    }
    out.push_str("endbfrange\n");
    out.push_str("endcmap\n");
    out.push_str("CMapName currentdict /CMap defineresource pop\n");
    out.push_str("end\n");

    out.into_bytes()
}

fn ensure_ext_gstate(doc: &mut Document, opacity: f32) -> Result<ObjectId, String> {
    let gs_id = doc.add_object(Object::Dictionary(dictionary! {
        "Type" => "ExtGState",
        "ca" => opacity.clamp(0.0, 1.0),
    }));
    Ok(gs_id)
}

fn set_page_resources(
    page_dict: &mut Dictionary,
    font_id: ObjectId,
    gs_id: ObjectId,
) -> Result<(), String> {
    if page_dict.has(b"Resources") {
        let existing = page_dict.get(b"Resources").map_err(|e| e.to_string())?;
        let mut resources = match existing {
            Object::Dictionary(d) => d.clone(),
            _ => Dictionary::new(),
        };
        // Only add our font if not already present, to avoid overwriting
        // the original PDF's font resources.
        if !resources.has(b"Font") {
            resources.set("Font", Object::Dictionary(dictionary! { "F1" => font_id }));
        }
        if !resources.has(b"ExtGState") {
            resources.set("ExtGState", Object::Dictionary(dictionary! { "GS1" => gs_id }));
        }
        page_dict.set("Resources", Object::Dictionary(resources));
    } else {
        let mut resources = Dictionary::new();
        resources.set("Font", Object::Dictionary(dictionary! { "F1" => font_id }));
        resources.set("ExtGState", Object::Dictionary(dictionary! { "GS1" => gs_id }));
        page_dict.set("Resources", Object::Dictionary(resources));
    }
    Ok(())
}

fn build_content_ops(
    layout: &LayoutResult,
    config: &VisibleWatermark,
    page_height: f32,
    font: &FontRef,
) -> Content {
    let mut content = Content { operations: Vec::new() };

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
        let center_x = item.x;
        let center_y = page_height - item.y;
        let phi = -config.angle.to_radians();
        let cos_phi = phi.cos();
        let sin_phi = phi.sin();

        for (i, line) in layout.lines.iter().enumerate() {
            let line_top_td = block_top_td + i as f32 * line_height;
            let baseline_td = line_top_td + font_size * ascent;
            let origin_x = item.x - text_width / 2.0;
            let origin_y = page_height - baseline_td;

            let e = center_x - (cos_phi * origin_x - sin_phi * origin_y);
            let f = center_y - (sin_phi * origin_x + cos_phi * origin_y);

            let color = parse_color(&config.color);
            content.operations.push(Operation::new(
                "rg",
                vec![
                    Object::Real(color[0] as f32 / 255.0),
                    Object::Real(color[1] as f32 / 255.0),
                    Object::Real(color[2] as f32 / 255.0),
                ],
            ));
            content.operations.push(Operation::new("BT", vec![]));
            content.operations.push(Operation::new("Tf", vec![Object::Name(b"F1".to_vec()), Object::Real(font_size)]));
            content.operations.push(Operation::new("gs", vec![Object::Name(b"GS1".to_vec())]));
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
                vec![Object::String(utf16be_bytes(line), StringFormat::Literal)],
            ));
            content.operations.push(Operation::new("ET", vec![]));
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

fn utf16be_bytes(text: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    for ch in text.chars() {
        let cp = ch as u32;
        bytes.push((cp >> 8) as u8);
        bytes.push((cp & 0xFF) as u8);
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{Document, Object};

    fn build_test_pdf(path: &str) {
        let mut doc = Document::new();
        let content_id = doc.add_object(Object::Stream(Stream::new(
            dictionary! {},
            b"BT /F1 12 Tf 72 720 Td (OriginalContent) Tj ET".to_vec(),
        )));
        let page_id = doc.add_object(Object::Dictionary(dictionary! {
            "Type" => "Page",
            "Parent" => Object::Reference((2, 0)),
            "MediaBox" => Object::Array(vec![
                Object::Real(0.0),
                Object::Real(0.0),
                Object::Real(595.0),
                Object::Real(842.0),
            ]),
            "Contents" => Object::Reference(content_id),
        }));
        let pages_id = doc.new_object_id();
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => Object::Array(vec![Object::Reference(page_id)]),
                "Count" => 1,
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

        add_pdf_watermark(input.to_str().unwrap(), output.to_str().unwrap(), &test_config("机密文件"))
            .expect("add_pdf_watermark should succeed");

        let doc = Document::load(output.to_str().unwrap()).expect("output PDF should be loadable");
        let page_id = *doc.get_pages().values().next().expect("should have a page");
        let content = doc.get_page_content(page_id).expect("should read page content");
        let content_str = String::from_utf8_lossy(&content);

        assert!(
            content_str.contains("OriginalContent"),
            "original page content must be preserved, got: {}",
            content_str
        );
        assert!(
            content_str.contains("Tj"),
            "watermark content stream should be appended, got: {}",
            content_str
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
        assert_eq!(original, result, "disabled watermark should produce a plain copy");
    }
}
