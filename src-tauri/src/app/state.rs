use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use crate::playback::transition::PlaybackTransitionTicket;

pub(crate) struct OpenFilesWorker(
    pub(crate)  std::sync::mpsc::Sender<(
        tauri::AppHandle,
        Vec<std::path::PathBuf>,
        PlaybackTransitionTicket,
    )>,
);

pub struct ArtworkCache {
    pub entries: HashMap<String, (Vec<u8>, String)>,
    pub order: VecDeque<String>,
    pub max_entries: usize,
    pub max_bytes: usize,
    pub current_bytes: usize,
    /// Rejects reinsertion from fetches started before a memory-pressure clear.
    epoch: u64,
    /// Advances only for explicit cross-webview invalidation, not memory clear.
    revision: u64,
}

impl ArtworkCache {
    pub fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            max_entries,
            max_bytes,
            current_bytes: 0,
            epoch: 0,
            revision: 0,
        }
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn get(&self, key: &str) -> Option<(Vec<u8>, String)> {
        self.entries.get(key).cloned()
    }

    pub fn insert_if_current(&mut self, epoch: u64, key: String, value: (Vec<u8>, String)) {
        let value_bytes = value.0.len();
        if epoch != self.epoch || value_bytes > self.max_bytes {
            return;
        }

        if let Some(previous) = self.entries.remove(&key) {
            self.current_bytes = self.current_bytes.saturating_sub(previous.0.len());
            self.order.retain(|existing| existing != &key);
        }

        while self.entries.len() >= self.max_entries
            || self.current_bytes.saturating_add(value_bytes) > self.max_bytes
        {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(previous) = self.entries.remove(&oldest) {
                self.current_bytes = self.current_bytes.saturating_sub(previous.0.len());
            }
        }

        self.current_bytes += value_bytes;
        self.order.push_back(key.clone());
        self.entries.insert(key, value);
    }

    /// Memory-pressure eviction: clear stored bytes and fence in-flight
    /// inserts without advertising a content invalidation to other webviews.
    pub fn clear(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.entries.clear();
        self.order.clear();
        self.current_bytes = 0;
    }

    /// Explicit content invalidation (rescan or user clear): clear plus bump
    /// the observable revision so every webview refreshes mounted artwork.
    pub fn invalidate(&mut self) -> u64 {
        self.clear();
        self.revision = self.revision.wrapping_add(1);
        self.revision
    }
}

pub struct ScanLock(pub AtomicBool);

impl ScanLock {
    pub fn try_acquire(&self) -> bool {
        self.0
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    pub fn release(&self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Outcome of asking for a normalization analysis round.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NormalizationAnalysisStart {
    /// No round was running; the caller now owns the worker slot.
    Started,
    /// A round is already running. One follow-up round is queued (further
    /// requests while it is queued coalesce into that same follow-up), so
    /// tracks added after the running round took its snapshot — e.g. by a
    /// scan that finished mid-analysis — are still picked up.
    RerunQueued,
}

#[derive(Default)]
struct NormalizationAnalysisState {
    running: bool,
    rerun_requested: bool,
}

/// Serializes normalization analysis rounds and coalesces overlapping
/// triggers (startup restore, enable toggle, scan completion) into at most
/// one follow-up round.
pub struct NormalizationAnalysisLock(Mutex<NormalizationAnalysisState>);

impl Default for NormalizationAnalysisLock {
    fn default() -> Self {
        Self::new()
    }
}

impl NormalizationAnalysisLock {
    pub fn new() -> Self {
        Self(Mutex::new(NormalizationAnalysisState::default()))
    }

    pub fn request_start(&self) -> NormalizationAnalysisStart {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if state.running {
            state.rerun_requested = true;
            NormalizationAnalysisStart::RerunQueued
        } else {
            state.running = true;
            state.rerun_requested = false;
            NormalizationAnalysisStart::Started
        }
    }

    /// End the current round. Returns `true` when a rerun was requested
    /// while the round ran: the worker slot stays taken and the caller runs
    /// one follow-up round. Otherwise the slot is released.
    pub fn finish_round(&self) -> bool {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if state.rerun_requested {
            state.rerun_requested = false;
            true
        } else {
            state.running = false;
            false
        }
    }
}

#[derive(Default)]
pub struct PresenceState(
    pub(crate) std::sync::Mutex<super::presence::PresenceLifecycle>,
    /// Test-only hook slot that injects lock contention into lifecycle tests.
    #[cfg(test)]
    pub(crate) std::sync::Mutex<Option<std::sync::Arc<dyn Fn(bool) + Send + Sync>>>,
);

pub struct DiscordRpcQualityEnabled(pub AtomicBool);

pub struct FrontendVisible(pub AtomicBool);

pub struct RendererLifecycleState {
    pub(crate) enabled: AtomicBool,
    pub(crate) terminated: AtomicBool,
    pub(crate) restoring: AtomicBool,
    pub(crate) generation: AtomicU64,
}

impl RendererLifecycleState {
    pub(crate) fn new() -> Self {
        Self {
            enabled: AtomicBool::new(cfg!(target_os = "linux")),
            terminated: AtomicBool::new(false),
            restoring: AtomicBool::new(false),
            generation: AtomicU64::new(0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_made_while_a_round_runs_coalesce_into_one_rerun() {
        let lock = NormalizationAnalysisLock::new();
        assert_eq!(
            lock.request_start(),
            NormalizationAnalysisStart::Started,
            "first request starts the worker"
        );

        // A scan finishes while the worker is running, then another trigger
        // fires: both must queue the same single follow-up round.
        assert_eq!(
            lock.request_start(),
            NormalizationAnalysisStart::RerunQueued
        );
        assert_eq!(
            lock.request_start(),
            NormalizationAnalysisStart::RerunQueued
        );

        assert!(
            lock.finish_round(),
            "queued requests run exactly one follow-up round"
        );

        // A request during the follow-up queues one more round, and the
        // round after that releases the slot when nothing is pending.
        assert_eq!(
            lock.request_start(),
            NormalizationAnalysisStart::RerunQueued
        );
        assert!(lock.finish_round());
        assert!(!lock.finish_round(), "no pending rerun releases the slot");

        assert_eq!(
            lock.request_start(),
            NormalizationAnalysisStart::Started,
            "a later request starts a fresh worker"
        );
        assert!(!lock.finish_round());
    }
}
