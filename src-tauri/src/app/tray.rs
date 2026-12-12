use crate::audio::player::AudioPlayer;
use crate::commands::playback as play_cmds;
use crate::library::database::Database;
use crate::platform::window_modes::{show_main_window, show_mini_player};
use crate::playback::queue::QueueState;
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

    let mut tray = TrayIconBuilder::with_id("main").menu(&menu);
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    let tray = tray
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
                if player.is_playing() {
                    player.pause();
                } else {
                    player.resume();
                }
            }
            "next" => {
                let _ = play_cmds::next_track(
                    app.clone(),
                    Some(true),
                    app.state::<AudioPlayer>(),
                    app.state::<QueueState>(),
                    app.state::<Database>(),
                );
            }
            "previous" => {
                let _ = play_cmds::previous_track(
                    app.clone(),
                    Some(true),
                    app.state::<AudioPlayer>(),
                    app.state::<QueueState>(),
                    app.state::<Database>(),
                );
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
