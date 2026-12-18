use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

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

pub(crate) fn claim_artwork_fetch(
    in_flight: &mut std::collections::HashSet<String>,
    key: &str,
) -> bool {
    in_flight.insert(key.to_string())
}

pub(crate) fn release_artwork_fetch(in_flight: &mut std::collections::HashSet<String>, key: &str) {
    in_flight.remove(key);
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

pub struct NormalizationAnalysisLock(pub AtomicBool);

impl NormalizationAnalysisLock {
    pub fn try_acquire(&self) -> bool {
        self.0
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    pub fn release(&self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

pub struct DiscordRpcEnabled(pub AtomicBool);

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
