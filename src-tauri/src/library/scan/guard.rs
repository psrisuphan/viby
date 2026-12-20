//! Scan-guard ownership primitives shared by the library scan runner and
//! the folder-management commands.

use std::sync::Arc;

use tauri::{AppHandle, Manager};

use crate::ScanLock;
use crate::error::AppError;

// Keep the scan's root snapshot valid until its track writes and pruning finish.
pub(crate) struct ScanGuard<'a>(&'a ScanLock);

impl<'a> ScanGuard<'a> {
    pub(crate) fn acquire(lock: &'a ScanLock) -> Result<Self, AppError> {
        if lock.try_acquire() {
            Ok(Self(lock))
        } else {
            Err(AppError::ScanBusy)
        }
    }
}

impl Drop for ScanGuard<'_> {
    fn drop(&mut self) {
        self.0.release();
    }
}

struct ScanLease(Option<Box<dyn FnOnce() + Send + Sync>>);

impl Drop for ScanLease {
    fn drop(&mut self) {
        if let Some(release) = self.0.take() {
            release();
        }
    }
}

/// Owned scan guard that can move into blocking workers. The last clone to
/// finish releases the lock, so cancelling the command future never unlocks
/// SQLite work that is still running.
pub(crate) struct OwnedScanGuard(Arc<ScanLease>);

impl Clone for OwnedScanGuard {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl OwnedScanGuard {
    pub(crate) fn acquire(app: &AppHandle, lock: &ScanLock) -> Result<Self, AppError> {
        if !lock.try_acquire() {
            return Err(AppError::ScanBusy);
        }
        let app = app.clone();
        Ok(Self::from_release(move || {
            if let Some(lock) = app.try_state::<ScanLock>() {
                lock.release();
            }
        }))
    }

    pub(crate) fn from_release(release: impl FnOnce() + Send + Sync + 'static) -> Self {
        Self(Arc::new(ScanLease(Some(Box::new(release)))))
    }
}

pub(crate) async fn run_guarded_worker<T: Send + 'static>(
    guard: Option<&OwnedScanGuard>,
    label: &'static str,
    task: impl FnOnce() -> T + Send + 'static,
) -> Result<T, AppError> {
    let guard = guard.cloned();
    crate::commands::worker::run_blocking_app(label, move || {
        let _guard = guard;
        task()
    })
    .await
}
