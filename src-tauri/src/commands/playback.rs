// =============================================================================
// commands/playback.rs — Tauri commands for audio playback control
// =============================================================================
//
// These are the functions the frontend calls via `invoke('command_name', args)`.
// Each function marked with `#[tauri::command]` becomes available in JavaScript.
//
// Tauri automatically:
//   - Deserializes arguments from JSON
//   - Serializes return values to JSON
//   - Runs async commands on a thread pool
//
// Think of these like Express.js route handlers, but instead of HTTP requests,
// they handle IPC (inter-process communication) calls from the frontend.
// =============================================================================

use std::sync::Mutex;

use tauri::{AppHandle, Manager, State};

pub use super::curves::{
    BoundedCurvePoints, ImportedTextFile, TargetCurve, add_headphone_measurement,
    delete_headphone_measurement, delete_target_curve, get_headphone_measurements,
    get_target_curves, import_headphone_measurement, import_target_curve, pick_eq_filter_file,
};
use crate::audio::dsp::BandConfig;
use crate::audio::eq::{
    BAND_COUNT, PEQ_BAND_COUNT, TrackEqProfile, graphic_band_configs, response_db_at,
};
use crate::audio::player::AudioPlayer;
use crate::error::AppError;
use crate::library::database::Database;
use crate::models::{PlaybackState, QueuePayload, RepeatMode, TrackEqOverride};
use crate::playback::advance::{self, advance_to_next};
use crate::playback::preferences::{PlaybackPreferences, PlaybackPreferencesStore};
use crate::playback::start::{
    play_album_with_ticket, play_track_with_ticket, play_tracks_with_ticket,
};
use crate::playback::transition::{
    PLAYBACK_TRANSITION_TICKETS, PlaybackTransitionTicket, PlaybackTransitionTickets,
    playback_ipc_ingress_ticket, request_playback_transition,
};
use crate::playback::{controls, metadata_refresh, queue_service};

fn gains_array(gains: Vec<f32>) -> [f32; BAND_COUNT] {
    let mut arr = [0f32; BAND_COUNT];
    for (slot, gain) in arr.iter_mut().zip(gains.into_iter()) {
        *slot = gain;
    }
    arr
}

fn validate_gain(value: f32, label: &str) -> Result<(), String> {
    if value.is_finite() && (-12.0..=12.0).contains(&value) {
        Ok(())
    } else {
        Err(format!(
            "{label} must be a finite value between -12 and 12 dB"
        ))
    }
}

const MIN_SOUND_CHECK_TARGET_LUFS: f32 = -24.0;
const MAX_SOUND_CHECK_TARGET_LUFS: f32 = -8.0;

fn validate_sound_check_target_lufs(target_lufs: f32) -> Result<(), String> {
    if target_lufs.is_finite()
        && (MIN_SOUND_CHECK_TARGET_LUFS..=MAX_SOUND_CHECK_TARGET_LUFS).contains(&target_lufs)
    {
        Ok(())
    } else {
        Err(format!(
            "target LUFS must be a finite value between {MIN_SOUND_CHECK_TARGET_LUFS} and {MAX_SOUND_CHECK_TARGET_LUFS}"
        ))
    }
}

fn validate_eq_topology(mode: u8) -> Result<(), String> {
    if matches!(mode, 0 | 1) {
        Ok(())
    } else {
        Err("EQ topology must be 0 (TDF2) or 1 (SVF)".to_string())
    }
}

pub(crate) fn validate_graphic_eq(preamp: f32, gains: &[f32]) -> Result<(), String> {
    validate_gain(preamp, "preamp")?;
    if gains.len() > BAND_COUNT {
        return Err(format!("at most {BAND_COUNT} graphic EQ bands are allowed"));
    }
    gains
        .iter()
        .try_for_each(|gain| validate_gain(*gain, "gain"))
}

fn persist_track_eq_override(
    db: &Mutex<Database>,
    player: &AudioPlayer,
    override_: &TrackEqOverride,
) -> Result<(), AppError> {
    // Hold the database lock across the runtime apply so concurrent save/delete
    // commands cannot commit persistence and runtime updates in opposite orders.
    let db = db.lock().map_err(|e| AppError::Other(e.to_string()))?;
    db.save_track_eq_override(override_)
        .map_err(AppError::from)?;
    #[cfg(test)]
    test_support::run_before_track_eq_runtime_apply_hook();
    player.apply_track_eq_profile(
        &override_.track_id,
        Some(TrackEqProfile::from_slice(
            override_.enabled,
            override_.preamp_db,
            &override_.gains,
        )),
    )?;
    Ok(())
}

fn remove_track_eq_override(
    db: &Mutex<Database>,
    player: &AudioPlayer,
    track_id: &str,
) -> Result<(), AppError> {
    // Hold the database lock across the runtime apply so concurrent save/delete
    // commands cannot commit persistence and runtime updates in opposite orders.
    let db = db.lock().map_err(|e| AppError::Other(e.to_string()))?;
    db.delete_track_eq_override(track_id)
        .map_err(AppError::from)?;
    #[cfg(test)]
    test_support::run_before_track_eq_runtime_apply_hook();
    player.apply_track_eq_profile(track_id, None)?;
    Ok(())
}

