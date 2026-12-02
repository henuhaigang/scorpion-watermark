use percent_encoding::percent_decode_str;
use tauri_plugin_dialog::DialogExt;

pub(crate) fn url_to_path(url: &str) -> String {
    let Some(path) = url.strip_prefix("file://") else {
        return url.to_string();
    };
    percent_decode_str(path).decode_utf8_lossy().into_owned()
}

#[tauri::command]
pub async fn open_file(app: tauri::AppHandle) -> Result<String, String> {
    let file_path = app.dialog().file().blocking_pick_file();

    match file_path {
        Some(path) => Ok(path.to_string()),
        None => Err("No file selected".to_string()),
    }
}

#[tauri::command]
pub async fn read_file(path: String) -> Result<Vec<u8>, String> {
    let path = url_to_path(&path);
    std::fs::read(&path).map_err(|e| format!("Failed to read file '{}': {}", path, e))
}

#[cfg(test)]
mod tests {
    use super::url_to_path;

    #[test]
    fn decodes_file_urls_without_changing_plain_paths() {
        assert_eq!(
            url_to_path("file:///tmp/Scorpion%20PDF.pdf"),
            "/tmp/Scorpion PDF.pdf"
        );
        assert_eq!(url_to_path("/tmp/100%25.pdf"), "/tmp/100%25.pdf");
    }
}
