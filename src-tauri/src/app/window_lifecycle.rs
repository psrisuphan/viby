use super::state::FrontendVisible;
use crate::models::FrontendVisibilityChanged;
use crate::platform::background_app;
#[cfg(target_os = "linux")]
use crate::platform::desktop::is_gnome_desktop;
#[cfg(target_os = "linux")]
use crate::platform::window_modes::enable_gnome_touch_window_drag;
#[cfg(target_os = "macos")]
use crate::platform::window_modes::set_moves_to_active_space;
use crate::platform::window_modes::{hide_main_window, show_window_now};
use crate::platform::window_state::{
    WindowStateWriteThrottle, load_window_state, persist_webview_window_state,
    persist_window_state, restore_window_state,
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

/// What a window close should do, given the "Close button action" setting.
///
/// With close-to-tray off, closing any window exits the whole app: the
/// hidden-and-reused mini/theater windows are never destroyed, so letting
/// only the main window close could leave the process (audio, integrations)
/// running with no window left to recall it from. With close-to-tray on,
/// closes only hide, exactly as before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CloseAction {
    /// Tray mode, secondary window: prevent close and hide just that window.
    HideSecondaryWindow,
    /// Tray mode, main window: prevent close and hide main to the tray.
    HideMainToTray,
    /// Close-to-tray off: exit the whole app.
    ExitApp,
}

fn close_action(window_label: &str, close_to_tray: bool) -> CloseAction {
    if !close_to_tray {
        return CloseAction::ExitApp;
    }
    if window_label == "mini" || window_label == "theater" {
        CloseAction::HideSecondaryWindow
    } else {
        CloseAction::HideMainToTray
    }
}

/// Single exit path for a close with close-to-tray off: persist the main
/// window's geometry first (never a closing secondary window's), flush
/// playback history/preferences through the existing shutdown path, then
/// exit the app. `app.exit` also delivers `RunEvent::Exit`, whose handler
/// shuts the player down and re-runs the (idempotent) persistence flush, so
/// any preference update made during player shutdown is still flushed.
fn exit_app_after_persisting_main_geometry(window: &tauri::Window) {
    let app = window.app_handle();
    if window.label() == "main" {
        persist_window_state(window, true);
    } else if let Some(main) = app.get_webview_window("main") {
        persist_webview_window_state(&main, true);
    }
    super::runtime::shutdown_persistence(app);
    app.exit(0);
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

            match close_action(window.label(), close_to_tray) {
                CloseAction::ExitApp => {
                    api.prevent_close();
                    exit_app_after_persisting_main_geometry(window);
                }
                CloseAction::HideSecondaryWindow => {
                    api.prevent_close();
                    let _ = window.hide();
                }
                CloseAction::HideMainToTray => {
                    persist_window_state(window, true);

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
        #[cfg(target_os = "macos")]
        tauri::WindowEvent::Focused(true) if window.label() == "main" => {
            set_moves_to_active_space(window.ns_window(), false);
        }
        _ => {}
    }
}

/// Records whether the main page is on screen, which controls progress events.
/// The page also reports this itself when it is covered or on another Space.
pub(crate) fn record_frontend_visibility(app: &tauri::AppHandle, visible: bool) {
    if let Some(state) = app.try_state::<FrontendVisible>() {
        state.0.store(visible, Ordering::Relaxed);
    }
}

/// Call when Viby shows or hides the main window. The page unloads its interface
/// when told it is hidden, so do not call this for a window that is only covered.
pub(crate) fn set_frontend_visibility(app: &tauri::AppHandle, visible: bool) {
    record_frontend_visibility(app, visible);
    if let Err(error) = FrontendVisibilityChanged(visible).emit(app) {
        eprintln!("[Viby] Failed to emit frontend visibility change: {error}");
    }
}

#[cfg(test)]
mod tests;
