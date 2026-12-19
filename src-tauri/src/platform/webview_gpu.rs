use std::path::Path;

pub(crate) fn gpu_acceleration_enabled(app_data_dir: &Path, default_enabled: bool) -> bool {
    std::fs::read_to_string(app_data_dir.join("gpu_settings.json"))
        .ok()
        .and_then(|content| serde_json::from_str::<serde_json::Value>(&content).ok())
        .and_then(|settings| settings.get("gpu_acceleration")?.as_bool())
        .unwrap_or(default_enabled)
}

pub(crate) fn configure_webview_gpu(enabled: bool) {
    if !enabled {
        eprintln!("[Viby] GPU acceleration disabled for WebView.");
        // Disable GPU acceleration for Linux (WebKit2GTK).
        unsafe {
            std::env::set_var("WEBKIT_DISABLE_COMPOSITING_MODE", "1");
            std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
        }
        // Disable GPU acceleration for Windows (WebView2).
        unsafe {
            std::env::set_var(
                "TAURI_WEBVIEW_ADDITIONAL_ARGUMENTS",
                "--disable-gpu --disable-gpu-compositing",
            );
        }
    } else {
        eprintln!("[Viby] GPU acceleration enabled for WebView.");
    }
}

#[cfg(test)]
mod tests;
