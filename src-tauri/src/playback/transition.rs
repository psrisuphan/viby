use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

use crate::error::AppError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PlaybackTransitionTicket(pub(crate) u64);

static PLAYBACK_TRANSITION_LOCK: Mutex<()> = Mutex::new(());

#[derive(Default)]
pub(crate) struct PlaybackTransitionTickets(AtomicU64);

impl PlaybackTransitionTickets {
    pub(crate) fn issue(&self) -> PlaybackTransitionTicket {
        PlaybackTransitionTicket(self.0.fetch_add(1, Ordering::SeqCst).wrapping_add(1))
    }

    pub(crate) fn is_current(&self, ticket: PlaybackTransitionTicket) -> bool {
        self.0.load(Ordering::SeqCst) == ticket.0
    }

    pub(crate) fn current(&self) -> PlaybackTransitionTicket {
        PlaybackTransitionTicket(self.0.load(Ordering::SeqCst))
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
}

pub(crate) static PLAYBACK_TRANSITION_TICKETS: PlaybackTransitionTickets =
    PlaybackTransitionTickets(AtomicU64::new(0));

/// Assign a request-order ticket before an intentional playback transition is
/// handed to another thread or worker.
pub(crate) fn request_playback_transition() -> PlaybackTransitionTicket {
    PLAYBACK_TRANSITION_TICKETS.issue()
}

/// Snapshot the latest explicit request for automatic audio-engine transitions.
/// This lets natural track completion yield to a newer user request without
/// making the automatic transition itself supersede that request.
pub(crate) fn current_playback_transition() -> PlaybackTransitionTicket {
    PLAYBACK_TRANSITION_TICKETS.current()
}

// This serializes authoritative track and queue mutations with sibling
// commands. Slow source preparation runs outside this lock; commands revalidate
// their ticket and selected source before committing under the lock.
pub(crate) fn lock_playback_transition() -> Result<MutexGuard<'static, ()>, AppError> {
    PLAYBACK_TRANSITION_LOCK
        .lock()
        .map_err(|error| AppError::Other(error.to_string()))
}

#[cfg(test)]
pub(crate) fn playback_transition_is_locked() -> bool {
    PLAYBACK_TRANSITION_LOCK.try_lock().is_err()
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
    tickets.apply_if_current(ticket, action)
}

pub(crate) fn run_latest_transition<T>(
    ticket: PlaybackTransitionTicket,
    action: impl FnOnce() -> Result<T, AppError>,
) -> Result<Option<T>, AppError> {
    run_latest_transition_with_tickets(&PLAYBACK_TRANSITION_TICKETS, ticket, action)
}

pub(crate) fn playback_ipc_ingress_ticket(
    tickets: &PlaybackTransitionTickets,
    command: &str,
) -> Option<PlaybackTransitionTicket> {
    matches!(command, "play_track" | "play_tracks").then(|| tickets.issue())
}

pub(crate) fn run_latest_prepare_and_apply_with_tickets<T, Prepared>(
    tickets: &PlaybackTransitionTickets,
    ticket: PlaybackTransitionTicket,
    prepare: impl FnOnce() -> Result<Prepared, AppError>,
    apply: impl FnOnce(Prepared) -> Result<T, AppError>,
) -> Result<Option<T>, AppError> {
    if !tickets.is_current(ticket) {
        return Ok(None);
    }

    let prepared = prepare()?;
    run_latest_transition_with_tickets(tickets, ticket, || apply(prepared))
}
