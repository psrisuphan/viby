use super::{PlayHistoryCommand, PlayHistoryWriter};
use crate::library::database::Database;
use crate::models::Track;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU8, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

// One atomic read observes both the policy and its generation. A change
// invalidates the current occurrence, even if toggled back between samples.
const OFF: u64 = 1;
const PRIVATE: u64 = 2;
const GENERATION: u64 = 4;

#[derive(Debug)]
pub(super) struct Policy {
    value: AtomicU64,
    cleared: AtomicU64,
}

impl Policy {
    pub(super) fn new(enabled: bool) -> Self {
        Self {
            value: AtomicU64::new(GENERATION | u64::from(!enabled)),
            cleared: AtomicU64::new(0),
        }
    }
    pub(super) fn enabled(&self) -> bool {
        self.value.load(Ordering::Acquire) & (OFF | PRIVATE) == 0
    }
    pub(super) fn clear(&self) {
        let old = self.value.fetch_add(GENERATION, Ordering::AcqRel);
        self.cleared.store(old, Ordering::Release);
    }
    pub(super) fn change(&self, recording: bool, private: bool) {
        let flags = u64::from(!recording) | (u64::from(private) * PRIVATE);
        let old = self.value.load(Ordering::Acquire);
        if old % GENERATION != flags {
            self.value.store(
                old - old % GENERATION + GENERATION + flags,
                Ordering::Release,
            );
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum End {
    Finished = 1,
    Skipped,
    Stopped,
    Shutdown,
    Error,
}

#[derive(Debug)]
pub(crate) struct Meter {
    policy: Arc<Policy>,
    generation: AtomicU64,
    started: AtomicI64,
    samples: AtomicU64,
    rate: AtomicU64,
    end: AtomicU8,
}

impl Meter {
    // Called only when rodio pulls real content. Reopened sources share
    // this meter. The decoder's interleaved sample rate is fixed per file.
    pub(crate) fn sample(&self, rate: u64) {
        let current = self.policy.value.load(Ordering::Acquire);
        let mut generation = self.generation.load(Ordering::Relaxed);
        if generation == 0 {
            generation = current;
            self.generation.store(current, Ordering::Release);
            if current.is_multiple_of(GENERATION) {
                self.rate.store(rate, Ordering::Relaxed);
                self.started.store(
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis() as i64,
                    Ordering::Release,
                );
            }
        }
        if generation == current && current.is_multiple_of(GENERATION) {
            self.samples.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(crate) fn finish(&self, reason: End) {
        let _ = self
            .end
            .compare_exchange(0, reason as u8, Ordering::AcqRel, Ordering::Relaxed);
    }
}

pub(super) struct Listen {
    meter: Arc<Meter>,
    track: Track,
    id: String,
    saved: i64,
    failures: u8,
}

impl Listen {
    pub(super) fn checkpoint(&mut self, db: &Database, shutdown: bool) -> bool {
        let m = &self.meter;
        let generation = m.generation.load(Ordering::Acquire);
        let abandoned = Arc::strong_count(m) == 1;
        if generation == 0 {
            return !abandoned && !shutdown;
        }
        if generation <= m.policy.cleared.load(Ordering::Acquire)
            || !generation.is_multiple_of(GENERATION)
        {
            return false;
        }
        let reason = match m.end.load(Ordering::Acquire) {
            1 => "finished",
            2 => "skipped",
            3 => "stopped",
            4 => "shutdown",
            5 => "error",
            _ if m.policy.value.load(Ordering::Acquire) != generation => "recording_disabled",
            _ if shutdown => "shutdown",
            _ if abandoned => "skipped",
            // If the process disappears this remains the recovered end reason.
            _ => "interrupted",
        };
        let active = reason == "interrupted";
        let started = m.started.load(Ordering::Acquire);
        if started == 0 {
            return active;
        }
        let heard =
            (m.samples.load(Ordering::Relaxed) * 1000 / m.rate.load(Ordering::Relaxed)) as i64;
        if active && self.saved >= 0 && heard - self.saved < 10_000 {
            return true;
        }
        if let Err(error) = db.checkpoint_listen(&self.id, &self.track, started, heard, reason) {
            eprintln!("[PlayHistory] Listen checkpoint failed: {error}");
            // A permanently failed disk must not retain every completed
            // listen in memory. Keep trying active listens until they end.
            self.failures = self.failures.saturating_add(1);
            return active || self.failures < 10;
        }
        self.failures = 0;
        self.saved = heard;
        active
    }
}

impl PlayHistoryWriter {
    pub(crate) fn meter(&self, track: &Track) -> Option<Arc<Meter>> {
        let meter = Arc::new(Meter {
            policy: self.policy.clone(),
            generation: 0.into(),
            started: 0.into(),
            samples: 0.into(),
            rate: 0.into(),
            end: 0.into(),
        });
        let listen = Listen {
            meter: meter.clone(),
            track: track.clone(),
            id: uuid::Uuid::new_v4().to_string(),
            saved: -1,
            failures: 0,
        };
        let sender = self.sender.lock().ok()?;
        let sender = sender.as_ref()?;
        self.stats.pending_commands.fetch_add(1, Ordering::SeqCst);
        if sender
            .try_send(PlayHistoryCommand::Listen(Box::new(listen)))
            .is_err()
        {
            self.stats.pending_commands.fetch_sub(1, Ordering::SeqCst);
            eprintln!("[PlayHistory] Could not enqueue listen");
            return None;
        }
        Some(meter)
    }

    pub(crate) fn preferences(&self) -> (bool, bool, bool) {
        let value = self.policy.value.load(Ordering::Acquire);
        (
            value & OFF == 0,
            value & PRIVATE != 0,
            self.disclosed.load(Ordering::Acquire),
        )
    }

    pub(crate) fn configure(&self, recording: bool, private: bool) -> Result<(), String> {
        let (tx, rx) = std::sync::mpsc::sync_channel(0);
        self.enqueue_command_with_backpressure(PlayHistoryCommand::Configure(
            recording, private, tx,
        ))?;
        rx.recv()
            .map_err(|_| "History writer stopped".to_string())?
    }
}
