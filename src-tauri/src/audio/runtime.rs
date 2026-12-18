use std::fs::File;
use std::ops::ControlFlow;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rodio::{Sink, Source};
use tauri::{AppHandle, Emitter, Manager};

use crate::FrontendVisible;
use crate::audio::eq::{EqParams, EqSource, TrackEqProfile};
use crate::audio::normalization::{NormalizationParams, NormalizationSource};
use crate::audio::output::{AudioOutput, OutputSummary};
use crate::audio::session::{
    AudioSession, DecodedTrackSpec, PreloadDecodeOutcome, SessionRestoreSpec, TRACK_START_FADE,
    append_preloaded_source, decode_preload_track, normalized_seek_position, open_session_at,
    stop_audio_session,
};
use crate::integrations::media::mpris_cover_url;
use crate::library::database::Database;
use crate::models::{
    PlaybackProgressPayload, PlaybackState, QueuePositionPayload, Track, TrackEqOverride,
};
use crate::playback::advance::AdvanceOutcome;
use crate::playback::events::{emit_queue_position_changed, queue_position_payload};
use crate::playback::preferences::PlaybackPreferencesStore;
use crate::playback::queue::{PlaybackQueue, PreloadToken, QueueState};
use crate::playback::transition::{
    PLAYBACK_TRANSITION_TICKETS, PlaybackTransitionTicket, SourceOwnership,
    try_lock_playback_transition,
};

use super::player::{
    AudioCommand, AudioPlayer, AudioPlayerInner, LoadId, LoadTrackRequest, PlaybackSignature,
    TrackedMutex, advance_progress_generation, advance_progress_sequence, advance_track_revision,
    apply_volume_transition, audio_command_timeout, audio_output_should_release,
    clear_playback_if_owned, debug_log_event, emit_playback_state, media_progress_due,
    playback_debug_enabled, playback_progress_due, playback_signature, playback_state_from_inner,
    publish_command_state, record_play, restore_volume_state, update_output_state,
};

mod load_queue;
use load_queue::{LoadIntent, LoadInterrupted, drain_load_commands};

const PLAYBACK_STATE_MIN_INTERVAL: Duration = Duration::from_millis(50);

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NaturalEofDisposition {
    Advance,
    DeferForPendingPlay,
    Revoked,
}

