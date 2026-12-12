use super::state::{
    DiscordRpcEnabled, DiscordRpcQualityEnabled, FrontendVisible, claim_artwork_fetch,
    release_artwork_fetch,
};
use crate::audio::player::AudioPlayer;
use crate::integrations::{discord, discord_artwork as artwork_cache};
use crate::models::PlaybackState;
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{Emitter, Manager};

pub(super) fn initialize(app: &tauri::App, app_data_dir: &Path) {
    // Initialize Discord Rich Presence (optional — silently skipped if
    // Discord is not running or the client ID is not configured).
    // Disabled by default; the frontend syncs the persisted setting on startup.
    let discord_rpc = discord::DiscordRpcState(Mutex::new(discord::DiscordRpcInner::new()));
    app.manage(discord_rpc);
    app.manage(DiscordRpcEnabled(AtomicBool::new(false)));
    // Playback quality in the RPC status line is opt-in; the frontend
    // syncs the persisted setting on startup.
    app.manage(DiscordRpcQualityEnabled(AtomicBool::new(false)));
    app.manage(FrontendVisible(AtomicBool::new(true)));

    // Load persistent iTunes artwork cache from disk.
    let artwork_cache =
        artwork_cache::DiscordArtworkCache::load(app_data_dir.join("discord_artwork_cache.json"));
    app.manage(artwork_cache);
}

pub(super) fn playback_listener(app: &tauri::App) -> impl Fn(PlaybackState) + Send + 'static {
    // Artwork lookup is async (iTunes API); we show viby_logo immediately and update
    // Discord again once the fetch resolves.  A fetch-generation counter ensures only
    // the result for the most recently started fetch is applied — stale completions
    // for tracks the user has already skipped past are silently discarded.
    let discord_handle = app.handle().clone();
    let fetch_gen = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let playback_gen = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let fetch_in_flight = Arc::new(Mutex::new(HashSet::<String>::new()));
    let presence_flush_scheduled = Arc::new(AtomicBool::new(false));

    move |state| {
        if !discord_handle
            .try_state::<DiscordRpcEnabled>()
            .is_some_and(|state| state.0.load(Ordering::SeqCst))
        {
            return;
        }

        let event_id = playback_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let handle_clone = discord_handle.clone();
        let state_clone = state.clone();
        let fetch_gen_clone = Arc::clone(&fetch_gen);
        let playback_gen_clone = Arc::clone(&playback_gen);
        let fetch_in_flight_clone = Arc::clone(&fetch_in_flight);
        let presence_flush_scheduled_clone = Arc::clone(&presence_flush_scheduled);

        tauri::async_runtime::spawn_blocking(move || {
            let Some(enabled) = handle_clone.try_state::<DiscordRpcEnabled>() else {
                return;
            };
            let Some(quality) = handle_clone.try_state::<DiscordRpcQualityEnabled>() else {
                return;
            };
            let Some(rpc) = handle_clone.try_state::<discord::DiscordRpcState>() else {
                crate::utils::log_rust_event(
                    "playback_state_listener",
                    "DiscordRpcState not found in app state",
                );
                return;
            };
            if playback_gen_clone.load(Ordering::SeqCst) != event_id {
                return;
            }

            let Some(track) = &state_clone.current_track else {
                fetch_gen_clone.fetch_add(1, Ordering::SeqCst);
                if let Some(delay) =
                    discord::update_presence(&rpc, &enabled.0, &quality.0, &state_clone, None)
                {
                    schedule_discord_presence_flush(
                        handle_clone.clone(),
                        Arc::clone(&presence_flush_scheduled_clone),
                        delay,
                    );
                }
                return;
            };

            let artist = track.artist.clone();
            let album = track.album.clone();
            let key = artwork_cache::cache_key(&artist, &album);

            let cache = handle_clone.state::<artwork_cache::DiscordArtworkCache>();
            if playback_gen_clone.load(Ordering::SeqCst) != event_id {
                return;
            }

            match cache.get(&key) {
                Some(cached_info) => {
                    // A cached track supersedes any older in-flight fetch.
                    fetch_gen_clone.fetch_add(1, Ordering::SeqCst);
                    if let Some(delay) = discord::update_presence(
                        &rpc,
                        &enabled.0,
                        &quality.0,
                        &state_clone,
                        cached_info.as_ref(),
                    ) {
                        schedule_discord_presence_flush(
                            handle_clone.clone(),
                            Arc::clone(&presence_flush_scheduled_clone),
                            delay,
                        );
                    }
                }
                None => {
                    // Not cached — show viby_logo now, fetch in background.
                    if let Some(delay) =
                        discord::update_presence(&rpc, &enabled.0, &quality.0, &state_clone, None)
                    {
                        schedule_discord_presence_flush(
                            handle_clone.clone(),
                            Arc::clone(&presence_flush_scheduled_clone),
                            delay,
                        );
                    }

                    // Skip fetch if both fields are empty (no useful search term).
                    if artist.is_empty() && album.is_empty() {
                        fetch_gen_clone.fetch_add(1, Ordering::SeqCst);
                        return;
                    }

                    let should_start_fetch = {
                        let mut in_flight = fetch_in_flight_clone
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        claim_artwork_fetch(&mut in_flight, &key)
                    };
                    if !should_start_fetch {
                        return;
                    }

                    let fetch_id =
                        fetch_gen_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                    let fetch_gen_clone2 = Arc::clone(&fetch_gen_clone);
                    let handle_clone2 = handle_clone.clone();
                    let key_clone = key.clone();
                    let fetch_in_flight_clone2 = Arc::clone(&fetch_in_flight_clone);
                    let presence_flush_scheduled_clone2 =
                        Arc::clone(&presence_flush_scheduled_clone);

                    tauri::async_runtime::spawn(async move {
                        let result = artwork_cache::fetch_itunes_info(&artist, &album).await;

                        let is_current_fetch =
                            fetch_gen_clone2.load(std::sync::atomic::Ordering::SeqCst) == fetch_id;
                        let cache = handle_clone2.state::<artwork_cache::DiscordArtworkCache>();
                        match &result {
                            // Persist confirmed hits (including confirmed no-artwork
                            // results), but only back off briefly after failures.
                            Ok(info) => cache.insert_and_save(key_clone.clone(), info.clone()),
                            Err(_) => cache.record_failure(key_clone.clone()),
                        }

                        let mut in_flight = fetch_in_flight_clone2
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        release_artwork_fetch(&mut in_flight, &key_clone);
                        drop(in_flight);

                        let Ok(info) = result else { return };

                        // Discard if a newer fetch has already started (user skipped).
                        if !is_current_fetch {
                            return;
                        }

                        let current_state = handle_clone2.state::<AudioPlayer>().get_state();
                        let current_key = current_state
                            .current_track
                            .as_ref()
                            .map(|track| artwork_cache::cache_key(&track.artist, &track.album));
                        if current_key.as_deref() != Some(key_clone.as_str()) {
                            return;
                        }

                        let handle_clone3 = handle_clone2.clone();
                        let state_clone3 = current_state;
                        let info_clone = info.clone();
                        let presence_flush_scheduled_clone3 =
                            Arc::clone(&presence_flush_scheduled_clone2);
                        tauri::async_runtime::spawn_blocking(move || {
                            if let (Some(rpc), Some(enabled), Some(quality)) = (
                                handle_clone3.try_state::<discord::DiscordRpcState>(),
                                handle_clone3.try_state::<DiscordRpcEnabled>(),
                                handle_clone3.try_state::<DiscordRpcQualityEnabled>(),
                            ) && let Some(delay) = discord::update_presence(
                                &rpc,
                                &enabled.0,
                                &quality.0,
                                &state_clone3,
                                info_clone.as_ref(),
                            ) {
                                schedule_discord_presence_flush(
                                    handle_clone3.clone(),
                                    presence_flush_scheduled_clone3,
                                    delay,
                                );
                            }
                        });
                    });
                }
            }
        });
    }
}

