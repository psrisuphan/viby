use super::*;

#[test]
fn queue_clear_cannot_cancel_stop_but_new_transport_can() {
    let tickets = PlaybackTransitionTickets::default();
    let playing = tickets.issue_play();
    tickets.commit_source(playing);
    let stop = tickets.issue_stop();
    tickets.issue_queue_edit();
    assert!(tickets.for_source(playing).is_none());
    let mut stopped = false;
    apply_stop_if_owned(&tickets, stop, || stopped = true);
    assert!(stopped);

    let newer_play = tickets.issue_play();
    let stale_stop = tickets.issue_stop();
    assert!(tickets.is_current(stale_stop));
    tickets.issue_play();
    apply_stop_if_owned(&tickets, stale_stop, || {
        panic!("Stop must not cancel newer transport")
    });
    assert!(!tickets.is_current(newer_play));
}

#[test]
fn stale_play_does_not_load_or_commit_after_queue_edit_or_stop() {
    for stop_variant in [false, true] {
        let tickets = PlaybackTransitionTickets::default();
        let playing = tickets.issue_play();
        tickets.commit_source(playing);
        let pending = tickets.issue_play();
        if stop_variant {
            let stop = tickets.issue_stop();
            apply_stop_if_owned(&tickets, stop, || {});
        } else {
            tickets.issue_queue_edit();
        }
        let mut loaded = false;
        let result = tickets
            .commit_source_with_load(pending, |_| -> Result<(), ()> {
                loaded = true;
                Ok(())
            })
            .unwrap();
        assert!(result.is_none());
        assert!(!loaded, "a stale play must not enqueue its load");
        assert_eq!(tickets.for_source(pending), None);
        if stop_variant {
            assert_eq!(tickets.for_source(playing), None);
        } else {
            assert!(
                tickets.for_source(playing).is_some(),
                "queue edit must preserve the live source"
            );
        }
    }
}

#[test]
fn load_commit_blocks_concurrent_stop_or_queue_edit_issuance() {
    use std::sync::{Arc, mpsc};
    use std::thread;
    use std::time::Duration;

    for stop_variant in [false, true] {
        let tickets = Arc::new(PlaybackTransitionTickets::default());
        let playing = tickets.issue_play();
        tickets.commit_source(playing);
        let pending = tickets.issue_play();
        let (load_entered_tx, load_entered_rx) = mpsc::channel();
        let (release_load_tx, release_load_rx) = mpsc::channel();
        let (issued_tx, issued_rx) = mpsc::channel();
        let (committed_tx, committed_rx) = mpsc::channel();

        let play_tickets = Arc::clone(&tickets);
        let play = thread::spawn(move || {
            let loaded = play_tickets
                .commit_source_with_load(pending, |_| -> Result<(), ()> {
                    load_entered_tx.send(()).unwrap();
                    release_load_rx.recv().unwrap();
                    Ok(())
                })
                .unwrap();
            committed_tx.send(loaded.is_some()).unwrap();
        });

        // The load closure holds the ticket-state lock until released, so
        // spawning the competing issuer only now makes the race deterministic:
        // it must block on issuance until the load commit finishes.
        load_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("load closure should enter and hold the ticket state lock");

        let issue_tickets = Arc::clone(&tickets);
        let issue = thread::spawn(move || {
            if stop_variant {
                let stop = issue_tickets.issue_stop();
                apply_stop_if_owned(&issue_tickets, stop, || {});
            } else {
                issue_tickets.issue_queue_edit();
            }
            issued_tx.send(()).unwrap();
        });

        assert!(
            issued_rx.recv_timeout(Duration::from_millis(50)).is_err(),
            "ticket issuance must wait while load commit is in flight"
        );
        release_load_tx.send(()).unwrap();
        assert!(
            committed_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("load commit should finish")
        );
        issued_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("issuance should proceed after commit");
        play.join().unwrap();
        issue.join().unwrap();

        if stop_variant {
            assert_eq!(tickets.for_source(pending), None);
            assert_eq!(tickets.for_source(playing), None);
        } else {
            assert!(
                tickets.for_source(pending).is_some(),
                "load ordered before queue edit owns the source"
            );
        }
    }
}