#[cfg(test)]
fn natural_eof_disposition(source: SourceOwnership) -> NaturalEofDisposition {
    match source {
        SourceOwnership::Owned(_) => NaturalEofDisposition::Advance,
        SourceOwnership::PendingPlay => NaturalEofDisposition::DeferForPendingPlay,
        SourceOwnership::Revoked => NaturalEofDisposition::Revoked,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PreloadHandoff {
    Commit,
    StalePreload,
    NotOwned,
    NotReady,
    PendingPlay,
    Revoked,
}

fn classify_preload_handoff(
    token_is_current: bool,
    owns_state: bool,
    is_playing: bool,
    queued_present: bool,
    source_state: SourceOwnership,
) -> PreloadHandoff {
    if !owns_state {
        return PreloadHandoff::NotOwned;
    }
    if !token_is_current {
        // A stale preload must only schedule a replacement while the source
        // is still owned. Pending Play defers the cleanup, and Stop revokes
        // the sink without appending a new queued source.
        return match source_state {
            SourceOwnership::Owned(_) => PreloadHandoff::StalePreload,
            SourceOwnership::PendingPlay => PreloadHandoff::PendingPlay,
            SourceOwnership::Revoked => PreloadHandoff::Revoked,
        };
    }
    if !is_playing || !queued_present {
        return PreloadHandoff::NotReady;
    }
    match source_state {
        SourceOwnership::Owned(_) => PreloadHandoff::Commit,
        SourceOwnership::PendingPlay => PreloadHandoff::PendingPlay,
        SourceOwnership::Revoked => PreloadHandoff::Revoked,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StalePreloadRecovery {
    ReloadHeld,
    DeferPendingPlay,
    ClearRevoked,
}

fn stale_preload_recovery(source_state: SourceOwnership) -> StalePreloadRecovery {
    match source_state {
        SourceOwnership::Owned(_) => StalePreloadRecovery::ReloadHeld,
        SourceOwnership::PendingPlay => StalePreloadRecovery::DeferPendingPlay,
        SourceOwnership::Revoked => StalePreloadRecovery::ClearRevoked,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HeldPreloadStart {
    Start,
    DeferPendingPlay,
    SkipRevoked,
}

fn held_preload_start(source_state: SourceOwnership) -> HeldPreloadStart {
    match source_state {
        SourceOwnership::Owned(_) => HeldPreloadStart::Start,
        SourceOwnership::PendingPlay => HeldPreloadStart::DeferPendingPlay,
        SourceOwnership::Revoked => HeldPreloadStart::SkipRevoked,
    }
}

fn should_retry_deferred_preload(
    deferred: bool,
    has_token: bool,
    source_state: SourceOwnership,
) -> bool {
    deferred && !has_token && matches!(source_state, SourceOwnership::Owned(_))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PreloadCommitResult {
    Committed,
    Retry,
}

fn preload_commit_result(committed: bool) -> PreloadCommitResult {
    if committed {
        PreloadCommitResult::Committed
    } else {
        PreloadCommitResult::Retry
    }
}

fn settle_preload_commit(
    committed: bool,
    token: PreloadToken,
    preload_token: &mut Option<PreloadToken>,
    state: &mut AudioPlayerInner,
    owns_state: bool,
    preload_deferred: &mut bool,
) {
    match preload_commit_result(committed) {
        PreloadCommitResult::Committed => *preload_token = Some(token),
        PreloadCommitResult::Retry => {
            clear_preload_state(preload_token, state, owns_state);
            *preload_deferred = true;
        }
    }
}

enum PreloadCandidateLookup {
    Ready {
        token: PreloadToken,
        track: Box<Track>,
        generation: u64,
    },
    CursorMismatch,
    Unavailable,
}

fn lookup_preload_candidate(
    queue: &PlaybackQueue,
    state: &AudioPlayerInner,
    owns_state: bool,
) -> PreloadCandidateLookup {
    let Some((token, candidate)) = queue.preload_candidate() else {
        return PreloadCandidateLookup::Unavailable;
    };
    if !owns_state {
        return PreloadCandidateLookup::Unavailable;
    }
    let Some(current) = state.current_track.as_ref() else {
        return PreloadCandidateLookup::Unavailable;
    };
    let Some(cursor) = queue.current() else {
        return PreloadCandidateLookup::Unavailable;
    };
    if cursor.id != current.id || cursor.file_path != current.file_path {
        return PreloadCandidateLookup::CursorMismatch;
    }
    PreloadCandidateLookup::Ready {
        token,
        track: Box::new(candidate.clone()),
        generation: state.progress_generation,
    }
}

fn resume_transport(state: &mut AudioPlayerInner, eof_retry_pending: &mut bool) {
    state.is_playing = true;
    *eof_retry_pending = false;
}

fn clear_eof_retry_after_promotion(eof_retry_pending: &mut bool, promoted: bool) {
    if promoted {
        *eof_retry_pending = false;
    }
}

fn eof_retry_after_seek(
    eof_retry_pending: bool,
    is_playing: bool,
    position_secs: f64,
    duration_secs: f64,
) -> bool {
    eof_retry_pending && !is_playing && position_secs >= duration_secs
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingPlayPreloadAction {
    Hold,
    CommitAudible,
}

fn pending_play_preload_action(sink_len: usize, already_held: bool) -> PendingPlayPreloadAction {
    if sink_len == 1 && !already_held {
        PendingPlayPreloadAction::CommitAudible
    } else {
        PendingPlayPreloadAction::Hold
    }
}

fn resolve_preload_handoff_for_pending_play(
    handoff: PreloadHandoff,
    token_is_current: bool,
    sink_len: usize,
    already_held: bool,
) -> PreloadHandoff {
    if handoff != PreloadHandoff::PendingPlay || !token_is_current {
        return handoff;
    }
    match pending_play_preload_action(sink_len, already_held) {
        PendingPlayPreloadAction::Hold => PreloadHandoff::PendingPlay,
        PendingPlayPreloadAction::CommitAudible => PreloadHandoff::Commit,
    }
}

fn eof_retry_needed(resolution: NaturalEofResolution, is_playing: bool) -> bool {
    !is_playing
        && matches!(
            resolution,
            NaturalEofResolution::Deferred | NaturalEofResolution::Revoked
        )
}

fn runtime_command_timeout(
    is_playing: bool,
    paused_since: Option<Instant>,
    eof_retry_pending: bool,
    now: Instant,
) -> Option<Duration> {
    if eof_retry_pending {
        Some(Duration::from_millis(50))
    } else {
        audio_command_timeout(is_playing, paused_since, now)
    }
}

fn clear_preload_state(
    preload_token: &mut Option<PreloadToken>,
    state: &mut AudioPlayerInner,
    owns_state: bool,
) {
    *preload_token = None;
    if owns_state {
        state.clear_queued();
    }
}

struct PreloadHandoffOutcome {
    promoted: Option<(String, QueuePositionPayload)>,
    ended: bool,
    reload_preload: bool,
}

fn apply_preload_handoff(
    handoff: PreloadHandoff,
    token: PreloadToken,
    queue: &mut PlaybackQueue,
    preload_token: &mut Option<PreloadToken>,
    state: &mut AudioPlayerInner,
    sink_pos: f64,
    owns_state: bool,
) -> PreloadHandoffOutcome {
    let mut outcome = PreloadHandoffOutcome {
        promoted: None,
        ended: false,
        reload_preload: false,
    };
    match handoff {
        PreloadHandoff::Commit => {
            if let Some(track_id) = state.commit_gapless_handoff(queue, token, sink_pos) {
                outcome.promoted = Some((track_id, queue_position_payload(queue)));
            }
            clear_preload_state(preload_token, state, true);
        }
        PreloadHandoff::StalePreload => {
            clear_preload_state(preload_token, state, true);
            outcome.reload_preload = true;
        }
        PreloadHandoff::NotOwned => {
            clear_preload_state(preload_token, state, false);
        }
        PreloadHandoff::NotReady => {
            if state.queued_track.is_none() {
                clear_preload_state(preload_token, state, true);
            }
        }
        PreloadHandoff::PendingPlay => {}
        PreloadHandoff::Revoked => {
            state.is_playing = false;
            state.position_secs = state.duration_secs;
            clear_preload_state(preload_token, state, owns_state);
            outcome.ended = true;
        }
    }
    outcome
}

#[cfg(test)]
pub(crate) fn promote_queued_track_for_tests(
    player: &AudioPlayer,
    queue: &QueueState,
    sink_pos: f64,
) -> Result<bool, crate::error::AppError> {
    promote_queued_track_for_tests_with_history(player, queue, sink_pos, |_| {})
}

#[cfg(test)]
pub(crate) fn promote_queued_track_for_tests_with_history(
    player: &AudioPlayer,
    queue: &QueueState,
    sink_pos: f64,
    record_history: impl FnOnce(&str),
) -> Result<bool, crate::error::AppError> {
    let transition = crate::playback::transition::lock_playback_transition()?;
    assert!(crate::playback::transition::playback_transition_is_locked());
    let promoted =
        player.with_inner_for_tests(|inner| -> Result<Option<String>, crate::error::AppError> {
            let Ok(mut q) = queue.0.lock() else {
                return Ok(None);
            };
            let Ok(mut state) = inner.lock() else {
                return Ok(None);
            };
            let Some((token, candidate)) = q.preload_candidate() else {
                return Ok(None);
            };
            let candidate_id = candidate.id.clone();
            if state
                .queued_track
                .as_ref()
                .is_none_or(|queued| queued.id != candidate_id)
            {
                return Ok(None);
            }
            let mut preload_token = Some(token.clone());
            let outcome = apply_preload_handoff(
                PreloadHandoff::Commit,
                token,
                &mut q,
                &mut preload_token,
                &mut state,
                sink_pos,
                true,
            );
            Ok(outcome.promoted.map(|(track_id, _)| track_id))
        })?;
    let Some(track_id) = promoted else {
        drop(transition);
        return Ok(false);
    };
    finish_gapless_promotion(transition, || record_history(&track_id));
    Ok(true)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NaturalEofResolution {
    Idle,
    Deferred,
    Advanced,
    Handled,
    Revoked,
}

impl NaturalEofResolution {
    fn releases_output(self) -> bool {
        matches!(self, Self::Advanced | Self::Handled)
    }
}

fn resolve_natural_eof(
    inner: &TrackedMutex<AudioPlayerInner>,
    source_load_id: Option<LoadId>,
    force_ended: bool,
    advance: impl FnOnce() -> Result<AdvanceOutcome, crate::error::AppError>,
) -> Result<NaturalEofResolution, crate::error::AppError> {
    let active = inner
        .lock()
        .is_ok_and(|state| state.is_owned_by(source_load_id) && state.is_playing);
    if !active && !force_ended {
        return Ok(NaturalEofResolution::Idle);
    }
    let outcome = advance()?;
    let resolution = match outcome {
        AdvanceOutcome::Advanced => NaturalEofResolution::Advanced,
        AdvanceOutcome::Deferred => NaturalEofResolution::Deferred,
        AdvanceOutcome::Handled => {
            if let Some(load_id) = source_load_id
                && let Ok(mut state) = inner.lock()
                && state.is_load(load_id.next())
            {
                if state.is_playing {
                    state.is_playing = false;
                    state.position_secs = state.duration_secs;
                }
                NaturalEofResolution::Handled
            } else {
                // Only an advance or a committed terminal stop may release the
                // output session; an uncommitted Handled must retry later.
                NaturalEofResolution::Deferred
            }
        }
        AdvanceOutcome::Revoked => {
            if active
                && let Ok(mut state) = inner.lock()
                && state.is_owned_by(source_load_id)
                && state.is_playing
            {
                state.is_playing = false;
                state.position_secs = state.duration_secs;
            }
            NaturalEofResolution::Revoked
        }
    };
    Ok(resolution)
}

fn apply_recovered_state(
    state: &mut AudioPlayerInner,
    preload_token: &mut Option<PreloadToken>,
    position_secs: f64,
    spec: DecodedTrackSpec,
    output_summary: &OutputSummary,
    used_fallback: bool,
    now: Instant,
) {
    state.is_playing = true;
    state.position_secs = position_secs;
    state.sink_baseline_secs = 0.0;
    state.seek_position_offset = if used_fallback { position_secs } else { 0.0 };
    state.seek_guard_until = (!used_fallback).then(|| now + Duration::from_millis(50));
    state.sample_rate = spec.sample_rate;
    state.channels = spec.channels;
    state.bits_per_sample = spec.bits_per_sample;
    clear_preload_state(preload_token, state, true);
    update_output_state(state, output_summary);
}

// Preload commit needs the queue, player state, occurrence identity, decoded
// spec, and per-source EQ reconciliation args; grouping them would only add
// wrapper boilerplate at every call site.
#[allow(clippy::too_many_arguments)]
fn commit_preload_metadata(
    queue: &PlaybackQueue,
    state: &mut AudioPlayerInner,
    source_load_id: Option<LoadId>,
    token: &PreloadToken,
    generation: u64,
    decoded_track: &Track,
    spec: DecodedTrackSpec,
    track_eq: Arc<EqParams>,
    latest_profile: Option<Option<TrackEqProfile>>,
) -> bool {
    if !state.is_owned_by(source_load_id)
        || state.progress_generation != generation
        || !token.is_current()
    {
        return false;
    }
    let Some(current) = state.current_track.as_ref() else {
        return false;
    };
    let Some(cursor) = queue.current() else {
        return false;
    };
    if cursor.id != current.id || cursor.file_path != current.file_path {
        return false;
    }
    let Some(fresh) = queue.peek_next(false) else {
        return false;
    };
    if fresh.id != decoded_track.id || fresh.file_path != decoded_track.file_path {
        return false;
    }
    if let Some(profile) = latest_profile {
        track_eq.set_track_override(profile);
    }
    state.queued_path = Some(fresh.file_path.clone());
    state.queued_track = Some(fresh.clone());
    state.queued_track_eq = Some(track_eq);
    state.queued_sample_rate = Some(spec.sample_rate);
    state.queued_channels = Some(spec.channels);
    state.queued_bits_per_sample = spec.bits_per_sample;
    true
}

fn pending_state_emit_due(pending: bool, last_emit: Instant, now: Instant) -> bool {
    pending && now.duration_since(last_emit) >= PLAYBACK_STATE_MIN_INTERVAL
}

fn progress_publication_due(
    is_playing: bool,
    has_session: bool,
    last_progress_event: Instant,
    now: Instant,
) -> bool {
    has_session && playback_progress_due(last_progress_event, now, is_playing)
}

fn refresh_state_progress_for_publication(
    is_playing: bool,
    sink_position_secs: Option<f64>,
    last_progress_event: &mut Instant,
    now: Instant,
    update_position: impl FnOnce(f64),
) -> bool {
    if !is_playing {
        return false;
    }
    let Some(sink_position_secs) = sink_position_secs else {
        return false;
    };

    update_position(sink_position_secs);
    *last_progress_event = now;
    true
}

fn update_position_from_sink(state: &mut AudioPlayerInner, sink_position_secs: f64, now: Instant) {
    update_position_from_sink_fields(
        &mut state.position_secs,
        state.sink_baseline_secs,
        state.seek_position_offset,
        &mut state.seek_guard_until,
        sink_position_secs,
        now,
    );
}

fn update_position_from_sink_fields(
    position_secs: &mut f64,
    sink_baseline_secs: f64,
    seek_position_offset: f64,
    seek_guard_until: &mut Option<Instant>,
    sink_position_secs: f64,
    now: Instant,
) {
    if let Some(guard_until) = *seek_guard_until {
        if now >= guard_until {
            *seek_guard_until = None;
            *position_secs = sink_position_secs - sink_baseline_secs;
        }
    } else {
        *position_secs = seek_position_offset + (sink_position_secs - sink_baseline_secs);
    }
}

fn publish_progress_update(
    app_handle: &AppHandle,
    progress: &PlaybackProgressPayload,
    last_media_progress_update: &mut Option<Instant>,
    now: Instant,
) {
    if let Err(_error) = app_handle.emit("playback-progress", progress) {
        eprintln!("[AudioPlayer][ERROR] Failed to emit playback-progress.");
    }

    if media_progress_due(*last_media_progress_update, now, false)
        && let Some(controls_state) = app_handle.try_state::<Mutex<souvlaki::MediaControls>>()
        && let Ok(mut controls) = controls_state.lock()
    {
        let playback = souvlaki::MediaPlayback::Playing {
            progress: Some(souvlaki::MediaPosition(Duration::from_secs_f64(
                progress.position_secs.max(0.0),
            ))),
        };
        if let Err(_error) = controls.set_playback(playback) {
            eprintln!("[AudioPlayer][ERROR] Failed to update media playback state.");
        }
        *last_media_progress_update = Some(now);
    }
}

enum PeriodicPublish<T> {
    Busy,
    Skipped,
    Published(T),
}

/// Capture and publish player state under a best-effort transition lock so a
/// periodic snapshot can never be emitted after an alias reconciliation that
/// already published newer track identities.
fn publish_with_transition_try_lock<P, T>(
    inner: &TrackedMutex<AudioPlayerInner>,
    capture: impl FnOnce(&mut AudioPlayerInner) -> Option<P>,
    publish: impl FnOnce(&P) -> T,
) -> PeriodicPublish<T> {
    let Some(_transition) = try_lock_playback_transition() else {
        return PeriodicPublish::Busy;
    };
    let Ok(mut state) = inner.lock() else {
        return PeriodicPublish::Skipped;
    };
    let Some(payload) = capture(&mut state) else {
        return PeriodicPublish::Skipped;
    };
    drop(state);
    PeriodicPublish::Published(publish(&payload))
}

fn publish_progress_with_transition_lock<T>(
    inner: &TrackedMutex<AudioPlayerInner>,
    source_load_id: Option<LoadId>,
    sink_position_secs: f64,
    now: Instant,
    publish: impl FnOnce(&PlaybackProgressPayload) -> T,
) -> PeriodicPublish<T> {
    publish_with_transition_try_lock(
        inner,
        |state| {
            if !state.is_playing || !state.is_owned_by(source_load_id) {
                return None;
            }
            update_position_from_sink(state, sink_position_secs, now);
            advance_progress_sequence(state);
            Some(PlaybackProgressPayload {
                position_secs: state.position_secs,
                duration_secs: state.duration_secs,
                generation: state.progress_generation,
                sequence: state.progress_sequence,
            })
        },
        publish,
    )
}

fn resolve_pending_load_target(
    state: &AudioPlayerInner,
    load_id: LoadId,
    fallback_path: &str,
    fallback_track: &Track,
) -> Option<(String, Track)> {
    if !state.is_load(load_id) {
        return None;
    }
    Some(
        state
            .pending_load
            .as_ref()
            .filter(|pending| pending.load_id == load_id)
            .map(|pending| (pending.path.clone(), pending.track.clone()))
            .unwrap_or_else(|| (fallback_path.to_string(), fallback_track.clone())),
    )
}

struct LoadedTrackInstall<'a> {
    load_id: LoadId,
    fallback_path: &'a str,
    fallback_track: &'a Track,
    play_after_load: bool,
    seek_after_load: Option<f64>,
    current_baseline: f64,
    source_spec: DecodedTrackSpec,
    output_summary: &'a OutputSummary,
    seek_used_fallback: bool,
}

fn install_loaded_track_state(
    state: &mut AudioPlayerInner,
    install: LoadedTrackInstall<'_>,
) -> bool {
    let Some((path, track)) = resolve_pending_load_target(
        state,
        install.load_id,
        install.fallback_path,
        install.fallback_track,
    ) else {
        return false;
    };
    advance_track_revision(state);
    state.is_playing = install.play_after_load;
    state.duration_secs = track.duration_secs;
    state.current_track = Some(track);
    state.sink_baseline_secs = install.current_baseline;
    state.position_secs = install.seek_after_load.unwrap_or(0.0);
    state.current_path = Some(path);
    state.clear_queued();
    state.sample_rate = install.source_spec.sample_rate;
    state.channels = install.source_spec.channels;
    state.bits_per_sample = install.source_spec.bits_per_sample;
    update_output_state(state, install.output_summary);
    state.seek_position_offset = install
        .seek_after_load
        .filter(|_| install.seek_used_fallback)
        .unwrap_or(0.0);
    state.seek_guard_until = install
        .seek_after_load
        .filter(|_| !install.seek_used_fallback)
        .map(|_| Instant::now() + Duration::from_millis(50));
    state.pending_load = None;
    true
}

// Only the worker owns the output session and its scheduling state.
struct AudioRuntime {
    app_handle: AppHandle,
    rx: Receiver<AudioCommand>,
    inner: Arc<TrackedMutex<AudioPlayerInner>>,
    eq_params: Arc<EqParams>,
    global_eq_params: Arc<EqParams>,
    normalization_params: Arc<NormalizationParams>,
    preferences: PlaybackPreferencesStore,
    session: Option<AudioSession>,
    release_after_track_end: bool,
    // The loaded source owns automatic transitions; never borrow an ingress ticket.
    source_ticket: Option<PlaybackTransitionTicket>,
    source_load_id: Option<LoadId>,
    preload_token: Option<PreloadToken>,
    preload_deferred: bool,
    eof_retry_pending: bool,
    paused_since: Option<Instant>,
    last_emit_sig: Option<PlaybackSignature>,
    last_progress_emit: Instant,
    last_progress_event: Instant,
    pending_state_emit: bool,
    deferred_promotion: bool,
    last_media_progress_update: Option<Instant>,
    last_sink_pos: f64,
    stalled_since: Option<Instant>,
    last_recovery_attempt: Option<Instant>,
}

// Playback diagnostics use severity-tagged, fixed messages; opt-in debug details
// must exclude track metadata and file paths.
pub(crate) fn run_audio_thread(
    app_handle: AppHandle,
    rx: Receiver<AudioCommand>,
    inner_clone: Arc<TrackedMutex<AudioPlayerInner>>,
    eq_params_thread: Arc<EqParams>,
    global_eq_params_thread: Arc<EqParams>,
    normalization_params_thread: Arc<NormalizationParams>,
    preferences: PlaybackPreferencesStore,
) {
    AudioRuntime {
        app_handle,
        rx,
        inner: inner_clone,
        eq_params: eq_params_thread,
        global_eq_params: global_eq_params_thread,
        normalization_params: normalization_params_thread,
        preferences,
        session: None,
        release_after_track_end: false,
        source_ticket: None,
        source_load_id: None,
        preload_token: None,
        preload_deferred: false,
        eof_retry_pending: false,
        paused_since: None,
        last_emit_sig: None,
        last_progress_emit: Instant::now(),
        last_progress_event: Instant::now(),
        pending_state_emit: false,
        deferred_promotion: false,
        last_media_progress_update: None,
        last_sink_pos: 0.0,
        stalled_since: None,
        last_recovery_attempt: None,
    }
    .run();
}

fn finish_gapless_promotion(
    transition: std::sync::MutexGuard<'static, ()>,
    publish_promotion: impl FnOnce(),
) {
    publish_promotion();
    drop(transition);
}

impl AudioRuntime {
    fn owns_state(&self, state: &AudioPlayerInner) -> bool {
        state.is_owned_by(self.source_load_id)
    }

    fn owns_load(&self, load_id: LoadId) -> bool {
        self.source_load_id == Some(load_id)
    }

    fn run(&mut self) {
        loop {
            self.flush_pending_state();
            // While playing, wake for progress and end-of-track checks. Paused or idle
            // playback has no time-based work, so block until the next command.
            let (is_playing, has_current_track) = self
                .inner
                .lock()
                .map(|state| (state.is_playing, state.current_track.is_some()))
                .unwrap_or((false, false));
            if audio_output_should_release(has_current_track, self.release_after_track_end) {
                self.release_output();
                self.release_after_track_end = false;
            }
            let now = Instant::now();
            self.publish_due_progress(is_playing, now);
            let eof_retry = self.eof_retry_pending && self.session.is_some();
            let normal_timeout =
                runtime_command_timeout(is_playing, self.paused_since, eof_retry, now);
            let timeout = if self.pending_state_emit {
                let coalesce_delay = PLAYBACK_STATE_MIN_INTERVAL
                    .saturating_sub(now.duration_since(self.last_progress_emit));
                Some(normal_timeout.map_or(coalesce_delay, |normal| normal.min(coalesce_delay)))
            } else {
                normal_timeout
            };
            let command = match timeout {
                Some(interval) => self.rx.recv_timeout(interval),
                None => self
                    .rx
                    .recv()
                    .map_err(|_| mpsc::RecvTimeoutError::Disconnected),
            };
            if !is_playing
                && !self.pending_state_emit
                && !eof_retry
                && matches!(command, Err(mpsc::RecvTimeoutError::Timeout))
            {
                self.release_output();
                continue;
            }
            match command {
                Ok(command) => {
                    if self.handle_command(command).is_break() {
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => self.handle_timeout(),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    }

    fn release_output(&mut self) {
        if self.session.take().is_some()
            && let Ok(mut state) = self.inner.lock()
            && self.owns_state(&state)
        {
            state.output_sample_rate = None;
            state.output_channels = None;
            state.output_sample_format = None;
            state.output_fallback_reason = None;
        }
        self.paused_since = None;
        self.eof_retry_pending = false;
    }

    fn flush_pending_state(&mut self) {
        let state_emit_now = Instant::now();
        if !pending_state_emit_due(
            self.pending_state_emit,
            self.last_progress_emit,
            state_emit_now,
        ) {
            return;
        }
        let sink_position = self
            .session
            .as_ref()
            .map(|active| active.sink.get_pos().as_secs_f64());
        let source_load_id = self.source_load_id;
        let global_eq_params = Arc::clone(&self.global_eq_params);
        let app_handle = self.app_handle.clone();
        let mut next_progress_event = self.last_progress_event;
        let outcome = publish_with_transition_try_lock(
            &self.inner,
            |state| {
                refresh_state_progress_for_publication(
                    state.is_playing,
                    sink_position.filter(|_| state.is_owned_by(source_load_id)),
                    &mut next_progress_event,
                    state_emit_now,
                    |sink_position| {
                        update_position_from_sink(state, sink_position, state_emit_now);
                    },
                );
                advance_progress_sequence(state);
                Some((
                    playback_state_from_inner(state, state.active_eq_params(&global_eq_params)),
                    playback_signature(state),
                ))
            },
            |(playback_state, signature)| {
                let now = publish_command_state(&app_handle, playback_state);
                (signature.clone(), now)
            },
        );
        match outcome {
            PeriodicPublish::Published((signature, now)) => {
                self.last_progress_event = next_progress_event;
                self.last_emit_sig = Some(signature);
                self.last_progress_emit = now;
                self.last_media_progress_update = Some(now);
                self.pending_state_emit = false;
            }
            PeriodicPublish::Busy | PeriodicPublish::Skipped => {
                // Retry after the minimum publication interval instead of
                // spinning while a transition owns the lock.
                self.last_progress_emit = state_emit_now;
            }
        }
    }
    fn publish_due_progress(&mut self, is_playing: bool, now: Instant) {
        // Check deadlines before waiting for another command. A continuously
        // ready receiver must not starve the 10 Hz progress stream.
        if !progress_publication_due(
            is_playing,
            self.session.is_some(),
            self.last_progress_event,
            now,
        ) {
            return;
        }
        let Some(sink_position) = self
            .session
            .as_ref()
            .map(|active| active.sink.get_pos().as_secs_f64())
        else {
            return;
        };
        let source_load_id = self.source_load_id;
        let app_handle = self.app_handle.clone();
        let mut media_progress_update = self.last_media_progress_update;
        let outcome = publish_progress_with_transition_lock(
            &self.inner,
            source_load_id,
            sink_position,
            now,
            |progress| {
                publish_progress_update(&app_handle, progress, &mut media_progress_update, now);
                media_progress_update
            },
        );
        match outcome {
            PeriodicPublish::Published(updated_media_progress) => {
                self.last_media_progress_update = updated_media_progress;
                self.last_progress_event = now;
            }
            PeriodicPublish::Busy | PeriodicPublish::Skipped => {
                // Defer without advancing the deadline so the next loop retries
                // once the transition lock is available.
            }
        }
    }

    fn handle_command(&mut self, command: AudioCommand) -> ControlFlow<()> {
        match command {
            AudioCommand::LoadTrack(request) => return self.handle_load(request),
            AudioCommand::Pause => self.handle_pause(),
            AudioCommand::Resume => self.handle_resume(),
            AudioCommand::Stop(id) => self.end_session(id),
            AudioCommand::Seek {
                load_id,
                position_secs,
            } => self.handle_seek(load_id, position_secs),
            command @ (AudioCommand::SetVolume(_) | AudioCommand::ToggleMute) => {
                if let Ok(mut state) = self.inner.lock()
                    && let Some(volume) =
                        apply_volume_transition(&mut state, &command, &self.preferences)
                {
                    if let Some(active) = self.session.as_mut() {
                        active.sink.set_volume(volume);
                    }
                    self.pending_state_emit = true;
                }
            }

            AudioCommand::RestoreVolumePreferences(preferences_snapshot, done) => {
                let transition = try_lock_playback_transition();
                let command_update = self.inner.lock().ok().map(|mut state| {
                    let volume = restore_volume_state(&mut state, &preferences_snapshot);
                    self.preferences.update_volume(
                        state.volume,
                        state.is_muted,
                        state.previous_volume,
                    );
                    if let Some(active) = self.session.as_mut() {
                        active.sink.set_volume(volume);
                    }
                    (
                        playback_state_from_inner(
                            &state,
                            state.active_eq_params(&self.global_eq_params),
                        ),
                        playback_signature(&state),
                    )
                });
                if let Some((mut playback_state, signature)) = command_update {
                    if transition.is_some() {
                        emit_playback_state(&self.app_handle, &mut playback_state);
                        self.last_emit_sig = Some(signature);
                        self.last_progress_emit = Instant::now();
                    } else {
                        self.pending_state_emit = true;
                    }
                    let _ = done.send(Ok(()));
                } else {
                    let _ = done.send(Err("Could not apply playback preferences".to_string()));
                }
                drop(transition);
            }

            AudioCommand::Shutdown(done) => return self.shutdown(done),
        }
        ControlFlow::Continue(())
    }

    fn shutdown(&mut self, done: mpsc::Sender<()>) -> ControlFlow<()> {
        stop_audio_session(&mut self.session);
        let _ = done.send(());
        ControlFlow::Break(())
    }

    fn handle_load(&mut self, request: LoadTrackRequest) -> ControlFlow<()> {
        let mut request = request;
        let mut pending_volume = None;
        let intent = drain_load_commands(&self.rx, &mut request, |command| {
            // Defer volume change — will be applied to the new sink
            let restore_ack = match &command {
                AudioCommand::RestoreVolumePreferences(_, done) => Some(done.clone()),
                _ => None,
            };
            let applied = if let Ok(mut state) = self.inner.lock() {
                if let Some(volume) =
                    apply_volume_transition(&mut state, &command, &self.preferences)
                {
                    pending_volume = Some(volume);
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if let Some(done) = restore_ack {
                let result = if applied {
                    Ok(())
                } else {
                    Err("Could not apply playback preferences".to_string())
                };
                let _ = done.send(result);
            }
        });
        let LoadIntent {
            play_after_load,
            mut seek_after_load,
            skipped_loads,
        } = match intent {
            Ok(intent) => intent,
            Err(LoadInterrupted::Stop(id)) => {
                self.end_session(id);
                return ControlFlow::Continue(());
            }
            Err(LoadInterrupted::Shutdown(done)) => return self.shutdown(done),
            Err(LoadInterrupted::Disconnected) => return ControlFlow::Break(()),
        };
        let LoadTrackRequest {
            load_id,
            ticket,
            path: request_path,
            track: request_track,
            mut prepared_source,
            track_eq_override,
        } = request;
        let Some((mut path, mut track)) = self.inner.lock().ok().and_then(|state| {
            resolve_pending_load_target(&state, load_id, &request_path, request_track.as_ref())
        }) else {
            return ControlFlow::Continue(());
        };
        if skipped_loads > 0 && playback_debug_enabled() {
            debug_log_event(
                "audio_thread",
                &format!("Coalesced {skipped_loads} queued track loads."),
            );
        }

        let load_start = Instant::now();
        debug_log_event("audio_thread", "Processing queued track load.");

        let source = if let Some(source) = prepared_source.take() {
            *source
        } else {
            debug_log_event("audio_thread", "Opening file");
            let file = match File::open(&path) {
                Ok(file) => file,
                Err(_error) => {
                    debug_log_event("audio_thread", "Failed to open audio source.");
                    eprintln!("[AudioPlayer][ERROR] Failed to open audio source.");
                    self.end_session(load_id);
                    return ControlFlow::Continue(());
                }
            };

            let extension = std::path::Path::new(&path)
                .extension()
                .and_then(|ext| ext.to_str());
            debug_log_event("audio_thread", "Initializing SymphoniaDecoder");
            match crate::audio::decoder::SymphoniaDecoder::new(file, extension) {
                Ok(source) => source,
                Err(_error) => {
                    debug_log_event("audio_thread", "Failed to decode audio source.");
                    eprintln!("[AudioPlayer][ERROR] Failed to decode audio source.");
                    self.end_session(load_id);
                    return ControlFlow::Continue(());
                }
            }
        };

        let source_spec = DecodedTrackSpec {
            sample_rate: source.sample_rate(),
            channels: source.channels() as u32,
            bits_per_sample: source.bits_per_sample(),
        };
        debug_log_event(
            "audio_thread",
            &format!(
                "Track specs: sample_rate={}, channels={}, bits_per_sample={:?}",
                source_spec.sample_rate, source_spec.channels, source_spec.bits_per_sample
            ),
        );

        let reused_output = self.session.is_some();
        let mut output = match self.session.take() {
            Some(active) => {
                let AudioSession { output, sink } = active;
                sink.stop();
                drop(sink);
                output
            }
            None => {
                match AudioOutput::open_for_source(source_spec.sample_rate, source_spec.channels) {
                    Ok(new_output) => {
                        if new_output.summary().fallback_reason.is_some() {
                            debug_log_event("audio_output", "Output fallback engaged.");
                            eprintln!("[AudioPlayer][WARN] Output fallback engaged.");
                        }
                        new_output
                    }
                    Err(_err) => {
                        eprintln!("[AudioPlayer][ERROR] Failed to open audio output.");
                        self.end_session(load_id);
                        return ControlFlow::Continue(());
                    }
                }
            }
        };
        if output.is_native_for(source_spec.sample_rate, source_spec.channels) {
            output.clear_fallback_if_native_for(source_spec.sample_rate, source_spec.channels);
        } else if reused_output {
            debug_log_event(
                "audio_thread",
                &format!(
                    "Recreating output for source: old={} Hz/{} ch, new={} Hz/{} ch",
                    output.summary().sample_rate,
                    output.summary().channels,
                    source_spec.sample_rate,
                    source_spec.channels
                ),
            );
            match AudioOutput::open_for_source(source_spec.sample_rate, source_spec.channels) {
                Ok(new_output) => output = new_output,
                Err(_err) => {
                    eprintln!("[AudioPlayer][ERROR] Failed to reopen audio output.");
                }
            }
        }
        let mut output_summary = output.summary().clone();

        // Create a fresh sink for the new track
        debug_log_event("audio_thread", "Creating new Sink for track");
        let mut sink = match Sink::try_new(output.handle()) {
            Ok(s) => s,
            Err(_error) => {
                debug_log_event("audio_thread", "Failed to create audio sink.");
                eprintln!("[AudioPlayer][ERROR] Failed to create audio sink.");
                self.end_session(load_id);
                return ControlFlow::Continue(());
            }
        };
        sink.pause();

        // Apply volume to the new sink (deferred from coalescing loop,
        // or restored from shared state for continuity)
        if let Some(vol) = pending_volume {
            sink.set_volume(vol);
        } else if let Ok(state) = self.inner.lock() {
            sink.set_volume(state.volume);
        }

        if let Some((latest_path, latest_track)) = self
            .inner
            .lock()
            .ok()
            .and_then(|state| resolve_pending_load_target(&state, load_id, &path, &track))
        {
            path = latest_path;
            track = latest_track;
        }
        let track_eq = track_eq_for_source(&self.global_eq_params, track_eq_override.as_ref());

        debug_log_event("audio_thread", "Creating EqSource and appending to sink");
        let normalized_source = NormalizationSource::new(
            source,
            Arc::clone(&self.normalization_params),
            track.replaygain_track_gain,
            track.replaygain_track_peak,
        );
        let eq_source = EqSource::new(normalized_source, Arc::clone(&track_eq));
        sink.append(eq_source.fade_in(TRACK_START_FADE));
        debug_log_event("audio_thread", "Source appended to sink");

        let mut seek_used_fallback = false;
        if let Some(position_secs) = seek_after_load {
            let duration = Duration::from_secs_f64(position_secs);
            debug_log_event(
                "audio_thread",
                &format!("Performing initial seek to {}s", position_secs),
            );
            if let Err(_error) = sink.try_seek(duration) {
                debug_log_event("audio_thread", "Initial seek failed; attempting fallback.");
                eprintln!("[AudioPlayer][WARN] Initial seek failed after load; using fallback");
                let fallback_request = SessionRestoreSpec {
                    path: path.clone(),
                    position_secs,
                    volume: pending_volume.as_ref().copied().unwrap_or_else(|| {
                        self.inner.lock().map(|state| state.volume).unwrap_or(1.0)
                    }),
                    gain_db: track.replaygain_track_gain,
                    peak: track.replaygain_track_peak,
                };
                match open_session_at(&fallback_request, &track_eq, &self.normalization_params) {
                    Ok((new_session, _, reopened_summary, used_fallback)) => {
                        sink.stop();
                        output = new_session.output;
                        sink = new_session.sink;
                        output_summary = reopened_summary;
                        seek_used_fallback = used_fallback;
                    }
                    Err(_fallback_error) => {
                        eprintln!("[AudioPlayer][ERROR] Initial fallback seek failed.");
                        seek_after_load = None;
                    }
                }
            }
        }
        // Capture the cumulative sink position for a normally queued track.
        // A seeked source reports an absolute track position, so its baseline
        // must stay at zero.
        let current_baseline = if seek_after_load.is_some() {
            0.0
        } else {
            sink.get_pos().as_secs_f64()
        };

        let installed = {
            let Ok(mut state) = self.inner.lock() else {
                return ControlFlow::Break(());
            };
            let installed = install_loaded_track_state(
                &mut state,
                LoadedTrackInstall {
                    load_id,
                    fallback_path: &path,
                    fallback_track: &track,
                    play_after_load,
                    seek_after_load,
                    current_baseline,
                    source_spec,
                    output_summary: &output_summary,
                    seek_used_fallback,
                },
            );
            if installed {
                // Reconcile the profile captured when the load was requested with
                // the latest persisted mirror while the player lock is held. A
                // save/delete racing with this load either lands before this read
                // or waits for the lock and updates the same shared EqParams after.
                let profile_track_id = state
                    .current_track
                    .as_ref()
                    .map(|current| current.id.clone())
                    .unwrap_or_else(|| track.id.clone());
                let latest_profile = match self.app_handle.try_state::<Database>() {
                    Some(db) => db.cached_track_eq_profile(&profile_track_id),
                    None => track_eq_override.as_ref().map(|override_| {
                        TrackEqProfile::from_slice(
                            override_.enabled,
                            override_.preamp_db,
                            &override_.gains,
                        )
                    }),
                };
                track_eq.set_track_override(latest_profile);
                state.active_track_eq = Some(Arc::clone(&track_eq));
                self.eq_params = Arc::clone(&track_eq);
                if play_after_load {
                    sink.play();
                }
            }
            installed
        };
        if !installed {
            return ControlFlow::Continue(());
        }

        if playback_debug_enabled() {
            debug_log_event(
                "audio_thread",
                &format!("Track loaded in {:?}.", load_start.elapsed()),
            );
        }

        self.session = Some(AudioSession { output, sink });
        self.source_ticket = Some(ticket);
        self.source_load_id = Some(load_id);
        self.eof_retry_pending = false;
        self.preload_next(false);
        self.paused_since = (!play_after_load).then(Instant::now);
        self.pending_state_emit = true;
        ControlFlow::Continue(())
    }

    fn handle_pause(&mut self) {
        let paused_sink_position = self.session.as_mut().map(|active| {
            active.sink.pause();
            self.paused_since = Some(Instant::now());
            active.sink.get_pos().as_secs_f64()
        });
        let command_update = if let Ok(mut state) = self.inner.lock()
            && self.owns_state(&state)
        {
            state.is_playing = false;
            if let Some(sink_position) = paused_sink_position {
                state.position_secs =
                    state.seek_position_offset + (sink_position - state.sink_baseline_secs);
            }
            Some(())
        } else {
            None
        };
        if command_update.is_some() {
            self.pending_state_emit = true;
        }
    }

    fn handle_resume(&mut self) {
        let Some(load_id) = self.source_load_id else {
            return;
        };
        self.paused_since = None;
        let mut restored_session = false;
        if self.session.is_none() {
            let resume_request = self.inner.lock().ok().and_then(|state| {
                if !self.owns_load(load_id) {
                    return None;
                }
                let track = state.current_track.as_ref()?;
                Some(SessionRestoreSpec {
                    path: state.current_path.clone()?,
                    position_secs: state.position_secs,
                    volume: state.volume,
                    gain_db: track.replaygain_track_gain,
                    peak: track.replaygain_track_peak,
                })
            });
            if let Some(resume_request) = resume_request {
                let position = resume_request.position_secs;
                match open_session_at(&resume_request, &self.eq_params, &self.normalization_params)
                {
                    Ok((new_session, spec, output_summary, used_fallback)) => {
                        {
                            let Ok(mut state) = self.inner.lock() else {
                                return;
                            };
                            if !self.owns_state(&state) {
                                return;
                            }
                            state.position_secs = position;
                            state.sink_baseline_secs = 0.0;
                            state.seek_position_offset = if used_fallback { position } else { 0.0 };
                            state.seek_guard_until = (!used_fallback)
                                .then(|| Instant::now() + Duration::from_millis(50));
                            state.sample_rate = spec.sample_rate;
                            state.channels = spec.channels;
                            state.bits_per_sample = spec.bits_per_sample;
                            clear_preload_state(&mut self.preload_token, &mut state, true);
                            update_output_state(&mut state, &output_summary);
                        }
                        self.session = Some(new_session);
                        restored_session = true;
                    }
                    Err(_) => {
                        eprintln!("[AudioPlayer][ERROR] Failed to restore playback session.");
                        self.end_session(load_id);
                        return;
                    }
                }
            }
        }
        if restored_session {
            self.preload_next(false);
        }
        let source_load_id = self.source_load_id;
        if let Some(active) = self.session.as_mut()
            && let Ok(mut state) = self.inner.lock()
            && state.is_owned_by(source_load_id)
        {
            active.sink.play();
            resume_transport(&mut state, &mut self.eof_retry_pending);
            self.pending_state_emit = true;
        }
    }

    fn end_session(&mut self, load_id: LoadId) {
        if let Some(active) = self.session.take() {
            active.sink.stop();
        }
        self.source_ticket = None;
        self.source_load_id = None;
        self.preload_token = None;
        self.eq_params = Arc::clone(&self.global_eq_params);
        self.preload_deferred = false;
        self.eof_retry_pending = false;
        self.release_after_track_end = false;
        self.paused_since = None;
        self.last_sink_pos = 0.0;
        self.stalled_since = None;
        self.last_recovery_attempt = None;
        if let Ok(mut state) = self.inner.lock() {
            self.pending_state_emit |= clear_playback_if_owned(&mut state, load_id);
        }
    }

    fn handle_seek(&mut self, load_id: LoadId, position_secs: f64) {
        let Some((position, was_playing, restore_request, duration_secs)) =
            self.inner.lock().ok().and_then(|state| {
                if !state.is_load(load_id) || !self.owns_state(&state) {
                    return None;
                }
                let track = state.current_track.as_ref()?;
                let position = normalized_seek_position(position_secs, state.duration_secs)?;
                Some((
                    position,
                    state.is_playing,
                    SessionRestoreSpec {
                        path: state.current_path.clone()?,
                        position_secs: position,
                        volume: state.volume,
                        gain_db: track.replaygain_track_gain,
                        peak: track.replaygain_track_peak,
                    },
                    state.duration_secs,
                ))
            })
        else {
            return;
        };

        let reopened = if let Some(active) = self.session.as_ref()
            && active
                .sink
                .try_seek(Duration::from_secs_f64(position))
                .is_err()
        {
            eprintln!("[AudioPlayer][WARN] Fast seek failed; using fallback.");
            match open_session_at(
                &restore_request,
                &self.eq_params,
                &self.normalization_params,
            ) {
                Ok(session) => Some(session),
                Err(_) => {
                    // The existing sink is still owned and has not been replaced.
                    eprintln!("[AudioPlayer][ERROR] Fallback seek failed.");
                    return;
                }
            }
        } else {
            None
        };

        let mut session_replaced = false;
        if let Ok(mut state) = self.inner.lock()
            && self.owns_state(&state)
            && state.is_load(load_id)
        {
            let mut used_fallback = false;
            if let Some((session, spec, output_summary, skipped)) = reopened {
                used_fallback = skipped;
                if let Some(previous) = self.session.replace(session) {
                    previous.sink.stop();
                }
                if was_playing && let Some(active) = self.session.as_ref() {
                    active.sink.play();
                }
                state.sample_rate = spec.sample_rate;
                state.channels = spec.channels;
                state.bits_per_sample = spec.bits_per_sample;
                clear_preload_state(&mut self.preload_token, &mut state, true);
                update_output_state(&mut state, &output_summary);
                session_replaced = true;
            }

            state.position_secs = position;
            state.sink_baseline_secs = 0.0;
            state.seek_position_offset = if used_fallback { position } else { 0.0 };
            state.seek_guard_until =
                (was_playing && !used_fallback).then(|| Instant::now() + Duration::from_millis(50));
            self.eof_retry_pending = eof_retry_after_seek(
                self.eof_retry_pending,
                state.is_playing,
                position,
                duration_secs,
            );
            advance_progress_generation(&mut state);
            self.pending_state_emit = true;
        }
        if session_replaced {
            self.preload_next(false);
        }
    }

    fn handle_timeout(&mut self) {
        if self.pending_state_emit && self.session.is_none() {
            let global_eq_params = Arc::clone(&self.global_eq_params);
            let app_handle = self.app_handle.clone();
            let outcome = publish_with_transition_try_lock(
                &self.inner,
                |state| {
                    advance_progress_sequence(state);
                    Some((
                        playback_state_from_inner(state, state.active_eq_params(&global_eq_params)),
                        playback_signature(state),
                    ))
                },
                |(playback_state, signature)| {
                    let now = publish_command_state(&app_handle, playback_state);
                    (signature.clone(), now)
                },
            );
            match outcome {
                PeriodicPublish::Published((signature, now)) => {
                    self.last_emit_sig = Some(signature);
                    self.last_progress_emit = now;
                    self.last_media_progress_update = Some(now);
                    self.pending_state_emit = false;
                }
                PeriodicPublish::Busy | PeriodicPublish::Skipped => {
                    self.last_progress_emit = Instant::now();
                }
            }
        }

        let Some(active) = self.session.as_ref() else {
            self.eof_retry_pending = false;
            return;
        };
        let sink_pos = active.sink.get_pos().as_secs_f64();
        self.recover_stalled_output(sink_pos);
        self.deferred_promotion = false;
        let stale_handoff = self.promote_and_preload(sink_pos);
        if !self.deferred_promotion {
            self.check_track_completion(stale_handoff || self.eof_retry_pending);
        }
        self.publish_updates();
    }

    fn clear_preload(&mut self) {
        match self.inner.lock() {
            Ok(mut state) => {
                let owns_state = self.owns_state(&state);
                clear_preload_state(&mut self.preload_token, &mut state, owns_state);
            }
            Err(_) => self.preload_token = None,
        }
    }

    fn recover_stalled_output(&mut self, sink_pos: f64) {
        let Some(load_id) = self.source_load_id else {
            return;
        };
        let Some(AudioSession { sink, .. }) = self.session.as_ref() else {
            return;
        };

        let mut recovery_request = None;
        let now = Instant::now();

        if let Ok(state) = self.inner.lock() {
            let stuck = self.owns_state(&state)
                && state.is_playing
                && state.current_path.is_some()
                && !sink.empty()
                && sink_pos + 0.001 >= self.last_sink_pos
                && sink_pos <= self.last_sink_pos + 0.001
                && state.position_secs + 1.0 < state.duration_secs;

            if stuck {
                let since = self.stalled_since.get_or_insert(now);
                let retry_due = self
                    .last_recovery_attempt
                    .is_none_or(|attempt| now.duration_since(attempt) >= Duration::from_secs(5));
                if retry_due && now.duration_since(*since) >= Duration::from_secs(2) {
                    recovery_request = state.current_path.as_ref().map(|path| {
                        let track = state.current_track.as_ref();
                        SessionRestoreSpec {
                            path: path.clone(),
                            position_secs: state.position_secs,
                            volume: state.volume,
                            gain_db: track.and_then(|track| track.replaygain_track_gain),
                            peak: track.and_then(|track| track.replaygain_track_peak),
                        }
                    });
                    self.last_recovery_attempt = Some(now);
                }
            } else {
                self.stalled_since = None;
                self.last_sink_pos = sink_pos;
            }
        }

        if let Some(recovery_request) = recovery_request {
            let position_secs = recovery_request.position_secs;
            // ponytail: watchdog-based recovery; replace with cpal device events if rodio exposes them here.
            match open_session_at(
                &recovery_request,
                &self.eq_params,
                &self.normalization_params,
            ) {
                Ok((session, spec, output_summary, used_fallback)) => {
                    if playback_debug_enabled() {
                        debug_log_event("audio_thread", "Recovered stalled audio output.");
                    }
                    self.last_sink_pos = if used_fallback { 0.0 } else { position_secs };
                    self.stalled_since = None;
                    let mut session_replaced = false;
                    if let Ok(mut state) = self.inner.lock()
                        && self.owns_state(&state)
                    {
                        if let Some(previous) = self.session.replace(session) {
                            previous.sink.stop();
                        }
                        if let Some(active) = self.session.as_ref() {
                            active.sink.play();
                        }
                        apply_recovered_state(
                            &mut state,
                            &mut self.preload_token,
                            position_secs,
                            spec,
                            &output_summary,
                            used_fallback,
                            Instant::now(),
                        );
                        session_replaced = true;
                    }
                    if session_replaced {
                        self.eof_retry_pending = false;
                        self.preload_next(false);
                    }
                }
                Err(_) => {
                    eprintln!("[AudioPlayer][ERROR] Failed to recover stalled audio output.");
                    self.end_session(load_id);
                }
            }
        }
    }

    fn preload_next(&mut self, hold_until_promotion: bool) {
        if hold_until_promotion {
            let Some(owner) = self.source_ticket else {
                return;
            };
            match held_preload_start(PLAYBACK_TRANSITION_TICKETS.source_state(owner)) {
                HeldPreloadStart::Start => {}
                HeldPreloadStart::DeferPendingPlay => {
                    if self.preload_token.is_none() {
                        self.preload_deferred = true;
                    }
                    return;
                }
                HeldPreloadStart::SkipRevoked => return,
            }
        }
        // Snapshot the candidate and clear any stale preload under the
        // transition lock so alias reconciliation cannot interleave with the
        // queue/player identity check. File open and decoder probing happen
        // outside this lock below.
        let (token, next_track, generation, output) = {
            let Some(_transition) = try_lock_playback_transition() else {
                self.preload_deferred = true;
                return;
            };
            self.preload_deferred = false;
            self.clear_preload();
            let Some(active) = self.session.as_ref() else {
                return;
            };
            let Some(queue_state) = self.app_handle.try_state::<QueueState>() else {
                return;
            };
            let lookup = {
                let Ok(q) = queue_state.0.lock() else {
                    return;
                };
                let Ok(state) = self.inner.lock() else {
                    return;
                };
                lookup_preload_candidate(&q, &state, self.owns_state(&state))
            };
            let (token, next_track, generation) = match lookup {
                PreloadCandidateLookup::Ready {
                    token,
                    track,
                    generation,
                } => (token, *track, generation),
                PreloadCandidateLookup::CursorMismatch => {
                    // The queue handoff may not have completed when this source
                    // was loaded; retry once the runtime observes the new cursor.
                    self.preload_deferred = true;
                    return;
                }
                PreloadCandidateLookup::Unavailable => return,
            };
            if hold_until_promotion {
                token.hold_until_promotion();
            }
            let output = active.output.summary().clone();
            (token, next_track, generation, output)
        };
        let next_eq = preload_eq(&self.app_handle, &self.global_eq_params, &next_track.id);
        let decoded = match decode_preload_track(&next_track, &output) {
            Ok(PreloadDecodeOutcome::Ready(decoded)) => decoded,
            Ok(PreloadDecodeOutcome::Skipped { spec, reason }) => {
                debug_log_event(
                    "audio_thread",
                    &format!("Preload skipped: {reason}; next spec={spec:?}"),
                );
                return;
            }
            Err(_) => {
                eprintln!("[AudioPlayer][ERROR] Failed to preload next track.");
                return;
            }
        };
        // Revalidate the snapshot and install the decoded source under the
        // transition lock so queue edits, seeks, and alias merges are observed
        // atomically with metadata publication.
        let Some(_transition) = try_lock_playback_transition() else {
            self.preload_deferred = true;
            return;
        };
        let Some(queue_state) = self.app_handle.try_state::<QueueState>() else {
            return;
        };
        let Some(active) = self.session.as_ref() else {
            return;
        };
        let Ok(q) = queue_state.0.lock() else {
            self.preload_token = None;
            self.preload_deferred = true;
            return;
        };
        let Ok(mut state) = self.inner.lock() else {
            self.preload_token = None;
            self.preload_deferred = true;
            return;
        };
        let owns_state = self.owns_state(&state);
        let fresh_track = match lookup_preload_candidate(&q, &state, owns_state) {
            PreloadCandidateLookup::Ready {
                token: fresh_token,
                track,
                generation: fresh_generation,
            } if token.is_current()
                && fresh_token.is_current()
                && fresh_generation == generation
                && track.id == next_track.id
                && track.file_path == next_track.file_path
                && track.file_size == next_track.file_size
                && track.file_modified_unix == next_track.file_modified_unix =>
            {
                *track
            }
            PreloadCandidateLookup::Ready { .. } | PreloadCandidateLookup::CursorMismatch => {
                self.preload_deferred = true;
                return;
            }
            PreloadCandidateLookup::Unavailable => return,
        };
        let source_load_id = self.source_load_id;
        // Refresh under the player lock so a save/delete racing with preload
        // decode either updates the mirror before this read or waits for the
        // lock and patches the committed queued EqParams.
        let latest_profile = self
            .app_handle
            .try_state::<Database>()
            .map(|db| db.cached_track_eq_profile(&next_track.id));
        let committed = commit_preload_metadata(
            &q,
            &mut state,
            source_load_id,
            &token,
            generation,
            &fresh_track,
            decoded.spec(),
            Arc::clone(&next_eq),
            latest_profile,
        );
        if committed {
            append_preloaded_source(
                &active.sink,
                &fresh_track,
                decoded,
                &next_eq,
                &self.normalization_params,
                token.clone(),
            );
        }
        settle_preload_commit(
            committed,
            token,
            &mut self.preload_token,
            &mut state,
            owns_state,
            &mut self.preload_deferred,
        );
    }

    fn promote_and_preload(&mut self, sink_pos: f64) -> bool {
        let Some(token) = self.preload_token.clone() else {
            if self.preload_deferred {
                let source_state = self
                    .source_ticket
                    .map_or(SourceOwnership::Revoked, |owner| {
                        PLAYBACK_TRANSITION_TICKETS.source_state(owner)
                    });
                if should_retry_deferred_preload(true, false, source_state)
                    && self.session.is_some()
                {
                    self.preload_deferred = false;
                    self.preload_next(true);
                }
            }
            return false;
        };
        self.preload_deferred = false;
        if !token.is_current() {
            let source_state = self
                .source_ticket
                .map_or(SourceOwnership::Revoked, |owner| {
                    PLAYBACK_TRANSITION_TICKETS.source_state(owner)
                });
            match stale_preload_recovery(source_state) {
                StalePreloadRecovery::DeferPendingPlay => return false,
                StalePreloadRecovery::ClearRevoked => {
                    self.clear_preload();
                    return false;
                }
                StalePreloadRecovery::ReloadHeld => {
                    self.clear_preload();
                    if self.session.is_some() && self.source_ticket.is_some() {
                        self.preload_next(true);
                    }
                    return false;
                }
            }
        }
        if self.session.is_none() || self.source_ticket.is_none() {
            self.clear_preload();
            return false;
        }
        let (Some(active), Some(owner)) = (self.session.as_ref(), self.source_ticket) else {
            return false;
        };
        let source_state = PLAYBACK_TRANSITION_TICKETS.source_state(owner);
        if matches!(source_state, SourceOwnership::PendingPlay)
            && pending_play_preload_action(active.sink.len(), token.is_held_until_promotion())
                == PendingPlayPreloadAction::Hold
        {
            token.hold_until_promotion();
            return false;
        }
        if active.sink.len() != 1 {
            return false;
        }
        let Some(queue) = self.app_handle.try_state::<QueueState>() else {
            return false;
        };
        let Some(transition) = try_lock_playback_transition() else {
            self.deferred_promotion = true;
            return false;
        };
        let (promoted, ended, reload_preload) = {
            let (Ok(mut q), Ok(mut state)) = (queue.0.lock(), self.inner.lock()) else {
                return false;
            };
            let owns_state = self.owns_state(&state);
            let already_held = token.is_held_until_promotion();
            let handoff = classify_preload_handoff(
                token.is_current(),
                owns_state,
                state.is_playing,
                state.queued_track.is_some(),
                PLAYBACK_TRANSITION_TICKETS.source_state(owner),
            );
            let handoff = resolve_preload_handoff_for_pending_play(
                handoff,
                token.is_current(),
                active.sink.len(),
                already_held,
            );
            if handoff == PreloadHandoff::PendingPlay && token.is_current() {
                token.hold_until_promotion();
            }
            let PreloadHandoffOutcome {
                promoted,
                ended,
                reload_preload,
            } = apply_preload_handoff(
                handoff,
                token,
                &mut q,
                &mut self.preload_token,
                &mut state,
                sink_pos,
                owns_state,
            );
            let active_eq = if promoted.is_some() {
                state.active_track_eq.clone()
            } else {
                None
            };
            clear_eof_retry_after_promotion(&mut self.eof_retry_pending, promoted.is_some());
            if promoted.is_some() {
                self.source_load_id = Some(state.load_id);
            }
            if ended && !active.sink.empty() {
                active.sink.stop();
            }
            (
                promoted.map(|(track_id, payload)| (track_id, active_eq, payload)),
                ended,
                reload_preload,
            )
        };

        if let Some((track_id, active_eq, payload)) = promoted {
            self.eq_params = active_eq.unwrap_or_else(|| Arc::clone(&self.global_eq_params));
            finish_gapless_promotion(transition, || {
                emit_queue_position_changed(&self.app_handle, &payload);
                // Record history before releasing the transition lock so an
                // alias merge cannot install aliases between promotion and the
                // play record and then fail to roll them back in time.
                record_play(&self.app_handle, &track_id);
            });
            self.pending_state_emit = true;
            self.preload_next(false);
            false
        } else {
            drop(transition);
            if reload_preload {
                let source_owned = self.source_ticket.is_some_and(|owner| {
                    matches!(
                        PLAYBACK_TRANSITION_TICKETS.source_state(owner),
                        SourceOwnership::Owned(_)
                    )
                });
                if self.session.is_some() && source_owned {
                    self.preload_next(true);
                }
            }
            ended
        }
    }

    fn check_track_completion(&mut self, should_emit_ended: bool) {
        let source_load_id = self.source_load_id;
        let Some(AudioSession { sink, .. }) = self.session.as_mut() else {
            return;
        };
        // Check if the sink has finished playing its current track
        let mut track_ended = sink.empty();

        // Failsafe: if rodio doesn't report empty, but we've exceeded duration by 1s
        if let Ok(state) = self.inner.lock()
            && state.is_owned_by(source_load_id)
            && !track_ended
            && state.is_playing
            && state.duration_secs > 0.0
            && state.position_secs >= state.duration_secs + 1.0
        {
            track_ended = true;
        }

        if !track_ended {
            if let Ok(mut state) = self.inner.lock()
                && state.is_owned_by(source_load_id)
                && state.is_playing
            {
                update_position_from_sink(&mut state, sink.get_pos().as_secs_f64(), Instant::now());
            }
            if !should_emit_ended {
                return;
            }
        }

        let resolution =
            resolve_natural_eof(&self.inner, source_load_id, should_emit_ended, || {
                let (Some(player), Some(queue), Some(db), Some(ticket)) = (
                    self.app_handle.try_state::<AudioPlayer>(),
                    self.app_handle.try_state::<QueueState>(),
                    self.app_handle.try_state::<Database>(),
                    self.source_ticket,
                ) else {
                    return Ok(AdvanceOutcome::Revoked);
                };
                crate::playback::advance::advance_to_next_from_source(
                    &self.app_handle,
                    &player,
                    &queue,
                    &db,
                    ticket,
                )
            });
        match resolution {
            Ok(resolution) => {
                let is_playing = self
                    .inner
                    .lock()
                    .map(|state| state.is_playing)
                    .unwrap_or(false);
                self.eof_retry_pending =
                    self.session.is_some() && eof_retry_needed(resolution, is_playing);
                if resolution.releases_output() {
                    self.release_after_track_end = true;
                    self.pending_state_emit = true;
                }
            }
            Err(_) => eprintln!("[AudioPlayer][ERROR] Automatic track advance failed."),
        }
    }

    fn publish_updates(&mut self) {
        enum RuntimeUpdate {
            State {
                playback_state: Box<PlaybackState>,
                signature: PlaybackSignature,
                now: Instant,
            },
            Progress(PlaybackProgressPayload),
        }
        struct PublishedUpdate {
            signature: Option<PlaybackSignature>,
            state_now: Option<Instant>,
            progress_event_at: Instant,
            media_progress_update: Option<Instant>,
        }

        let app_handle = self.app_handle.clone();
        let global_eq_params = Arc::clone(&self.global_eq_params);
        let pending_state_emit = self.pending_state_emit;
        let prior_emit_sig = self.last_emit_sig.clone();
        let last_progress_emit = self.last_progress_emit;
        let last_progress_event = self.last_progress_event;
        let last_media_progress_update = self.last_media_progress_update;
        let outcome = publish_with_transition_try_lock(
            &self.inner,
            |state| {
                let sig = playback_signature(state);
                let changed = pending_state_emit || prior_emit_sig.as_ref() != Some(&sig);
                let now = Instant::now();
                let since_last = now.duration_since(last_progress_emit);
                let min_elapsed = since_last >= PLAYBACK_STATE_MIN_INTERVAL;
                let progress_due =
                    playback_progress_due(last_progress_event, now, state.is_playing);
                if min_elapsed && changed {
                    advance_progress_sequence(state);
                    Some(RuntimeUpdate::State {
                        playback_state: Box::new(playback_state_from_inner(
                            state,
                            state.active_eq_params(&global_eq_params),
                        )),
                        signature: sig,
                        now,
                    })
                } else if progress_due {
                    advance_progress_sequence(state);
                    Some(RuntimeUpdate::Progress(PlaybackProgressPayload {
                        position_secs: state.position_secs,
                        duration_secs: state.duration_secs,
                        generation: state.progress_generation,
                        sequence: state.progress_sequence,
                    }))
                } else {
                    None
                }
            },
            |update| match update {
                RuntimeUpdate::State {
                    playback_state,
                    signature,
                    now,
                } => {
                    let state_changed =
                        pending_state_emit || prior_emit_sig.as_ref() != Some(signature);
                    let frontend_visible = app_handle
                        .try_state::<FrontendVisible>()
                        .is_none_or(|state| state.0.load(std::sync::atomic::Ordering::Relaxed));
                    if state_changed || frontend_visible {
                        let mut playback_state = (**playback_state).clone();
                        emit_playback_state(&app_handle, &mut playback_state);
                        let progress = PlaybackProgressPayload {
                            position_secs: playback_state.position_secs,
                            duration_secs: playback_state.duration_secs,
                            generation: playback_state.progress_generation,
                            sequence: playback_state.progress_sequence,
                        };
                        app_handle
                            .emit("playback-progress", &progress)
                            .unwrap_or_else(|_error| {
                                eprintln!("[AudioPlayer][ERROR] Failed to emit playback-progress.");
                            });
                    }

                    let mut media_progress_update = last_media_progress_update;
                    if let Some(controls_state) =
                        app_handle.try_state::<Mutex<souvlaki::MediaControls>>()
                        && let Ok(mut controls) = controls_state.lock()
                    {
                        if media_progress_due(media_progress_update, *now, state_changed) {
                            let progress = Some(souvlaki::MediaPosition(Duration::from_secs_f64(
                                playback_state.position_secs.max(0.0),
                            )));
                            let playback = if playback_state.is_playing {
                                souvlaki::MediaPlayback::Playing { progress }
                            } else if playback_state.current_track.is_some() {
                                souvlaki::MediaPlayback::Paused { progress }
                            } else {
                                souvlaki::MediaPlayback::Stopped
                            };
                            if let Err(_error) = controls.set_playback(playback) {
                                eprintln!(
                                    "[AudioPlayer][ERROR] Failed to update media playback state."
                                );
                            }
                            media_progress_update = Some(*now);
                        }

                        let track_changed = prior_emit_sig.as_ref().and_then(|sig| sig.1.as_ref())
                            != playback_state.current_track.as_ref().map(|track| &track.id);
                        if track_changed || prior_emit_sig.is_none() {
                            if let Some(ref track) = playback_state.current_track {
                                let cover_url = mpris_cover_url(&app_handle, track);
                                let metadata = souvlaki::MediaMetadata {
                                    title: Some(&track.title),
                                    artist: Some(&track.artist),
                                    album: Some(&track.album),
                                    cover_url: cover_url.as_deref(),
                                    duration: Some(Duration::from_secs_f64(
                                        track.duration_secs.max(0.0),
                                    )),
                                };
                                if let Err(_error) = controls.set_metadata(metadata) {
                                    eprintln!(
                                        "[AudioPlayer][ERROR] Failed to update media metadata."
                                    );
                                }
                            } else if let Err(_error) =
                                controls.set_metadata(souvlaki::MediaMetadata::default())
                            {
                                eprintln!("[AudioPlayer][ERROR] Failed to clear media metadata.");
                            }
                        }
                    }
                    PublishedUpdate {
                        signature: Some(signature.clone()),
                        state_now: Some(*now),
                        progress_event_at: *now,
                        media_progress_update,
                    }
                }
                RuntimeUpdate::Progress(progress) => {
                    let now = Instant::now();
                    let mut media_progress_update = last_media_progress_update;
                    publish_progress_update(&app_handle, progress, &mut media_progress_update, now);
                    PublishedUpdate {
                        signature: None,
                        state_now: None,
                        progress_event_at: now,
                        media_progress_update,
                    }
                }
            },
        );
        match outcome {
            PeriodicPublish::Published(published) => {
                if let Some(signature) = published.signature {
                    self.last_emit_sig = Some(signature);
                    self.pending_state_emit = false;
                }
                if let Some(now) = published.state_now {
                    self.last_progress_emit = now;
                }
                self.last_progress_event = published.progress_event_at;
                self.last_media_progress_update = published.media_progress_update;
            }
            PeriodicPublish::Busy => {
                if pending_state_emit {
                    self.last_progress_emit = Instant::now();
                }
            }
            PeriodicPublish::Skipped => {}
        }
    }
}

fn preload_eq(
    app_handle: &AppHandle,
    global_eq_params: &Arc<EqParams>,
    track_id: &str,
) -> Arc<EqParams> {
    // The mirror stores Copy profiles pre-resolved on command/load threads, so
    // preload only takes the short read lock and never touches SQLite or
    // clones the variable-length override. A fresh EqParams Arc remains
    // necessary because each queued source owns an independent mutable block.
    let profile = app_handle
        .try_state::<Database>()
        .and_then(|db| db.cached_track_eq_profile(track_id));
    track_eq_for_profile(global_eq_params, profile)
}

fn track_eq_for_source(
    global_eq_params: &Arc<EqParams>,
    track_eq_override: Option<&TrackEqOverride>,
) -> Arc<EqParams> {
    let profile = track_eq_override.map(|override_| {
        TrackEqProfile::from_slice(override_.enabled, override_.preamp_db, &override_.gains)
    });
    track_eq_for_profile(global_eq_params, profile)
}

fn track_eq_for_profile(
    global_eq_params: &Arc<EqParams>,
    profile: Option<TrackEqProfile>,
) -> Arc<EqParams> {
    let eq_params = Arc::new(EqParams::for_track(global_eq_params.clone()));
    if let Some(profile) = profile {
        eq_params.set_track_override(Some(profile));
    }
    eq_params
}

#[cfg(test)]
mod track_eq_load_tests {
    use super::track_eq_for_source;
    use crate::audio::eq::{BAND_COUNT, EqParams};
    use crate::models::TrackEqOverride;
    use std::sync::Arc;

    fn track_override() -> TrackEqOverride {
        TrackEqOverride {
            track_id: "track-2".to_string(),
            enabled: true,
            preamp_db: -2.5,
            gains: vec![1.0, -1.0],
            updated_at: "test".to_string(),
        }
    }

    #[test]
    fn track_override_is_applied_to_eq_before_source_construction() {
        let global = Arc::new(EqParams::new());
        global.set(false, 3.0, [0.5; BAND_COUNT]);
        let effective = track_eq_for_source(&global, Some(&track_override()));

        let snapshot = effective.snapshot();
        assert!(snapshot.enabled);
        assert_eq!(snapshot.preamp_db, -2.5);
        assert_eq!(snapshot.gains_db[0], 1.0);
        assert_eq!(snapshot.gains_db[1], -1.0);
        assert!(snapshot.gains_db[2..].iter().all(|gain| *gain == 0.0));
    }

    #[test]
    fn a_track_without_override_uses_the_latest_global_eq_snapshot() {
        let global = Arc::new(EqParams::new());
        let effective = track_eq_for_source(&global, None);
        global.set(true, 1.5, [2.0; BAND_COUNT]);

        let snapshot = effective.snapshot();
        assert!(snapshot.enabled);
        assert_eq!(snapshot.preamp_db, 1.5);
        assert_eq!(snapshot.gains_db, [2.0; BAND_COUNT]);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        pending_state_emit_due, progress_publication_due, refresh_state_progress_for_publication,
        update_position_from_sink_fields,
    };
    use crate::audio::player::{AudioPlayer, LoadId, initial_inner_state, test_track};
    use crate::playback::preferences::PlaybackPreferences;
    use crate::playback::queue::{PlaybackQueue, QueueState};
    use std::time::{Duration, Instant};

    #[test]
    fn gapless_handoff_moves_cursor_and_player_only_for_the_decoded_occurrence() {
        let mut queue = PlaybackQueue::new();
        let first = test_track("A", 10.0);
        let second = test_track("B", 20.0);
        queue.replace(vec![first.clone(), second.clone(), second.clone()]);
        let mut state = initial_inner_state(&PlaybackPreferences::default());
        state.current_track = Some(first);
        state.load_id = LoadId::new(10);
        let stage_next =
            |queue: &PlaybackQueue, state: &mut crate::audio::player::AudioPlayerInner| {
                let (token, track) = queue.preload_candidate().unwrap();
                state.queued_track = Some(track.clone());
                state.queued_path = Some(track.file_path.clone());
                token
            };

        let stale = stage_next(&queue, &mut state);
        queue.remove(1); // The same track ID now refers to a different queue occurrence.
        assert!(
            state
                .commit_gapless_handoff(&mut queue, stale, 2.0)
                .is_none()
        );
        assert_eq!(queue.get_current_index(), Some(0));
        assert_eq!(state.current_track.as_ref().unwrap().id, "A");
        assert_eq!(state.load_id, LoadId::new(10));

        let fresh = stage_next(&queue, &mut state);
        let promoted_eq = std::sync::Arc::new(crate::audio::eq::EqParams::new());
        state.queued_track_eq = Some(std::sync::Arc::clone(&promoted_eq));
        assert_eq!(
            state
                .commit_gapless_handoff(&mut queue, fresh, 2.0)
                .as_deref(),
            Some("B")
        );
        assert!(
            state
                .active_track_eq
                .as_ref()
                .is_some_and(|eq| std::sync::Arc::ptr_eq(eq, &promoted_eq))
        );
        assert!(state.queued_track_eq.is_none());
        assert_eq!(queue.get_current_index(), Some(1));
        assert_eq!(state.current_track.as_ref().unwrap().id, "B");
        assert_eq!(
            state.current_path.as_deref(),
            Some(second.file_path.as_str())
        );
        assert_eq!(state.load_id, LoadId::new(11));
        assert!(state.queued_track.is_none());
    }

    #[test]
    fn metadata_only_refresh_still_commits_the_preloaded_gapless_occurrence() {
        let mut queue = PlaybackQueue::new();
        let first = test_track("A", 10.0);
        let second = test_track("B", 20.0);
        queue.replace(vec![first.clone(), second.clone()]);
        let mut state = initial_inner_state(&PlaybackPreferences::default());
        state.current_track = Some(first);
        let (token, _) = queue.preload_candidate().unwrap();
        state.queued_track = Some(second.clone());
        state.queued_path = Some(second.file_path.clone());

        let mut updated = second;
        updated.title = "Edited B".to_string();
        updated.replaygain_track_gain = Some(-2.0);
        assert!(queue.refresh_track_metadata(&[updated]));

        assert_eq!(
            state
                .commit_gapless_handoff(&mut queue, token, 2.0)
                .as_deref(),
            Some("B")
        );
    }

    #[test]
    fn queued_commands_cannot_starve_a_due_state_publication() {
        let last_emit = Instant::now();
        assert!(!pending_state_emit_due(
            true,
            last_emit,
            last_emit + Duration::from_millis(49)
        ));
        assert!(pending_state_emit_due(
            true,
            last_emit,
            last_emit + Duration::from_millis(50)
        ));
        assert!(!pending_state_emit_due(
            false,
            last_emit,
            last_emit + Duration::from_secs(1)
        ));
    }

    #[test]
    fn continuous_ready_commands_cannot_starve_progress_publication() {
        let (tx, rx) = std::sync::mpsc::channel();
        let start = Instant::now();
        let mut last_progress = start;
        let mut published_at = Vec::new();

        // Keep the receiver ready on every outer-loop iteration. This exercises
        // the production deadline predicate before a nonblocking command read.
        for elapsed_ms in (25..=300).step_by(25) {
            tx.send(()).unwrap();
            let now = start + Duration::from_millis(elapsed_ms);
            if progress_publication_due(true, true, last_progress, now) {
                published_at.push(elapsed_ms);
                last_progress = now;
            }
            assert!(rx.try_recv().is_ok());
        }

        assert_eq!(published_at, [100, 200, 300]);
        assert!(!progress_publication_due(
            true,
            false,
            last_progress,
            start + Duration::from_millis(300)
        ));
    }

    #[test]
    fn coalesced_state_publications_sample_position_during_continuous_commands() {
        let (tx, rx) = std::sync::mpsc::channel();
        let start = Instant::now();
        let mut last_state_emit = start;
        let mut last_progress_event = start;
        let mut position_secs = 0.0;
        let mut seek_guard_until = None;
        let mut published_positions = Vec::new();

        // A control command stays ready every 25 ms. Coalesced playback-state
        // events also carry playback-progress, so they must sample the sink
        // before resetting the independent progress deadline.
        for elapsed_ms in (25..=300).step_by(25) {
            tx.send(()).unwrap();
            let now = start + Duration::from_millis(elapsed_ms);
            if pending_state_emit_due(true, last_state_emit, now) {
                let sink_position_secs = elapsed_ms as f64 / 1000.0;
                let sampled = refresh_state_progress_for_publication(
                    true,
                    Some(sink_position_secs),
                    &mut last_progress_event,
                    now,
                    |sink_position| {
                        update_position_from_sink_fields(
                            &mut position_secs,
                            0.0,
                            0.0,
                            &mut seek_guard_until,
                            sink_position,
                            now,
                        );
                    },
                );
                assert!(sampled);
                last_state_emit = now;
                published_positions.push(position_secs);
            }
            assert!(rx.try_recv().is_ok());
        }

        assert_eq!(published_positions.len(), 6);
        for (actual, expected) in published_positions
            .iter()
            .zip([0.05_f64, 0.10, 0.15, 0.20, 0.25, 0.30])
        {
            assert!((actual - expected).abs() < 1e-9);
        }
        assert!(!progress_publication_due(
            true,
            true,
            last_progress_event,
            start + Duration::from_millis(300)
        ));
    }

    fn staged_preload_state(
        tracks: Vec<crate::models::Track>,
    ) -> (
        std::sync::Arc<std::sync::Mutex<PlaybackQueue>>,
        std::sync::Arc<std::sync::Mutex<crate::audio::player::AudioPlayerInner>>,
        crate::playback::queue::PreloadToken,
    ) {
        let mut queue = PlaybackQueue::new();
        queue.replace(tracks);
        let (token, next) = queue.preload_candidate().unwrap();
        let current = queue.current().unwrap().clone();
        let mut state = initial_inner_state(&PlaybackPreferences::default());
        state.current_track = Some(current);
        state.is_playing = true;
        state.queued_track = Some(next.clone());
        state.queued_path = Some(next.file_path.clone());
        (
            std::sync::Arc::new(std::sync::Mutex::new(queue)),
            std::sync::Arc::new(std::sync::Mutex::new(state)),
            token,
        )
    }

    #[test]
    fn concurrent_queue_edit_before_preload_commit_rejects_the_stale_handoff() {
        use std::sync::{Arc, Barrier};
        use std::thread;

        let (queue, state, token) = staged_preload_state(vec![
            test_track("A", 10.0),
            test_track("B", 20.0),
            test_track("C", 30.0),
        ]);
        let barrier = Arc::new(Barrier::new(2));
        let (edited_tx, edited_rx) = std::sync::mpsc::channel();
        let (commit_tx, commit_rx) = std::sync::mpsc::channel();

        let edit_queue = Arc::clone(&queue);
        let edit_barrier = Arc::clone(&barrier);
        let edit = thread::spawn(move || {
            edit_barrier.wait();
            edit_queue.lock().unwrap().remove(1);
            edited_tx.send(()).unwrap();
        });

        let commit_queue = Arc::clone(&queue);
        let commit_state = Arc::clone(&state);
        let commit_token = token.clone();
        let commit_barrier = Arc::clone(&barrier);
        let commit = thread::spawn(move || {
            commit_barrier.wait();
            edited_rx.recv().unwrap();
            let mut queue = commit_queue.lock().unwrap();
            let mut state = commit_state.lock().unwrap();
            commit_tx
                .send(state.commit_gapless_handoff(&mut queue, commit_token, 2.0))
                .unwrap();
        });

        edit.join().unwrap();
        commit.join().unwrap();
        assert_eq!(commit_rx.recv().unwrap(), None);
        assert_eq!(
            state.lock().unwrap().current_track.as_ref().unwrap().id,
            "A"
        );
        assert_eq!(queue.lock().unwrap().get_current_index(), Some(0));
        assert!(!token.is_current());
    }

    #[test]
    fn concurrent_preload_commit_before_queue_edit_promotes_once_then_invalidates() {
        use std::sync::{Arc, Barrier};
        use std::thread;

        let (queue, state, token) = staged_preload_state(vec![
            test_track("A", 10.0),
            test_track("B", 20.0),
            test_track("C", 30.0),
        ]);
        let barrier = Arc::new(Barrier::new(2));
        let (committed_tx, committed_rx) = std::sync::mpsc::channel();
        let (edit_tx, edit_rx) = std::sync::mpsc::channel();

        let commit_queue = Arc::clone(&queue);
        let commit_state = Arc::clone(&state);
        let commit_token = token.clone();
        let commit_barrier = Arc::clone(&barrier);
        let commit = thread::spawn(move || {
            commit_barrier.wait();
            let mut queue = commit_queue.lock().unwrap();
            let mut state = commit_state.lock().unwrap();
            committed_tx
                .send(state.commit_gapless_handoff(&mut queue, commit_token, 2.0))
                .unwrap();
        });

        let edit_queue = Arc::clone(&queue);
        let edit_barrier = Arc::clone(&barrier);
        let edit = thread::spawn(move || {
            edit_barrier.wait();
            committed_rx.recv().unwrap();
            edit_queue.lock().unwrap().remove(2);
            edit_tx.send(()).unwrap();
        });

        commit.join().unwrap();
        edit.join().unwrap();
        edit_rx.recv().unwrap();
        assert_eq!(
            state.lock().unwrap().current_track.as_ref().unwrap().id,
            "B"
        );
        assert_eq!(queue.lock().unwrap().get_current_index(), Some(1));
        assert!(!token.is_current());
    }

    fn staged_decode_candidate(
        tracks: Vec<crate::models::Track>,
    ) -> (
        std::sync::Arc<std::sync::Mutex<PlaybackQueue>>,
        std::sync::Arc<std::sync::Mutex<crate::audio::player::AudioPlayerInner>>,
        crate::playback::queue::PreloadToken,
        crate::models::Track,
        u64,
        LoadId,
    ) {
        let mut queue = PlaybackQueue::new();
        queue.replace(tracks);
        let (token, next) = queue.preload_candidate().unwrap();
        let current = queue.current().unwrap().clone();
        let mut state = initial_inner_state(&PlaybackPreferences::default());
        let source_load_id = LoadId::new(10);
        state.load_id = source_load_id;
        state.current_track = Some(current);
        state.is_playing = true;
        state.progress_generation = 7;
        let decoded_track = next.clone();
        (
            std::sync::Arc::new(std::sync::Mutex::new(queue)),
            std::sync::Arc::new(std::sync::Mutex::new(state)),
            token,
            decoded_track,
            7,
            source_load_id,
        )
    }

    #[test]
    fn eof_defers_for_pending_play_and_retries_after_failed_or_cancelled_play() {
        fn run(cancel_with_queue_edit: bool) {
            use super::{NaturalEofDisposition, natural_eof_disposition};
            use crate::playback::transition::PlaybackTransitionTickets;
            use std::sync::{Arc, Barrier, mpsc};
            use std::thread;

            let tickets = Arc::new(PlaybackTransitionTickets::default());
            let source = tickets.issue_play();
            tickets.commit_source(source);
            let barrier = Arc::new(Barrier::new(2));
            let (pending_issued_tx, pending_issued_rx) = mpsc::channel();
            let (eof_checked_tx, eof_checked_rx) = mpsc::channel();
            let (play_resolved_tx, play_resolved_rx) = mpsc::channel();
            let (result_tx, result_rx) = mpsc::channel();

            let eof_tickets = Arc::clone(&tickets);
            let eof_barrier = Arc::clone(&barrier);
            let eof = thread::spawn(move || {
                eof_barrier.wait();
                pending_issued_rx.recv().unwrap();
                let first = natural_eof_disposition(eof_tickets.source_state(source));
                eof_checked_tx.send(()).unwrap();
                play_resolved_rx.recv().unwrap();
                let second = natural_eof_disposition(eof_tickets.source_state(source));
                result_tx.send((first, second)).unwrap();
            });

            let play_tickets = Arc::clone(&tickets);
            let play_barrier = Arc::clone(&barrier);
            let play = thread::spawn(move || {
                play_barrier.wait();
                let pending = play_tickets.issue_play();
                pending_issued_tx.send(()).unwrap();
                eof_checked_rx.recv().unwrap();
                if cancel_with_queue_edit {
                    play_tickets.issue_queue_edit();
                } else {
                    play_tickets.abandon_play(pending);
                }
                play_resolved_tx.send(()).unwrap();
            });

            eof.join().unwrap();
            play.join().unwrap();
            assert_eq!(
                result_rx.recv().unwrap(),
                (
                    NaturalEofDisposition::DeferForPendingPlay,
                    NaturalEofDisposition::Advance
                )
            );
        }

        run(false);
        run(true);
    }

    #[test]
    fn concurrent_queue_edit_after_preload_precheck_keeps_current_source_playing() {
        let _serial = crate::playback::transition::serialize_playback_transition_test();
        use super::{PreloadHandoff, classify_preload_handoff};
        use crate::playback::transition::{
            PlaybackTransitionTickets, SourceOwnership, lock_playback_transition,
        };
        use std::sync::{Arc, Barrier, mpsc};
        use std::thread;

        let (queue, state, token) = staged_preload_state(vec![
            test_track("A", 10.0),
            test_track("B", 20.0),
            test_track("C", 30.0),
        ]);
        let tickets = Arc::new(PlaybackTransitionTickets::default());
        let source = tickets.issue_play();
        tickets.commit_source(source);
        let barrier = Arc::new(Barrier::new(2));
        let (prechecked_tx, prechecked_rx) = mpsc::channel();
        let (edited_tx, edited_rx) = mpsc::channel();
        let (handoff_tx, handoff_rx) = mpsc::channel();

        let promote_queue = Arc::clone(&queue);
        let promote_state = Arc::clone(&state);
        let promote_tickets = Arc::clone(&tickets);
        let promote_token = token.clone();
        let promote_barrier = Arc::clone(&barrier);
        let promote = thread::spawn(move || {
            promote_barrier.wait();
            assert!(promote_token.is_current());
            prechecked_tx.send(()).unwrap();
            edited_rx.recv().unwrap();
            let _transition = lock_playback_transition().unwrap();
            let _queue = promote_queue.lock().unwrap();
            let state = promote_state.lock().unwrap();
            let handoff = classify_preload_handoff(
                promote_token.is_current(),
                true,
                state.is_playing,
                state.queued_track.is_some(),
                promote_tickets.source_state(source),
            );
            handoff_tx.send(handoff).unwrap();
        });

        let edit_queue = Arc::clone(&queue);
        let edit_barrier = Arc::clone(&barrier);
        let edit = thread::spawn(move || {
            edit_barrier.wait();
            prechecked_rx.recv().unwrap();
            edit_queue.lock().unwrap().remove(1);
            edited_tx.send(()).unwrap();
        });

        promote.join().unwrap();
        edit.join().unwrap();
        assert_eq!(handoff_rx.recv().unwrap(), PreloadHandoff::StalePreload);
        let state = state.lock().unwrap();
        assert!(state.is_playing);
        assert_eq!(state.current_track.as_ref().unwrap().id, "A");
        assert!(!token.is_current());
        assert!(matches!(
            tickets.source_state(source),
            SourceOwnership::Owned(_)
        ));
    }

    #[test]
    fn preload_handoff_defers_for_pending_play_and_revokes_only_on_stop() {
        use super::{PreloadHandoff, classify_preload_handoff};
        use crate::playback::transition::PlaybackTransitionTickets;

        let tickets = PlaybackTransitionTickets::default();
        let source = tickets.issue_play();
        tickets.commit_source(source);
        let pending = tickets.issue_play();
        assert_eq!(
            classify_preload_handoff(true, true, true, true, tickets.source_state(source)),
            PreloadHandoff::PendingPlay
        );
        tickets.abandon_play(pending);
        assert_eq!(
            classify_preload_handoff(true, true, true, true, tickets.source_state(source)),
            PreloadHandoff::Commit
        );
        tickets.issue_stop();
        assert_eq!(
            classify_preload_handoff(true, true, true, true, tickets.source_state(source)),
            PreloadHandoff::Revoked
        );
    }

    #[test]
    fn stale_preload_handoff_defers_pending_play_and_revokes_after_stop() {
        use super::{PreloadHandoff, classify_preload_handoff};
        use crate::playback::transition::PlaybackTransitionTickets;

        let tickets = PlaybackTransitionTickets::default();
        let source = tickets.issue_play();
        tickets.commit_source(source);
        let pending = tickets.issue_play();
        assert_eq!(
            classify_preload_handoff(false, true, true, true, tickets.source_state(source)),
            PreloadHandoff::PendingPlay
        );
        tickets.abandon_play(pending);
        assert_eq!(
            classify_preload_handoff(false, true, true, true, tickets.source_state(source)),
            PreloadHandoff::StalePreload
        );
        tickets.issue_stop();
        assert_eq!(
            classify_preload_handoff(false, true, true, true, tickets.source_state(source)),
            PreloadHandoff::Revoked
        );
    }

    #[test]
    fn early_stale_preload_recovery_defers_pending_play_and_clears_revoked() {
        use super::{StalePreloadRecovery, stale_preload_recovery};
        use crate::playback::transition::PlaybackTransitionTickets;

        let tickets = PlaybackTransitionTickets::default();
        let source = tickets.issue_play();
        tickets.commit_source(source);
        let pending = tickets.issue_play();
        assert_eq!(
            stale_preload_recovery(tickets.source_state(source)),
            StalePreloadRecovery::DeferPendingPlay
        );
        tickets.abandon_play(pending);
        assert_eq!(
            stale_preload_recovery(tickets.source_state(source)),
            StalePreloadRecovery::ReloadHeld
        );
        tickets.issue_stop();
        assert_eq!(
            stale_preload_recovery(tickets.source_state(source)),
            StalePreloadRecovery::ClearRevoked
        );
    }

    #[test]
    fn concurrent_stop_during_preload_decode_rejects_stale_queued_metadata() {
        use super::commit_preload_metadata;
        use crate::audio::session::DecodedTrackSpec;
        use std::sync::{Arc, Barrier, mpsc};
        use std::thread;

        let spec = DecodedTrackSpec {
            sample_rate: 48_000,
            channels: 2,
            bits_per_sample: Some(16),
        };
        let (queue, state, token, decoded_track, generation, source_load_id) =
            staged_decode_candidate(vec![test_track("A", 10.0), test_track("B", 20.0)]);
        let barrier = Arc::new(Barrier::new(2));
        let (decode_started_tx, decode_started_rx) = mpsc::channel();
        let (stop_done_tx, stop_done_rx) = mpsc::channel();
        let (committed_tx, committed_rx) = mpsc::channel();

        let decode_queue = Arc::clone(&queue);
        let decode_state = Arc::clone(&state);
        let decode_token = token.clone();
        let decode_barrier = Arc::clone(&barrier);
        let decode = thread::spawn(move || {
            decode_barrier.wait();
            decode_started_tx.send(()).unwrap();
            stop_done_rx.recv().unwrap();
            let queue = decode_queue.lock().unwrap();
            let mut state = decode_state.lock().unwrap();
            let committed = commit_preload_metadata(
                &queue,
                &mut state,
                Some(source_load_id),
                &decode_token,
                generation,
                &decoded_track,
                spec,
                Arc::new(crate::audio::eq::EqParams::new()),
                None,
            );
            committed_tx.send(committed).unwrap();
        });

        let stop_state = Arc::clone(&state);
        let stop_barrier = Arc::clone(&barrier);
        let stop = thread::spawn(move || {
            stop_barrier.wait();
            decode_started_rx.recv().unwrap();
            {
                let mut state = stop_state.lock().unwrap();
                state.load_id = state.load_id.next();
            }
            stop_done_tx.send(()).unwrap();
        });

        decode.join().unwrap();
        stop.join().unwrap();
        assert!(!committed_rx.recv().unwrap());
        let state = state.lock().unwrap();
        assert_eq!(state.progress_generation, generation);
        assert!(state.queued_track.is_none());
        assert!(state.queued_path.is_none());
        assert!(state.queued_sample_rate.is_none());
        assert!(state.queued_channels.is_none());
        assert!(state.queued_bits_per_sample.is_none());
    }

    #[test]
    fn concurrent_metadata_refresh_during_preload_decode_uses_fresh_metadata() {
        use super::commit_preload_metadata;
        use crate::audio::session::DecodedTrackSpec;
        use std::sync::{Arc, Barrier, mpsc};
        use std::thread;

        let spec = DecodedTrackSpec {
            sample_rate: 44_100,
            channels: 2,
            bits_per_sample: Some(24),
        };
        let (queue, state, token, decoded_track, generation, source_load_id) =
            staged_decode_candidate(vec![test_track("A", 10.0), test_track("B", 20.0)]);
        let barrier = Arc::new(Barrier::new(2));
        let (decode_started_tx, decode_started_rx) = mpsc::channel();
        let (refresh_done_tx, refresh_done_rx) = mpsc::channel();
        let (committed_tx, committed_rx) = mpsc::channel();

        let decode_queue = Arc::clone(&queue);
        let decode_state = Arc::clone(&state);
        let decode_token = token.clone();
        let decode_barrier = Arc::clone(&barrier);
        let decode = thread::spawn(move || {
            decode_barrier.wait();
            decode_started_tx.send(()).unwrap();
            refresh_done_rx.recv().unwrap();
            let queue = decode_queue.lock().unwrap();
            let mut state = decode_state.lock().unwrap();
            let committed = commit_preload_metadata(
                &queue,
                &mut state,
                Some(source_load_id),
                &decode_token,
                generation,
                &decoded_track,
                spec,
                Arc::new(crate::audio::eq::EqParams::new()),
                None,
            );
            committed_tx.send(committed).unwrap();
        });

        let refresh_queue = Arc::clone(&queue);
        let refresh_barrier = Arc::clone(&barrier);
        let refresh = thread::spawn(move || {
            refresh_barrier.wait();
            decode_started_rx.recv().unwrap();
            let mut updated = test_track("B", 20.0);
            updated.title = "Edited B".to_string();
            updated.replaygain_track_gain = Some(-4.5);
            assert!(
                refresh_queue
                    .lock()
                    .unwrap()
                    .refresh_track_metadata(&[updated])
            );
            refresh_done_tx.send(()).unwrap();
        });

        decode.join().unwrap();
        refresh.join().unwrap();
        assert!(committed_rx.recv().unwrap());
        let state = state.lock().unwrap();
        let queued = state.queued_track.as_ref().expect("queued metadata");
        assert_eq!(queued.title, "Edited B");
        assert_eq!(queued.replaygain_track_gain, Some(-4.5));
        assert_eq!(state.queued_path.as_deref(), Some("/music/B.flac"));
        assert_eq!(state.queued_sample_rate, Some(44_100));
        assert_eq!(state.queued_channels, Some(2));
        assert_eq!(state.queued_bits_per_sample, Some(24));
        assert_eq!(state.progress_generation, generation);
    }

    #[test]
    fn preload_commit_applies_eq_profile_saved_or_deleted_during_decode() {
        use super::commit_preload_metadata;
        use crate::audio::eq::{BAND_COUNT, EqParams, TrackEqProfile};
        use crate::audio::session::DecodedTrackSpec;

        let spec = DecodedTrackSpec {
            sample_rate: 48_000,
            channels: 2,
            bits_per_sample: Some(16),
        };
        let (queue, state, token, decoded_track, generation, source_load_id) =
            staged_decode_candidate(vec![test_track("A", 10.0), test_track("B", 20.0)]);
        let global = std::sync::Arc::new(EqParams::new());
        global.set(true, 1.0, [0.5; BAND_COUNT]);
        let track_eq = std::sync::Arc::new(EqParams::for_track(std::sync::Arc::clone(&global)));

        let saved = TrackEqProfile::new(true, -3.0, [1.5; BAND_COUNT]);
        let committed = commit_preload_metadata(
            &queue.lock().unwrap(),
            &mut state.lock().unwrap(),
            Some(source_load_id),
            &token,
            generation,
            &decoded_track,
            spec,
            std::sync::Arc::clone(&track_eq),
            Some(Some(saved)),
        );
        assert!(committed);
        let snapshot = track_eq.snapshot();
        assert!(snapshot.enabled);
        assert_eq!(snapshot.preamp_db, -3.0);
        assert_eq!(snapshot.gains_db, [1.5; BAND_COUNT]);

        let (queue, state, token, decoded_track, generation, source_load_id) =
            staged_decode_candidate(vec![test_track("A", 10.0), test_track("B", 20.0)]);
        let deleted_eq = std::sync::Arc::new(EqParams::for_track(std::sync::Arc::clone(&global)));
        deleted_eq.set_track_override(Some(saved));
        let committed = commit_preload_metadata(
            &queue.lock().unwrap(),
            &mut state.lock().unwrap(),
            Some(source_load_id),
            &token,
            generation,
            &decoded_track,
            spec,
            std::sync::Arc::clone(&deleted_eq),
            Some(None),
        );
        assert!(committed);
        let restored = deleted_eq.snapshot();
        assert!(restored.enabled);
        assert_eq!(restored.preamp_db, 1.0);
        assert_eq!(restored.gains_db, [0.5; BAND_COUNT]);
    }

    #[test]
    fn clearing_preload_state_resets_token_and_queued_metadata_only_for_owned_source() {
        use super::clear_preload_state;

        let mut queue = PlaybackQueue::new();
        queue.replace(vec![test_track("A", 10.0), test_track("B", 20.0)]);
        let (token, next) = queue.preload_candidate().unwrap();
        let mut state = initial_inner_state(&PlaybackPreferences::default());
        state.current_track = Some(test_track("A", 10.0));
        state.queued_track = Some(next.clone());
        state.queued_path = Some(next.file_path.clone());
        state.queued_sample_rate = Some(48_000);
        state.queued_channels = Some(2);
        state.queued_bits_per_sample = Some(16);

        let mut preload_token = Some(token.clone());
        clear_preload_state(&mut preload_token, &mut state, false);
        assert!(preload_token.is_none());
        assert!(state.queued_track.is_some());
        assert!(state.queued_path.is_some());

        let mut preload_token = Some(token);
        clear_preload_state(&mut preload_token, &mut state, true);
        assert!(preload_token.is_none());
        assert!(state.queued_track.is_none());
        assert!(state.queued_path.is_none());
        assert!(state.queued_sample_rate.is_none());
        assert!(state.queued_channels.is_none());
        assert!(state.queued_bits_per_sample.is_none());
    }

    #[test]
    fn stalled_output_recovery_clears_stale_preload_and_restores_playing_state() {
        use super::apply_recovered_state;
        use crate::audio::output::OutputSummary;
        use crate::audio::session::DecodedTrackSpec;

        let mut queue = PlaybackQueue::new();
        queue.replace(vec![test_track("A", 10.0), test_track("B", 20.0)]);
        let (token, next) = queue.preload_candidate().unwrap();
        let mut state = initial_inner_state(&PlaybackPreferences::default());
        state.current_track = Some(test_track("A", 10.0));
        state.is_playing = false;
        state.queued_track = Some(next.clone());
        state.queued_path = Some(next.file_path.clone());
        state.queued_sample_rate = Some(48_000);
        state.queued_channels = Some(2);
        state.queued_bits_per_sample = Some(16);
        let mut preload_token = Some(token);
        let output_summary = OutputSummary {
            sample_rate: 48_000,
            channels: 2,
            sample_format: "f32".to_string(),
            fallback_reason: None,
        };
        let spec = DecodedTrackSpec {
            sample_rate: 44_100,
            channels: 2,
            bits_per_sample: Some(24),
        };

        apply_recovered_state(
            &mut state,
            &mut preload_token,
            12.5,
            spec,
            &output_summary,
            false,
            Instant::now(),
        );

        assert!(preload_token.is_none());
        assert!(state.queued_track.is_none());
        assert!(state.queued_path.is_none());
        assert!(state.queued_sample_rate.is_none());
        assert!(state.queued_channels.is_none());
        assert!(state.queued_bits_per_sample.is_none());
        assert!(state.is_playing);
        assert_eq!(state.position_secs, 12.5);
        assert_eq!(state.sample_rate, 44_100);
        assert_eq!(state.channels, 2);
        assert_eq!(state.bits_per_sample, Some(24));
        assert_eq!(state.output_sample_rate, Some(48_000));
        assert_eq!(state.output_channels, Some(2));
    }

    #[test]
    fn play_issued_between_eof_check_and_advance_defers_without_clearing_session_state() {
        let _serial = crate::playback::transition::serialize_playback_transition_test();
        use super::{NaturalEofResolution, resolve_natural_eof};
        use crate::playback::advance::{AdvanceAttempt, NextTransition, advance_with_tickets};
        use crate::playback::transition::PlaybackTransitionTickets;
        use std::sync::{Arc, Barrier, mpsc};
        use std::thread;

        for cancel_with_queue_edit in [false, true] {
            let load_id = LoadId::new(10);
            let mut state = initial_inner_state(&PlaybackPreferences::default());
            state.load_id = load_id;
            state.current_track = Some(test_track("A", 10.0));
            state.is_playing = true;
            state.position_secs = 9.5;
            state.duration_secs = 10.0;
            let inner = Arc::new(super::TrackedMutex::new(state));

            let tickets = Arc::new(PlaybackTransitionTickets::default());
            let source = tickets.issue_play();
            tickets.commit_source(source);

            let barrier = Arc::new(Barrier::new(2));
            let (checked_tx, checked_rx) = mpsc::channel();
            let (play_issued_tx, play_issued_rx) = mpsc::channel();
            let (first_tx, first_rx) = mpsc::channel();
            let (resolved_tx, resolved_rx) = mpsc::channel();
            let (second_tx, second_rx) = mpsc::channel();

            let eof_inner = Arc::clone(&inner);
            let eof_tickets = Arc::clone(&tickets);
            let eof_barrier = Arc::clone(&barrier);
            let eof = thread::spawn(move || {
                eof_barrier.wait();
                let first = resolve_natural_eof(&eof_inner, Some(load_id), false, || {
                    checked_tx.send(()).unwrap();
                    play_issued_rx.recv().unwrap();
                    let (outcome, _) = advance_with_tickets::<()>(
                        &eof_tickets,
                        NextTransition::Source(source),
                        |_, _| panic!("a pending play must defer before selecting a track"),
                    )?;
                    Ok(outcome)
                })
                .unwrap();
                first_tx.send(first).unwrap();
                resolved_rx.recv().unwrap();
                let second = resolve_natural_eof(&eof_inner, Some(load_id), false, || {
                    let (outcome, _) = advance_with_tickets(
                        &eof_tickets,
                        NextTransition::Source(source),
                        |current, _| {
                            assert!(current());
                            Ok(AdvanceAttempt::Completed(()))
                        },
                    )?;
                    Ok(outcome)
                })
                .unwrap();
                second_tx.send(second).unwrap();
            });

            let play_tickets = Arc::clone(&tickets);
            let play_barrier = Arc::clone(&barrier);
            let play = thread::spawn(move || {
                play_barrier.wait();
                checked_rx.recv().unwrap();
                let pending = play_tickets.issue_play();
                play_issued_tx.send(()).unwrap();
                let first = first_rx.recv().unwrap();
                assert_eq!(first, NaturalEofResolution::Deferred);
                assert!(!first.releases_output());
                if cancel_with_queue_edit {
                    play_tickets.issue_queue_edit();
                } else {
                    play_tickets.abandon_play(pending);
                }
                resolved_tx.send(()).unwrap();
            });

            eof.join().unwrap();
            play.join().unwrap();
            assert_eq!(second_rx.recv().unwrap(), NaturalEofResolution::Advanced);
            let state = inner.lock().unwrap();
            assert!(state.is_playing);
            assert_eq!(state.position_secs, 9.5);
        }
    }

    #[test]
    fn eof_seeing_owned_source_after_play_resolution_keeps_state_and_retries() {
        let _serial = crate::playback::transition::serialize_playback_transition_test();
        use super::{NaturalEofResolution, resolve_natural_eof};
        use crate::playback::advance::{AdvanceAttempt, NextTransition, advance_with_tickets};
        use crate::playback::transition::PlaybackTransitionTickets;

        for cancel_with_queue_edit in [false, true] {
            let load_id = LoadId::new(10);
            let mut state = initial_inner_state(&PlaybackPreferences::default());
            state.load_id = load_id;
            state.current_track = Some(test_track("A", 10.0));
            state.is_playing = true;
            state.position_secs = 9.5;
            state.duration_secs = 10.0;
            let inner = super::TrackedMutex::new(state);

            let tickets = PlaybackTransitionTickets::default();
            let source = tickets.issue_play();
            tickets.commit_source(source);

            let resolution = resolve_natural_eof(&inner, Some(load_id), false, || {
                let (outcome, _) = advance_with_tickets::<()>(
                    &tickets,
                    NextTransition::Source(source),
                    |current, _| {
                        let pending = tickets.issue_play();
                        assert!(!current());
                        if cancel_with_queue_edit {
                            tickets.issue_queue_edit();
                        } else {
                            tickets.abandon_play(pending);
                        }
                        Ok(AdvanceAttempt::Superseded)
                    },
                )?;
                Ok(outcome)
            })
            .unwrap();

            assert_eq!(resolution, NaturalEofResolution::Deferred);
            assert!(!resolution.releases_output());
            let state = inner.lock().unwrap();
            assert!(state.is_playing);
            assert_eq!(state.load_id, load_id);
            assert_eq!(state.current_track.as_ref().unwrap().id, "A");
            assert_eq!(state.position_secs, 9.5);
        }
    }

    #[test]
    fn terminal_eof_marks_state_ended_and_releases_output() {
        use super::{NaturalEofResolution, resolve_natural_eof};
        use crate::playback::advance::AdvanceOutcome;

        let load_id = LoadId::new(10);
        let mut state = initial_inner_state(&PlaybackPreferences::default());
        state.load_id = load_id;
        state.current_track = Some(test_track("A", 10.0));
        state.is_playing = true;
        state.position_secs = 9.5;
        state.duration_secs = 10.0;
        let inner = super::TrackedMutex::new(state);

        let resolution = resolve_natural_eof(&inner, Some(load_id), false, || {
            inner.lock().unwrap().load_id = load_id.next();
            Ok(AdvanceOutcome::Handled)
        })
        .unwrap();

        assert_eq!(resolution, NaturalEofResolution::Handled);
        assert!(resolution.releases_output());
        let state = inner.lock().unwrap();
        assert!(!state.is_playing);
        assert_eq!(state.position_secs, state.duration_secs);
    }

    #[test]
    fn stale_preload_handoff_preserves_current_source_and_requests_repreload() {
        use super::{PreloadHandoff, apply_preload_handoff, classify_preload_handoff};
        use crate::playback::transition::SourceOwnership;

        let mut queue = PlaybackQueue::new();
        queue.replace(vec![
            test_track("A", 10.0),
            test_track("B", 20.0),
            test_track("C", 30.0),
        ]);
        let (token, next) = queue.preload_candidate().unwrap();
        let current = queue.current().unwrap().clone();
        let mut state = initial_inner_state(&PlaybackPreferences::default());
        state.load_id = LoadId::new(10);
        state.current_track = Some(current);
        state.is_playing = true;
        state.queued_track = Some(next.clone());
        state.queued_path = Some(next.file_path.clone());
        let mut preload_token = Some(token.clone());

        queue.remove(1);
        let handoff = classify_preload_handoff(
            token.is_current(),
            true,
            state.is_playing,
            state.queued_track.is_some(),
            SourceOwnership::Owned(crate::playback::transition::PlaybackTransitionTicket::INITIAL),
        );
        assert_eq!(handoff, PreloadHandoff::StalePreload);

        let outcome = apply_preload_handoff(
            handoff,
            token,
            &mut queue,
            &mut preload_token,
            &mut state,
            2.0,
            true,
        );

        assert!(outcome.reload_preload);
        assert!(!outcome.ended);
        assert!(outcome.promoted.is_none());
        assert!(preload_token.is_none());
        assert!(state.is_playing);
        assert_eq!(state.current_track.as_ref().unwrap().id, "A");
        assert!(state.queued_track.is_none());
        assert!(state.queued_path.is_none());
        let (_, candidate) = queue.preload_candidate().expect("edited queue candidate");
        assert_eq!(candidate.id, "C");
    }

    #[test]
    fn held_preload_keeps_token_while_pending_play_defers_retry() {
        use super::{HeldPreloadStart, held_preload_start, should_retry_deferred_preload};
        use crate::playback::transition::PlaybackTransitionTickets;

        let tickets = PlaybackTransitionTickets::default();
        let source = tickets.issue_play();
        tickets.commit_source(source);
        let mut queue = PlaybackQueue::new();
        queue.replace(vec![test_track("A", 10.0), test_track("B", 20.0)]);
        let (token, _) = queue.preload_candidate().unwrap();

        let pending = tickets.issue_play();
        assert_eq!(
            held_preload_start(tickets.source_state(source)),
            HeldPreloadStart::DeferPendingPlay
        );
        assert!(
            token.is_current(),
            "existing held preload must not be cleared"
        );
        assert!(!should_retry_deferred_preload(
            true,
            true,
            tickets.source_state(source)
        ));
        assert!(!should_retry_deferred_preload(
            true,
            false,
            tickets.source_state(source)
        ));

        tickets.abandon_play(pending);
        assert_eq!(
            held_preload_start(tickets.source_state(source)),
            HeldPreloadStart::Start
        );
        assert!(should_retry_deferred_preload(
            true,
            false,
            tickets.source_state(source)
        ));
        assert!(token.is_current());
        assert_eq!(
            queue
                .commit_preloaded_next(token)
                .map(|track| track.id.as_str()),
            Some("B")
        );
    }

    #[test]
    fn pending_play_holds_normal_preload_until_play_resolves() {
        use super::{
            PendingPlayPreloadAction, PreloadHandoff, apply_preload_handoff,
            classify_preload_handoff, pending_play_preload_action,
            resolve_preload_handoff_for_pending_play,
        };
        use crate::playback::queue::PreloadGateState;
        use crate::playback::transition::PlaybackTransitionTickets;

        for cancel_with_queue_edit in [false, true] {
            let mut queue = PlaybackQueue::new();
            queue.replace(vec![test_track("A", 10.0), test_track("B", 20.0)]);
            let (token, next) = queue.preload_candidate().unwrap();
            let current = queue.current().unwrap().clone();
            let mut state = initial_inner_state(&PlaybackPreferences::default());
            state.load_id = LoadId::new(10);
            state.current_track = Some(current);
            state.is_playing = true;
            state.queued_track = Some(next.clone());
            state.queued_path = Some(next.file_path.clone());
            let mut preload_token = Some(token.clone());
            let tickets = PlaybackTransitionTickets::default();
            let source = tickets.issue_play();
            tickets.commit_source(source);
            let pending = tickets.issue_play();

            assert_eq!(
                pending_play_preload_action(2, token.is_held_until_promotion()),
                PendingPlayPreloadAction::Hold
            );
            token.hold_until_promotion();
            assert_eq!(token.gate_state(), PreloadGateState::Held);

            // Track A ends while B is held silent: promotion must still defer.
            assert_eq!(
                pending_play_preload_action(1, token.is_held_until_promotion()),
                PendingPlayPreloadAction::Hold
            );
            let handoff = classify_preload_handoff(
                token.is_current(),
                true,
                state.is_playing,
                state.queued_track.is_some(),
                tickets.source_state(source),
            );
            assert_eq!(handoff, PreloadHandoff::PendingPlay);
            let handoff = resolve_preload_handoff_for_pending_play(
                handoff,
                token.is_current(),
                1,
                token.is_held_until_promotion(),
            );
            assert_eq!(handoff, PreloadHandoff::PendingPlay);

            if cancel_with_queue_edit {
                tickets.issue_queue_edit();
            } else {
                tickets.abandon_play(pending);
            }
            let handoff = classify_preload_handoff(
                token.is_current(),
                true,
                state.is_playing,
                state.queued_track.is_some(),
                tickets.source_state(source),
            );
            assert_eq!(handoff, PreloadHandoff::Commit);
            let outcome = apply_preload_handoff(
                handoff,
                token.clone(),
                &mut queue,
                &mut preload_token,
                &mut state,
                2.0,
                true,
            );
            assert_eq!(outcome.promoted.unwrap().0, "B");
            assert_eq!(queue.get_current_index(), Some(1));
            assert_eq!(state.current_track.as_ref().unwrap().id, "B");
            assert!(preload_token.is_none());
            assert_eq!(token.gate_state(), PreloadGateState::Audible);
        }
    }

    #[test]
    fn pending_play_commits_audible_preload_before_deferral() {
        use super::{
            PreloadHandoff, apply_preload_handoff, classify_preload_handoff,
            resolve_preload_handoff_for_pending_play,
        };
        use crate::playback::queue::PreloadGateState;
        use crate::playback::transition::PlaybackTransitionTickets;

        let mut queue = PlaybackQueue::new();
        queue.replace(vec![
            test_track("A", 10.0),
            test_track("B", 20.0),
            test_track("C", 30.0),
        ]);
        let (token, next) = queue.preload_candidate().unwrap();
        let current = queue.current().unwrap().clone();
        let mut state = initial_inner_state(&PlaybackPreferences::default());
        state.load_id = LoadId::new(10);
        state.current_track = Some(current);
        state.is_playing = true;
        state.queued_track = Some(next.clone());
        state.queued_path = Some(next.file_path.clone());
        let mut preload_token = Some(token.clone());
        let tickets = PlaybackTransitionTickets::default();
        let source = tickets.issue_play();
        tickets.commit_source(source);
        let _pending = tickets.issue_play();

        let handoff = classify_preload_handoff(
            token.is_current(),
            true,
            state.is_playing,
            state.queued_track.is_some(),
            tickets.source_state(source),
        );
        assert_eq!(handoff, PreloadHandoff::PendingPlay);
        let handoff =
            resolve_preload_handoff_for_pending_play(handoff, token.is_current(), 1, false);
        assert_eq!(handoff, PreloadHandoff::Commit);

        let outcome = apply_preload_handoff(
            handoff,
            token.clone(),
            &mut queue,
            &mut preload_token,
            &mut state,
            10.0,
            true,
        );
        assert_eq!(outcome.promoted.unwrap().0, "B");
        assert_eq!(queue.get_current_index(), Some(1));
        assert_eq!(state.current_track.as_ref().unwrap().id, "B");
        assert!(preload_token.is_none());

        // Cancelling the pending play via a queue edit must not cut off B: its
        // preload token was disarmed when the cursor committed.
        queue.remove(2);
        assert!(!token.is_current());
        assert_eq!(token.gate_state(), PreloadGateState::Audible);
        tickets.issue_queue_edit();
        assert_eq!(queue.current().unwrap().id, "B");
        assert_eq!(state.current_track.as_ref().unwrap().id, "B");
    }

    #[test]
    fn revoked_eof_with_pending_play_retries_until_play_fails() {
        let _serial = crate::playback::transition::serialize_playback_transition_test();
        use super::{
            NaturalEofResolution, eof_retry_needed, resolve_natural_eof, runtime_command_timeout,
        };
        use crate::playback::advance::{AdvanceAttempt, NextTransition, advance_with_tickets};
        use crate::playback::transition::PlaybackTransitionTickets;

        // A preload handoff revoked by a pending Stop already stopped playback
        // before the superseding Play was abandoned.
        {
            let load_id = LoadId::new(10);
            let mut state = initial_inner_state(&PlaybackPreferences::default());
            state.load_id = load_id;
            state.current_track = Some(test_track("A", 10.0));
            state.is_playing = true;
            state.position_secs = 9.5;
            state.duration_secs = 10.0;
            let inner = super::TrackedMutex::new(state);
            let tickets = PlaybackTransitionTickets::default();
            let source = tickets.issue_play();
            tickets.commit_source(source);
            let _stop = tickets.issue_stop();
            let pending = tickets.issue_play();
            {
                let mut state = inner.lock().unwrap();
                state.is_playing = false;
                state.position_secs = state.duration_secs;
            }

            let first = resolve_natural_eof(&inner, Some(load_id), true, || {
                let (outcome, _) = advance_with_tickets::<()>(
                    &tickets,
                    NextTransition::Source(source),
                    |_, _| panic!("pending play must defer before selecting a track"),
                )?;
                Ok(outcome)
            })
            .unwrap();
            assert_eq!(first, NaturalEofResolution::Deferred);
            let is_playing = inner.lock().unwrap().is_playing;
            assert!(eof_retry_needed(first, is_playing));
            let now = Instant::now();
            assert_eq!(
                runtime_command_timeout(false, None, true, now),
                Some(Duration::from_millis(50))
            );
            assert_eq!(runtime_command_timeout(false, None, false, now), None);

            tickets.abandon_play(pending);
            let second = resolve_natural_eof(&inner, Some(load_id), true, || {
                let (outcome, _) = advance_with_tickets::<()>(
                    &tickets,
                    NextTransition::Source(source),
                    |current, _| {
                        assert!(current());
                        Ok(AdvanceAttempt::Completed(()))
                    },
                )?;
                Ok(outcome)
            })
            .unwrap();
            assert_eq!(second, NaturalEofResolution::Advanced);
            assert!(!eof_retry_needed(second, inner.lock().unwrap().is_playing));
        }

        // EOF resolved Revoked while a Stop was pending, then a superseding
        // Play fails and restores ownership of the ended source.
        {
            let load_id = LoadId::new(10);
            let mut state = initial_inner_state(&PlaybackPreferences::default());
            state.load_id = load_id;
            state.current_track = Some(test_track("A", 10.0));
            state.is_playing = true;
            state.position_secs = 9.5;
            state.duration_secs = 10.0;
            let inner = super::TrackedMutex::new(state);
            let tickets = PlaybackTransitionTickets::default();
            let source = tickets.issue_play();
            tickets.commit_source(source);
            let _stop = tickets.issue_stop();

            let revoked = resolve_natural_eof(&inner, Some(load_id), false, || {
                let (outcome, _) = advance_with_tickets::<()>(
                    &tickets,
                    NextTransition::Source(source),
                    |_, _| panic!("a revoked source must not advance"),
                )?;
                Ok(outcome)
            })
            .unwrap();
            assert_eq!(revoked, NaturalEofResolution::Revoked);
            let state = inner.lock().unwrap();
            assert!(!state.is_playing);
            assert_eq!(state.position_secs, state.duration_secs);
            drop(state);
            assert!(eof_retry_needed(revoked, false));

            let pending = tickets.issue_play();
            let deferred = resolve_natural_eof(&inner, Some(load_id), true, || {
                let (outcome, _) = advance_with_tickets::<()>(
                    &tickets,
                    NextTransition::Source(source),
                    |_, _| panic!("pending play must defer before selecting a track"),
                )?;
                Ok(outcome)
            })
            .unwrap();
            assert_eq!(deferred, NaturalEofResolution::Deferred);
            assert!(eof_retry_needed(deferred, inner.lock().unwrap().is_playing));

            tickets.abandon_play(pending);
            let advanced = resolve_natural_eof(&inner, Some(load_id), true, || {
                let (outcome, _) = advance_with_tickets::<()>(
                    &tickets,
                    NextTransition::Source(source),
                    |current, _| {
                        assert!(current());
                        Ok(AdvanceAttempt::Completed(()))
                    },
                )?;
                Ok(outcome)
            })
            .unwrap();
            assert_eq!(advanced, NaturalEofResolution::Advanced);
        }
    }

    #[test]
    fn cursor_mismatch_during_load_resolves_to_retry_then_ready_candidate() {
        use super::{PreloadCandidateLookup, lookup_preload_candidate};

        let mut queue = PlaybackQueue::new();
        queue.replace(vec![test_track("old", 10.0), test_track("next", 20.0)]);
        let mut state = initial_inner_state(&PlaybackPreferences::default());
        state.current_track = Some(test_track("new", 10.0));
        state.progress_generation = 4;

        assert!(matches!(
            lookup_preload_candidate(&queue, &state, true),
            PreloadCandidateLookup::CursorMismatch
        ));
        assert!(matches!(
            lookup_preload_candidate(&queue, &state, false),
            PreloadCandidateLookup::Unavailable
        ));

        queue.clear();
        queue.add(test_track("new", 10.0));
        queue.add(test_track("next", 20.0));
        match lookup_preload_candidate(&queue, &state, true) {
            PreloadCandidateLookup::Ready {
                track, generation, ..
            } => {
                assert_eq!(track.id, "next");
                assert_eq!(generation, 4);
            }
            _ => panic!("handed-off queue cursor should produce a ready preload"),
        }
    }

    #[test]
    fn resume_after_deferred_eof_does_not_skip_promoted_track() {
        use super::{
            PreloadHandoff, apply_preload_handoff, classify_preload_handoff,
            clear_eof_retry_after_promotion, resume_transport,
        };
        use crate::playback::transition::PlaybackTransitionTickets;

        let mut queue = PlaybackQueue::new();
        queue.replace(vec![
            test_track("A", 10.0),
            test_track("B", 20.0),
            test_track("C", 30.0),
        ]);
        let (token, next) = queue.preload_candidate().unwrap();
        let current = queue.current().unwrap().clone();
        let mut state = initial_inner_state(&PlaybackPreferences::default());
        state.load_id = LoadId::new(10);
        state.current_track = Some(current);
        state.is_playing = false;
        state.position_secs = state.duration_secs;
        state.queued_track = Some(next.clone());
        state.queued_path = Some(next.file_path.clone());
        let mut preload_token = Some(token.clone());
        let mut eof_retry_pending = true;
        let tickets = PlaybackTransitionTickets::default();
        let source = tickets.issue_play();
        tickets.commit_source(source);

        resume_transport(&mut state, &mut eof_retry_pending);
        assert!(state.is_playing);
        assert!(
            !eof_retry_pending,
            "Resume must clear the retry flag that drove the deferred EOF"
        );

        let handoff = classify_preload_handoff(
            token.is_current(),
            true,
            state.is_playing,
            state.queued_track.is_some(),
            tickets.source_state(source),
        );
        assert_eq!(handoff, PreloadHandoff::Commit);
        let outcome = apply_preload_handoff(
            handoff,
            token,
            &mut queue,
            &mut preload_token,
            &mut state,
            10.0,
            true,
        );
        assert_eq!(
            outcome
                .promoted
                .as_ref()
                .map(|(track_id, _)| track_id.as_str()),
            Some("B")
        );
        clear_eof_retry_after_promotion(&mut eof_retry_pending, outcome.promoted.is_some());
        assert!(outcome.promoted.is_some());
        assert!(
            !eof_retry_pending,
            "a stale retry flag must not force-advance past the promoted track"
        );
        assert_eq!(queue.current().unwrap().id, "B");
        assert_eq!(state.current_track.as_ref().unwrap().id, "B");
        assert_eq!(state.load_id, LoadId::new(11));

        let mut stale_retry = true;
        clear_eof_retry_after_promotion(&mut stale_retry, true);
        assert!(!stale_retry);
    }

    #[test]
    fn seek_keeps_eof_retry_only_when_paused_at_the_ended_position() {
        use super::eof_retry_after_seek;

        assert!(eof_retry_after_seek(true, false, 10.0, 10.0));
        assert!(
            !eof_retry_after_seek(true, false, 5.0, 10.0),
            "seeking back into a paused track must clear the ended retry"
        );
        assert!(!eof_retry_after_seek(true, true, 10.0, 10.0));
        assert!(!eof_retry_after_seek(false, false, 10.0, 10.0));
    }

    #[test]
    fn concurrent_queue_edit_during_preload_append_schedules_replacement_preload() {
        use super::{
            commit_preload_metadata, settle_preload_commit, should_retry_deferred_preload,
        };
        use crate::audio::session::DecodedTrackSpec;
        use crate::playback::transition::PlaybackTransitionTickets;
        use std::sync::{Arc, Barrier, mpsc};
        use std::thread;

        let spec = DecodedTrackSpec {
            sample_rate: 48_000,
            channels: 2,
            bits_per_sample: Some(16),
        };
        let (queue, state, token, decoded_track, generation, source_load_id) =
            staged_decode_candidate(vec![
                test_track("A", 10.0),
                test_track("B", 20.0),
                test_track("C", 30.0),
            ]);
        let barrier = Arc::new(Barrier::new(2));
        let (append_started_tx, append_started_rx) = mpsc::channel();
        let (edit_done_tx, edit_done_rx) = mpsc::channel();
        let (committed_tx, committed_rx) = mpsc::channel();

        let append_queue = Arc::clone(&queue);
        let append_state = Arc::clone(&state);
        let append_token = token.clone();
        let append_barrier = Arc::clone(&barrier);
        let append = thread::spawn(move || {
            append_barrier.wait();
            append_started_tx.send(()).unwrap();
            edit_done_rx.recv().unwrap();
            let queue = append_queue.lock().unwrap();
            let mut state = append_state.lock().unwrap();
            let committed = commit_preload_metadata(
                &queue,
                &mut state,
                Some(source_load_id),
                &append_token,
                generation,
                &decoded_track,
                spec,
                Arc::new(crate::audio::eq::EqParams::new()),
                None,
            );
            committed_tx.send(committed).unwrap();
        });

        let edit_queue = Arc::clone(&queue);
        let edit_barrier = Arc::clone(&barrier);
        let edit = thread::spawn(move || {
            edit_barrier.wait();
            append_started_rx.recv().unwrap();
            edit_queue.lock().unwrap().remove(1);
            edit_done_tx.send(()).unwrap();
        });

        append.join().unwrap();
        edit.join().unwrap();
        let committed = committed_rx.recv().unwrap();
        assert!(!committed);
        assert!(!token.is_current());

        let mut preload_token = Some(token.clone());
        let mut preload_deferred = false;
        {
            let mut state = state.lock().unwrap();
            settle_preload_commit(
                committed,
                token,
                &mut preload_token,
                &mut state,
                true,
                &mut preload_deferred,
            );
            assert!(preload_token.is_none());
            assert!(preload_deferred);
            assert!(state.queued_track.is_none());
        }
        let tickets = PlaybackTransitionTickets::default();
        let source = tickets.issue_play();
        tickets.commit_source(source);
        assert!(should_retry_deferred_preload(
            preload_deferred,
            preload_token.is_some(),
            tickets.source_state(source)
        ));

        let (fresh_token, fresh_track) = {
            let queue = queue.lock().unwrap();
            let (token, track) = queue.preload_candidate().unwrap();
            (token, track.clone())
        };
        assert_eq!(fresh_track.id, "C");
        let committed = {
            let queue = queue.lock().unwrap();
            let mut state = state.lock().unwrap();
            commit_preload_metadata(
                &queue,
                &mut state,
                Some(source_load_id),
                &fresh_token,
                generation,
                &fresh_track,
                spec,
                Arc::new(crate::audio::eq::EqParams::new()),
                None,
            )
        };
        assert!(committed);
        assert_eq!(
            state
                .lock()
                .unwrap()
                .queued_track
                .as_ref()
                .map(|track| track.id.as_str()),
            Some("C")
        );
    }

    fn promotion_fixture() -> (
        AudioPlayer,
        QueueState,
        std::path::PathBuf,
        crate::models::Track,
        crate::models::Track,
    ) {
        use crate::models::Track;
        use crate::playback::preferences::PlaybackPreferencesStore;
        use crate::playback::queue::PlaybackQueue;
        use std::sync::Mutex;

        let track = |id: &str, title: &str| Track {
            id: id.to_string(),
            title: title.to_string(),
            artist: "Artist".to_string(),
            album: "Album".to_string(),
            album_artist: "Artist".to_string(),
            genre: "Genre".to_string(),
            year: Some(2024),
            track_number: Some(1),
            disc_number: Some(1),
            duration_secs: 180.0,
            file_path: format!("/music/{id}.mp3"),
            file_size: 1024,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            normalization_source: None,
            file_modified_unix: None,
            date_added: "2024-01-01T00:00:00Z".to_string(),
        };
        let current = track("current", "Current title");
        let duplicate = track("duplicate", "Duplicate title");
        let survivor = track("survivor", "Survivor title");
        let prefs_path =
            std::env::temp_dir().join(format!("viby-gapless-alias-{}.json", uuid::Uuid::new_v4()));
        let preferences = PlaybackPreferencesStore::open(&prefs_path);
        let (player, _commands) = AudioPlayer::new_without_audio_thread(&preferences);
        player.seed_current_track_for_tests(current.clone(), 1.0);
        player.seed_queued_track_for_tests(duplicate.clone());
        player.seed_playing_state_for_tests(true);
        let queue = QueueState(Mutex::new(PlaybackQueue::new()));
        {
            let mut q = queue.0.lock().expect("queue lock");
            q.add(current);
            q.add(duplicate.clone());
            q.jump_to(0);
        }
        (player, queue, prefs_path, duplicate, survivor)
    }

    fn assert_promotion_waits_for_alias_merge(commit_succeeds: bool) {
        use crate::error::AppError;
        use crate::playback::metadata_refresh::apply_playback_alias_merge_for_tests;
        use crate::playback::transition::{
            playback_transition_is_locked, serialize_playback_transition_test,
        };
        use std::collections::HashMap;
        use std::sync::mpsc;
        use std::thread;
        use std::time::Duration;

        let _serial = serialize_playback_transition_test();
        let (player, queue, prefs_path, duplicate, survivor) = promotion_fixture();
        let survivor_id = survivor.id.clone();
        let replacements = HashMap::from([(duplicate.id.clone(), survivor)]);
        let (commit_entered_tx, commit_entered_rx) = mpsc::channel();
        let (release_commit_tx, release_commit_rx) = mpsc::channel();
        let (promotion_started_tx, promotion_started_rx) = mpsc::channel();
        let (promotion_done_tx, promotion_done_rx) = mpsc::channel();
        thread::scope(|scope| {
            let player_ref = &player;
            let queue_ref = &queue;
            let replacements_ref = &replacements;
            let merge = scope.spawn(move || {
                let result = apply_playback_alias_merge_for_tests(
                    player_ref,
                    queue_ref,
                    replacements_ref,
                    || {
                        assert!(playback_transition_is_locked());
                        commit_entered_tx.send(()).expect("signal commit");
                        release_commit_rx
                            .recv_timeout(Duration::from_secs(5))
                            .expect("wait for commit release");
                        if commit_succeeds {
                            Ok(())
                        } else {
                            Err(AppError::Other("injected merge failure".to_string()))
                        }
                    },
                );
                assert_eq!(result.is_ok(), commit_succeeds);
            });
            commit_entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("merge reached commit");
            let promotion = scope.spawn(move || {
                promotion_started_tx
                    .send(())
                    .expect("signal promotion start");
                let result = super::promote_queued_track_for_tests(player_ref, queue_ref, 2.0);
                promotion_done_tx
                    .send(result)
                    .expect("signal promotion done");
            });
            promotion_started_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("promotion started");
            assert!(playback_transition_is_locked());
            release_commit_tx.send(()).expect("release commit");
            merge.join().expect("merge join");
            let promoted = promotion_done_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("promotion completes after merge transition")
                .expect("promotion succeeds");
            assert!(promoted);
            promotion.join().expect("promotion join");
        });

        let expected_id = if commit_succeeds {
            survivor_id.as_str()
        } else {
            duplicate.id.as_str()
        };
        let state = player.get_state();
        assert_eq!(state.current_track.expect("current track").id, expected_id);
        let q = queue.0.lock().expect("queue lock");
        assert_eq!(
            q.current().map(|track| track.id.as_str()),
            Some(expected_id)
        );
        let _ = std::fs::remove_file(prefs_path);
    }

    #[test]
    fn gapless_promotion_waits_for_failed_alias_merge_rollback() {
        assert_promotion_waits_for_alias_merge(false);
    }

    #[test]
    fn gapless_promotion_waits_for_successful_alias_merge_reconcile() {
        assert_promotion_waits_for_alias_merge(true);
    }

    #[test]
    fn gapless_promotion_records_history_before_failed_alias_merge_rollback() {
        use crate::error::AppError;
        use crate::library::database::Database;
        use crate::library::play_history::{PlayHistoryShutdownOutcome, PlayHistoryWriter};
        use crate::models::Track;
        use crate::playback::metadata_refresh::apply_playback_alias_merge_with_install_for_tests;
        use crate::playback::transition::{
            playback_transition_is_locked, serialize_playback_transition_test,
        };
        use std::collections::HashMap;
        use std::sync::{Arc, mpsc};
        use std::thread;
        use std::time::Duration;

        let _serial = serialize_playback_transition_test();
        let (player, queue, prefs_path, duplicate, survivor) = promotion_fixture();
        let db = Database::open(":memory:").expect("open library database");
        db.upsert_track(&duplicate).expect("seed duplicate");
        db.upsert_track(&survivor).expect("seed survivor");
        let writer = Arc::new(PlayHistoryWriter::new(db.clone()).expect("start history writer"));
        let replacements = HashMap::from([(duplicate.id.clone(), survivor)]);
        let aliases = HashMap::from([(
            duplicate.id.clone(),
            replacements
                .get(&duplicate.id)
                .expect("replacement")
                .id
                .clone(),
        )]);
        let alias_keys = vec![duplicate.id.clone()];

        let (record_entered_tx, record_entered_rx) = mpsc::channel();
        let (release_record_tx, release_record_rx) = mpsc::channel();
        let (merge_started_tx, merge_started_rx) = mpsc::channel();
        let (merge_install_entered_tx, merge_install_entered_rx) = mpsc::channel();
        let (promotion_tx, promotion_rx) = mpsc::channel();
        let (merge_tx, merge_rx) = mpsc::channel();
        thread::scope(|scope| {
            let player_ref = &player;
            let queue_ref = &queue;
            let record_writer = Arc::clone(&writer);
            let promotion = scope.spawn(move || {
                let result = super::promote_queued_track_for_tests_with_history(
                    player_ref,
                    queue_ref,
                    2.0,
                    move |track_id| {
                        assert!(playback_transition_is_locked());
                        record_entered_tx.send(()).expect("signal record entry");
                        release_record_rx
                            .recv_timeout(Duration::from_secs(5))
                            .expect("wait for merge attempt");
                        assert!(playback_transition_is_locked());
                        record_writer
                            .try_record_play(track_id, "gapless_promotion")
                            .expect("record promotion");
                    },
                )
                .expect("promotion succeeds");
                promotion_tx.send(result).expect("signal promotion result");
            });

            record_entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("promotion holds transition during history record");

            let replacements_ref = &replacements;
            let install_writer = Arc::clone(&writer);
            let rollback_writer = Arc::clone(&writer);
            let merge = scope.spawn(move || {
                merge_started_tx.send(()).expect("signal merge start");
                let result = apply_playback_alias_merge_with_install_for_tests::<()>(
                    player_ref,
                    queue_ref,
                    replacements_ref,
                    move || {
                        assert!(playback_transition_is_locked());
                        merge_install_entered_tx
                            .send(())
                            .expect("signal merge install");
                        install_writer
                            .install_track_aliases(&aliases)
                            .expect("install aliases");
                        Ok(())
                    },
                    move || {
                        assert!(playback_transition_is_locked());
                        rollback_writer
                            .remove_track_aliases(&alias_keys)
                            .expect("rollback aliases");
                    },
                    || {
                        assert!(playback_transition_is_locked());
                        Err::<((), HashMap<String, Track>), _>(AppError::Other(
                            "injected merge failure".to_string(),
                        ))
                    },
                );
                merge_tx.send(result).expect("signal merge result");
            });

            merge_started_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("merge started");
            assert!(
                merge_install_entered_rx
                    .recv_timeout(Duration::from_millis(100))
                    .is_err(),
                "alias install must wait for promotion history record under transition lock"
            );

            release_record_tx
                .send(())
                .expect("release promotion record");
            merge_install_entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("alias install proceeds after promotion releases transition lock");
            assert!(
                promotion_rx
                    .recv_timeout(Duration::from_secs(5))
                    .expect("promotion completed")
            );
            assert!(
                merge_rx
                    .recv_timeout(Duration::from_secs(5))
                    .expect("merge completed")
                    .is_err()
            );
            promotion.join().expect("promotion join");
            merge.join().expect("merge join");
        });

        assert_eq!(
            writer.shutdown(),
            PlayHistoryShutdownOutcome::Completed {
                persisted_records: 1,
                failed_records: 0,
            }
        );
        let entries = db.play_history_entries_for_test().expect("play history");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].0, duplicate.id);
        let _ = std::fs::remove_file(prefs_path);
    }

    #[test]
    fn metadata_refresh_while_load_pending_survives_load_completion() {
        use crate::audio::output::OutputSummary;
        use crate::audio::player::AudioCommand;
        use crate::audio::session::DecodedTrackSpec;

        let original = test_track("pending", 180.0);
        let (player, commands) = AudioPlayer::new_for_test();
        player
            .load_track(&original.file_path, original.clone())
            .expect("enqueue load");
        let AudioCommand::LoadTrack(request) = commands.try_recv().expect("queued load") else {
            panic!("expected a queued LoadTrack request");
        };
        assert!(player.metadata_track_ids().contains(&original.id));

        let mut refreshed = original.clone();
        refreshed.title = "Refreshed title".to_string();
        refreshed.replaygain_track_gain = Some(-4.5);
        refreshed.replaygain_track_peak = Some(0.8);
        refreshed.normalization_source = Some("analysis".to_string());
        assert!(player.refresh_track_metadata(std::slice::from_ref(&refreshed)));

        let spec = DecodedTrackSpec {
            sample_rate: 48_000,
            channels: 2,
            bits_per_sample: Some(16),
        };
        let output = OutputSummary {
            sample_rate: 48_000,
            channels: 2,
            sample_format: "f32".to_string(),
            fallback_reason: None,
        };
        let installed = player.with_inner_for_tests(|inner| {
            let mut state = inner.lock().expect("state lock");
            super::install_loaded_track_state(
                &mut state,
                super::LoadedTrackInstall {
                    load_id: request.load_id,
                    fallback_path: &request.path,
                    fallback_track: request.track.as_ref(),
                    play_after_load: true,
                    seek_after_load: Some(1.0),
                    current_baseline: 0.0,
                    source_spec: spec,
                    output_summary: &output,
                    seek_used_fallback: false,
                },
            )
        });
        assert!(installed);
        let current = player.get_state().current_track.expect("current track");
        assert_eq!(current.title, "Refreshed title");
        assert_eq!(current.replaygain_track_gain, Some(-4.5));
        assert_eq!(current.replaygain_track_peak, Some(0.8));
        assert_eq!(current.normalization_source.as_deref(), Some("analysis"));
    }

    #[test]
    fn stale_queued_load_cannot_resurrect_alias_after_transition_rekey() {
        use crate::audio::output::OutputSummary;
        use crate::audio::player::AudioCommand;
        use crate::audio::session::DecodedTrackSpec;
        use crate::playback::metadata_refresh::apply_playback_alias_merge_for_tests;
        use crate::playback::transition::{
            PlaybackTransitionTicket, serialize_playback_transition_test,
        };
        use std::collections::HashMap;

        let _serial = serialize_playback_transition_test();
        let duplicate = test_track("duplicate", 180.0);
        let mut survivor = test_track("survivor", 180.0);
        survivor.title = "Survivor title".to_string();
        let (player, commands) = AudioPlayer::new_for_test();
        player
            .load_track_with_eq_override(
                &duplicate.file_path,
                duplicate.clone(),
                None,
                PlaybackTransitionTicket::INITIAL,
            )
            .expect("enqueue load");
        let AudioCommand::LoadTrack(request) = commands.try_recv().expect("queued load") else {
            panic!("expected a queued LoadTrack request");
        };
        assert_eq!(request.track.id, duplicate.id);
        let queue = QueueState(std::sync::Mutex::new(PlaybackQueue::new()));
        queue.0.lock().expect("queue lock").add(duplicate.clone());
        let replacements = HashMap::from([(duplicate.id.clone(), survivor.clone())]);

        apply_playback_alias_merge_for_tests(&player, &queue, &replacements, || Ok(()))
            .expect("alias merge rekeys live state and pending load");
        assert_eq!(
            player.get_state().current_track.expect("current").id,
            survivor.id
        );

        let spec = DecodedTrackSpec {
            sample_rate: 48_000,
            channels: 2,
            bits_per_sample: Some(16),
        };
        let output = OutputSummary {
            sample_rate: 48_000,
            channels: 2,
            sample_format: "f32".to_string(),
            fallback_reason: None,
        };
        let installed = player.with_inner_for_tests(|inner| {
            let mut state = inner.lock().expect("state lock");
            super::install_loaded_track_state(
                &mut state,
                super::LoadedTrackInstall {
                    load_id: request.load_id,
                    fallback_path: &request.path,
                    fallback_track: request.track.as_ref(),
                    play_after_load: true,
                    seek_after_load: Some(4.0),
                    current_baseline: 0.0,
                    source_spec: spec,
                    output_summary: &output,
                    seek_used_fallback: false,
                },
            )
        });
        assert!(installed, "queued load should install while still current");
        let current = player.get_state().current_track.expect("current");
        assert_eq!(current.id, survivor.id);
        assert_eq!(current.title, "Survivor title");
        assert_eq!(
            player.track_paths_for_tests().0,
            Some(survivor.file_path.clone())
        );
    }

    #[test]
    fn periodic_progress_publication_defers_while_transition_lock_is_held() {
        use super::{PeriodicPublish, publish_progress_with_transition_lock};
        use crate::audio::player::{TrackedMutex, initial_inner_state};
        use crate::playback::preferences::PlaybackPreferences;
        use crate::playback::transition::{
            lock_playback_transition, serialize_playback_transition_test,
        };

        let _serial = serialize_playback_transition_test();
        let load_id = LoadId::new(9);
        let mut state = initial_inner_state(&PlaybackPreferences::default());
        state.load_id = load_id;
        state.current_track = Some(test_track("A", 30.0));
        state.duration_secs = 30.0;
        state.is_playing = true;
        state.position_secs = 1.0;
        state.progress_generation = 4;
        state.progress_sequence = 7;
        state.track_revision = 3;
        let inner = TrackedMutex::new(state);
        let now = std::time::Instant::now();

        {
            let _transition = lock_playback_transition().expect("transition lock");
            let outcome =
                publish_progress_with_transition_lock(&inner, Some(load_id), 2.5, now, |_| {
                    panic!("progress must not publish while a transition owns the lock")
                });
            assert!(matches!(outcome, PeriodicPublish::Busy));
            let state = inner.lock().expect("state lock");
            assert_eq!(state.position_secs, 1.0);
            assert_eq!(state.progress_sequence, 7);
            assert_eq!(state.track_revision, 3);
        }

        let outcome =
            publish_progress_with_transition_lock(&inner, Some(load_id), 2.5, now, |progress| {
                (
                    progress.position_secs,
                    progress.generation,
                    progress.sequence,
                )
            });
        match outcome {
            PeriodicPublish::Published((position, generation, sequence)) => {
                assert_eq!(position, 2.5);
                assert_eq!(generation, 4);
                assert_eq!(sequence, 8);
            }
            PeriodicPublish::Busy | PeriodicPublish::Skipped => {
                panic!("progress should publish after the transition lock is released")
            }
        }
        let state = inner.lock().expect("state lock");
        assert_eq!(state.position_secs, 2.5);
        assert_eq!(state.progress_sequence, 8);
    }

    #[test]
    fn periodic_publish_is_deferred_while_alias_merge_holds_transition_lock() {
        use super::{PeriodicPublish, playback_state_from_inner, publish_with_transition_try_lock};
        use crate::playback::metadata_refresh::apply_playback_alias_merge_for_tests;
        use crate::playback::preferences::PlaybackPreferencesStore;
        use crate::playback::transition::{
            playback_transition_is_locked, serialize_playback_transition_test,
        };
        use std::collections::HashMap;
        use std::sync::{Mutex, mpsc};
        use std::thread;
        use std::time::Duration;

        let _serial = serialize_playback_transition_test();
        let duplicate = test_track("duplicate", 180.0);
        let mut survivor = test_track("survivor", 180.0);
        survivor.title = "Survivor title".to_string();
        let prefs_path =
            std::env::temp_dir().join(format!("viby-publish-alias-{}.json", uuid::Uuid::new_v4()));
        let preferences = PlaybackPreferencesStore::open(&prefs_path);
        let (player, _commands) = AudioPlayer::new_without_audio_thread(&preferences);
        player.seed_current_track_for_tests(duplicate.clone(), 1.0);
        let queue = QueueState(Mutex::new(PlaybackQueue::new()));
        queue.0.lock().expect("queue lock").add(duplicate.clone());
        let replacements = HashMap::from([(duplicate.id.clone(), survivor.clone())]);
        let eq_params = std::sync::Arc::clone(player.eq_params());
        let (commit_entered_tx, commit_entered_rx) = mpsc::channel();
        let (release_commit_tx, release_commit_rx) = mpsc::channel();
        let (published_tx, published_rx) = mpsc::channel();
        let (merge_done_tx, merge_done_rx) = mpsc::channel();
        thread::scope(|scope| {
            let player_ref = &player;
            let queue_ref = &queue;
            let replacements_ref = &replacements;
            let published_ref = &published_tx;
            let merge = scope.spawn(move || {
                let result = apply_playback_alias_merge_for_tests(
                    player_ref,
                    queue_ref,
                    replacements_ref,
                    || {
                        assert!(playback_transition_is_locked());
                        let id = player_ref
                            .get_state()
                            .current_track
                            .map(|track| track.id)
                            .unwrap_or_default();
                        published_ref.send(("merge", id)).expect("publish merge");
                        commit_entered_tx.send(()).expect("signal commit");
                        release_commit_rx
                            .recv_timeout(Duration::from_secs(5))
                            .expect("wait for commit release");
                        Ok(())
                    },
                );
                assert!(result.is_ok());
                merge_done_tx.send(()).expect("signal merge done");
            });
            commit_entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("merge reached publish callback");
            let periodic = player.with_inner_for_tests(|inner| {
                publish_with_transition_try_lock(
                    inner,
                    |state| Some(playback_state_from_inner(state, &eq_params)),
                    |state| {
                        let id = state
                            .current_track
                            .as_ref()
                            .map(|track| track.id.clone())
                            .unwrap_or_default();
                        published_tx
                            .send(("periodic", id))
                            .expect("publish periodic");
                    },
                )
            });
            assert!(
                matches!(periodic, PeriodicPublish::Busy),
                "periodic audio publication must yield while a merge owns the transition lock"
            );
            release_commit_tx.send(()).expect("release commit");
            merge_done_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("merge finished");
            merge.join().expect("merge join");
            let retry = player.with_inner_for_tests(|inner| {
                publish_with_transition_try_lock(
                    inner,
                    |state| Some(playback_state_from_inner(state, &eq_params)),
                    |state| {
                        let id = state
                            .current_track
                            .as_ref()
                            .map(|track| track.id.clone())
                            .unwrap_or_default();
                        published_tx
                            .send(("periodic", id))
                            .expect("publish periodic");
                    },
                )
            });
            assert!(matches!(retry, PeriodicPublish::Published(())));
        });
        let first = published_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("merge publication");
        let second = published_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("retried periodic publication");
        assert_eq!(first, ("merge", survivor.id.clone()));
        assert_eq!(second, ("periodic", survivor.id.clone()));
        let _ = std::fs::remove_file(prefs_path);
    }
}
