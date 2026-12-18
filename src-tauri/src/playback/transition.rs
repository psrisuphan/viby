use std::sync::{Mutex, MutexGuard};

use crate::error::AppError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PlaybackTransitionTicket {
    request: u64,
    transport: u64,
}

impl PlaybackTransitionTicket {
    #[cfg(test)]
    pub(crate) const INITIAL: Self = Self {
        request: 0,
        transport: 0,
    };
}

static PLAYBACK_TRANSITION_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug)]
struct PlaybackTransitionState {
    latest_request: u64,
    latest_transport: u64,
    live_source_transport: Option<u64>,
    pending_play: Option<PlaybackTransitionTicket>,
    pending_stop: Option<PlaybackTransitionTicket>,
}

impl Default for PlaybackTransitionState {
    fn default() -> Self {
        Self {
            latest_request: 0,
            latest_transport: 0,
            live_source_transport: Some(0),
            pending_play: None,
            pending_stop: None,
        }
    }
}

pub(crate) struct PlaybackTransitionTickets(Mutex<PlaybackTransitionState>);

impl Default for PlaybackTransitionTickets {
    fn default() -> Self {
        Self(Mutex::new(PlaybackTransitionState::default()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SourceOwnership {
    Owned(PlaybackTransitionTicket),
    PendingPlay,
    Revoked,
}

impl PlaybackTransitionTickets {
    fn state(&self) -> MutexGuard<'_, PlaybackTransitionState> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Admit an explicit play request. It cancels older work immediately but
    /// only takes source ownership if the request successfully commits a load.
    pub(crate) fn issue_play(&self) -> PlaybackTransitionTicket {
        let mut state = self.state();
        state.latest_request = state.latest_request.wrapping_add(1);
        state.latest_transport = state.latest_transport.wrapping_add(1);
        let ticket = PlaybackTransitionTicket {
            request: state.latest_request,
            transport: state.latest_transport,
        };
        state.pending_play = Some(ticket);
        state.pending_stop = None;
        ticket
    }

    /// Admit a Stop request. Unlike a play request, Stop revokes ownership of
    /// a live source while pending and cannot be cancelled by a queue edit.
    pub(crate) fn issue_stop(&self) -> PlaybackTransitionTicket {
        let mut state = self.state();
        state.latest_request = state.latest_request.wrapping_add(1);
        state.latest_transport = state.latest_transport.wrapping_add(1);
        let ticket = PlaybackTransitionTicket {
            request: state.latest_request,
            transport: state.latest_transport,
        };
        state.pending_play = None;
        state.pending_stop = Some(ticket);
        ticket
    }

    /// Queue-only edits cancel pending explicit work but do not revoke Stop or
    /// steal source ownership from the still-playing source.
    pub(crate) fn issue_queue_edit(&self) -> PlaybackTransitionTicket {
        let mut state = self.state();
        state.latest_request = state.latest_request.wrapping_add(1);
        state.pending_play = None;
        PlaybackTransitionTicket {
            request: state.latest_request,
            transport: state.live_source_transport.unwrap_or(0),
        }
    }

    pub(crate) fn is_current(&self, ticket: PlaybackTransitionTicket) -> bool {
        ticket.request == self.state().latest_request
    }

    /// Bind the source's ownership to an applied load or Stop transition.
    #[cfg(test)]
    pub(crate) fn commit_source(&self, ticket: PlaybackTransitionTicket) {
        let mut state = self.state();
        if state.pending_play == Some(ticket) {
            state.pending_play = None;
        }
        state.live_source_transport = Some(ticket.transport);
    }

    /// Revalidate a ticket, enqueue its load, and commit source ownership as
    /// one unit relative to Stop, queue edits, and newer play requests.
    ///
    /// The ticket state lock is held across the load enqueue so a newer intent
    /// cannot be issued between the final check and the ownership commit. If
    /// the ticket is already stale the load closure never runs; if the load
    /// fails the previous source ownership is left untouched.
    pub(crate) fn commit_source_with_load<T, E>(
        &self,
        ticket: PlaybackTransitionTicket,
        load: impl FnOnce() -> Result<T, E>,
    ) -> Result<Option<T>, E> {
        let mut state = self.state();
        if state.latest_request != ticket.request {
            return Ok(None);
        }
        let loaded = load()?;
        if state.pending_play == Some(ticket) {
            state.pending_play = None;
        }
        state.live_source_transport = Some(ticket.transport);
        Ok(Some(loaded))
    }

    /// A play request that failed or was cancelled must leave the still-playing
    /// source in ownership so gapless/EOF advancement keeps working.
    pub(crate) fn abandon_play(&self, ticket: PlaybackTransitionTicket) {
        let mut state = self.state();
        if state.pending_play == Some(ticket) {
            state.pending_play = None;
        }
    }

    /// Mark the current source as stopped after its final track ends.
    pub(crate) fn source_stopped(&self, ticket: PlaybackTransitionTicket) {
        let mut state = self.state();
        if state.pending_play == Some(ticket) {
            state.pending_play = None;
        }
        if state.pending_stop == Some(ticket) {
            state.pending_stop = None;
        }
        state.live_source_transport = None;
    }

    pub(crate) fn source_state(&self, owner: PlaybackTransitionTicket) -> SourceOwnership {
        let state = self.state();
        if state.live_source_transport != Some(owner.transport) || state.pending_stop.is_some() {
            return SourceOwnership::Revoked;
        }
        if state.pending_play.is_some() {
            return SourceOwnership::PendingPlay;
        }
        SourceOwnership::Owned(PlaybackTransitionTicket {
            request: state.latest_request,
            transport: owner.transport,
        })
    }

    pub(crate) fn for_source(
        &self,
        owner: PlaybackTransitionTicket,
    ) -> Option<PlaybackTransitionTicket> {
        match self.source_state(owner) {
            SourceOwnership::Owned(ticket) => Some(ticket),
            SourceOwnership::PendingPlay | SourceOwnership::Revoked => None,
        }
    }

    pub(crate) fn apply_if_current<T>(
        &self,
        ticket: PlaybackTransitionTicket,
        action: impl FnOnce() -> Result<T, AppError>,
    ) -> Result<Option<T>, AppError> {
        if !self.is_current(ticket) {
            return Ok(None);
        }

        Ok(Some(action()?))
    }

    fn take_stop_if_current(&self, ticket: PlaybackTransitionTicket) -> bool {
        let mut state = self.state();
        if state.pending_stop != Some(ticket) {
            return false;
        }
        state.pending_stop = None;
        state.live_source_transport = None;
        true
    }
}

pub(crate) static PLAYBACK_TRANSITION_TICKETS: PlaybackTransitionTickets =
    PlaybackTransitionTickets(Mutex::new(PlaybackTransitionState {
        latest_request: 0,
        latest_transport: 0,
        live_source_transport: Some(0),
        pending_play: None,
        pending_stop: None,
    }));

/// Assign a request-order ticket before an intentional playback transition is
/// handed to another thread or worker.
pub(crate) fn request_playback_transition() -> PlaybackTransitionTicket {
    PLAYBACK_TRANSITION_TICKETS.issue_play()
}

// This serializes authoritative track and queue mutations with sibling
// commands. Slow source preparation runs outside this lock; commands revalidate
// their ticket and selected source before committing under the lock.
pub(crate) fn lock_playback_transition() -> Result<MutexGuard<'static, ()>, AppError> {
    PLAYBACK_TRANSITION_LOCK
        .lock()
        .map_err(|error| AppError::Other(error.to_string()))
}

/// Best-effort admission for audio-thread periodic work and publication.
/// Missing the lock must defer work instead of stalling the audio worker while
/// a UI transition or alias reconciliation owns it.
pub(crate) fn try_lock_playback_transition() -> Option<MutexGuard<'static, ()>> {
    match PLAYBACK_TRANSITION_LOCK.try_lock() {
        Ok(guard) => Some(guard),
        Err(std::sync::TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
        Err(std::sync::TryLockError::WouldBlock) => None,
    }
}

#[cfg(test)]
pub(crate) fn playback_transition_is_locked() -> bool {
    PLAYBACK_TRANSITION_LOCK.try_lock().is_err()
}

/// Run `action` while the process-global transition mutex is poisoned, then
/// clear the poison even if the action unwinds so later tests stay isolated.
#[cfg(test)]
pub(crate) fn with_poisoned_playback_transition_lock_for_test<T>(action: impl FnOnce() -> T) -> T {
    let poisoned = std::panic::catch_unwind(|| {
        let _guard = PLAYBACK_TRANSITION_LOCK.lock().expect("transition lock");
        panic!("poison transition lock for test");
    });
    assert!(poisoned.is_err(), "transition lock must be poisoned");
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(action));
    PLAYBACK_TRANSITION_LOCK.clear_poison();
    match outcome {
        Ok(value) => value,
        Err(payload) => std::panic::resume_unwind(payload),
    }
}

#[cfg(test)]
static PLAYBACK_TRANSITION_TEST_SERIAL: Mutex<()> = Mutex::new(());

/// Serializes tests that observe process-global transition lock ownership.
#[cfg(test)]
pub(crate) fn serialize_playback_transition_test() -> MutexGuard<'static, ()> {
    PLAYBACK_TRANSITION_TEST_SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(crate) fn run_latest_transition_with_tickets<T>(
    tickets: &PlaybackTransitionTickets,
    ticket: PlaybackTransitionTicket,
    action: impl FnOnce() -> Result<T, AppError>,
) -> Result<Option<T>, AppError> {
    let _transition = lock_playback_transition()?;
    let result = tickets.apply_if_current(ticket, action);
    // Synchronous callers either committed the source while holding the lock or
    // returned without taking ownership; in the latter case restore the live source.
    tickets.abandon_play(ticket);
    result
}

pub(crate) fn run_latest_transition<T>(
    ticket: PlaybackTransitionTicket,
    action: impl FnOnce() -> Result<T, AppError>,
) -> Result<Option<T>, AppError> {
    run_latest_transition_with_tickets(&PLAYBACK_TRANSITION_TICKETS, ticket, action)
}

/// A queue-only edit must not swallow an already requested Stop. A newer
/// transport request can supersede it, as with any other transport command.
pub(crate) fn run_stop_transition(
    ticket: PlaybackTransitionTicket,
    stop: impl FnOnce(),
) -> Result<(), AppError> {
    run_stop_transition_with_tickets(&PLAYBACK_TRANSITION_TICKETS, ticket, stop)
}

pub(crate) fn run_stop_transition_with_tickets(
    tickets: &PlaybackTransitionTickets,
    ticket: PlaybackTransitionTicket,
    stop: impl FnOnce(),
) -> Result<(), AppError> {
    let _transition = lock_playback_transition()?;
    apply_stop_if_owned(tickets, ticket, stop);
    Ok(())
}

fn apply_stop_if_owned(
    tickets: &PlaybackTransitionTickets,
    ticket: PlaybackTransitionTicket,
    stop: impl FnOnce(),
) {
    if tickets.take_stop_if_current(ticket) {
        stop();
    }
}

pub(crate) fn playback_ipc_ingress_ticket(
    tickets: &PlaybackTransitionTickets,
    command: &str,
) -> Option<PlaybackTransitionTicket> {
    matches!(command, "play_track" | "play_tracks").then(|| tickets.issue_play())
}

pub(crate) fn run_latest_prepare_and_apply_with_tickets<T, Prepared>(
    tickets: &PlaybackTransitionTickets,
    ticket: PlaybackTransitionTicket,
    prepare: impl FnOnce() -> Result<Prepared, AppError>,
    apply: impl FnOnce(Prepared) -> Result<T, AppError>,
) -> Result<Option<T>, AppError> {
    if !tickets.is_current(ticket) {
        tickets.abandon_play(ticket);
        return Ok(None);
    }

    let prepared = match prepare() {
        Ok(prepared) => prepared,
        Err(error) => {
            tickets.abandon_play(ticket);
            return Err(error);
        }
    };
    run_latest_transition_with_tickets(tickets, ticket, || apply(prepared))
}

#[cfg(test)]
mod tests {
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
                .commit_source_with_load(pending, || -> Result<(), ()> {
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
                    .commit_source_with_load(pending, || -> Result<(), ()> {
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
}