#[test]
fn failed_or_cancelled_play_restores_live_source_ownership() {
    let tickets = PlaybackTransitionTickets::default();
    let playing = tickets.issue_play();
    tickets.commit_source(playing);
    assert!(tickets.for_source(playing).is_some());

    let failed = tickets.issue_play();
    assert!(tickets.for_source(playing).is_none());
    tickets.abandon_play(failed);
    assert!(tickets.for_source(playing).is_some());

    let cancelled = tickets.issue_play();
    tickets.issue_queue_edit();
    assert!(!tickets.is_current(cancelled));
    assert!(tickets.for_source(playing).is_some());
}

#[test]
fn queue_add_ingress_tickets_are_queue_edits_that_supersede_older_work() {
    for command in [
        "add_to_queue",
        "add_to_queue_next",
        "add_tracks_to_queue",
        "add_tracks_to_queue_next",
    ] {
        let tickets = PlaybackTransitionTickets::default();
        let playing = tickets.issue_play();
        tickets.commit_source(playing);
        let pending_play = tickets.issue_play();

        let add_ticket = playback_ipc_ingress_ticket(&tickets, command)
            .expect("queue-add IPC command should receive an ingress ticket");

        assert!(
            !tickets.is_current(pending_play),
            "{command} must cancel the pending play it supersedes"
        );
        assert!(
            tickets.is_current(add_ticket),
            "{command} ticket should be the latest request"
        );
        assert!(
            tickets.for_source(playing).is_some(),
            "{command} must preserve the live source like other queue edits"
        );

        let newer_add = playback_ipc_ingress_ticket(&tickets, command)
            .expect("queue-add IPC command should receive an ingress ticket");
        assert!(
            !tickets.is_current(add_ticket),
            "a newer {command} must supersede the batch still resolving"
        );
        assert!(tickets.is_current(newer_add));
    }

    let tickets = PlaybackTransitionTickets::default();
    assert!(playback_ipc_ingress_ticket(&tickets, "play_track").is_some());
    assert!(playback_ipc_ingress_ticket(&tickets, "play_tracks").is_some());
    assert!(playback_ipc_ingress_ticket(&tickets, "pause").is_none());
}

#[test]
fn failed_preparation_reports_an_error_only_while_the_play_is_current() {
    let _serial = test_support::serialize_playback_transition_test();
    let prepare_then_fail = |supersede: &dyn Fn(&PlaybackTransitionTickets)| {
        let tickets = PlaybackTransitionTickets::default();
        let playing = tickets.issue_play();
        tickets.commit_source(playing);
        let pending = tickets.issue_play();
        let result = run_latest_prepare_and_apply_with_tickets(
            &tickets,
            pending,
            || -> Result<(), AppError> {
                supersede(&tickets);
                Err(AppError::Other("open failed".to_string()))
            },
            |_| true,
            |_| -> Result<(), AppError> { panic!("a failed preparation must not apply") },
        );
        (tickets, playing, result)
    };

    let (tickets, _, result) = prepare_then_fail(&|tickets| {
        tickets.issue_play();
    });
    assert!(matches!(result, Ok(None)), "newer Play: {result:?}");
    assert!(
        tickets.state().pending_play.is_some(),
        "the newer Play must stay pending"
    );

    let (tickets, _, result) = prepare_then_fail(&|tickets| {
        tickets.issue_stop();
    });
    assert!(matches!(result, Ok(None)), "Stop: {result:?}");
    assert!(tickets.state().pending_stop.is_some());

    let (tickets, playing, result) = prepare_then_fail(&|_| {});
    assert!(
        matches!(&result, Err(AppError::Other(message)) if message == "open failed"),
        "a current failure must still be reported: {result:?}"
    );
    assert!(
        tickets.for_source(playing).is_some(),
        "a current failure must abandon its ticket"
    );
}

#[test]
fn queue_addition_ingress_keeps_only_a_pending_queue_click() {
    for command in [
        "add_to_queue",
        "add_to_queue_next",
        "add_tracks_to_queue",
        "add_tracks_to_queue_next",
    ] {
        let tickets = PlaybackTransitionTickets::default();
        let playing = tickets.issue_play();
        tickets.commit_source(playing);
        let click = tickets.issue_play();
        tickets.attach_queue_click(click, 7);

        let older = playback_ipc_ingress_ticket(&tickets, command).unwrap();
        let newer = playback_ipc_ingress_ticket(&tickets, command).unwrap();
        assert!(tickets.is_current(click), "{command} must keep the click");
        assert!(tickets.is_current(newer));
        assert!(!tickets.is_current(older), "{command} is last-wins");
        assert_eq!(tickets.queue_click_before(newer), Some(7));
        // An addition already applying when a newer one is issued keeps its anchor.
        assert_eq!(tickets.queue_click_before(older), Some(7));
        assert_eq!(tickets.source_state(playing), SourceOwnership::PendingPlay);

        let loaded = tickets
            .commit_source_with_load(click, |_| Ok::<_, ()>(()))
            .unwrap();
        assert!(loaded.is_some(), "{command} must not block the commit");
        assert!(tickets.for_source(click).is_some());
        assert!(
            tickets.is_current(newer),
            "a committed click must not cancel the addition behind it"
        );
        assert_eq!(tickets.queue_click_before(newer), None);
        assert!(
            !tickets.is_current(click),
            "a committed click is no longer retained"
        );
    }
}

