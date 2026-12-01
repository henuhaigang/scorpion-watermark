use crate::core::config::VisibleWatermark;
use crate::core::image_loader::load_image;
use crate::core::layout::{calculate_layout as calc_layout, LayoutResult};
use image::ImageFormat;

#[tauri::command]
pub async fn generate_preview(path: String) -> Result<Vec<u8>, String> {
    let ext = path.rsplit('.').next().unwrap_or("").to_lowercase();
    let img = if ext == "pdf" {
        // Render PDF first page to JPEG using sips for preview
        let tmp_dir = std::env::temp_dir();
        let file_name = format!("sips_preview_{}.jpg", std::process::id());
        let tmp_path_str = format!("{}/{}", tmp_dir.to_string_lossy(), file_name);
        let cmd = format!("sips -s format jpeg {} --out {}", path, tmp_path_str);
        let output = std::process::Command::new("sh")
            .arg("-c")
            .arg(&cmd)
            .output()
            .map_err(|e| format!("Failed to run sips: {}", e))?;
        if !output.status.success() {
            return Err("Failed to render PDF with sips".to_string());
        }
        // Load the rendered JPEG
        load_image(&tmp_path_str)?
    } else {
        load_image(&path)?
    };

    let max_dimension = 1200u32;
    let (width, height) = (img.width(), img.height());

    let preview = if width > max_dimension || height > max_dimension {
        img.resize(max_dimension, max_dimension, image::imageops::FilterType::Lanczos3)
    } else {
        img
    };

    let mut buffer = Vec::new();
    preview
        .write_to(&mut std::io::Cursor::new(&mut buffer), ImageFormat::Jpeg)
        .map_err(|e| format!("Failed to encode preview: {}", e))?;

    Ok(buffer)
}

#[tauri::command]
pub async fn calculate_layout(
    canvas_width: u32,
    canvas_height: u32,
    config: VisibleWatermark,
) -> Result<LayoutResult, String> {
    calc_layout(canvas_width, canvas_height, &config)
}