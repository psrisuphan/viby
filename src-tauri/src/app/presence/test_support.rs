use std::sync::MutexGuard;

use super::super::state::PresenceState;
use super::PresenceLifecycle;

pub(super) fn lock_with_hook(state: &PresenceState) -> Option<MutexGuard<'_, PresenceLifecycle>> {
    let hook = state
        .1
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()?;
    match state.0.try_lock() {
        Ok(guard) => {
            hook(false);
            Some(guard)
        }
        Err(std::sync::TryLockError::Poisoned(poisoned)) => {
            hook(false);
            Some(poisoned.into_inner())
        }
        Err(std::sync::TryLockError::WouldBlock) => {
            hook(true);
            None
        }
    }
}
