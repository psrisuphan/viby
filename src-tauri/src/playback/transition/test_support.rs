use std::sync::{Mutex, MutexGuard};

use super::{PLAYBACK_TRANSITION_LOCK, PlaybackTransitionTicket, PlaybackTransitionTickets};

impl PlaybackTransitionTicket {
    pub(crate) const INITIAL: Self = Self {
        request: 0,
        transport: 0,
    };
}

impl PlaybackTransitionTickets {
    /// Bind the source's ownership to an applied load or Stop transition.
    pub(crate) fn commit_source(&self, ticket: PlaybackTransitionTicket) {
        let mut state = self.state();
        if state.pending_play == Some(ticket) {
            state.pending_play = None;
        }
        state.live_source_transport = Some(ticket.transport);
    }
}

pub(crate) fn playback_transition_is_locked() -> bool {
    PLAYBACK_TRANSITION_LOCK.try_lock().is_err()
}

/// Run `action` while the process-global transition mutex is poisoned, then
/// clear the poison even if the action unwinds so later tests stay isolated.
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

static PLAYBACK_TRANSITION_TEST_SERIAL: Mutex<()> = Mutex::new(());

/// Serializes tests that observe process-global transition lock ownership.
pub(crate) fn serialize_playback_transition_test() -> MutexGuard<'static, ()> {
    PLAYBACK_TRANSITION_TEST_SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
