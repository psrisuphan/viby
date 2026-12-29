use std::sync::{Mutex, MutexGuard};

use crate::error::AppError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PlaybackTransitionTicket {
    request: u64,
    transport: u64,
}

static PLAYBACK_TRANSITION_LOCK: Mutex<()> = Mutex::new(());

/// A play request that has been admitted but has not committed its source.
#[derive(Clone, Copy, Debug)]
struct PendingPlay {
    ticket: PlaybackTransitionTicket,
    target: PendingTarget,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingTarget {
    Unqueued,
    /// A click on this queue entry. Queue additions leave it pending.
    QueueClick(u64),
    /// Next/Previous stepping from the queue entry of the click it replaced.
    NavigationFrom(u64),
}

impl PendingPlay {
    fn queue_click(self) -> Option<u64> {
        match self.target {
            PendingTarget::QueueClick(entry_id) => Some(entry_id),
            PendingTarget::Unqueued | PendingTarget::NavigationFrom(_) => None,
        }
    }

    fn navigation_base(self) -> Option<u64> {
        match self.target {
            PendingTarget::QueueClick(entry_id) | PendingTarget::NavigationFrom(entry_id) => {
                Some(entry_id)
            }
            PendingTarget::Unqueued => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct PlaybackTransitionState {
    latest_request: u64,
    latest_transport: u64,
    live_source_transport: Option<u64>,
    pending_play: Option<PendingPlay>,
    pending_stop: Option<PlaybackTransitionTicket>,
    /// Latest Pause/Resume issued during `pending_play`; meaningless without one.
    pending_play_paused: bool,
}

impl Default for PlaybackTransitionState {
    fn default() -> Self {
        Self {
            latest_request: 0,
            latest_transport: 0,
            live_source_transport: Some(0),
            pending_play: None,
            pending_stop: None,
            pending_play_paused: false,
        }
    }
}

impl PlaybackTransitionState {
    fn pending_play_for(&self, ticket: PlaybackTransitionTicket) -> Option<PendingPlay> {
        self.pending_play.filter(|pending| pending.ticket == ticket)
    }

    /// The latest request is current, and so is a queue click that only queue
    /// additions have followed; anything else clears or replaces the click.
    fn is_current(&self, ticket: PlaybackTransitionTicket) -> bool {
        ticket.request == self.latest_request
            || self
                .pending_play_for(ticket)
                .is_some_and(|pending| pending.queue_click().is_some())
    }

    fn admit_play(&mut self, target: PendingTarget) -> PlaybackTransitionTicket {
        self.latest_request = self.latest_request.wrapping_add(1);
        self.latest_transport = self.latest_transport.wrapping_add(1);
        let ticket = PlaybackTransitionTicket {
            request: self.latest_request,
            transport: self.latest_transport,
        };
        self.pending_play = Some(PendingPlay { ticket, target });
        self.pending_play_paused = false;
        self.pending_stop = None;
        ticket
    }

    fn clear_pending_play(&mut self, ticket: PlaybackTransitionTicket) {
        if self.pending_play_for(ticket).is_some() {
            self.pending_play = None;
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
        self.state().admit_play(PendingTarget::Unqueued)
    }

    /// Admit Next/Previous. It replaces a pending queue click like any play,
    /// but remembers the clicked entry so navigation steps from there. The
    /// base also passes to a newer navigation that replaces this one.
    pub(crate) fn issue_navigation(&self) -> PlaybackTransitionTicket {
        let mut state = self.state();
        let target = state
            .pending_play
            .and_then(PendingPlay::navigation_base)
            .map_or(PendingTarget::Unqueued, PendingTarget::NavigationFrom);
        state.admit_play(target)
    }

    /// Queue entry a still-pending navigation must step from, if it replaced
    /// a queue click.
    pub(crate) fn navigation_base(&self, ticket: PlaybackTransitionTicket) -> Option<u64> {
        self.state()
            .pending_play_for(ticket)
            .and_then(PendingPlay::navigation_base)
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

    /// Admit a queue addition: a queue edit that keeps a pending queue click,
    /// so adding tracks while the clicked file opens cannot cancel it.
    pub(crate) fn issue_queue_addition(&self) -> PlaybackTransitionTicket {
        let mut state = self.state();
        state.latest_request = state.latest_request.wrapping_add(1);
        state.pending_play = state
            .pending_play
            .filter(|pending| pending.queue_click().is_some());
        PlaybackTransitionTicket {
            request: state.latest_request,
            transport: state.live_source_transport.unwrap_or(0),
        }
    }

    /// Record which queue entry a still-pending play was clicked on.
    pub(crate) fn attach_queue_click(&self, ticket: PlaybackTransitionTicket, entry_id: u64) {
        if let Some(pending) = &mut self.state().pending_play
            && pending.ticket == ticket
        {
            pending.target = PendingTarget::QueueClick(entry_id);
        }
    }

    /// Entry of the queue click still pending that was made before this
    /// addition. A later click must not anchor it.
    pub(crate) fn queue_click_before(&self, addition: PlaybackTransitionTicket) -> Option<u64> {
        self.state()
            .pending_play
            .filter(|pending| pending.ticket.request < addition.request)
            .and_then(PendingPlay::queue_click)
    }

    pub(crate) fn is_current(&self, ticket: PlaybackTransitionTicket) -> bool {
        self.state().is_current(ticket)
    }

    /// Stop revokes the source even if the queue still has a cursor. A
    /// preceding queue click can commit while an addition resolves, so the
    /// live transport need not be the one captured at ingress.
    pub(super) fn can_add_to_queue(&self, ticket: PlaybackTransitionTicket) -> bool {
        let state = self.state();
        state.is_current(ticket)
            && state.live_source_transport.is_some()
            && state.pending_stop.is_none()
    }

    /// Revalidate a ticket, enqueue its load, and commit source ownership as
    /// one unit relative to Stop, queue edits, and newer play requests.
    ///
    /// The ticket state lock is held across the load enqueue so a newer intent
    /// cannot be issued between the final check and the ownership commit. If
    /// the ticket is already stale the load closure never runs; if the load
    /// fails the previous source ownership is left untouched.
    ///
    /// The closure receives whether the load must start paused, because Pause
    /// was the latest transport request while this play was pending.
    pub(crate) fn commit_source_with_load<T, E>(
        &self,
        ticket: PlaybackTransitionTicket,
        load: impl FnOnce(bool) -> Result<T, E>,
    ) -> Result<Option<T>, E> {
        let mut state = self.state();
        if !state.is_current(ticket) {
            return Ok(None);
        }
        let start_paused = state.pending_play_for(ticket).is_some() && state.pending_play_paused;
        let loaded = load(start_paused)?;
        state.clear_pending_play(ticket);
        state.live_source_transport = Some(ticket.transport);
        Ok(Some(loaded))
    }

    /// Send Pause/Resume and record it on the pending play as one unit relative
    /// to that play's commit: the request either decides how the load starts or
    /// reaches the audio thread after it.
    ///
    /// `send` runs under the ticket state lock. It must not take the player
    /// state lock, which gapless promotion holds while reading ticket state.
    pub(crate) fn request_paused(&self, paused: bool, send: impl FnOnce()) {
        let mut state = self.state();
        if state.pending_play.is_some() {
            state.pending_play_paused = paused;
        }
        send();
    }

    /// Flip how the pending play will start, passing the new paused intent to
    /// `send` under the same rules as [`Self::request_paused`]. Returns false
    /// without sending when no play is pending.
    pub(crate) fn toggle_pending_play(&self, send: impl FnOnce(bool)) -> bool {
        let mut state = self.state();
        if state.pending_play.is_none() {
            return false;
        }
        state.pending_play_paused = !state.pending_play_paused;
        send(state.pending_play_paused);
        true
    }

    /// A play request that failed or was cancelled must leave the still-playing
    /// source in ownership so gapless/EOF advancement keeps working.
    pub(crate) fn abandon_play(&self, ticket: PlaybackTransitionTicket) {
        let mut state = self.state();
        state.clear_pending_play(ticket);
    }

    /// Mark the current source as stopped after its final track ends.
    pub(crate) fn source_stopped(&self, ticket: PlaybackTransitionTicket) {
        let mut state = self.state();
        state.clear_pending_play(ticket);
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
        pending_play_paused: false,
    }));

/// Assign a request-order ticket before an intentional playback transition is
/// handed to another thread or worker.
pub(crate) fn request_playback_transition() -> PlaybackTransitionTicket {
    PLAYBACK_TRANSITION_TICKETS.issue_play()
}

/// Navigation form of [`request_playback_transition`].
pub(crate) fn request_playback_navigation() -> PlaybackTransitionTicket {
    PLAYBACK_TRANSITION_TICKETS.issue_navigation()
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
    // Plays own the next source; resolved queue additions are queue edits, so
    // they cancel pending explicit work and supersede older queued additions
    // like the clear commands, while preserving the live source. Unlike the
    // clear commands, they keep a pending queue click.
    match command {
        "play_track" | "play_tracks" | "play_album" | "play_queue_index" => {
            Some(tickets.issue_play())
        }
        "add_to_queue"
        | "add_to_queue_next"
        | "add_tracks_to_queue"
        | "add_tracks_to_queue_next" => Some(tickets.issue_queue_addition()),
        _ => None,
    }
}

pub(crate) fn run_latest_prepare_and_apply_with_tickets<T, Prepared>(
    tickets: &PlaybackTransitionTickets,
    ticket: PlaybackTransitionTicket,
    mut prepare: impl FnMut() -> Result<Prepared, AppError>,
    mut still_current: impl FnMut(&Prepared) -> bool,
    mut apply: impl FnMut(Prepared) -> Result<T, AppError>,
) -> Result<Option<T>, AppError> {
    loop {
        if !tickets.is_current(ticket) {
            tickets.abandon_play(ticket);
            return Ok(None);
        }

        let prepared = match prepare() {
            Ok(prepared) => prepared,
            Err(error) => {
                // A superseded play has nothing left to report. Check before
                // abandoning: abandoning can itself end the ticket's currency.
                let superseded = !tickets.is_current(ticket);
                tickets.abandon_play(ticket);
                return if superseded { Ok(None) } else { Err(error) };
            }
        };

        let transition = lock_playback_transition()?;
        if !tickets.is_current(ticket) {
            drop(transition);
            tickets.abandon_play(ticket);
            return Ok(None);
        }
        if !still_current(&prepared) {
            drop(transition);
            continue;
        }
        let result = tickets.apply_if_current(ticket, || apply(prepared));
        tickets.abandon_play(ticket);
        drop(transition);
        return result;
    }
}

#[cfg(test)]
pub(crate) mod test_support;

#[cfg(test)]
mod tests;
