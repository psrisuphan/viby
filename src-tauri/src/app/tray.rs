use super::native_transport::{self, Direction};
use crate::audio::player::AudioPlayer;
use crate::platform::window_modes::{show_main_window, show_mini_player};
use std::sync::{Arc, Mutex, PoisonError};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{Manager, Wry};

pub(super) fn initialize(app: &tauri::App) -> tauri::Result<(TrayIcon<Wry>, MenuItem<Wry>)> {
    let mini_player = MenuItem::with_id(app, "mini_player", "Mini Player", true, None::<&str>)?;
    let play_pause = MenuItem::with_id(app, "play_pause", "Play / Pause", true, None::<&str>)?;
    let next = MenuItem::with_id(app, "next", "Next", true, None::<&str>)?;
    let previous = MenuItem::with_id(app, "previous", "Previous", true, None::<&str>)?;
    let show = MenuItem::with_id(app, "show", "Show Viby", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;

    let menu = Menu::with_items(
        app,
        &[
            &show,
            &mini_player,
            &PredefinedMenuItem::separator(app)?,
            &play_pause,
            &next,
            &previous,
            &PredefinedMenuItem::separator(app)?,
            &quit,
        ],
    )?;

    let tray = with_icon(TrayIconBuilder::with_id("main").menu(&menu), app)
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| match event {
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }
            | TrayIconEvent::DoubleClick { .. } => {
                show_main_window(tray.app_handle());
            }
            _ => {}
        })
        .on_menu_event(|app, event| match event.id.as_ref() {
            "mini_player" => {
                let _ = show_mini_player(app.clone());
            }
            "play_pause" => {
                let player = app.state::<AudioPlayer>();
                native_transport::toggle(&player);
            }
            "next" => {
                native_transport::navigate(app, Direction::Next);
            }
            "previous" => {
                native_transport::navigate(app, Direction::Previous);
            }
            "show" => show_main_window(app),
            "quit" => {
                app.exit(0);
            }
            _ => {}
        })
        .build(app)?;
    Ok((tray, play_pause))
}

/// The Viby record as a macOS template image: only its transparency is used, and
/// macOS picks the colour. At 44 pixels tall it is drawn 22 points high, so it
/// has two pixels per point on Retina screens.
#[cfg(target_os = "macos")]
const MENU_BAR_ICON: tauri::image::Image<'_> =
    tauri::include_image!("icons/tray-macos-template.png");

#[cfg(target_os = "macos")]
fn with_icon(tray: TrayIconBuilder<Wry>, _app: &tauri::App) -> TrayIconBuilder<Wry> {
    tray.icon_templated(MENU_BAR_ICON)
}

#[cfg(not(target_os = "macos"))]
fn with_icon(tray: TrayIconBuilder<Wry>, app: &tauri::App) -> TrayIconBuilder<Wry> {
    match app.default_window_icon() {
        Some(icon) => tray.icon(icon.clone()),
        None => tray,
    }
}

type MainThreadTask = Box<dyn FnOnce() + Send>;

/// Returns a callback that keeps the Play/Pause item in step with playback.
pub(super) fn play_pause_updater(
    app: &tauri::App,
    play_pause: MenuItem<Wry>,
) -> impl Fn(bool) + Send + 'static {
    let app = app.handle().clone();
    label_updater(
        move |task| {
            let _ = app.run_on_main_thread(task);
        },
        move |label| {
            let _ = play_pause.set_text(label);
        },
    )
}

/// `MenuItem::set_text` waits for the main thread. Playback events come from the
/// audio thread, which the main thread may itself be waiting for, so calling it
/// there deadlocks. Queue the change instead of waiting for it.
///
/// Each task reads the latest state when it runs, so a task that was queued
/// earlier cannot put back an old label.
fn label_updater(
    run_on_main_thread: impl Fn(MainThreadTask) + Send + 'static,
    set_label: impl Fn(&'static str) + Send + Sync + 'static,
) -> impl Fn(bool) + Send + 'static {
    let latest = Arc::new(Mutex::new(None));
    let set_label = Arc::new(set_label);
    move |is_playing| {
        let previous = latest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .replace(is_playing);
        if previous == Some(is_playing) {
            return;
        }
        let latest = Arc::clone(&latest);
        let set_label = Arc::clone(&set_label);
        run_on_main_thread(Box::new(move || {
            let is_playing = *latest.lock().unwrap_or_else(PoisonError::into_inner);
            set_label(if is_playing == Some(true) {
                "Pause"
            } else {
                "Play"
            });
        }));
    }
}

#[cfg(test)]
mod tests;
