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
use crate::integrations::media::queue_metadata;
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
                            queue_metadata(&app_handle, playback_state.current_track.clone());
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
mod track_eq_load_tests;

#[cfg(test)]
mod tests;
