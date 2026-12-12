use super::{launch_args, state::OpenFilesWorker};
use crate::audio::player::AudioPlayer;
use crate::commands::playback as play_cmds;
use crate::library::{database::Database, scanner};
use crate::platform::window_modes::{show_main_window, show_mini_player};
use crate::playback::queue::QueueState;
use std::path::Path;
use tauri::Manager;

pub(super) fn start_worker(app: &tauri::App) {
    let (open_files_tx, open_files_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for (app, paths, ticket) in open_files_rx {
            if let Err(error) = play_cmds::open_audio_files(&app, paths, ticket) {
                eprintln!("[Viby] Failed to open audio files: {error}");
            }
        }
    });
    app.manage(OpenFilesWorker(open_files_tx));
}

pub(super) fn open_initial_files(app: &tauri::App) {
    let args: Vec<_> = std::env::args_os().collect();
    open_launch_files(
        app.handle(),
        &args,
        &std::env::current_dir().unwrap_or_default(),
    );
}

pub(super) fn on_second_instance(app: &tauri::AppHandle, args: Vec<String>, cwd: String) {
    let app_clone = app.clone();
    let _ = app.run_on_main_thread(move || {
        if !handle_cli_action_args(&app_clone, &args) {
            show_main_window(&app_clone);
        }
        open_launch_files(&app_clone, &args, Path::new(&cwd));
    });
}

fn open_launch_files<T: AsRef<std::ffi::OsStr>>(app: &tauri::AppHandle, args: &[T], cwd: &Path) {
    let paths: Vec<_> = launch_args::resolve_launch_paths(args, cwd)
        .into_iter()
        // Extension checks are lexical; existence and canonicalization happen
        // later on OpenFilesWorker so network paths are never probed here.
        .filter(|path| scanner::is_audio_file(path))
        .collect();
    if paths.is_empty() {
        return;
    }

    let Some(worker) = app.try_state::<OpenFilesWorker>() else {
        return;
    };
    let ticket = crate::playback::transition::request_playback_transition();
    if let Err(error) = worker.0.send((app.clone(), paths, ticket)) {
        eprintln!("[Viby] Failed to queue audio files: {error}");
    }
}

fn handle_cli_action_args(app: &tauri::AppHandle, args: &[String]) -> bool {
    if args.iter().any(|arg| arg == "--mini") {
        let _ = show_mini_player(app.clone());
        true
    } else if args.iter().any(|arg| arg == "--toggle-play") {
        let player = app.state::<AudioPlayer>();
        if player.is_playing() {
            player.pause();
        } else {
            player.resume();
        }
        true
    } else if args.iter().any(|arg| arg == "--next") {
        let _ = play_cmds::next_track(
            app.clone(),
            Some(true),
            app.state::<AudioPlayer>(),
            app.state::<QueueState>(),
            app.state::<Database>(),
        );
        true
    } else if args.iter().any(|arg| arg == "--previous") {
        let _ = play_cmds::previous_track(
            app.clone(),
            Some(true),
            app.state::<AudioPlayer>(),
            app.state::<QueueState>(),
            app.state::<Database>(),
        );
        true
    } else {
        false
    }
}
