use std::sync::{Mutex, MutexGuard};

use crate::error::AppError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PlaybackTransitionTicket {
    order: u64,
    transport: u64,
}

impl PlaybackTransitionTicket {
    pub(crate) const INITIAL: Self = Self {
        order: 0,
        transport: 0,
    };
}

static PLAYBACK_TRANSITION_LOCK: Mutex<()> = Mutex::new(());

pub(crate) struct PlaybackTransitionTickets(Mutex<PlaybackTransitionTicket>);

impl Default for PlaybackTransitionTickets {
    fn default() -> Self {
        Self(Mutex::new(PlaybackTransitionTicket::INITIAL))
    }
}

impl PlaybackTransitionTickets {
    pub(crate) fn issue(&self) -> PlaybackTransitionTicket {
        let mut latest = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        latest.order = latest.order.wrapping_add(1);
        latest.transport = latest.order;
        *latest
    }

    // Clear commands still cancel pending explicit work, but do not take
    // ownership away from an already loaded source.
    pub(crate) fn issue_queue_edit(&self) -> PlaybackTransitionTicket {
        let mut latest = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        latest.order = latest.order.wrapping_add(1);
        *latest
    }

    pub(crate) fn is_current(&self, ticket: PlaybackTransitionTicket) -> bool {
        self.current() == ticket
    }

    pub(crate) fn current(&self) -> PlaybackTransitionTicket {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn for_source(
        &self,
        owner: PlaybackTransitionTicket,
    ) -> Option<PlaybackTransitionTicket> {
        let latest = self.current();
        (owner.transport == latest.transport).then_some(latest)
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
    PlaybackTransitionTickets(Mutex::new(PlaybackTransitionTicket::INITIAL));

/// Assign a request-order ticket before an intentional playback transition is
/// handed to another thread or worker.
pub(crate) fn request_playback_transition() -> PlaybackTransitionTicket {
    PLAYBACK_TRANSITION_TICKETS.issue()
}

// This serializes authoritative track and queue mutations with sibling
// commands. Slow source preparation runs outside this lock; commands revalidate
// their ticket and selected source before committing under the lock.
pub(crate) fn lock_playback_transition() -> Result<MutexGuard<'static, ()>, AppError> {
    PLAYBACK_TRANSITION_LOCK
        .lock()
        .map_err(|error| AppError::Other(error.to_string()))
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

/// A queue-only edit must not swallow an already requested Stop. A newer
/// transport request can supersede it, as with any other transport command.
pub(crate) fn run_stop_transition(
    ticket: PlaybackTransitionTicket,
    stop: impl FnOnce(),
) -> Result<(), AppError> {
    let _transition = lock_playback_transition()?;
    apply_stop_if_owned(&PLAYBACK_TRANSITION_TICKETS, ticket, stop);
    Ok(())
}

fn apply_stop_if_owned(
    tickets: &PlaybackTransitionTickets,
    ticket: PlaybackTransitionTicket,
    stop: impl FnOnce(),
) {
    if tickets.for_source(ticket).is_some() {
        stop();
    }
}

#[cfg(test)]
#[test]
fn queue_clear_cannot_cancel_stop_but_new_transport_can() {
    let tickets = PlaybackTransitionTickets::default();
    let playing = tickets.issue();
    let stop = tickets.issue();
    tickets.issue_queue_edit();
    assert!(tickets.for_source(playing).is_none());
    let mut stopped = false;
    apply_stop_if_owned(&tickets, stop, || stopped = true);
    assert!(stopped);

    tickets.issue();
    apply_stop_if_owned(&tickets, stop, || {
        panic!("Stop must not cancel newer transport")
    });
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
