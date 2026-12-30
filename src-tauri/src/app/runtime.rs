use crate::audio::player::AudioPlayer;
use crate::library::{database::Database, play_history::PlayHistoryWriter};
use crate::platform::webview_gpu;
#[cfg(target_os = "macos")]
use crate::platform::window_modes::show_main_window;
use crate::playback::{
    preferences::{PlaybackPreferencesStore, parse_repeat_mode},
    queue::{PlaybackQueue, QueueState},
};
use std::{path::Path, sync::Mutex};
use tauri::Manager;

pub(super) fn configure_process() {
    crate::utils::setup_panic_hook();
    crate::utils::setup_crash_signal_handler();
    #[cfg(target_family = "unix")]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        // Bound glibc's per-thread arenas and stop its dynamic trim threshold
        // from retaining temporary artwork/WebKit allocation bursts.
        let tunables = std::env::var("GLIBC_TUNABLES").unwrap_or_default();
        if std::env::var_os("MALLOC_ARENA_MAX").is_none()
            && !tunables.contains("glibc.malloc.arena_max=")
        {
            libc::mallopt(libc::M_ARENA_MAX, 8);
            std::env::set_var("MALLOC_ARENA_MAX", "8");
        }
        if std::env::var_os("MALLOC_TRIM_THRESHOLD_").is_none()
            && !tunables.contains("glibc.malloc.trim_threshold=")
        {
            libc::mallopt(libc::M_TRIM_THRESHOLD, 131_072);
            std::env::set_var("MALLOC_TRIM_THRESHOLD_", "131072");
        }
    }
    // Check GPU Acceleration setting before initializing webview/Tauri builder
    let app_data_dir = crate::utils::get_app_data_dir();
    let gpu_enabled =
        webview_gpu::gpu_acceleration_enabled(&app_data_dir, !cfg!(target_os = "linux"));
    webview_gpu::configure_webview_gpu(gpu_enabled);
}

pub(super) struct AppStorage {
    pub(super) db: Database,
    pub(super) play_history_writer: PlayHistoryWriter,
    pub(super) preferences: PlaybackPreferencesStore,
}

pub(super) fn open_storage(app_data_dir: &Path) -> Result<AppStorage, Box<dyn std::error::Error>> {
    let db = Database::open(app_data_dir.join("viby.db"))?;
    let play_history_writer = PlayHistoryWriter::new(db.clone())?;
    let preferences =
        PlaybackPreferencesStore::open(app_data_dir.join("playback-preferences.json"));
    Ok(AppStorage {
        db,
        play_history_writer,
        preferences,
    })
}

pub(super) fn initialize_persistence<R: tauri::Runtime>(
    app: &tauri::App<R>,
    app_data_dir: &Path,
) -> Result<PlaybackPreferencesStore, Box<dyn std::error::Error>> {
    let AppStorage {
        db,
        play_history_writer,
        preferences,
    } = open_storage(app_data_dir)?;

    // Inject persistence states into Tauri Manager so commands and the exit path share them.
    app.manage(db.clone());
    app.manage(crate::commands::waveform::WaveformCache::new(app_data_dir));
    app.manage(play_history_writer);
    app.manage(Mutex::new(db));
    app.manage(preferences.clone());
    Ok(preferences)
}

pub(super) fn initialize_playback(
    app: &tauri::App,
    app_data_dir: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let preferences = initialize_persistence(app, app_data_dir)?;
    let initial_preferences = preferences.snapshot();
    let player = AudioPlayer::new(app.handle().clone(), preferences);
    let mut queue = PlaybackQueue::new();
    queue.set_shuffle(initial_preferences.shuffle);
    queue.set_repeat_mode(parse_repeat_mode(&initial_preferences.repeat_mode));

    app.manage(player);
    app.manage(QueueState(Mutex::new(queue)));
    Ok(())
}

pub(super) fn shutdown_persistence<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    if let Some(history) = app.try_state::<PlayHistoryWriter>() {
        history.shutdown();
    }
    if let Some(preferences) = app.try_state::<PlaybackPreferencesStore>()
        && let Err(error) = preferences.flush()
    {
        eprintln!("[Viby] Failed to flush playback preferences on exit: {error}");
    }
}

#[cfg(target_os = "macos")]
pub(super) fn on_run_event(app: &tauri::AppHandle, event: tauri::RunEvent) {
    handle_run_event(app, event, show_main_window);
}

#[cfg(not(target_os = "macos"))]
pub(super) fn on_run_event(app: &tauri::AppHandle, event: tauri::RunEvent) {
    handle_run_event(app, event, |_| {});
}

pub(super) fn handle_run_event<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    event: tauri::RunEvent,
    on_reopen: fn(&tauri::AppHandle<R>),
) {
    #[cfg(not(target_os = "macos"))]
    let _ = on_reopen;
    match event {
        tauri::RunEvent::Exit => {
            if let Some(player) = app.try_state::<AudioPlayer>() {
                player.shutdown();
            }
            shutdown_persistence(app);
        }
        #[cfg(target_os = "macos")]
        tauri::RunEvent::Reopen { .. } => on_reopen(app),
        _ => {}
    }
}
