use std::time::Instant;
use tauri::{AppHandle, Manager};

use crate::audio::player::AudioPlayer;
use crate::error::AppError;
use crate::library::{database::Database, play_history::PlayHistoryWriter};
use crate::models::Track;

use super::events::{emit_queue_position_changed, queue_position_payload};
use super::queue::{PlaybackQueue, QueueState};
use super::support::{playback_debug_enabled, record_play, track_eq_override_for_play};
use super::transition::{
    PLAYBACK_TRANSITION_TICKETS, PlaybackTransitionTicket, PlaybackTransitionTickets,
    lock_playback_transition, request_playback_transition, run_latest_transition,
};

struct QueueTransaction<'a> {
    queue: &'a mut PlaybackQueue,
    snapshot: Option<PlaybackQueue>,
}

impl<'a> QueueTransaction<'a> {
    fn begin(queue: &'a mut PlaybackQueue) -> Self {
        let snapshot = queue.clone();
        Self {
            queue,
            snapshot: Some(snapshot),
        }
    }

    fn queue(&self) -> &PlaybackQueue {
        self.queue
    }

    fn queue_mut(&mut self) -> &mut PlaybackQueue {
        self.queue
    }

    fn commit(mut self) {
        self.snapshot = None;
    }
}

impl Drop for QueueTransaction<'_> {
    fn drop(&mut self) {
        if let Some(snapshot) = self.snapshot.take() {
            self.queue.restore(snapshot);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AdvanceOutcome {
    /// The next track was committed and queued for loading.
    Advanced,
    /// A pending explicit play owns the source; EOF must retry later.
    Deferred,
    /// The queue had no next track or the transition was otherwise handled.
    Handled,
    /// The source ownership was revoked (for example by Stop).
    Revoked,
}

pub(crate) enum AdvanceAttempt<T> {
    Completed(T),
    Terminal,
    Superseded,
}

#[derive(Clone, Copy)]
pub(crate) enum NextTransition {
    Explicit(PlaybackTransitionTicket),
    Source(PlaybackTransitionTicket),
}

impl NextTransition {
    fn is_current(self, tickets: &PlaybackTransitionTickets) -> bool {
        match self {
            Self::Explicit(ticket) => tickets.is_current(ticket),
            Self::Source(owner) => tickets.for_source(owner).is_some(),
        }
    }
}

fn classify_unavailable(
    tickets: &PlaybackTransitionTickets,
    transition: NextTransition,
) -> AdvanceOutcome {
    match transition {
        NextTransition::Explicit(_) => AdvanceOutcome::Handled,
        NextTransition::Source(owner) => match tickets.source_state(owner) {
            // A pending play that failed or was cancelled restores ownership
            // of the still-active source. EOF must retry rather than treat
            // that as a terminal stop and release the output session.
            crate::playback::transition::SourceOwnership::Owned(_)
            | crate::playback::transition::SourceOwnership::PendingPlay => AdvanceOutcome::Deferred,
            crate::playback::transition::SourceOwnership::Revoked => AdvanceOutcome::Revoked,
        },
    }
}

pub(crate) fn advance_with_tickets<T>(
    tickets: &PlaybackTransitionTickets,
    transition: NextTransition,
    attempt: impl FnOnce(
        &dyn Fn() -> bool,
        PlaybackTransitionTicket,
    ) -> Result<AdvanceAttempt<T>, AppError>,
) -> Result<(AdvanceOutcome, Option<T>), AppError> {
    let _transition = lock_playback_transition()?;
    // Queue-only edits may issue a ticket while EOF waits for this lock or
    // during source lookup. They cannot revoke an active source's ownership.
    let current = || transition.is_current(tickets);
    if !current() {
        return Ok((classify_unavailable(tickets, transition), None));
    }
    let ticket = match transition {
        NextTransition::Explicit(ticket) => ticket,
        NextTransition::Source(owner) => match tickets.for_source(owner) {
            Some(ticket) => ticket,
            None => return Ok((classify_unavailable(tickets, transition), None)),
        },
    };
    match attempt(&current, ticket)? {
        AdvanceAttempt::Completed(value) => Ok((AdvanceOutcome::Advanced, Some(value))),
        AdvanceAttempt::Terminal => Ok((AdvanceOutcome::Handled, None)),
        AdvanceAttempt::Superseded => Ok((classify_unavailable(tickets, transition), None)),
    }
}

fn commit_selected_track(
    player: &AudioPlayer,
    db: &Database,
    ticket: PlaybackTransitionTicket,
    track: &Track,
) -> Result<bool, AppError> {
    let path = track.file_path.clone();
    let track_eq_override = track_eq_override_for_play(db, &track.id);
    let loaded = PLAYBACK_TRANSITION_TICKETS
        .commit_source_with_load(ticket, || {
            player.load_track_with_eq_override(&path, track.clone(), track_eq_override, ticket)
        })
        .map_err(AppError::Other)?;
    Ok(loaded.is_some())
}

/// Skip to the next track in the queue.
pub(crate) fn advance_to_next(
    app: &AppHandle,
    user_initiated: bool,
    player: &AudioPlayer,
    queue: &QueueState,
    db: &Database,
    ticket: PlaybackTransitionTicket,
) -> Result<(), AppError> {
    advance_to_next_impl(
        app,
        user_initiated,
        player,
        queue,
        db,
        NextTransition::Explicit(ticket),
    )
    .map(|_| ())
}

pub(crate) fn advance_to_next_from_source(
    app: &AppHandle,
    player: &AudioPlayer,
    queue: &QueueState,
    db: &Database,
    owner: PlaybackTransitionTicket,
) -> Result<AdvanceOutcome, AppError> {
    advance_to_next_impl(app, false, player, queue, db, NextTransition::Source(owner))
}

fn advance_to_next_impl(
    app: &AppHandle,
    user_initiated: bool,
    player: &AudioPlayer,
    queue: &QueueState,
    db: &Database,
    next_transition: NextTransition,
) -> Result<AdvanceOutcome, AppError> {
    let explicit_ticket = match next_transition {
        NextTransition::Explicit(ticket) => Some(ticket),
        NextTransition::Source(_) => None,
    };
    let result = advance_with_tickets(
        &PLAYBACK_TRANSITION_TICKETS,
        next_transition,
        |current, ticket| {
            let started = Instant::now();
            let (next, payload) = {
                let mut q = queue.0.lock().map_err(|e| AppError::Other(e.to_string()))?;
                let mut transaction = QueueTransaction::begin(&mut q);
                let next = transaction.queue_mut().next(user_initiated).cloned();
                if let Some(track) = &next {
                    if !commit_selected_track(player, db, ticket, track)? {
                        return Ok(AdvanceAttempt::Superseded);
                    }
                } else if !current() {
                    return Ok(AdvanceAttempt::Superseded);
                }
                let payload = queue_position_payload(transaction.queue());
                transaction.commit();
                (next, payload)
            };
            emit_queue_position_changed(app, &payload);

            let attempt = if let Some(track) = next {
                record_play(&app.state::<PlayHistoryWriter>(), &track.id, "next_track");
                AdvanceAttempt::Completed(())
            } else {
                player.stop();
                PLAYBACK_TRANSITION_TICKETS.source_stopped(ticket);
                AdvanceAttempt::Terminal
            };

            if playback_debug_enabled() {
                eprintln!(
                    "[PlaybackCommand] next_track user_initiated={user_initiated} took={:?}",
                    started.elapsed()
                );
            }
            Ok(attempt)
        },
    );
    if result.is_err()
        && let Some(ticket) = explicit_ticket
    {
        PLAYBACK_TRANSITION_TICKETS.abandon_play(ticket);
    }
    result.map(|(outcome, _)| outcome)
}

#[cfg(test)]
#[test]
fn eof_survives_a_queue_edit_between_validation_and_commit() {
    let tickets = PlaybackTransitionTickets::default();
    let source = tickets.issue_play();
    tickets.commit_source(source);
    let eof = NextTransition::Source(source);
    let explicit = NextTransition::Explicit(source);
    assert!(eof.is_current(&tickets));
    tickets.issue_queue_edit();
    assert!(eof.is_current(&tickets));
    assert!(!explicit.is_current(&tickets));
    tickets.issue_stop();
    assert!(!eof.is_current(&tickets));
}

fn debug_log_event(event_type: &str, message: &str) {
    if playback_debug_enabled() {
        crate::utils::log_rust_event(event_type, message);
    }
}

pub(crate) fn previous_track(
    app: &AppHandle,
    user_initiated: Option<bool>,
    player: &AudioPlayer,
    queue: &QueueState,
    db: &Database,
    ticket: PlaybackTransitionTicket,
) -> Result<(), AppError> {
    let _ = run_latest_transition(ticket, || {
        let started = Instant::now();
        let is_user = user_initiated.unwrap_or(true);
        let (previous, payload) = {
            let mut q = queue.0.lock().map_err(|e| AppError::Other(e.to_string()))?;
            let mut transaction = QueueTransaction::begin(&mut q);
            let before = transaction.queue().get_current_index();
            let previous = transaction.queue_mut().previous(is_user).cloned();
            if let Some(track) = &previous {
                if !commit_selected_track(player, db, ticket, track)? {
                    return Ok(());
                }
            } else if !PLAYBACK_TRANSITION_TICKETS.is_current(ticket) {
                return Ok(());
            }
            let payload = (previous.is_some() || transaction.queue().get_current_index() != before)
                .then(|| queue_position_payload(transaction.queue()));
            transaction.commit();
            (previous, payload)
        };
        if let Some(payload) = payload {
            emit_queue_position_changed(app, &payload);
        }

        if let Some(track) = previous {
            record_play(
                &app.state::<PlayHistoryWriter>(),
                &track.id,
                "previous_track",
            );
        }

        if playback_debug_enabled() {
            eprintln!(
                "[PlaybackCommand] previous_track user_initiated={is_user} took={:?}",
                started.elapsed()
            );
        }

        Ok(())
    })?;
    Ok(())
}

pub(crate) fn skip_tracks(
    app: &AppHandle,
    delta: i32,
    user_initiated: Option<bool>,
    player: &AudioPlayer,
    queue: &QueueState,
    db: &Database,
) -> Result<(), AppError> {
    let started = Instant::now();
    let is_user = user_initiated.unwrap_or(true);
    debug_log_event(
        "skip_tracks",
        &format!("Entered: delta={delta}, user={is_user}"),
    );

    if delta == 0 {
        return Ok(());
    }

    let ticket = request_playback_transition();
    let _ = run_latest_transition(ticket, || {
        let (selected, payload) = {
            debug_log_event("skip_tracks", "Locking queue");
            let mut q = queue.0.lock().map_err(|e| AppError::Other(e.to_string()))?;
            let mut transaction = QueueTransaction::begin(&mut q);
            debug_log_event("skip_tracks", "Queue locked");
            let mut selected = None;

            if delta > 0 {
                for _ in 0..delta {
                    selected = transaction.queue_mut().next(is_user).cloned();
                    if selected.is_none() {
                        break;
                    }
                }
            } else {
                for _ in 0..delta.unsigned_abs() {
                    match transaction.queue_mut().previous(is_user).cloned() {
                        Some(track) => selected = Some(track),
                        None => break,
                    }
                }
            }

            if let Some(track) = &selected {
                if !commit_selected_track(player, db, ticket, track)? {
                    return Ok(());
                }
            } else if !PLAYBACK_TRANSITION_TICKETS.is_current(ticket) {
                return Ok(());
            } else if delta > 0 {
                player.stop();
                PLAYBACK_TRANSITION_TICKETS.source_stopped(ticket);
            }

            debug_log_event("skip_tracks", "Emitting queue position");
            let payload = queue_position_payload(transaction.queue());
            transaction.commit();
            (selected, payload)
        };
        emit_queue_position_changed(app, &payload);

        if let Some(track) = selected {
            let path = track.file_path.clone();
            debug_log_event(
                "skip_tracks",
                &format!("Selected track: id={}, title={}", track.id, track.title),
            );
            record_play(&app.state::<PlayHistoryWriter>(), &track.id, "skip_tracks");
            debug_log_event("skip_tracks", &format!("Loading track: path={}", path));
            debug_log_event("skip_tracks", "load_track called on player state");
        } else if delta > 0 {
            debug_log_event("skip_tracks", "No track selected; stopping player");
        }

        if playback_debug_enabled() {
            eprintln!(
                "[PlaybackCommand] skip_tracks delta={delta} user_initiated={is_user} took={:?}",
                started.elapsed()
            );
        }
        debug_log_event("skip_tracks", "Completed successfully");

        Ok(())
    })?;
    Ok(())
}

pub(crate) fn play_queue_index(
    app: &AppHandle,
    index: usize,
    player: &AudioPlayer,
    queue: &QueueState,
    db: &Database,
    ticket: PlaybackTransitionTicket,
) -> Result<(), AppError> {
    let _ = run_latest_transition(ticket, || {
        let (selected, payload) = {
            let mut q = queue.0.lock().map_err(|e| AppError::Other(e.to_string()))?;
            let mut transaction = QueueTransaction::begin(&mut q);
            let selected = transaction.queue_mut().jump_to(index).cloned();
            if let Some(track) = &selected {
                if !commit_selected_track(player, db, ticket, track)? {
                    return Ok(());
                }
            } else if !PLAYBACK_TRANSITION_TICKETS.is_current(ticket) {
                return Ok(());
            }
            let payload = selected
                .as_ref()
                .map(|_| queue_position_payload(transaction.queue()));
            transaction.commit();
            (selected, payload)
        };
        if let Some(payload) = payload {
            emit_queue_position_changed(app, &payload);
        }

        if let Some(track) = selected {
            record_play(
                &app.state::<PlayHistoryWriter>(),
                &track.id,
                "play_queue_index",
            );
        }

        Ok(())
    })?;
    Ok(())
}

#[cfg(test)]
mod queue_transaction_tests {
    use super::QueueTransaction;
    use crate::models::Track;
    use crate::playback::queue::PlaybackQueue;

    fn track(id: &str) -> Track {
        Track {
            id: id.to_string(),
            title: id.to_string(),
            artist: "Artist".to_string(),
            album: "Album".to_string(),
            album_artist: "Artist".to_string(),
            genre: String::new(),
            year: None,
            track_number: None,
            disc_number: None,
            duration_secs: 180.0,
            file_path: format!("/music/{id}.flac"),
            file_size: 0,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            normalization_source: None,
            file_modified_unix: None,
            date_added: "2024-01-01T00:00:00Z".to_string(),
        }
    }

    #[test]
    fn rollback_allocates_fresh_revision_and_invalidates_preloaded_tokens() {
        let mut queue = PlaybackQueue::new();
        queue.replace(vec![track("A"), track("B")]);
        let before = queue.revision();
        let (token, _) = queue.preload_candidate().expect("preload candidate");

        {
            let mut transaction = QueueTransaction::begin(&mut queue);
            assert_eq!(
                transaction
                    .queue_mut()
                    .next(true)
                    .map(|track| track.id.as_str()),
                Some("B")
            );
            assert_eq!(transaction.queue().get_current_index(), Some(1));
        }

        assert_eq!(queue.get_current_index(), Some(0));
        assert!(
            queue.revision() >= before + 2,
            "mutation and rollback must both advance the payload revision"
        );
        assert!(
            !token.is_current(),
            "pre-rollback preload token must not revive"
        );
        let (fresh, _) = queue.preload_candidate().expect("fresh candidate");
        assert!(fresh.is_current());
        assert_eq!(
            queue
                .commit_preloaded_next(fresh)
                .map(|track| track.id.as_str()),
            Some("B")
        );
    }
}

#[cfg(test)]
mod concurrency_tests {
    use super::NextTransition;
    use crate::playback::transition::{
        PlaybackTransitionTickets, lock_playback_transition, run_stop_transition_with_tickets,
    };
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier, mpsc};
    use std::thread;

    #[test]
    fn play_issued_between_source_check_and_commit_defers_then_retries() {
        let _serial = crate::playback::transition::serialize_playback_transition_test();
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
        let _serial = crate::playback::transition::serialize_playback_transition_test();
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
        let _serial = crate::playback::transition::serialize_playback_transition_test();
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
        let _serial = crate::playback::transition::serialize_playback_transition_test();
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

        let _serial = crate::playback::transition::serialize_playback_transition_test();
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
}
