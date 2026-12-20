//! Opt-in, privacy-safe diagnostics.
//!
//! The event type is closed by construction: it carries only a timestamp, a
//! [`DiagnosticKind`], and optional numeric duration/count values. There are no
//! free-text fields, so track titles, file paths, and search queries cannot
//! enter a snapshot even if a call site wanted to include them. Recording is
//! disabled by default and is a no-op (single atomic load) while disabled.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

/// Maximum number of buffered events kept in memory.
pub const MAX_DIAGNOSTIC_EVENTS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticKind {
    ScanCompleted,
    QueueResolve,
    LoadFailed,
    /// Reserved: no underrun counter/hook is reachable today without new
    /// plumbing through the audio output layer, so nothing emits this yet.
    Underrun,
    /// Reserved: peak RSS is sampled into
    /// [`DiagnosticsSnapshot::peak_rss_bytes`] at snapshot time instead of
    /// being emitted as a periodic event.
    PeakRssSample,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct DiagnosticEvent {
    pub timestamp_secs: u64,
    pub kind: DiagnosticKind,
    pub duration_ms: Option<u64>,
    pub count: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct DiagnosticsSnapshot {
    pub enabled: bool,
    pub events: Vec<DiagnosticEvent>,
    /// Peak resident set size in bytes, sampled at snapshot time.
    /// `Some` only on Linux (from `/proc/self/status` `VmHWM`); `null`
    /// elsewhere. See `sample_peak_rss_bytes`.
    pub peak_rss_bytes: Option<u64>,
}

/// Managed Tauri state holding the opt-in flag and bounded event buffer.
pub struct DiagnosticsState {
    enabled: AtomicBool,
    events: Mutex<VecDeque<DiagnosticEvent>>,
}

impl Default for DiagnosticsState {
    fn default() -> Self {
        Self::new()
    }
}

impl DiagnosticsState {
    pub fn new() -> Self {
        Self {
            enabled: AtomicBool::new(false),
            events: Mutex::new(VecDeque::new()),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// Toggle collection. Disabling also clears the buffer so events gathered
    /// during an earlier opt-in session cannot be exported afterwards.
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
        if !enabled && let Ok(mut events) = self.events.lock() {
            events.clear();
        }
    }

    /// Record one event. No-op while disabled (one atomic load, no lock).
    pub fn record(&self, kind: DiagnosticKind, duration_ms: Option<u64>, count: Option<u64>) {
        if !self.is_enabled() {
            return;
        }
        let event = DiagnosticEvent {
            timestamp_secs: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_secs())
                .unwrap_or(0),
            kind,
            duration_ms,
            count,
        };
        if let Ok(mut events) = self.events.lock() {
            events.push_back(event);
            while events.len() > MAX_DIAGNOSTIC_EVENTS {
                events.pop_front();
            }
        }
    }

    pub fn snapshot(&self) -> DiagnosticsSnapshot {
        let events = self
            .events
            .lock()
            .map(|events| events.iter().cloned().collect())
            .unwrap_or_default();
        DiagnosticsSnapshot {
            enabled: self.is_enabled(),
            events,
            peak_rss_bytes: sample_peak_rss_bytes(),
        }
    }
}

/// Milliseconds elapsed since `started`, clamped to `u64`.
pub(crate) fn duration_ms_since(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Record an event if diagnostics state is managed; silently no-op otherwise
/// (e.g. in unit tests that build an app handle without this state).
pub(crate) fn record_diagnostic(
    app: &AppHandle,
    kind: DiagnosticKind,
    duration_ms: Option<u64>,
    count: Option<u64>,
) {
    if let Some(state) = app.try_state::<DiagnosticsState>() {
        state.record(kind, duration_ms, count);
    }
}

/// Peak RSS (VmHWM) from `/proc/self/status`. Linux-only: macOS/Windows would
/// need platform RSS APIs (e.g. `task_info` / `GetProcessMemoryInfo`); those
/// are deferred rather than pulled in via new dependencies.
#[cfg(target_os = "linux")]
fn sample_peak_rss_bytes() -> Option<u64> {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| parse_peak_rss_bytes(&status))
}

#[cfg(not(target_os = "linux"))]
fn sample_peak_rss_bytes() -> Option<u64> {
    None
}

#[cfg(any(target_os = "linux", test))]
fn parse_peak_rss_bytes(status: &str) -> Option<u64> {
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            let mut fields = rest.split_whitespace();
            let kib = fields.next()?.parse::<u64>().ok()?;
            return kib.checked_mul(1024);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn disabled_by_default_and_record_is_noop() {
        let state = DiagnosticsState::new();
        assert!(!state.is_enabled());
        state.record(DiagnosticKind::ScanCompleted, Some(12), Some(3));
        let snapshot = state.snapshot();
        assert!(!snapshot.enabled);
        assert!(snapshot.events.is_empty());
    }

    #[test]
    fn ring_buffer_is_bounded_and_drops_oldest() {
        let state = DiagnosticsState::new();
        state.set_enabled(true);
        for count in 0..(MAX_DIAGNOSTIC_EVENTS as u64 + 5) {
            state.record(DiagnosticKind::QueueResolve, Some(1), Some(count));
        }
        let snapshot = state.snapshot();
        assert_eq!(snapshot.events.len(), MAX_DIAGNOSTIC_EVENTS);
        assert_eq!(snapshot.events[0].count, Some(5));
        assert_eq!(
            snapshot.events[MAX_DIAGNOSTIC_EVENTS - 1].count,
            Some(MAX_DIAGNOSTIC_EVENTS as u64 + 4)
        );
    }

    #[test]
    fn disabling_clears_buffer_and_stops_recording() {
        let state = DiagnosticsState::new();
        state.set_enabled(true);
        state.record(DiagnosticKind::LoadFailed, None, None);
        state.set_enabled(false);
        state.record(DiagnosticKind::LoadFailed, None, None);
        let snapshot = state.snapshot();
        assert!(!snapshot.enabled);
        assert!(snapshot.events.is_empty());
    }

    #[test]
    fn parse_peak_rss_bytes_reads_vm_hwm_kib() {
        let status = "Name:\tviby\nVmRSS:\t  1024 kB\nVmHWM:\t 2048 kB\n";
        assert_eq!(parse_peak_rss_bytes(status), Some(2048 * 1024));
        assert_eq!(parse_peak_rss_bytes("VmRSS:\t 1024 kB\n"), None);
        assert_eq!(parse_peak_rss_bytes("VmHWM:\t nope kB\n"), None);
    }

    #[test]
    fn snapshot_serialization_has_closed_allowlisted_shape_without_pii() {
        // Sentinel values that must never leak into shareable output. The
        // recording API cannot accept them (no text fields exist), so this
        // asserts the structural guarantee on the serialized snapshot.
        let sentinel_title = "SENTINEL_TRACK_TITLE_9f3a";
        let sentinel_path = "/SENTINEL_PRIVATE_PATH_9f3a/secret.flac";
        let sentinel_query = "SENTINEL_SEARCH_QUERY_9f3a";
        let _ = (sentinel_title, sentinel_path, sentinel_query);

        let state = DiagnosticsState::new();
        state.set_enabled(true);
        state.record(DiagnosticKind::ScanCompleted, Some(250), Some(42));
        state.record(DiagnosticKind::QueueResolve, Some(3), Some(1));
        state.record(DiagnosticKind::LoadFailed, None, None);

        let snapshot = state.snapshot();
        let value = serde_json::to_value(&snapshot).expect("snapshot serializes");
        let serialized = serde_json::to_string(&value).expect("snapshot to string");

        for sentinel in [sentinel_title, sentinel_path, sentinel_query] {
            assert!(
                !serialized.contains(sentinel),
                "snapshot must not contain sentinel PII"
            );
        }

        let top_keys: BTreeSet<&str> = value
            .as_object()
            .expect("snapshot is an object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            top_keys,
            BTreeSet::from(["enabled", "events", "peak_rss_bytes"])
        );

        let allowed_kinds = BTreeSet::from([
            "scan_completed",
            "queue_resolve",
            "load_failed",
            "underrun",
            "peak_rss_sample",
        ]);
        for event in value["events"].as_array().expect("events is an array") {
            let keys: BTreeSet<&str> = event
                .as_object()
                .expect("event is an object")
                .keys()
                .map(String::as_str)
                .collect();
            assert_eq!(
                keys,
                BTreeSet::from(["count", "duration_ms", "kind", "timestamp_secs"])
            );
            assert!(allowed_kinds.contains(event["kind"].as_str().expect("kind is text")));
        }
    }
}