fn playback_invoke_arg<T>(
    invoke: &tauri::ipc::Invoke<tauri::Wry>,
    command_name: &'static str,
    key: &'static str,
) -> Result<T, tauri::ipc::InvokeError>
where
    for<'de> T: tauri::ipc::CommandArg<'de, tauri::Wry>,
{
    T::from_command(tauri::ipc::CommandItem {
        plugin: None,
        name: command_name,
        key,
        message: &invoke.message,
        acl: &invoke.acl,
    })
}

/// Handles playback IPC at Tauri's synchronous invoke-handler boundary.
///
/// Tauri's generated async command wrapper starts the command future only after
/// dispatch. Capture request order here so an earlier Play cannot become newer
/// merely because its task receives its first poll after a later Stop.
pub(crate) fn dispatch_playback_invoke(invoke: tauri::ipc::Invoke<tauri::Wry>) -> bool {
    match invoke.message.command() {
        "play_track" => {
            let track_id = match playback_invoke_arg::<String>(&invoke, "play_track", "trackId") {
                Ok(track_id) => track_id,
                Err(error) => {
                    invoke.resolver.invoke_error(error);
                    return true;
                }
            };
            let ticket = playback_ipc_ingress_ticket(&PLAYBACK_TRANSITION_TICKETS, "play_track")
                .expect("play_track has an ingress ticket");
            let app = invoke.message.webview().app_handle().clone();
            invoke.resolver.respond_async(async move {
                play_track_with_ticket(track_id, app, ticket)
                    .await
                    .map_err(Into::into)
            });
            true
        }
        "play_tracks" => {
            let track_ids =
                match playback_invoke_arg::<Vec<String>>(&invoke, "play_tracks", "trackIds") {
                    Ok(track_ids) => track_ids,
                    Err(error) => {
                        invoke.resolver.invoke_error(error);
                        return true;
                    }
                };
            let start_index =
                match playback_invoke_arg::<usize>(&invoke, "play_tracks", "startIndex") {
                    Ok(start_index) => start_index,
                    Err(error) => {
                        invoke.resolver.invoke_error(error);
                        return true;
                    }
                };
            let shuffle = match playback_invoke_arg::<bool>(&invoke, "play_tracks", "shuffle") {
                Ok(shuffle) => shuffle,
                Err(error) => {
                    invoke.resolver.invoke_error(error);
                    return true;
                }
            };
            let ticket = playback_ipc_ingress_ticket(&PLAYBACK_TRANSITION_TICKETS, "play_tracks")
                .expect("play_tracks has an ingress ticket");
            let app = invoke.message.webview().app_handle().clone();
            invoke.resolver.respond_async(async move {
                play_tracks_with_ticket(track_ids, start_index, shuffle, app, ticket)
                    .await
                    .map_err(Into::into)
            });
            true
        }
        "play_album" => {
            let album = match playback_invoke_arg::<String>(&invoke, "play_album", "album") {
                Ok(album) => album,
                Err(error) => {
                    invoke.resolver.invoke_error(error);
                    return true;
                }
            };
            let album_artist =
                match playback_invoke_arg::<String>(&invoke, "play_album", "albumArtist") {
                    Ok(album_artist) => album_artist,
                    Err(error) => {
                        invoke.resolver.invoke_error(error);
                        return true;
                    }
                };
            let shuffle = match playback_invoke_arg::<bool>(&invoke, "play_album", "shuffle") {
                Ok(shuffle) => shuffle,
                Err(error) => {
                    invoke.resolver.invoke_error(error);
                    return true;
                }
            };
            let ticket = playback_ipc_ingress_ticket(&PLAYBACK_TRANSITION_TICKETS, "play_album")
                .expect("play_album has an ingress ticket");
            let app = invoke.message.webview().app_handle().clone();
            invoke.resolver.respond_async(async move {
                play_album_with_ticket(album, album_artist, shuffle, app, ticket)
                    .await
                    .map_err(Into::into)
            });
            true
        }
        "play_queue_index" => {
            let index = match playback_invoke_arg::<usize>(&invoke, "play_queue_index", "index") {
                Ok(index) => index,
                Err(error) => {
                    invoke.resolver.invoke_error(error);
                    return true;
                }
            };
            let ticket =
                playback_ipc_ingress_ticket(&PLAYBACK_TRANSITION_TICKETS, "play_queue_index")
                    .expect("play_queue_index has an ingress ticket");
            let app = invoke.message.webview().app_handle().clone();
            // Capture the exact queue occurrence at ingress with a brief queue
            // lock only (no I/O), before any slow preparation is scheduled, so
            // queue edits during preparation revalidate against the clicked
            // entry rather than whatever later shifts into this index. A
            // missing queue state or out-of-range index yields `None`, which
            // `play_queue_index_with_ticket` abandons as a silent no-op.
            let entry_capture = match app.try_state::<QueueState>() {
                Some(queue) => advance::capture_queue_entry_id(&queue, index),
                None => Ok(None),
            };
            if entry_capture.is_err() {
                // Abandon synchronously at ingress, as the former inner path
                // did, so EOF ownership of a still-playing source is restored
                // without waiting for the async task to be polled.
                PLAYBACK_TRANSITION_TICKETS.abandon_play(ticket);
            }
            invoke.resolver.respond_async(async move {
                match entry_capture {
                    Ok(entry_id) => play_queue_index_with_ticket(entry_id, app, ticket).await,
                    Err(error) => Err(error),
                }
                .map_err(Into::into)
            });
            true
        }
        "add_to_queue" => {
            let track_id = match playback_invoke_arg::<String>(&invoke, "add_to_queue", "trackId") {
                Ok(track_id) => track_id,
                Err(error) => {
                    invoke.resolver.invoke_error(error);
                    return true;
                }
            };
            let ticket = playback_ipc_ingress_ticket(&PLAYBACK_TRANSITION_TICKETS, "add_to_queue")
                .expect("add_to_queue has an ingress ticket");
            let app = invoke.message.webview().app_handle().clone();
            invoke.resolver.respond_async(async move {
                queue_service::add_to_queue(app, track_id, ticket)
                    .await
                    .map_err(Into::into)
            });
            true
        }
        "add_to_queue_next" => {
            let track_id =
                match playback_invoke_arg::<String>(&invoke, "add_to_queue_next", "trackId") {
                    Ok(track_id) => track_id,
                    Err(error) => {
                        invoke.resolver.invoke_error(error);
                        return true;
                    }
                };
            let ticket =
                playback_ipc_ingress_ticket(&PLAYBACK_TRANSITION_TICKETS, "add_to_queue_next")
                    .expect("add_to_queue_next has an ingress ticket");
            let app = invoke.message.webview().app_handle().clone();
            invoke.resolver.respond_async(async move {
                queue_service::add_to_queue_next(app, track_id, ticket)
                    .await
                    .map_err(Into::into)
            });
            true
        }
        "add_tracks_to_queue" => {
            let track_ids = match playback_invoke_arg::<Vec<String>>(
                &invoke,
                "add_tracks_to_queue",
                "trackIds",
            ) {
                Ok(track_ids) => track_ids,
                Err(error) => {
                    invoke.resolver.invoke_error(error);
                    return true;
                }
            };
            let ticket =
                playback_ipc_ingress_ticket(&PLAYBACK_TRANSITION_TICKETS, "add_tracks_to_queue")
                    .expect("add_tracks_to_queue has an ingress ticket");
            let app = invoke.message.webview().app_handle().clone();
            invoke.resolver.respond_async(async move {
                queue_service::add_tracks_to_queue(app, track_ids, ticket)
                    .await
                    .map_err(Into::into)
            });
            true
        }
        "add_tracks_to_queue_next" => {
            let track_ids = match playback_invoke_arg::<Vec<String>>(
                &invoke,
                "add_tracks_to_queue_next",
                "trackIds",
            ) {
                Ok(track_ids) => track_ids,
                Err(error) => {
                    invoke.resolver.invoke_error(error);
                    return true;
                }
            };
            let ticket = playback_ipc_ingress_ticket(
                &PLAYBACK_TRANSITION_TICKETS,
                "add_tracks_to_queue_next",
            )
            .expect("add_tracks_to_queue_next has an ingress ticket");
            let app = invoke.message.webview().app_handle().clone();
            invoke.resolver.respond_async(async move {
                queue_service::add_tracks_to_queue_next(app, track_ids, ticket)
                    .await
                    .map_err(Into::into)
            });
            true
        }
        _ => false,
    }
}