fn schedule_discord_presence_flush(
    app: tauri::AppHandle,
    scheduled: Arc<AtomicBool>,
    delay: Duration,
) {
    if scheduled.swap(true, Ordering::SeqCst) {
        return;
    }

    tauri::async_runtime::spawn_blocking(move || {
        std::thread::sleep(delay);
        scheduled.store(false, Ordering::SeqCst);

        let (Some(rpc), Some(enabled), Some(quality)) = (
            app.try_state::<discord::DiscordRpcState>(),
            app.try_state::<DiscordRpcEnabled>(),
            app.try_state::<DiscordRpcQualityEnabled>(),
        ) else {
            return;
        };
        if let Some(delay) = discord::flush_pending_presence(&rpc, &enabled.0, &quality.0) {
            schedule_discord_presence_flush(app, scheduled, delay);
        }
    });
}

pub(crate) fn set_discord_rpc_enabled(
    app: tauri::AppHandle,
    enabled: bool,
    rpc_enabled: tauri::State<DiscordRpcEnabled>,
    rpc: tauri::State<discord::DiscordRpcState>,
    player: tauri::State<AudioPlayer>,
) {
    rpc_enabled.0.store(enabled, Ordering::SeqCst);
    if !enabled {
        discord::clear_presence(&rpc);
        return;
    }
    if let Err(error) = app.emit("playback-state", player.get_state_for_event()) {
        eprintln!("[Viby] Failed to refresh playback state after RPC change: {error}");
    }
}

pub(crate) fn set_discord_rpc_quality_enabled(
    app: tauri::AppHandle,
    enabled: bool,
    quality_enabled: tauri::State<DiscordRpcQualityEnabled>,
    player: tauri::State<AudioPlayer>,
) {
    quality_enabled.0.store(enabled, Ordering::SeqCst);
    if let Err(error) = app.emit("playback-state", player.get_state_for_event()) {
        eprintln!("[Viby] Failed to refresh playback state after RPC quality change: {error}");
    }
}
