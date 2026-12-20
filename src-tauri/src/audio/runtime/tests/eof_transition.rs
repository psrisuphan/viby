use super::*;
use crate::playback::queue::PlaybackQueue;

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
    use super::super::{PreloadHandoff, classify_preload_handoff};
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
fn play_issued_between_eof_check_and_advance_defers_without_clearing_session_state() {
    let _serial = crate::playback::transition::test_support::serialize_playback_transition_test();
    use super::super::{NaturalEofResolution, resolve_natural_eof};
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
        let inner = Arc::new(super::super::TrackedMutex::new(state));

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
    use super::super::{NaturalEofResolution, resolve_natural_eof};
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
        let inner = super::super::TrackedMutex::new(state);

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
    use super::super::{NaturalEofResolution, resolve_natural_eof};
    use crate::playback::advance::AdvanceOutcome;

    let load_id = LoadId::new(10);
    let mut state = initial_inner_state(&PlaybackPreferences::default());
    state.load_id = load_id;
    state.current_track = Some(test_track("A", 10.0));
    state.is_playing = true;
    state.position_secs = 9.5;
    state.duration_secs = 10.0;
    let inner = super::super::TrackedMutex::new(state);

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
fn pending_play_holds_normal_preload_until_play_resolves() {
    use super::super::{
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
    use super::super::{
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
    use super::super::{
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
        let inner = super::super::TrackedMutex::new(state);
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
        let inner = super::super::TrackedMutex::new(state);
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
    use super::super::{PreloadCandidateLookup, lookup_preload_candidate};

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
    use super::super::{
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
    use super::super::eof_retry_after_seek;

    assert!(eof_retry_after_seek(true, false, 10.0, 10.0));
    assert!(
        !eof_retry_after_seek(true, false, 5.0, 10.0),
        "seeking back into a paused track must clear the ended retry"
    );
    assert!(!eof_retry_after_seek(true, true, 10.0, 10.0));
    assert!(!eof_retry_after_seek(false, false, 10.0, 10.0));
}