// =============================================================================
// State types — these are stored in Tauri's managed state
// =============================================================================

// QueueState is defined in playback/queue.rs and re-exported here for convenience.
pub use crate::playback::queue::QueueState;

// =============================================================================
// Playback commands
// =============================================================================

/// Play a track by its library ID.
/// The track must exist in the database — no silent metadata-extraction fallback.
/// Frontend: `invoke('play_track', { trackId: 'uuid' })`
#[tauri::command]
#[specta::specta]
pub async fn play_track(track_id: String, app: tauri::AppHandle) -> Result<(), AppError> {
    let ticket = request_playback_transition();
    play_track_with_ticket(track_id, app, ticket).await
}

/// Replace the queue and start a selected library track in one validated operation.
/// IDs retain their supplied order; `start_index` is zero-based. When shuffle
/// is enabled, the selected track stays current and only upcoming tracks shuffle.
/// Frontend: `invoke('play_tracks', { trackIds, startIndex, shuffle })`
#[tauri::command]
#[specta::specta]
pub async fn play_tracks(
    track_ids: Vec<String>,
    start_index: usize,
    shuffle: bool,
    app: tauri::AppHandle,
) -> Result<(), AppError> {
    let ticket = request_playback_transition();
    play_tracks_with_ticket(track_ids, start_index, shuffle, app, ticket).await
}

