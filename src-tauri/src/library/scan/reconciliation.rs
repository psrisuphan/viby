//! Duplicate-alias reconciliation commit/rollback plumbing.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::error::AppError;
use crate::library::database::DuplicateAliasMerge;
use crate::models::Track;

pub(crate) type AliasRemapCallback = Box<dyn FnOnce() + Send>;
pub(crate) type AliasCommitApply =
    Box<dyn FnOnce() -> Result<DuplicateAliasMerge, AppError> + Send>;
pub(crate) type AliasCommitCallback =
    Box<dyn FnOnce(AliasCommitApply) -> Result<usize, AppError> + Send>;

pub(crate) struct AliasRemap {
    on_commit: AliasCommitCallback,
    on_rollback: AliasRemapCallback,
}

impl AliasRemap {
    pub(crate) fn new(on_commit: AliasCommitCallback, on_rollback: AliasRemapCallback) -> Self {
        Self {
            on_commit,
            on_rollback,
        }
    }

    pub(crate) fn noop() -> Self {
        Self::new(
            Box::new(|apply| apply().map(|merge| merge.removed_tracks)),
            Box::new(|| {}),
        )
    }

    pub(crate) fn commit(
        self,
        apply: impl FnOnce() -> Result<DuplicateAliasMerge, AppError> + Send + 'static,
    ) -> Result<usize, AppError> {
        match (self.on_commit)(Box::new(apply)) {
            Ok(reconciled) => Ok(reconciled),
            Err(error) => {
                (self.on_rollback)();
                Err(error)
            }
        }
    }
}

pub(crate) type AliasRemapHook = Arc<
    dyn Fn(&HashMap<String, String>, &HashMap<String, Track>) -> Result<AliasRemap, AppError>
        + Send
        + Sync,
>;

pub(crate) fn idempotent_rollback(
    action: impl FnOnce() + Send + 'static,
) -> Arc<dyn Fn() + Send + Sync> {
    let action = Mutex::new(Some(action));
    Arc::new(move || {
        if let Some(action) = action
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            action();
        }
    })
}
