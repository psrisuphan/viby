use super::{PreloadHandoff, SourceOwnership, apply_preload_handoff, finish_gapless_promotion};
use super::{
    pending_state_emit_due, progress_publication_due, refresh_state_progress_for_publication,
    update_position_from_sink_fields,
};
use crate::audio::player::{AudioPlayer, LoadId, initial_inner_state, tests::test_track};
use crate::playback::preferences::PlaybackPreferences;
use crate::playback::queue::{PlaybackQueue, QueueState};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NaturalEofDisposition {
    Advance,
    DeferForPendingPlay,
    Revoked,
}

fn natural_eof_disposition(source: SourceOwnership) -> NaturalEofDisposition {
    match source {
        SourceOwnership::Owned(_) => NaturalEofDisposition::Advance,
        SourceOwnership::PendingPlay => NaturalEofDisposition::DeferForPendingPlay,
        SourceOwnership::Revoked => NaturalEofDisposition::Revoked,
    }
}

pub(crate) fn promote_queued_track_for_tests(
    player: &AudioPlayer,
    queue: &QueueState,
    sink_pos: f64,
) -> Result<bool, crate::error::AppError> {
    promote_queued_track_for_tests_with_history(player, queue, sink_pos, |_| {})
}

pub(crate) fn promote_queued_track_for_tests_with_history(
    player: &AudioPlayer,
    queue: &QueueState,
    sink_pos: f64,
    record_history: impl FnOnce(&str),
) -> Result<bool, crate::error::AppError> {
    let transition = crate::playback::transition::lock_playback_transition()?;
    assert!(crate::playback::transition::test_support::playback_transition_is_locked());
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

#[test]
fn gapless_handoff_moves_cursor_and_player_only_for_the_decoded_occurrence() {
    let mut queue = PlaybackQueue::new();
    let first = test_track("A", 10.0);
    let second = test_track("B", 20.0);
    queue.replace(vec![first.clone(), second.clone(), second.clone()]);
    let mut state = initial_inner_state(&PlaybackPreferences::default());
    state.current_track = Some(first);
    state.load_id = LoadId::new(10);
    let stage_next = |queue: &PlaybackQueue, state: &mut crate::audio::player::AudioPlayerInner| {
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
    let _serial = crate::playback::transition::test_support::serialize_playback_transition_test();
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
    let _serial = crate::playback::transition::test_support::serialize_playback_transition_test();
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
    let _serial = crate::playback::transition::test_support::serialize_playback_transition_test();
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
        PendingPlayPreloadAction, PreloadHandoff, apply_preload_handoff, classify_preload_handoff,
        pending_play_preload_action, resolve_preload_handoff_for_pending_play,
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
    let handoff = resolve_preload_handoff_for_pending_play(handoff, token.is_current(), 1, false);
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
    let _serial = crate::playback::transition::test_support::serialize_playback_transition_test();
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
            let (outcome, _) =
                advance_with_tickets::<()>(&tickets, NextTransition::Source(source), |_, _| {
                    panic!("pending play must defer before selecting a track")
                })?;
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
            let (outcome, _) =
                advance_with_tickets::<()>(&tickets, NextTransition::Source(source), |_, _| {
                    panic!("a revoked source must not advance")
                })?;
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
            let (outcome, _) =
                advance_with_tickets::<()>(&tickets, NextTransition::Source(source), |_, _| {
                    panic!("pending play must defer before selecting a track")
                })?;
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
    use super::{commit_preload_metadata, settle_preload_commit, should_retry_deferred_preload};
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
    use crate::playback::metadata_refresh::test_support::apply_playback_alias_merge_for_tests;
    use crate::playback::transition::test_support::{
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
            let result = promote_queued_track_for_tests(player_ref, queue_ref, 2.0);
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
    use crate::playback::metadata_refresh::test_support::apply_playback_alias_merge_with_install_for_tests;
    use crate::playback::transition::test_support::{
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
            let result = promote_queued_track_for_tests_with_history(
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
    use crate::playback::metadata_refresh::test_support::apply_playback_alias_merge_for_tests;
    use crate::playback::transition::PlaybackTransitionTicket;
    use crate::playback::transition::test_support::serialize_playback_transition_test;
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
    use crate::playback::transition::lock_playback_transition;
    use crate::playback::transition::test_support::serialize_playback_transition_test;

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
    use crate::playback::metadata_refresh::test_support::apply_playback_alias_merge_for_tests;
    use crate::playback::preferences::PlaybackPreferencesStore;
    use crate::playback::transition::test_support::{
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