/// Replace the queue and play an album resolved from the DB in one operation.
/// The transition ticket is issued at IPC ingress (see
/// `dispatch_playback_invoke`) before album tracks are read, so the most
/// recent play intent wins regardless of resolution completion order.
/// Frontend: `invoke('play_album', { album, albumArtist, shuffle })`
#[tauri::command]
#[specta::specta]
pub async fn play_album(
    album: String,
    album_artist: String,
    shuffle: bool,
    app: tauri::AppHandle,
) -> Result<(), AppError> {
    let ticket = request_playback_transition();
    play_album_with_ticket(album, album_artist, shuffle, app, ticket).await
}

/// Pause the current playback.
/// Frontend: `invoke('pause')`
#[tauri::command]
#[specta::specta]
pub fn pause(player: State<'_, AudioPlayer>) {
    controls::pause_playback(&player);
}

/// Resume playback after pausing.
/// Frontend: `invoke('resume')`
#[tauri::command]
#[specta::specta]
pub fn resume(player: State<'_, AudioPlayer>) {
    controls::resume_playback(&player);
}

/// Stop playback and clear the current track.
/// Frontend: `invoke('stop')`
#[tauri::command]
#[specta::specta]
pub fn stop(player: State<'_, AudioPlayer>) {
    if let Err(error) = controls::stop_playback(&player) {
        eprintln!("[PlaybackCommand] Failed to stop playback: {error}");
    }
}

/// Seek to a specific position in the current track.
/// Frontend: `invoke('seek', { positionSecs: 30.5 })`
///
/// # Arguments
/// * `position_secs` — position in seconds to seek to
#[tauri::command]
#[specta::specta]
pub fn seek(position_secs: f64, player: State<'_, AudioPlayer>) {
    player.seek(position_secs);
}

/// Set the playback volume.
/// Frontend: `invoke('set_volume', { volume: 0.75 })`
///
/// # Arguments
/// * `volume` — volume level from 0.0 (mute) to 1.0 (full volume)
#[tauri::command]
#[specta::specta]
pub fn set_volume(
    volume: f32,
    player: State<'_, AudioPlayer>,
    preferences: State<'_, PlaybackPreferencesStore>,
) -> Result<(), AppError> {
    controls::set_volume(volume, &player, &preferences)
}

#[tauri::command]
#[specta::specta]
pub fn initialize_playback_preferences(
    legacy: Option<PlaybackPreferences>,
    app: AppHandle,
    player: State<'_, AudioPlayer>,
    queue: State<'_, QueueState>,
    preferences: State<'_, PlaybackPreferencesStore>,
) -> Result<(), AppError> {
    controls::initialize_playback_preferences(legacy, &app, &player, &queue, &preferences)
}

#[tauri::command]
#[specta::specta]
pub async fn refresh_playback_metadata(app: AppHandle) -> Result<(), AppError> {
    // The refresh waits on the track-rows gate and retries while queue data
    // changes, so it must not run on the synchronous command thread. The
    // epoch/transition guards and snapshot-retry loop in
    // `metadata_refresh` are unchanged; only the dispatch moves to a
    // blocking worker, resolved from the app handle like the Track EQ
    // commands in this file.
    super::worker::run_blocking_app("Playback metadata refresh", move || {
        let player = app.state::<AudioPlayer>();
        let queue = app.state::<QueueState>();
        let db = app.state::<Database>();
        metadata_refresh::refresh_playback_metadata(&app, &player, &queue, &db)
    })
    .await?
}

#[tauri::command]
#[specta::specta]
pub fn toggle_mute(
    player: State<'_, AudioPlayer>,
    preferences: State<'_, PlaybackPreferencesStore>,
) -> Result<(), AppError> {
    controls::toggle_mute(&player, &preferences)
}

#[tauri::command]
#[specta::specta]
pub fn set_sound_check_enabled(enabled: bool, player: State<'_, AudioPlayer>) {
    player.set_sound_check_enabled(enabled);
}

#[tauri::command]
#[specta::specta]
pub fn set_sound_check_target_lufs(
    target_lufs: f32,
    player: State<'_, AudioPlayer>,
) -> Result<(), String> {
    validate_sound_check_target_lufs(target_lufs)?;
    player.set_sound_check_target_lufs(target_lufs);
    Ok(())
}

