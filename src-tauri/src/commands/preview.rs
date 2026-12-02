use crate::core::config::VisibleWatermark;
use crate::core::image_loader::load_image;
use crate::core::layout::{calculate_layout as calc_layout, LayoutResult};
use image::ImageFormat;

#[tauri::command]
pub async fn generate_preview(path: String) -> Result<Vec<u8>, String> {
    let is_pdf = std::path::Path::new(&path)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"));

    let img = if is_pdf {
        #[cfg(target_os = "macos")]
        {
            let tmp_dir = std::env::temp_dir();
            let file_name = format!("sips_preview_{}.jpg", std::process::id());
            let tmp_path = tmp_dir.join(file_name);
            let output = std::process::Command::new("sips")
                .args(["-s", "format", "jpeg"])
                .arg(&path)
                .arg("--out")
                .arg(&tmp_path)
                .output()
                .map_err(|e| format!("Failed to run sips: {}", e))?;
            if !output.status.success() {
                return Err(format!(
                    "Failed to render PDF with sips: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ));
            }
            let tmp_path_str = tmp_path.to_string_lossy();
            let image = load_image(&tmp_path_str);
            let _ = std::fs::remove_file(tmp_path);
            image?
        }
        #[cfg(not(target_os = "macos"))]
        {
            return Err("PDF preview is only supported on macOS".to_string());
        }
    } else {
        if !std::path::Path::new(&path).exists() {
            return Err(format!("File not found: {}", path));
        }
        load_image(&path)?
    };

    let max_dimension = 1200u32;
    let (width, height) = (img.width(), img.height());

    let preview = if width > max_dimension || height > max_dimension {
        img.resize(
            max_dimension,
            max_dimension,
            image::imageops::FilterType::Lanczos3,
        )
    } else {
        img
    };

    let mut buffer = Vec::new();
    preview
        .write_to(&mut std::io::Cursor::new(&mut buffer), ImageFormat::Jpeg)
        .map_err(|e| format!("Failed to encode preview: {}", e))?;

    eprintln!(
        "[generate_preview] Generated preview {} bytes for {}",
        buffer.len(),
        path
    );

    Ok(buffer)
}

#[tauri::command]
pub async fn debug_list_temp_dir() -> Result<Vec<String>, String> {
    let temp_dir = std::env::temp_dir();
    eprintln!("[debug_list_temp_dir] Temp dir: {:?}", temp_dir);

    let mut files = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&temp_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            eprintln!("[debug_list_temp_dir] Found: {:?}", path);
            files.push(path.to_string_lossy().to_string());
        }
    }

    Ok(files)
}

#[tauri::command]
pub async fn calculate_layout(
    canvas_width: u32,
    canvas_height: u32,
    config: VisibleWatermark,
) -> Result<LayoutResult, String> {
    calc_layout(canvas_width, canvas_height, &config)
}
