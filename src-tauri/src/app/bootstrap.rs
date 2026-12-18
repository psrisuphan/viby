use super::state::{ArtworkCache, NormalizationAnalysisLock, RendererLifecycleState, ScanLock};
use super::{
    external_launch, media_controls, presence, runtime, target_reference, tray, window_lifecycle,
};
use crate::commands::{library as lib_cmds, playback as play_cmds};
use crate::ipc_builder;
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
#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::state::{claim_artwork_fetch, release_artwork_fetch};
    use std::collections::HashSet;

    #[test]
    fn artwork_cache_enforces_byte_and_entry_limits() {
        let mut cache = ArtworkCache::new(2, 6);
        let epoch = cache.epoch();

        cache.insert_if_current(epoch, "one".into(), (vec![1; 3], "image/jpeg".into()));
        cache.insert_if_current(epoch, "two".into(), (vec![2; 3], "image/jpeg".into()));
        cache.insert_if_current(epoch, "three".into(), (vec![3; 3], "image/jpeg".into()));

        assert!(cache.get("one").is_none());
        assert!(cache.get("two").is_some());
        assert!(cache.get("three").is_some());
        assert_eq!(cache.current_bytes, 6);

        cache.clear();
        assert_eq!(cache.current_bytes, 0);
        assert!(cache.entries.is_empty());
    }

    #[test]
    fn artwork_cache_memory_clear_keeps_revision_until_explicit_invalidation() {
        let mut cache = ArtworkCache::new(4, 64);
        let epoch = cache.epoch();
        cache.insert_if_current(epoch, "one".into(), (vec![1; 3], "image/png".into()));
        assert_eq!(cache.revision(), 0);

        cache.clear();
        assert!(cache.get("one").is_none());
        assert_eq!(cache.revision(), 0);
        assert!(cache.epoch() > epoch);

        let revision = cache.invalidate();
        assert_eq!(revision, 1);
        assert_eq!(cache.revision(), 1);
    }

    #[test]
    fn artwork_cache_rejects_raw_and_sized_writes_from_before_clear() {
        let mut cache = ArtworkCache::new(4, 64);
        let before_clear = cache.epoch();
        cache.clear();
        let after_clear = cache.epoch();
        for key in ["raw:track:a", "sized:128:track:a"] {
            cache.insert_if_current(before_clear, key.into(), (vec![1], "image/png".into()));
            assert!(cache.get(key).is_none());
            cache.insert_if_current(after_clear, key.into(), (vec![2], "image/png".into()));
            cache.insert_if_current(before_clear, key.into(), (vec![1], "image/png".into()));
            assert_eq!(cache.get(key).unwrap().0, vec![2]);
        }
    }

    #[test]
    fn artwork_protocol_never_caches_hits_misses_or_failures() {
        let hit = artwork_protocol_response(Ok(Some((vec![1], "image/png".into()))));
        let miss = artwork_protocol_response(Ok(None));
        let failure =
            artwork_protocol_response(Err(crate::error::AppError::Other("bad image".into())));
        assert_eq!(hit.status(), tauri::http::StatusCode::OK);
        assert_eq!(hit.headers()["content-type"], "image/png");
        assert_eq!(hit.body().as_slice(), &[1]);
        assert_eq!(miss.status(), tauri::http::StatusCode::NOT_FOUND);
        assert_eq!(
            failure.status(),
            tauri::http::StatusCode::INTERNAL_SERVER_ERROR
        );
        assert!(miss.body().is_empty());
        assert!(failure.body().is_empty());
        for response in [hit, miss, failure] {
            assert_eq!(response.headers()["cache-control"], "no-store");
        }
    }

    #[test]
    fn artwork_fetches_are_deduplicated_per_cache_key() {
        let mut in_flight = HashSet::new();

        assert!(claim_artwork_fetch(&mut in_flight, "artist||album"));
        assert!(!claim_artwork_fetch(&mut in_flight, "artist||album"));
        assert!(claim_artwork_fetch(&mut in_flight, "other||album"));

        release_artwork_fetch(&mut in_flight, "artist||album");
        assert!(in_flight.contains("other||album"));
        release_artwork_fetch(&mut in_flight, "other||album");
        assert!(in_flight.is_empty());
    }

    #[test]
    fn playback_debug_diagnostic_contains_only_non_identifying_signals() {
        let diagnostic = playback_debug_diagnostic(true, 12.345);

        assert_eq!(diagnostic, "Event: playing=true, pos=12.35s");
        assert!(!diagnostic.contains("title"));
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    runtime::configure_process();

    let ipc_builder = ipc_builder();
    let command_invoke_handler = ipc_builder.invoke_handler();
    let invoke_handler = move |invoke: tauri::ipc::Invoke<tauri::Wry>| {
        if matches!(invoke.message.command(), "play_track" | "play_tracks") {
            // These async commands need their transition ticket before Tauri
            // schedules the future, so the handler captures it at IPC ingress.
            play_cmds::dispatch_playback_invoke(invoke)
        } else {
            command_invoke_handler(invoke)
        }
    };

    tauri::Builder::default()
        .register_uri_scheme_protocol("viby-artwork", |ctx, request| {
            let app = ctx.app_handle();
            let mut path = request.uri().path().trim_start_matches('/');
            if let Some(stripped) = path.strip_prefix("localhost/") {
                path = stripped;
            }

            // Get states
            let db = app.state::<Database>();
            let artwork_cache = app.state::<Mutex<ArtworkCache>>();
            let size = lib_cmds::artwork_size_from_query(request.uri().query());

            artwork_protocol_response(lib_cmds::fetch_sized_artwork(
                path,
                size,
                &db,
                &artwork_cache,
            ))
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
            runtime::initialize_playback(app, &app_data_dir)?;
            external_launch::start_worker(app);
            media_controls::initialize(app);
            app.manage(ScanLock(AtomicBool::new(false)));
            app.manage(NormalizationAnalysisLock(AtomicBool::new(false)));
            app.manage(background_app::BackgroundAppState::new(true));
            app.manage(RendererLifecycleState::new());
            app.manage(Mutex::new(ArtworkCache::new(128, 64 * 1024 * 1024)));

            presence::initialize(app, &app_data_dir);
            let (_tray, play_pause) = tray::initialize(app)?;
            let update_presence = presence::playback_listener(app);
            PlaybackState::listen(app, move |event| {
                let state = event.payload;
                let label = if state.is_playing { "Pause" } else { "Play" };
                let _ = play_pause.set_text(label);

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