/// Update the 10-band equalizer.
/// Frontend: `invoke('set_eq', { enabled, preamp, gains: [..10 dB..] })`
///
/// # Arguments
/// * `enabled` — master on/off (off = bit-transparent bypass)
/// * `preamp` — global pre-amp gain in dB (compensates for boosting bands)
/// * `gains` — per-band gain in dB (up to 10 values; missing = 0)
#[tauri::command]
#[specta::specta]
pub fn set_eq(
    enabled: bool,
    preamp: f32,
    gains: Vec<f32>,
    player: State<'_, AudioPlayer>,
) -> Result<(), String> {
    validate_graphic_eq(preamp, &gains)?;
    player.set_eq(enabled, preamp, gains_array(gains));
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn get_track_eq_override(
    track_id: String,
    db: State<'_, Database>,
) -> Result<Option<TrackEqOverride>, AppError> {
    let db = db.inner().clone();
    super::worker::run_blocking_app("Track EQ override load", move || {
        db.get_track_eq_override(&track_id).map_err(AppError::from)
    })
    .await?
}

#[tauri::command]
#[specta::specta]
pub async fn save_track_eq_override(
    track_id: String,
    enabled: bool,
    preamp_db: f32,
    gains: Vec<f32>,
    app: AppHandle,
) -> Result<TrackEqOverride, AppError> {
    validate_graphic_eq(preamp_db, &gains).map_err(AppError::Other)?;
    let gains_db = gains_array(gains);
    super::worker::run_blocking_app("Track EQ override save", move || {
        let override_ = TrackEqOverride {
            track_id,
            enabled,
            preamp_db,
            gains: gains_db.to_vec(),
            updated_at: crate::utils::current_timestamp(),
        };
        let player = app.state::<AudioPlayer>();
        let db = app.state::<Mutex<Database>>();
        // Persistence targets the requested track even if playback moved on; the
        // runtime update only applies when that track is still active.
        persist_track_eq_override(&db, &player, &override_)?;
        Ok(override_)
    })
    .await?
}

#[tauri::command]
#[specta::specta]
pub fn preview_track_eq_override(
    track_id: String,
    enabled: bool,
    preamp_db: f32,
    gains: Vec<f32>,
    player: State<'_, AudioPlayer>,
) -> Result<(), AppError> {
    validate_graphic_eq(preamp_db, &gains).map_err(AppError::Other)?;
    player.apply_current_track_eq_profile(
        &track_id,
        Some(TrackEqProfile::new(enabled, preamp_db, gains_array(gains))),
    )
}

#[tauri::command]
#[specta::specta]
pub fn clear_track_eq_override(
    track_id: String,
    player: State<'_, AudioPlayer>,
) -> Result<(), AppError> {
    player.apply_current_track_eq_profile(&track_id, None)
}

#[tauri::command]
#[specta::specta]
pub async fn delete_track_eq_override(track_id: String, app: AppHandle) -> Result<(), AppError> {
    super::worker::run_blocking_app("Track EQ override delete", move || {
        let player = app.state::<AudioPlayer>();
        let db = app.state::<Mutex<Database>>();
        remove_track_eq_override(&db, &player, &track_id)
    })
    .await?
}

/// Per-band parameters for the parametric EQ.
#[derive(Clone, Copy, serde::Deserialize, specta::Type)]
pub struct PeqBandParam {
    pub enabled: bool,
    pub filter_type: u8,
    pub freq: f32,
    pub gain: f32,
    pub q: f32,
}

pub(crate) fn validate_peq(preamp: f32, bands: &[PeqBandParam]) -> Result<(), String> {
    validate_peq_for_enabled(true, preamp, bands)
}

/// A7: the band-count limit applies only when EQ is being enabled. A
/// disabled push must always reach the DSP so a user with persisted legacy
/// state over the limit can turn EQ off; preamp/band shape and ranges are
/// still validated.
pub(crate) fn validate_peq_for_enabled(
    enabled: bool,
    preamp: f32,
    bands: &[PeqBandParam],
) -> Result<(), String> {
    validate_gain(preamp, "preamp")?;
    if enabled && bands.len() > PEQ_BAND_COUNT {
        return Err(format!(
            "at most {PEQ_BAND_COUNT} parametric EQ bands are allowed"
        ));
    }
    if bands.iter().any(|band| {
        band.filter_type > 4
            || !band.freq.is_finite()
            || !(20.0..=20_000.0).contains(&band.freq)
            || !band.gain.is_finite()
            || !(-12.0..=12.0).contains(&band.gain)
            || !band.q.is_finite()
            || !(0.1..=10.0).contains(&band.q)
    }) {
        return Err("invalid parametric EQ band".to_string());
    }
    Ok(())
}

/// Update the 10-band parametric equalizer.
/// Frontend: `invoke('set_peq', { enabled, preamp, bands: [{enabled, filter_type, freq, gain, q}] })`
#[tauri::command]
#[specta::specta]
pub fn set_peq(
    enabled: bool,
    preamp: f32,
    bands: Vec<PeqBandParam>,
    player: State<'_, AudioPlayer>,
) -> Result<(), String> {
    validate_peq_for_enabled(enabled, preamp, &bands)?;
    let mut arr = [(true, 0u8, 1000f32, 0f32, 1f32); PEQ_BAND_COUNT];
    for (slot, b) in arr.iter_mut().zip(bands.iter()) {
        *slot = (b.enabled, b.filter_type, b.freq, b.gain, b.q);
    }
    player.set_peq(enabled, preamp, arr);
    Ok(())
}

#[derive(serde::Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct EqResponseRequest {
    pub mode: String,
    pub enabled: bool,
    pub preamp: f32,
    pub gains: Option<Vec<f32>>,
    pub bands: Option<Vec<PeqBandParam>>,
    pub frequencies: Vec<f32>,
    pub sample_rate: Option<f32>,
}