#[test]
fn queue_click_is_dropped_by_every_other_request() {
    let superseding: [(&str, fn(&PlaybackTransitionTickets)); 4] = [
        ("play", |tickets| {
            tickets.issue_play();
        }),
        ("stop", |tickets| {
            tickets.issue_stop();
        }),
        ("clear", |tickets| {
            tickets.issue_queue_edit();
        }),
        ("abandon", |tickets| {
            let click = tickets.state().pending_play.unwrap().ticket;
            tickets.abandon_play(click);
        }),
    ];
    for (name, supersede) in superseding {
        let tickets = PlaybackTransitionTickets::default();
        let click = tickets.issue_play();
        tickets.attach_queue_click(click, 7);
        tickets.issue_queue_addition();
        supersede(&tickets);
        let addition = tickets.issue_queue_addition();
        assert!(!tickets.is_current(click), "{name}");
        assert_eq!(tickets.queue_click_before(addition), None, "{name}");
        // A capture that finishes late must not revive the click.
        tickets.attach_queue_click(click, 7);
        assert!(!tickets.is_current(click), "{name}");
    }

    // Nor may it mark a newer play as a queue click.
    let tickets = PlaybackTransitionTickets::default();
    let click = tickets.issue_play();
    let newer = tickets.issue_play();
    tickets.attach_queue_click(click, 7);
    tickets.issue_queue_addition();
    assert!(!tickets.is_current(newer));
}

#[test]
fn queue_addition_does_not_revoke_a_pending_stop() {
    let tickets = PlaybackTransitionTickets::default();
    let playing = tickets.issue_play();
    tickets.commit_source(playing);
    let stop = tickets.issue_stop();
    tickets.issue_queue_addition();
    assert!(tickets.for_source(playing).is_none());
    assert!(tickets.take_stop_if_current(stop));
}

#[test]
fn queue_click_issued_after_an_addition_does_not_anchor_it() {
    let tickets = PlaybackTransitionTickets::default();
    let addition = tickets.issue_queue_addition();
    let click = tickets.issue_play();
    tickets.attach_queue_click(click, 7);
    assert_eq!(tickets.queue_click_before(addition), None);
}

#[test]
fn navigation_inherits_the_clicked_entry_but_not_its_survival() {
    let tickets = PlaybackTransitionTickets::default();
    let click = tickets.issue_play();
    tickets.attach_queue_click(click, 7);
    tickets.issue_queue_addition();

    let first = tickets.issue_navigation();
    assert!(!tickets.is_current(click), "navigation replaces the click");
    assert_eq!(tickets.navigation_base(first), Some(7));
    let second = tickets.issue_navigation();
    assert_eq!(tickets.navigation_base(first), None);
    assert_eq!(tickets.navigation_base(second), Some(7));

    tickets.issue_queue_addition();
    assert!(!tickets.is_current(second));
    let after_addition = tickets.issue_navigation();
    assert_eq!(tickets.navigation_base(after_addition), None);

    // Only a click still pending when navigation is issued provides a base.
    let superseding: [fn(&PlaybackTransitionTickets); 3] = [
        |tickets| {
            tickets.issue_play();
        },
        |tickets| {
            tickets.issue_stop();
        },
        |tickets| {
            tickets.issue_queue_edit();
        },
    ];
    for supersede in superseding {
        let click = tickets.issue_play();
        tickets.attach_queue_click(click, 7);
        supersede(&tickets);
        let navigation = tickets.issue_navigation();
        assert_eq!(tickets.navigation_base(navigation), None);
    }
    let click = tickets.issue_play();
    tickets.attach_queue_click(click, 7);
    tickets.commit_source(click);
    let navigation = tickets.issue_navigation();
    assert_eq!(tickets.navigation_base(navigation), None);
}
