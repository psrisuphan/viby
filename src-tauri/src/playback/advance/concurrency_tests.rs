use super::NextTransition;
use crate::playback::transition::{
    PlaybackTransitionTickets, lock_playback_transition, run_stop_transition_with_tickets,
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, mpsc};
use std::thread;

#[test]
fn play_issued_between_source_check_and_commit_defers_then_retries() {
    let _serial = crate::playback::transition::test_support::serialize_playback_transition_test();
    use super::{AdvanceAttempt, AdvanceOutcome, NextTransition, advance_with_tickets};

    for cancel_with_queue_edit in [false, true] {
        let tickets = Arc::new(PlaybackTransitionTickets::default());
        let source = tickets.issue_play();
        tickets.commit_source(source);
        let barrier = Arc::new(Barrier::new(2));
        let (checked_tx, checked_rx) = mpsc::channel();
        let (play_issued_tx, play_issued_rx) = mpsc::channel();
        let (first_tx, first_rx) = mpsc::channel();
        let (resolved_tx, resolved_rx) = mpsc::channel();
        let (second_tx, second_rx) = mpsc::channel();

        let eof_tickets = Arc::clone(&tickets);
        let eof_barrier = Arc::clone(&barrier);
        let eof = thread::spawn(move || {
            eof_barrier.wait();
            let (first, _) = advance_with_tickets::<()>(
                &eof_tickets,
                NextTransition::Source(source),
                |current, _| {
                    checked_tx.send(()).unwrap();
                    play_issued_rx.recv().unwrap();
                    if current() {
                        Ok(AdvanceAttempt::Completed(()))
                    } else {
                        Ok(AdvanceAttempt::Superseded)
                    }
                },
            )
            .unwrap();
            first_tx.send(first).unwrap();
            resolved_rx.recv().unwrap();
            let (second, _) = advance_with_tickets(
                &eof_tickets,
                NextTransition::Source(source),
                |current, _| {
                    assert!(current());
                    Ok(AdvanceAttempt::Completed(()))
                },
            )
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
            assert_eq!(first_rx.recv().unwrap(), AdvanceOutcome::Deferred);
            if cancel_with_queue_edit {
                play_tickets.issue_queue_edit();
            } else {
                play_tickets.abandon_play(pending);
            }
            resolved_tx.send(()).unwrap();
        });

        eof.join().unwrap();
        play.join().unwrap();
        assert_eq!(second_rx.recv().unwrap(), AdvanceOutcome::Advanced);
    }
}

#[test]
fn pending_play_resolution_between_eof_check_and_classify_still_defers() {
    let _serial = crate::playback::transition::test_support::serialize_playback_transition_test();
    use super::{AdvanceAttempt, AdvanceOutcome, NextTransition, advance_with_tickets};

    for cancel_with_queue_edit in [false, true] {
        let tickets = Arc::new(PlaybackTransitionTickets::default());
        let source = tickets.issue_play();
        tickets.commit_source(source);
        let barrier = Arc::new(Barrier::new(2));
        let (attempt_started_tx, attempt_started_rx) = mpsc::channel();
        let (pending_issued_tx, pending_issued_rx) = mpsc::channel();
        let (observed_tx, observed_rx) = mpsc::channel();
        let (resolved_tx, resolved_rx) = mpsc::channel();
        let (outcome_tx, outcome_rx) = mpsc::channel();

        let eof_tickets = Arc::clone(&tickets);
        let eof_barrier = Arc::clone(&barrier);
        let eof = thread::spawn(move || {
            eof_barrier.wait();
            let (outcome, _) = advance_with_tickets::<()>(
                &eof_tickets,
                NextTransition::Source(source),
                |current, _| {
                    attempt_started_tx.send(()).unwrap();
                    pending_issued_rx.recv().unwrap();
                    assert!(!current(), "EOF must observe the pending play");
                    observed_tx.send(()).unwrap();
                    resolved_rx.recv().unwrap();
                    Ok(AdvanceAttempt::Superseded)
                },
            )
            .unwrap();
            outcome_tx.send(outcome).unwrap();
        });

        let play_tickets = Arc::clone(&tickets);
        let play_barrier = Arc::clone(&barrier);
        let play = thread::spawn(move || {
            play_barrier.wait();
            attempt_started_rx.recv().unwrap();
            let pending = play_tickets.issue_play();
            pending_issued_tx.send(()).unwrap();
            observed_rx.recv().unwrap();
            if cancel_with_queue_edit {
                play_tickets.issue_queue_edit();
            } else {
                play_tickets.abandon_play(pending);
            }
            resolved_tx.send(()).unwrap();
        });

        eof.join().unwrap();
        play.join().unwrap();
        assert_eq!(
            outcome_rx.recv().unwrap(),
            AdvanceOutcome::Deferred,
            "an owned source restored after a cancelled play must retry EOF"
        );
    }
}