/// Calculate EQ frequency response in Rust for graphing and analysis.
/// Frontend: `invoke('calculate_eq_response', { request })`
#[tauri::command]
#[specta::specta]
pub fn calculate_eq_response(request: EqResponseRequest) -> Result<Vec<f32>, String> {
    if request.frequencies.len() > 4096 {
        return Err("Too many response points requested".to_string());
    }

    let sample_rate = request.sample_rate.unwrap_or(48_000.0);
    if !sample_rate.is_finite() || sample_rate <= 0.0 {
        return Err("sampleRate must be a positive finite number".to_string());
    }
    validate_gain(request.preamp, "preamp")?;

    if !request.enabled {
        return Ok(vec![0.0; request.frequencies.len()]);
    }

    let bands: Vec<BandConfig> = match request.mode.as_str() {
        "graphic" => {
            validate_graphic_eq(request.preamp, request.gains.as_deref().unwrap_or_default())?;
            let mut gains = [0.0f32; BAND_COUNT];
            if let Some(input_gains) = request.gains {
                for (slot, gain) in gains.iter_mut().zip(input_gains) {
                    *slot = gain;
                }
            }
            graphic_band_configs(&gains)
        }
        "parametric" => {
            let input = request.bands.unwrap_or_default();
            validate_peq(request.preamp, &input)?;
            input
                .into_iter()
                .map(|band| BandConfig {
                    enabled: band.enabled,
                    filter_type: band.filter_type,
                    freq: band.freq as f64,
                    gain_db: band.gain as f64,
                    q: band.q.max(0.01) as f64,
                })
                .collect()
        }
        other => return Err(format!("Unsupported EQ response mode: {other}")),
    };

    Ok(request
        .frequencies
        .into_iter()
        .map(|freq| {
            if freq.is_finite() && freq > 0.0 {
                response_db_at(
                    &bands,
                    freq as f64,
                    request.preamp as f64,
                    sample_rate as f64,
                ) as f32
            } else {
                0.0
            }
        })
        .collect())
}

/// Set EQ oversampling ratio (1, 2, or 4). Default is 2.
/// Frontend: `invoke('set_eq_oversampling', { ratio: 2 })`
#[tauri::command]
#[specta::specta]
pub fn set_eq_oversampling(ratio: u8, player: State<'_, AudioPlayer>) -> Result<(), String> {
    if !matches!(ratio, 1 | 2 | 4) {
        return Err("oversampling ratio must be 1, 2, or 4".to_string());
    }
    player.set_eq_oversampling(ratio);
    Ok(())
}

/// Set EQ filter topology (0 = TDF2, 1 = SVF). Default is 0.
/// Frontend: `invoke('set_eq_topology', { mode: 0 })`
#[tauri::command]
#[specta::specta]
pub fn set_eq_topology(mode: u8, player: State<'_, AudioPlayer>) -> Result<(), String> {
    validate_eq_topology(mode)?;
    player.set_eq_topology(mode);
    Ok(())
}

/// Export current PEQ to a standard format string.
/// Supported formats: "apo", "camilladsp", "easyeffects", "pipewire", "roon", "wavelet"
/// Frontend: `const config = await invoke('export_peq', { format: 'apo' })`
#[tauri::command]
#[specta::specta]
pub fn export_peq(format: String, player: State<'_, AudioPlayer>) -> Result<String, String> {
    crate::audio::eq_export::format_peq(&format, &player.eq_params().snapshot())
}

/// Frontend: `invoke('next_track', { userInitiated: true })`
#[tauri::command]
#[specta::specta]
pub fn next_track(
    app: tauri::AppHandle,
    user_initiated: Option<bool>,
    player: State<'_, AudioPlayer>,
    queue: State<'_, QueueState>,
    db: State<'_, Database>,
) -> Result<(), AppError> {
    let ticket = request_playback_transition();
    advance_to_next(
        &app,
        user_initiated.unwrap_or(true),
        &player,
        &queue,
        &db,
        ticket,
    )
}

/// Go back to the previous track in the queue.
/// Frontend: `invoke('previous_track', { userInitiated: true })`
#[tauri::command]
#[specta::specta]
pub fn previous_track(
    app: tauri::AppHandle,
    user_initiated: Option<bool>,
    player: State<'_, AudioPlayer>,
    queue: State<'_, QueueState>,
    db: State<'_, Database>,
) -> Result<(), AppError> {
    let ticket = request_playback_transition();
    advance::previous_track(&app, user_initiated, &player, &queue, &db, ticket)
}

/// Skip multiple tracks in one backend operation.
///
/// Frontend controls use this to batch rapid next/previous clicks so WebKit
/// does not flood the Tauri IPC queue with one command per click.
#[tauri::command]
#[specta::specta]
pub fn skip_tracks(
    app: tauri::AppHandle,
    delta: i32,
    user_initiated: Option<bool>,
    player: State<'_, AudioPlayer>,
    queue: State<'_, QueueState>,
    db: State<'_, Database>,
) -> Result<(), AppError> {
    advance::skip_tracks(&app, delta, user_initiated, &player, &queue, &db)
}

