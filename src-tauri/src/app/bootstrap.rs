use super::state::{ArtworkCache, NormalizationAnalysisLock, RendererLifecycleState, ScanLock};
use super::{
    external_launch, media_controls, presence, runtime, target_reference, tray, window_lifecycle,
};
use crate::commands::playback as play_cmds;
use crate::ipc_builder;
use crate::library::artwork;
use crate::library::database::Database;
use crate::models::PlaybackState;
use crate::platform::{background_app, gnome_search, window_state::cleanup_window_state_temp};
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use tauri::Manager;
use tauri_specta::Event as _;

fn playback_debug_diagnostic(is_playing: bool, position_secs: f64) -> String {
    format!("Event: playing={}, pos={:.2}s", is_playing, position_secs)
}

fn artwork_protocol_response(
    result: Result<Option<(Vec<u8>, String)>, crate::error::AppError>,
) -> tauri::http::Response<Vec<u8>> {
    use tauri::http::{StatusCode, header};

    let response = tauri::http::Response::builder().header(header::CACHE_CONTROL, "no-store");
    match result {
        Ok(Some((bytes, mime))) => response.header(header::CONTENT_TYPE, mime).body(bytes),
        Ok(None) => response.status(StatusCode::NOT_FOUND).body(Vec::new()),
        Err(_) => response
            .status(StatusCode::INTERNAL_SERVER_ERROR)
            .body(Vec::new()),
    }
    .expect("valid artwork protocol response")
}

/// Track ID carried by a `viby-artwork://` request path: strip the leading
/// slash and the optional `localhost` host segment the webviews add.
fn artwork_request_track_id(raw_path: &str) -> String {
    let mut path = raw_path.trim_start_matches('/');
    if let Some(stripped) = path.strip_prefix("localhost/") {
        path = stripped;
    }
    path.to_string()
}
#[cfg(test)]
mod tests;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    runtime::configure_process();

    let ipc_builder = ipc_builder();
    let command_invoke_handler = ipc_builder.invoke_handler();
    let invoke_handler = move |invoke: tauri::ipc::Invoke<tauri::Wry>| {
        if matches!(
            invoke.message.command(),
            "play_track"
                | "play_tracks"
                | "play_album"
                | "play_queue_index"
                | "add_to_queue"
                | "add_to_queue_next"
                | "add_tracks_to_queue"
                | "add_tracks_to_queue_next"
        ) {
            // These async commands need their transition ticket before Tauri
            // schedules the future, so the handler captures it at IPC ingress.
            play_cmds::dispatch_playback_invoke(invoke)
        } else {
            command_invoke_handler(invoke)
        }
    };

    tauri::Builder::default()
        // Asynchronous responder: the callback only parses the request and
        // hands the blocking database/file/decode work to a worker, so the
        // protocol thread is not held during I/O. Each request is answered
        // exactly once, independently of the others.
        .register_asynchronous_uri_scheme_protocol("viby-artwork", |ctx, request, responder| {
            let app = ctx.app_handle().clone();
            let track_id = artwork_request_track_id(request.uri().path());
            let size = artwork::artwork_size_from_query(request.uri().query());

            tauri::async_runtime::spawn(async move {
                // Bound concurrent decodes before committing a blocking
                // worker; the permit is held until the fetch completes.
                let _permit = artwork::acquire_artwork_permit().await;
                let result = tauri::async_runtime::spawn_blocking(move || {
                    let db = app.state::<Database>();
                    let artwork_cache = app.state::<Mutex<ArtworkCache>>();
                    artwork::fetch_sized_artwork(&track_id, size, &db, &artwork_cache)
                })
                .await;
                let result = match result {
                    Ok(result) => result,
                    Err(error) => Err(crate::error::AppError::Other(format!(
                        "Artwork worker failed: {error}"
                    ))),
                };
                responder.respond(artwork_protocol_response(result));
            });
        })
        .on_window_event(window_lifecycle::on_window_event)
        .plugin(tauri_plugin_single_instance::init(
            external_launch::on_second_instance,
        ))
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| {
            ipc_builder.mount_events(app);
            cleanup_window_state_temp();

            gnome_search::register_gnome_search_provider(app.handle());

            // Get platform-specific AppData directory
            let app_data_dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&app_data_dir)?;

            window_lifecycle::initialize_main_window(app);
            target_reference::install_missing(app, &app_data_dir);
            app.manage(Mutex::new(ArtworkCache::new(128, 64 * 1024 * 1024)));
            runtime::initialize_playback(app, &app_data_dir)?;
            external_launch::start_worker(app);
            media_controls::initialize(app);
            app.manage(ScanLock(AtomicBool::new(false)));
            app.manage(NormalizationAnalysisLock::new());
            app.manage(background_app::BackgroundAppState::new(true));
            app.manage(RendererLifecycleState::new());
            app.manage(crate::diagnostics::DiagnosticsState::new());

            presence::initialize(app, &app_data_dir);
            let (_tray, play_pause) = tray::initialize(app)?;
            let update_play_pause = tray::play_pause_updater(app, play_pause);
            let update_presence = presence::playback_listener(app);
            // This runs on the emitting thread, usually the audio thread. It must not
            // wait for the main thread, which may be waiting for the audio thread.
            PlaybackState::listen(app, move |event| {
                let state = event.payload;
                update_play_pause(state.is_playing);

                if std::env::var("VIBY_PLAYBACK_DEBUG").is_ok_and(|value| {
                    matches!(value.as_str(), "1" | "true" | "TRUE" | "yes" | "on")
                }) {
                    crate::utils::log_rust_event(
                        "playback_state_listener",
                        &playback_debug_diagnostic(state.is_playing, state.position_secs),
                    );
                }

                update_presence(state);
            });

            external_launch::open_initial_files(app);

            Ok(())
        })
        .invoke_handler(invoke_handler)
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(runtime::on_run_event);
}
