//! Pure playback-runtime decisions, extracted from `runtime.rs`.
//!
//! These helpers operate only on state snapshots and parameters: they classify
//! preload handoffs, decide retry/recovery eligibility, and describe the
//! resulting player-state transitions. They own no sink or session, acquire
//! no locks, and emit no events; `AudioRuntime` remains the sole owner of
//! sink ownership/drop order and lock acquisition order, and calls these
//! helpers while holding the locks it already held.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::audio::eq::{EqParams, TrackEqProfile};
use crate::audio::output::OutputSummary;
use crate::audio::player::{
    AudioPlayerInner, LoadId, advance_track_revision, audio_command_timeout, playback_progress_due,
    update_output_state,
};
use crate::audio::session::DecodedTrackSpec;
use crate::models::{QueuePositionPayload, Track};
use crate::playback::events::queue_position_payload;
use crate::playback::queue::{PlaybackQueue, PreloadToken};
use crate::playback::transition::SourceOwnership;

use super::PLAYBACK_STATE_MIN_INTERVAL;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PreloadHandoff {
    Commit,
    StalePreload,
    NotOwned,
    NotReady,
    PendingPlay,
    Revoked,
}

pub(super) fn classify_preload_handoff(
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
pub(super) enum StalePreloadRecovery {
    ReloadHeld,
    DeferPendingPlay,
    ClearRevoked,
}

pub(super) fn stale_preload_recovery(source_state: SourceOwnership) -> StalePreloadRecovery {
    match source_state {
        SourceOwnership::Owned(_) => StalePreloadRecovery::ReloadHeld,
        SourceOwnership::PendingPlay => StalePreloadRecovery::DeferPendingPlay,
        SourceOwnership::Revoked => StalePreloadRecovery::ClearRevoked,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HeldPreloadStart {
    Start,
    DeferPendingPlay,
    SkipRevoked,
}

pub(super) fn held_preload_start(source_state: SourceOwnership) -> HeldPreloadStart {
    match source_state {
        SourceOwnership::Owned(_) => HeldPreloadStart::Start,
        SourceOwnership::PendingPlay => HeldPreloadStart::DeferPendingPlay,
        SourceOwnership::Revoked => HeldPreloadStart::SkipRevoked,
    }
}

pub(super) fn should_retry_deferred_preload(
    deferred: bool,
    has_token: bool,
    source_state: SourceOwnership,
) -> bool {
    deferred && !has_token && matches!(source_state, SourceOwnership::Owned(_))
}

pub(super) fn settle_preload_commit(
    committed: bool,
    token: PreloadToken,
    preload_token: &mut Option<PreloadToken>,
    state: &mut AudioPlayerInner,
    owns_state: bool,
    preload_deferred: &mut bool,
) {
    if committed {
        *preload_token = Some(token);
    } else {
        clear_preload_state(preload_token, state, owns_state);
        *preload_deferred = true;
    }
}

pub(super) enum PreloadCandidateLookup {
    Ready {
        token: PreloadToken,
        track: Box<Track>,
        generation: u64,
    },
    CursorMismatch,
    Unavailable,
}

pub(super) fn lookup_preload_candidate(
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

pub(super) fn resume_transport(state: &mut AudioPlayerInner, eof_retry_pending: &mut bool) {
    state.is_playing = true;
    *eof_retry_pending = false;
}

pub(super) fn clear_eof_retry_after_promotion(eof_retry_pending: &mut bool, promoted: bool) {
    if promoted {
        *eof_retry_pending = false;
    }
}

pub(super) fn eof_retry_after_seek(
    eof_retry_pending: bool,
    is_playing: bool,
    position_secs: f64,
    duration_secs: f64,
) -> bool {
    eof_retry_pending && !is_playing && position_secs >= duration_secs
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PendingPlayPreloadAction {
    Hold,
    CommitAudible,
}

pub(super) fn pending_play_preload_action(
    sink_len: usize,
    already_held: bool,
) -> PendingPlayPreloadAction {
    if sink_len == 1 && !already_held {
        PendingPlayPreloadAction::CommitAudible
    } else {
        PendingPlayPreloadAction::Hold
    }
}

pub(super) fn resolve_preload_handoff_for_pending_play(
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

pub(super) fn eof_retry_needed(resolution: NaturalEofResolution, is_playing: bool) -> bool {
    !is_playing
        && matches!(
            resolution,
            NaturalEofResolution::Deferred | NaturalEofResolution::Revoked
        )
}

pub(super) fn runtime_command_timeout(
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

pub(super) fn clear_preload_state(
    preload_token: &mut Option<PreloadToken>,
    state: &mut AudioPlayerInner,
    owns_state: bool,
) {
    *preload_token = None;
    if owns_state {
        state.clear_queued();
    }
}

pub(super) struct PreloadHandoffOutcome {
    pub(super) promoted: Option<(String, QueuePositionPayload)>,
    pub(super) ended: bool,
    pub(super) reload_preload: bool,
}

pub(super) fn apply_preload_handoff(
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NaturalEofResolution {
    Idle,
    Deferred,
    Advanced,
    Handled,
    Revoked,
}

impl NaturalEofResolution {
    pub(super) fn releases_output(self) -> bool {
        matches!(self, Self::Advanced | Self::Handled)
    }
}

pub(super) fn apply_recovered_state(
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
pub(super) fn commit_preload_metadata(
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

pub(super) fn pending_state_emit_due(pending: bool, last_emit: Instant, now: Instant) -> bool {
    pending && now.duration_since(last_emit) >= PLAYBACK_STATE_MIN_INTERVAL
}

pub(super) fn progress_publication_due(
    is_playing: bool,
    has_session: bool,
    last_progress_event: Instant,
    now: Instant,
) -> bool {
    has_session && playback_progress_due(last_progress_event, now, is_playing)
}

pub(super) fn refresh_state_progress_for_publication(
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

pub(super) fn update_position_from_sink(
    state: &mut AudioPlayerInner,
    sink_position_secs: f64,
    now: Instant,
) {
    update_position_from_sink_fields(
        &mut state.position_secs,
        state.sink_baseline_secs,
        state.seek_position_offset,
        &mut state.seek_guard_until,
        sink_position_secs,
        now,
    );
}

pub(super) fn apply_pause_state(
    state: &mut AudioPlayerInner,
    sink_position_secs: f64,
    now: Instant,
) {
    state.is_playing = false;
    update_position_from_sink(state, sink_position_secs, now);
}

pub(super) fn update_position_from_sink_fields(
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

pub(super) fn resolve_pending_load_target(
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

pub(super) struct LoadedTrackInstall<'a> {
    pub(super) load_id: LoadId,
    pub(super) fallback_path: &'a str,
    pub(super) fallback_track: &'a Track,
    pub(super) play_after_load: bool,
    pub(super) seek_after_load: Option<f64>,
    pub(super) current_baseline: f64,
    pub(super) source_spec: DecodedTrackSpec,
    pub(super) output_summary: &'a OutputSummary,
    pub(super) seek_used_fallback: bool,
}

pub(super) fn install_loaded_track_state(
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