/// Enable or disable shuffle mode.
/// Frontend: `invoke('set_shuffle', { enabled: true })`
#[tauri::command]
#[specta::specta]
pub fn set_shuffle(
    app: tauri::AppHandle,
    enabled: bool,
    player: State<'_, AudioPlayer>,
    queue: State<'_, QueueState>,
    preferences: State<'_, PlaybackPreferencesStore>,
) -> Result<(), AppError> {
    controls::set_shuffle(&app, enabled, &player, &queue, &preferences)
}

#[tauri::command]
#[specta::specta]
pub fn toggle_shuffle(
    app: AppHandle,
    player: State<'_, AudioPlayer>,
    queue: State<'_, QueueState>,
    preferences: State<'_, PlaybackPreferencesStore>,
) -> Result<(), AppError> {
    controls::toggle_shuffle(&app, &player, &queue, &preferences)
}

/// Set the repeat mode.
/// Frontend: `invoke('set_repeat', { mode: 'all' })`
///
/// # Arguments
/// * `mode` — one of: "off", "one", "all"
#[tauri::command]
#[specta::specta]
pub fn set_repeat(
    app: tauri::AppHandle,
    mode: RepeatMode,
    player: State<'_, AudioPlayer>,
    queue: State<'_, QueueState>,
    preferences: State<'_, PlaybackPreferencesStore>,
) -> Result<(), AppError> {
    controls::set_repeat(&app, mode, &player, &queue, &preferences)
}

#[tauri::command]
#[specta::specta]
pub fn cycle_repeat(
    app: AppHandle,
    player: State<'_, AudioPlayer>,
    queue: State<'_, QueueState>,
    preferences: State<'_, PlaybackPreferencesStore>,
) -> Result<(), AppError> {
    controls::cycle_repeat(&app, &player, &queue, &preferences)
}

/// Get the current playback state (what's playing, position, volume, etc.).
/// Frontend: `const state = await invoke('get_playback_state')`
///
/// This is a "pull" alternative to the "push" events emitted by the player.
/// Use events for real-time updates, and this command for initial state.
#[tauri::command]
#[specta::specta]
pub fn get_playback_state(
    player: State<'_, AudioPlayer>,
    queue: State<'_, QueueState>,
) -> PlaybackState {
    controls::get_playback_state(&player, &queue)
}

// =============================================================================
// Queue management commands
// =============================================================================

#[tauri::command]
#[specta::specta]
pub fn get_queue(queue: State<'_, QueueState>) -> Result<QueuePayload, AppError> {
    queue_service::get_queue(&queue)
}

#[tauri::command]
#[specta::specta]
pub async fn add_to_queue(app: tauri::AppHandle, track_id: String) -> Result<(), AppError> {
    // IPC dispatch normally captures this ticket before scheduling; issuing
    // here keeps direct async invocations ticketed as well.
    let ticket = PLAYBACK_TRANSITION_TICKETS.issue_queue_edit();
    queue_service::add_to_queue(app, track_id, ticket).await
}

#[tauri::command]
#[specta::specta]
pub async fn add_to_queue_next(app: tauri::AppHandle, track_id: String) -> Result<(), AppError> {
    let ticket = PLAYBACK_TRANSITION_TICKETS.issue_queue_edit();
    queue_service::add_to_queue_next(app, track_id, ticket).await
}

#[tauri::command]
#[specta::specta]
pub async fn add_tracks_to_queue(
    app: tauri::AppHandle,
    track_ids: Vec<String>,
) -> Result<(), AppError> {
    let ticket = PLAYBACK_TRANSITION_TICKETS.issue_queue_edit();
    queue_service::add_tracks_to_queue(app, track_ids, ticket).await
}

#[tauri::command]
#[specta::specta]
pub async fn add_tracks_to_queue_next(
    app: tauri::AppHandle,
    track_ids: Vec<String>,
) -> Result<(), AppError> {
    let ticket = PLAYBACK_TRANSITION_TICKETS.issue_queue_edit();
    queue_service::add_tracks_to_queue_next(app, track_ids, ticket).await
}

#[tauri::command]
#[specta::specta]
pub fn remove_queue_entry(
    app: tauri::AppHandle,
    entry_id: u64,
    queue: State<'_, QueueState>,
) -> Result<(), AppError> {
    queue_service::remove_queue_entry(&app, entry_id, &queue)
}

#[tauri::command]
#[specta::specta]
pub fn reorder_queue(
    app: tauri::AppHandle,
    from: usize,
    to: usize,
    expected_revision: u64,
    queue: State<'_, QueueState>,
) -> Result<(), AppError> {
    queue_service::reorder_queue(&app, from, to, expected_revision, &queue)
}

#[tauri::command]
#[specta::specta]
pub fn clear_all(app: tauri::AppHandle, queue: State<'_, QueueState>) -> Result<(), AppError> {
    queue_service::clear_all(&app, &queue)
}