#[test]
fn concurrent_eof_and_stop_never_resurrects_the_source() {
    let _serial = crate::playback::transition::test_support::serialize_playback_transition_test();
    let tickets = Arc::new(PlaybackTransitionTickets::default());
    let source = tickets.issue_play();
    tickets.commit_source(source);
    let commits = Arc::new(AtomicUsize::new(0));
    let stopped = Arc::new(AtomicBool::new(false));
    let barrier = Arc::new(Barrier::new(2));

    let eof_tickets = Arc::clone(&tickets);
    let eof_commits = Arc::clone(&commits);
    let eof_barrier = Arc::clone(&barrier);
    let eof = thread::spawn(move || {
        eof_barrier.wait();
        let _transition = lock_playback_transition().unwrap();
        if NextTransition::Source(source).is_current(&eof_tickets) {
            eof_tickets.commit_source(source);
            eof_commits.fetch_add(1, Ordering::SeqCst);
        }
    });

    let stop_tickets = Arc::clone(&tickets);
    let stop_flag = Arc::clone(&stopped);
    let stop_barrier = Arc::clone(&barrier);
    let stop = thread::spawn(move || {
        stop_barrier.wait();
        let ticket = stop_tickets.issue_stop();
        run_stop_transition_with_tickets(&stop_tickets, ticket, || {
            stop_flag.store(true, Ordering::SeqCst)
        })
        .unwrap();
    });

    eof.join().unwrap();
    stop.join().unwrap();

    assert!(stopped.load(Ordering::SeqCst), "Stop must always apply");
    assert!(tickets.for_source(source).is_none());
    assert!(commits.load(Ordering::SeqCst) <= 1);
}

#[test]
fn stop_issued_while_eof_commits_still_revokes_the_source() {
    let _serial = crate::playback::transition::test_support::serialize_playback_transition_test();
    let tickets = Arc::new(PlaybackTransitionTickets::default());
    let source = tickets.issue_play();
    tickets.commit_source(source);
    let stopped = Arc::new(AtomicBool::new(false));
    let barrier = Arc::new(Barrier::new(2));
    let (eof_checked_tx, eof_checked_rx) = mpsc::channel();
    let (release_eof_tx, release_eof_rx) = mpsc::channel();
    let (stop_issued_tx, stop_issued_rx) = mpsc::channel();
    let (eof_committed_tx, eof_committed_rx) = mpsc::channel();

    let eof_tickets = Arc::clone(&tickets);
    let eof_barrier = Arc::clone(&barrier);
    let eof = thread::spawn(move || {
        eof_barrier.wait();
        let _transition = lock_playback_transition().unwrap();
        let committed = NextTransition::Source(source).is_current(&eof_tickets);
        if committed {
            eof_checked_tx.send(()).unwrap();
            release_eof_rx.recv().unwrap();
            eof_tickets.commit_source(source);
        }
        eof_committed_tx.send(committed).unwrap();
    });

    let stop_tickets = Arc::clone(&tickets);
    let stop_flag = Arc::clone(&stopped);
    let stop_barrier = Arc::clone(&barrier);
    let stop = thread::spawn(move || {
        stop_barrier.wait();
        eof_checked_rx.recv().unwrap();
        let ticket = stop_tickets.issue_stop();
        stop_issued_tx.send(()).unwrap();
        run_stop_transition_with_tickets(&stop_tickets, ticket, || {
            stop_flag.store(true, Ordering::SeqCst)
        })
        .unwrap();
    });

    stop_issued_rx.recv().unwrap();
    release_eof_tx.send(()).unwrap();
    eof.join().unwrap();
    stop.join().unwrap();

    assert!(eof_committed_rx.recv().unwrap());
    assert!(stopped.load(Ordering::SeqCst));
    assert!(tickets.for_source(source).is_none());
}

#[test]
fn stop_ticket_prevents_natural_completion_from_advancing_or_enqueueing_next() {
    use super::{AdvanceAttempt, AdvanceOutcome, advance_with_tickets};

    let _serial = crate::playback::transition::test_support::serialize_playback_transition_test();
    let tickets = PlaybackTransitionTickets::default();
    let source = tickets.issue_play();
    tickets.commit_source(source);
    let _stop = tickets.issue_stop();
    let selected = AtomicBool::new(false);
    let (outcome, _) =
        advance_with_tickets::<()>(&tickets, NextTransition::Source(source), |_, _| {
            selected.store(true, Ordering::SeqCst);
            Ok(AdvanceAttempt::Completed(()))
        })
        .unwrap();
    assert_eq!(outcome, AdvanceOutcome::Revoked);
    assert!(
        !selected.load(Ordering::SeqCst),
        "natural completion must not select or enqueue a next track after a newer Stop"
    );
    assert!(tickets.for_source(source).is_none());
}
