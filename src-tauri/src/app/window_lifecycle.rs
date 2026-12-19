use super::state::FrontendVisible;
use crate::models::FrontendVisibilityChanged;
use crate::platform::background_app;
#[cfg(target_os = "linux")]
use crate::platform::desktop::is_gnome_desktop;
#[cfg(target_os = "linux")]
use crate::platform::window_modes::enable_gnome_touch_window_drag;
use crate::platform::window_modes::{hide_main_window, show_window_now};
use crate::platform::window_state::{
    WindowStateWriteThrottle, load_window_state, persist_window_state, restore_window_state,
};
use std::sync::atomic::Ordering;
use tauri::Manager;
use tauri_specta::Event as _;

pub(super) fn initialize_main_window(app: &tauri::App) {
    app.manage(WindowStateWriteThrottle::default());

    // Keep native GTK decorations on GNOME desktop.
    if let Some(_window) = app.get_webview_window("main") {
        #[cfg(target_os = "linux")]
        if is_gnome_desktop() {
            enable_gnome_touch_window_drag(&_window);
        } else {
            let _ = _window.set_decorations(false);
        }
        #[cfg(not(target_os = "linux"))]
        let _ = _window.set_decorations(false);

        if let Some(state) = load_window_state() {
            restore_window_state(&_window, state);
        }

        #[cfg(target_os = "macos")]
        let _ = window_vibrancy::apply_vibrancy(
            &_window,
            window_vibrancy::NSVisualEffectMaterial::Sidebar,
            None,
            Some(14.0),
        );

        #[cfg(target_os = "windows")]
        let _ = window_vibrancy::apply_mica(&_window, None);

        show_window_now(app.handle());
    }
}

pub(super) fn on_window_event(window: &tauri::Window, event: &tauri::WindowEvent) {
    match event {
        // Honour the "Close button action" setting for every OS-level close
        // signal (ALT+F4, taskbar right-click → Close, etc.).
        tauri::WindowEvent::CloseRequested { api, .. } => {
            let close_to_tray = window
                .app_handle()
                .try_state::<background_app::BackgroundAppState>()
                .is_some_and(|s| s.enabled.load(Ordering::SeqCst));

            if window.label() == "mini" || window.label() == "theater" {
                api.prevent_close();
                let _ = window.hide();
                if !close_to_tray {
                    window.app_handle().exit(0);
                }
            } else {
                persist_window_state(window, true);

                if close_to_tray {
                    api.prevent_close();
                    let app = window.app_handle().clone();
                    let app_for_thread = app.clone();
                    let _ = app.run_on_main_thread(move || {
                        if let Some(window) = app_for_thread.get_webview_window("main") {
                            let _ = hide_main_window(&app_for_thread, &window);
                        }
                    });
                }
            }
        }
        // Work around a Windows rendering glitch on resize.
        tauri::WindowEvent::Resized(_) => {
            persist_window_state(window, false);

            #[cfg(target_os = "windows")]
            std::thread::sleep(std::time::Duration::from_nanos(1));
        }
        tauri::WindowEvent::Moved(_) => persist_window_state(window, false),
        _ => {}
    }
}

pub(crate) fn set_frontend_visibility(app: &tauri::AppHandle, visible: bool) {
    if let Some(state) = app.try_state::<FrontendVisible>() {
        state.0.store(visible, Ordering::Relaxed);
    }
    if let Err(error) = FrontendVisibilityChanged(visible).emit(app) {
        eprintln!("[Viby] Failed to emit frontend visibility change: {error}");
    }
}

#[cfg(test)]
mod tests;
