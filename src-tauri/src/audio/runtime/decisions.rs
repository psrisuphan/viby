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

pub(super) fn coalesced_command_timeout(
    normal_timeout: Option<Duration>,
    pending_state_emit: bool,
    last_progress_emit: Instant,
    now: Instant,
) -> Option<Duration> {
    if pending_state_emit {
        let coalesce_delay =
            PLAYBACK_STATE_MIN_INTERVAL.saturating_sub(now.duration_since(last_progress_emit));
        Some(normal_timeout.map_or(coalesce_delay, |normal| normal.min(coalesce_delay)))
    } else {
        normal_timeout
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OutputReuse {
    ClearFallback,
    RecreateForSource,
    KeepOpened,
}

pub(super) fn output_reuse(is_native: bool, reused_output: bool) -> OutputReuse {
    match (is_native, reused_output) {
        (true, _) => OutputReuse::ClearFallback,
        (false, true) => OutputReuse::RecreateForSource,
        (false, false) => OutputReuse::KeepOpened,
    }
}

// The predicate reads one stall snapshot; grouping the fields would only add
// a wrapper struct at the single call site.
#[allow(clippy::too_many_arguments)]
pub(super) fn stall_detected(
    owns_state: bool,
    is_playing: bool,
    has_current_path: bool,
    sink_empty: bool,
    sink_pos: f64,
    last_sink_pos: f64,
    position_secs: f64,
    duration_secs: f64,
) -> bool {
    owns_state
        && is_playing
        && has_current_path
        && !sink_empty
        && sink_pos + 0.001 >= last_sink_pos
        && sink_pos <= last_sink_pos + 0.001
        && position_secs + 1.0 < duration_secs
}

pub(super) fn stall_recovery_due(
    stalled_since: Instant,
    last_recovery_attempt: Option<Instant>,
    now: Instant,
) -> bool {
    last_recovery_attempt
        .is_none_or(|attempt| now.duration_since(attempt) >= Duration::from_secs(5))
        && now.duration_since(stalled_since) >= Duration::from_secs(2)
}

pub(super) fn track_completion_failsafe_ended(
    owns_state: bool,
    sink_empty: bool,
    is_playing: bool,
    duration_secs: f64,
    position_secs: f64,
) -> bool {
    owns_state
        && !sink_empty
        && is_playing
        && duration_secs > 0.0
        && position_secs >= duration_secs + 1.0
}

pub(super) fn preload_candidate_still_matches(
    token_is_current: bool,
    fresh_token_is_current: bool,
    fresh_generation: u64,
    generation: u64,
    candidate: &Track,
    expected: &Track,
) -> bool {
    token_is_current
        && fresh_token_is_current
        && fresh_generation == generation
        && candidate.id == expected.id
        && candidate.file_path == expected.file_path
        && candidate.file_size == expected.file_size
        && candidate.file_modified_unix == expected.file_modified_unix
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RuntimeUpdateKind {
    State,
    Progress,
    None,
}

pub(super) fn runtime_update_kind(
    pending_state_emit: bool,
    signature_changed: bool,
    min_interval_elapsed: bool,
    progress_due: bool,
) -> RuntimeUpdateKind {
    if min_interval_elapsed && (pending_state_emit || signature_changed) {
        RuntimeUpdateKind::State
    } else if progress_due {
        RuntimeUpdateKind::Progress
    } else {
        RuntimeUpdateKind::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::player::tests::test_track;

    #[test]
    fn coalesced_timeout_caps_at_the_minimum_publication_interval() {
        let last = Instant::now();
        let now = last + Duration::from_millis(10);
        assert_eq!(coalesced_command_timeout(None, false, last, now), None);
        assert_eq!(
            coalesced_command_timeout(Some(Duration::from_secs(1)), false, last, now),
            Some(Duration::from_secs(1))
        );
        assert_eq!(
            coalesced_command_timeout(None, true, last, now),
            Some(Duration::from_millis(40))
        );
        assert_eq!(
            coalesced_command_timeout(Some(Duration::from_millis(5)), true, last, now),
            Some(Duration::from_millis(5))
        );
        assert_eq!(
            coalesced_command_timeout(Some(Duration::from_secs(1)), true, last, now),
            Some(Duration::from_millis(40))
        );
    }

    #[test]
    fn output_reuse_only_recreates_a_reused_mismatched_output() {
        assert_eq!(output_reuse(true, true), OutputReuse::ClearFallback);
        assert_eq!(output_reuse(true, false), OutputReuse::ClearFallback);
        assert_eq!(output_reuse(false, true), OutputReuse::RecreateForSource);
        assert_eq!(output_reuse(false, false), OutputReuse::KeepOpened);
    }

    #[test]
    fn stall_detection_requires_an_unmoved_sink_before_the_track_end() {
        let stuck = |sink_pos, position_secs, duration_secs| {
            stall_detected(
                true,
                true,
                true,
                false,
                sink_pos,
                10.0,
                position_secs,
                duration_secs,
            )
        };
        assert!(stuck(10.0, 20.0, 100.0));
        assert!(stuck(10.001, 20.0, 100.0));
        assert!(!stuck(10.002, 20.0, 100.0));
        assert!(!stuck(10.0, 99.5, 100.0));
        assert!(!stall_detected(
            false, true, true, false, 10.0, 10.0, 20.0, 100.0
        ));
        assert!(!stall_detected(
            true, false, true, false, 10.0, 10.0, 20.0, 100.0
        ));
        assert!(!stall_detected(
            true, true, false, false, 10.0, 10.0, 20.0, 100.0
        ));
        assert!(!stall_detected(
            true, true, true, true, 10.0, 10.0, 20.0, 100.0
        ));
    }

    #[test]
    fn stall_recovery_waits_for_two_seconds_and_throttles_retries_to_five() {
        let now = Instant::now();
        assert!(stall_recovery_due(now - Duration::from_secs(3), None, now));
        assert!(!stall_recovery_due(now - Duration::from_secs(1), None, now));
        assert!(!stall_recovery_due(
            now - Duration::from_secs(30),
            Some(now - Duration::from_secs(3)),
            now
        ));
        assert!(stall_recovery_due(
            now - Duration::from_secs(30),
            Some(now - Duration::from_secs(6)),
            now
        ));
    }

    #[test]
    fn completion_failsafe_only_fires_past_duration_for_the_owned_playing_source() {
        assert!(track_completion_failsafe_ended(
            true, false, true, 10.0, 11.0
        ));
        assert!(!track_completion_failsafe_ended(
            true, false, true, 10.0, 10.9
        ));
        assert!(!track_completion_failsafe_ended(
            true, true, true, 10.0, 11.0
        ));
        assert!(!track_completion_failsafe_ended(
            false, false, true, 10.0, 11.0
        ));
        assert!(!track_completion_failsafe_ended(
            true, false, false, 10.0, 11.0
        ));
        assert!(!track_completion_failsafe_ended(
            true, false, true, 0.0, 11.0
        ));
    }

    #[test]
    fn preload_revalidation_requires_current_tokens_generation_and_identity() {
        let expected = test_track("next", 180.0);
        let candidate = expected.clone();
        assert!(preload_candidate_still_matches(
            true, true, 7, 7, &candidate, &expected
        ));
        assert!(!preload_candidate_still_matches(
            false, true, 7, 7, &candidate, &expected
        ));
        assert!(!preload_candidate_still_matches(
            true, false, 7, 7, &candidate, &expected
        ));
        assert!(!preload_candidate_still_matches(
            true, true, 6, 7, &candidate, &expected
        ));
        let mut resized = candidate.clone();
        resized.file_size += 1;
        assert!(!preload_candidate_still_matches(
            true, true, 7, 7, &resized, &expected
        ));
        let mut retouched = candidate;
        retouched.file_modified_unix = Some(1);
        assert!(!preload_candidate_still_matches(
            true, true, 7, 7, &retouched, &expected
        ));
    }

    #[test]
    fn runtime_update_kind_prefers_state_then_progress_then_none() {
        assert_eq!(
            runtime_update_kind(true, false, true, true),
            RuntimeUpdateKind::State
        );
        assert_eq!(
            runtime_update_kind(false, true, true, false),
            RuntimeUpdateKind::State
        );
        assert_eq!(
            runtime_update_kind(true, false, false, true),
            RuntimeUpdateKind::Progress
        );
        assert_eq!(
            runtime_update_kind(false, false, true, true),
            RuntimeUpdateKind::Progress
        );
        assert_eq!(
            runtime_update_kind(false, false, true, false),
            RuntimeUpdateKind::None
        );
        assert_eq!(
            runtime_update_kind(false, false, false, false),
            RuntimeUpdateKind::None
        );
    }
}