#[tauri::command]
#[specta::specta]
pub fn clear_up_next(app: tauri::AppHandle, queue: State<'_, QueueState>) -> Result<(), AppError> {
    queue_service::clear_up_next(&app, &queue)
}

#[tauri::command]
#[specta::specta]
pub fn clear_history(app: tauri::AppHandle, queue: State<'_, QueueState>) -> Result<(), AppError> {
    queue_service::clear_history(&app, &queue)
}

/// Run queue-index playback on a blocking worker. Preparation waits on the
/// track-rows gate and opens the decoder file, so it must not run on the
/// synchronous command/protocol thread; the ticket/epoch/revision/entry
/// revalidation in `advance` is unchanged. A captured `None` entry
/// (out-of-range index or unavailable queue state at ingress) abandons the
/// ticket here as a silent no-op, without spawning the worker.
async fn play_queue_index_with_ticket(
    entry_id: Option<u64>,
    app: AppHandle,
    ticket: PlaybackTransitionTicket,
) -> Result<(), AppError> {
    if entry_id.is_none() {
        PLAYBACK_TRANSITION_TICKETS.abandon_play(ticket);
        return Ok(());
    }
    run_queue_index_worker(&PLAYBACK_TRANSITION_TICKETS, ticket, move || {
        let player = app.state::<AudioPlayer>();
        let queue = app.state::<QueueState>();
        let db = app.state::<Database>();
        advance::play_queue_index(&app, entry_id, &player, &queue, &db, ticket)
    })
    .await
}

async fn run_queue_index_worker(
    tickets: &PlaybackTransitionTickets,
    ticket: PlaybackTransitionTicket,
    task: impl FnOnce() -> Result<(), AppError> + Send + 'static,
) -> Result<(), AppError> {
    // A panic before commit bypasses the normal cleanup in advance.
    // abandon_play only clears this ticket, never a newer request.
    super::worker::run_blocking_app("Queue index playback", task)
        .await
        .inspect_err(|_| tickets.abandon_play(ticket))?
}

#[test]
fn queue_index_worker_panic_restores_eof_ownership() {
    use crate::playback::transition::SourceOwnership;

    let tickets = PlaybackTransitionTickets::default();
    let owner = tickets.issue_queue_edit();
    let ticket = tickets.issue_play();
    assert_eq!(tickets.source_state(owner), SourceOwnership::PendingPlay);
    let result = tauri::async_runtime::block_on(run_queue_index_worker(&tickets, ticket, || {
        panic!("simulated queue preparation failure")
    }));
    assert!(result.is_err());
    assert!(matches!(
        tickets.source_state(owner),
        SourceOwnership::Owned(_)
    ));
}

// Play the queue entry at a play-order index. IPC dispatch normally captures
// the ticket and entry identity before scheduling (see
// `dispatch_playback_invoke`); issuing them here keeps direct async
// invocations correct as well. The frontend-visible signature is unchanged
// from the former synchronous command. (Plain comment, not a doc comment, so
// the specta-generated frontend bindings are unchanged.)
#[tauri::command]
#[specta::specta]
pub async fn play_queue_index(app: tauri::AppHandle, index: usize) -> Result<(), AppError> {
    let ticket = request_playback_transition();
    let queue = app.state::<QueueState>();
    let entry_id = match advance::capture_queue_entry_id(&queue, index) {
        Ok(entry_id) => entry_id,
        Err(error) => {
            PLAYBACK_TRANSITION_TICKETS.abandon_play(ticket);
            return Err(error);
        }
    };
    play_queue_index_with_ticket(entry_id, app, ticket).await
}

#[tauri::command]
#[specta::specta]
pub async fn set_gpu_acceleration(app: tauri::AppHandle, enabled: bool) -> Result<(), String> {
    super::worker::run_blocking("GPU settings save", move || {
        let app_data_dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&app_data_dir).map_err(|e| e.to_string())?;
        let gpu_settings_path = app_data_dir.join("gpu_settings.json");
        let json = serde_json::json!({
            "gpu_acceleration": enabled
        });
        std::fs::write(
            &gpu_settings_path,
            serde_json::to_string_pretty(&json).unwrap(),
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    })
    .await?
}

#[tauri::command]
#[specta::specta]
pub async fn get_gpu_acceleration(app: tauri::AppHandle) -> Result<bool, String> {
    super::worker::run_blocking("GPU settings load", move || {
        let app_data_dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
        let gpu_settings_path = app_data_dir.join("gpu_settings.json");
        if gpu_settings_path.exists() {
            let content = std::fs::read_to_string(&gpu_settings_path).map_err(|e| e.to_string())?;
            let json: serde_json::Value =
                serde_json::from_str(&content).map_err(|e| e.to_string())?;
            if let Some(enabled) = json.get("gpu_acceleration").and_then(|v| v.as_bool()) {
                return Ok(enabled);
            }
        }
        Ok(!cfg!(target_os = "linux"))
    })
    .await?
}

#[cfg(test)]
pub(crate) mod test_support;

#[cfg(test)]
mod track_eq_command_tests;
