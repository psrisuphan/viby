use crate::audio::player::AudioPlayer;
use crate::commands::playback as play_cmds;
use crate::library::database::Database;
use crate::platform::window_modes::show_main_window;
use crate::playback::{preferences::PlaybackPreferencesStore, queue::QueueState};
use crate::utils;
#[cfg(target_os = "windows")]
use std::ffi::c_void;
use std::sync::Mutex;
use tauri::Manager;

pub(super) fn initialize(app: &tauri::App) {
    // Initialize System Media Controls (MPRIS / SMTC). This integration
    // is optional at runtime: unsupported sessions, missing D-Bus/SMTC
    // services, or platform setup failures must not prevent playback.
    let hwnd = system_media_controls_hwnd(app);
    #[cfg(target_os = "windows")]
    let config = if let Some(h) = hwnd {
        if !h.is_null() {
            Some(souvlaki::PlatformConfig {
                dbus_name: "com.viby.app",
                display_name: "Viby",
                desktop_entry: Some("com.viby.app"),
                hwnd: Some(h),
            })
        } else {
            eprintln!("[Viby] System media controls skipped: HWND is NULL");
            None
        }
    } else {
        eprintln!("[Viby] System media controls skipped: HWND is None");
        None
    };
    #[cfg(not(target_os = "windows"))]
    let config = Some(souvlaki::PlatformConfig {
        dbus_name: "com.viby.app",
        display_name: "Viby",
        desktop_entry: Some("com.viby.app"),
        hwnd,
    });

    if let Some(config) = config {
        match utils::recover_optional_initialization(|| souvlaki::MediaControls::new(config)) {
            utils::OptionalInitialization::Ready(mut controls) => {
                let app_handle = app.handle().clone();
                if let Err(err) = controls.attach(move |event| {
                    let player = app_handle.state::<AudioPlayer>();
                    let queue = app_handle.state::<QueueState>();
                    let db = app_handle.state::<Database>();
                    let handle = app_handle.clone();

                    match event {
                        souvlaki::MediaControlEvent::Play => {
                            player.resume();
                        }
                        souvlaki::MediaControlEvent::Pause => {
                            player.pause();
                        }
                        souvlaki::MediaControlEvent::Toggle => {
                            if player.is_playing() {
                                player.pause();
                            } else {
                                player.resume();
                            }
                        }
                        souvlaki::MediaControlEvent::Next => {
                            let _ = play_cmds::next_track(handle, Some(true), player, queue, db);
                        }
                        souvlaki::MediaControlEvent::Previous => {
                            let _ =
                                play_cmds::previous_track(handle, Some(true), player, queue, db);
                        }
                        souvlaki::MediaControlEvent::Stop => {
                            if let Err(error) = play_cmds::stop_playback(&player) {
                                eprintln!("[Viby] Failed to stop playback: {error}");
                            }
                        }
                        souvlaki::MediaControlEvent::Raise => {
                            let handle_clone = handle.clone();
                            let _ =
                                handle.run_on_main_thread(move || show_main_window(&handle_clone));
                        }
                        souvlaki::MediaControlEvent::Seek(direction) => {
                            let current_pos = player.get_state().position_secs;
                            let step = 10.0;
                            let new_pos = match direction {
                                souvlaki::SeekDirection::Forward => current_pos + step,
                                souvlaki::SeekDirection::Backward => current_pos - step,
                            };
                            player.seek(new_pos.max(0.0));
                        }
                        souvlaki::MediaControlEvent::SeekBy(direction, duration) => {
                            let current_pos = player.get_state().position_secs;
                            let delta = duration.as_secs_f64();
                            let new_pos = match direction {
                                souvlaki::SeekDirection::Forward => current_pos + delta,
                                souvlaki::SeekDirection::Backward => current_pos - delta,
                            };
                            player.seek(new_pos.max(0.0));
                        }
                        souvlaki::MediaControlEvent::SetPosition(souvlaki::MediaPosition(pos)) => {
                            player.seek(pos.as_secs_f64());
                        }
                        souvlaki::MediaControlEvent::SetVolume(vol) => {
                            // Ignore OS volume changes until startup has restored saved controls.
                            let ready = handle.try_state::<PlaybackPreferencesStore>().is_some_and(
                                |preferences| preferences.ensure_initialized().is_ok(),
                            );
                            if ready {
                                player.set_volume(vol as f32);
                            }
                        }
                        souvlaki::MediaControlEvent::Quit => {
                            handle.exit(0);
                        }
                        _ => {}
                    }
                }) {
                    eprintln!("[Viby] System media controls unavailable: {err}");
                } else {
                    app.manage(Mutex::new(controls));
                }
            }
            utils::OptionalInitialization::Unavailable(err) => {
                eprintln!("[Viby] Failed to create system media controls: {err}");
            }
            utils::OptionalInitialization::Panicked => {
                eprintln!("[Viby] System media controls panicked during initialization");
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn system_media_controls_hwnd<R: tauri::Runtime>(app: &tauri::App<R>) -> Option<*mut c_void> {
    let Some(window) = app.get_webview_window("main") else {
        eprintln!("[Viby] System media controls unavailable: main window not found");
        return None;
    };
    match window.hwnd() {
        Ok(hwnd) => Some(hwnd.0 as *mut c_void),
        Err(err) => {
            eprintln!("[Viby] System media controls unavailable: failed to get HWND: {err}");
            None
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn system_media_controls_hwnd<R: tauri::Runtime>(
    _app: &tauri::App<R>,
) -> Option<*mut std::ffi::c_void> {
    None
}
