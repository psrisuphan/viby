mod listening;
pub(crate) use listening::{End, Meter};
use listening::{Listen, Policy};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager};

use super::database::Database;

const PLAY_HISTORY_QUEUE_CAPACITY: usize = 4096;
const PLAY_HISTORY_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);
const PLAY_HISTORY_ALIAS_BARRIER_TIMEOUT: Duration = Duration::from_secs(2);

struct PlayHistoryEntry {
    track_id: String,
    context: String,
    played_at: i64,
}

enum PlayHistoryCommand {
    Listen(Box<Listen>),
    Configure(bool, bool, SyncSender<Result<(), String>>),
    Record(PlayHistoryEntry),
    AliasBarrier(SyncSender<()>),
    Clear(SyncSender<Result<(), String>>),
    #[cfg(test)]
    Flush(SyncSender<()>),
}

fn resolve_track_alias(aliases: &HashMap<String, String>, track_id: &str) -> String {
    let mut current = track_id;
    for _ in 0..aliases.len() {
        match aliases.get(current) {
            Some(next) if next != current => current = next,
            _ => break,
        }
    }
    current.to_string()
}

#[derive(Default)]
struct PlayHistoryWorkerStats {
    pending_commands: AtomicUsize,
    pending_records: AtomicUsize,
    persisted_records: AtomicUsize,
    failed_records: AtomicUsize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlayHistoryShutdownOutcome {
    Completed {
        persisted_records: usize,
        failed_records: usize,
    },
    TimedOut {
        pending_commands: usize,
        pending_records: usize,
        failed_records: usize,
    },
    WorkerPanicked {
        pending_commands: usize,
        pending_records: usize,
        failed_records: usize,
    },
}

enum WorkerShutdownState {
    Running(Option<std::thread::JoinHandle<()>>),
    Complete(PlayHistoryShutdownOutcome),
}

/// Serializes playback history writes away from command and audio threads.
/// Accepted entries retain FIFO order; a saturated queue is reported to the
/// caller instead of blocking playback while a scan owns the DB writer.
pub struct PlayHistoryWriter {
    policy: Arc<Policy>,
    disclosed: Arc<AtomicBool>,
    sender: Mutex<Option<SyncSender<PlayHistoryCommand>>>,
    worker_shutdown: Mutex<WorkerShutdownState>,
    stats: std::sync::Arc<PlayHistoryWorkerStats>,
    aliases: Mutex<HashMap<String, String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayHistoryQueueError {
    Full,
    Disconnected,
}

impl std::fmt::Display for PlayHistoryQueueError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Full => formatter.write_str("play history queue is full"),
            Self::Disconnected => formatter.write_str("play history writer has stopped"),
        }
    }
}

impl PlayHistoryWriter {
    pub fn new(database: Database) -> std::io::Result<Self> {
        Self::with_capacity(database, PLAY_HISTORY_QUEUE_CAPACITY)
    }

    fn with_capacity(database: Database, capacity: usize) -> std::io::Result<Self> {
        let (sender, receiver) = mpsc::sync_channel(capacity);
        let stats = std::sync::Arc::new(PlayHistoryWorkerStats::default());
        let worker_stats = std::sync::Arc::clone(&stats);
        let (recording, seen) = database
            .history_preferences()
            .map_err(std::io::Error::other)?;
        let policy = Arc::new(Policy::new(recording));
        let worker_policy = policy.clone();
        let disclosed = Arc::new(AtomicBool::new(seen));
        let worker_disclosed = disclosed.clone();
        let worker = std::thread::Builder::new()
            .name("viby-play-history".into())
            .spawn(move || {
                let mut listens = Vec::<Listen>::new();
                let mut next = Instant::now();
                loop {
                    if !listens.is_empty() && Instant::now() >= next {
                        listens.retain_mut(|l| l.checkpoint(&database, false));
                        next = Instant::now() + Duration::from_secs(1);
                    }
                    let command = if listens.is_empty() {
                        let Ok(command) = receiver.recv() else { break };
                        command
                    } else {
                        match receiver.recv_timeout(next.saturating_duration_since(Instant::now()))
                        {
                            Ok(command) => command,
                            Err(mpsc::RecvTimeoutError::Timeout) => continue,
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    };
                    match command {
                        PlayHistoryCommand::Listen(listen) => listens.push(*listen),
                        PlayHistoryCommand::Configure(recording, private, ack) => {
                            let result = database
                                .save_history_preferences(recording)
                                .map_err(|e| e.to_string());
                            if result.is_ok() {
                                worker_policy.change(recording, private);
                                worker_disclosed.store(true, Ordering::Release);
                                listens.retain_mut(|l| l.checkpoint(&database, false));
                            }
                            let _ = ack.send(result);
                        }
                        PlayHistoryCommand::Record(entry) => {
                            let track_id = entry.track_id;
                            match database.record_play_at(&track_id, entry.played_at) {
                                Ok(()) => {
                                    worker_stats
                                        .persisted_records
                                        .fetch_add(1, Ordering::SeqCst);
                                }
                                Err(error) => {
                                    worker_stats.failed_records.fetch_add(1, Ordering::SeqCst);
                                    eprintln!(
                                        "[PlayHistory] Failed to record {} from {}: {error}",
                                        track_id, entry.context
                                    );
                                }
                            }
                            worker_stats.pending_records.fetch_sub(1, Ordering::SeqCst);
                        }
                        PlayHistoryCommand::AliasBarrier(acknowledgement) => {
                            let _ = acknowledgement.send(());
                        }
                        PlayHistoryCommand::Clear(acknowledgement) => {
                            let result = database
                                .clear_play_history()
                                .map_err(|error| error.to_string());
                            if result.is_ok() {
                                worker_policy.clear();
                            }
                            let _ = acknowledgement.send(result);
                        }
                        #[cfg(test)]
                        PlayHistoryCommand::Flush(acknowledgement) => {
                            listens.retain_mut(|l| l.checkpoint(&database, false));
                            let _ = acknowledgement.send(());
                        }
                    }
                    worker_stats.pending_commands.fetch_sub(1, Ordering::SeqCst);
                }
                for mut listen in listens {
                    listen.checkpoint(&database, true);
                }
            })?;

        Ok(Self {
            policy,
            disclosed,
            sender: Mutex::new(Some(sender)),
            worker_shutdown: Mutex::new(WorkerShutdownState::Running(Some(worker))),
            stats,
            aliases: Mutex::new(HashMap::new()),
        })
    }

    /// Queue one history row without waiting for the SQLite writer lock.
    pub fn try_record_play(
        &self,
        track_id: &str,
        context: &str,
    ) -> Result<(), PlayHistoryQueueError> {
        self.try_record_play_at(
            track_id,
            context,
            crate::utils::current_unix_timestamp_seconds(),
        )
    }

    fn try_record_play_at(
        &self,
        track_id: &str,
        context: &str,
        played_at: i64,
    ) -> Result<(), PlayHistoryQueueError> {
        // Resolve aliases at enqueue time so later alias changes cannot rewrite
        // plays that were queued earlier, while enqueue order still matches the
        // playback transition lock that serializes alias publication.
        let track_id = {
            let aliases = self.aliases.lock().unwrap_or_else(PoisonError::into_inner);
            resolve_track_alias(&aliases, track_id)
        };
        let entry = PlayHistoryEntry {
            track_id,
            context: context.to_string(),
            played_at,
        };
        let sender = self.sender.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(sender) = sender.as_ref() else {
            return Err(PlayHistoryQueueError::Disconnected);
        };

        if !self.policy.enabled() {
            return Ok(());
        }
        self.stats.pending_commands.fetch_add(1, Ordering::SeqCst);
        self.stats.pending_records.fetch_add(1, Ordering::SeqCst);
        sender
            .try_send(PlayHistoryCommand::Record(entry))
            .map_err(|error| {
                self.stats.pending_commands.fetch_sub(1, Ordering::SeqCst);
                self.stats.pending_records.fetch_sub(1, Ordering::SeqCst);
                match error {
                    TrySendError::Full(_) => PlayHistoryQueueError::Full,
                    TrySendError::Disconnected(_) => PlayHistoryQueueError::Disconnected,
                }
            })
    }

    /// Install duplicate-to-survivor track ID aliases for future enqueues,
    /// then wait (bounded) for a worker barrier so every earlier queued play
    /// has been persisted before reconciliation deletes duplicate track rows.
    /// New plays resolve through the mapping immediately; a stalled worker
    /// times out, restores the previous mapping, and fails the merge instead
    /// of holding the playback transition lock indefinitely.
    pub(crate) fn install_track_aliases(
        &self,
        aliases: &HashMap<String, String>,
    ) -> Result<(), String> {
        self.install_track_aliases_with_timeout(aliases, PLAY_HISTORY_ALIAS_BARRIER_TIMEOUT)
    }

    fn install_track_aliases_with_timeout(
        &self,
        aliases: &HashMap<String, String>,
        timeout: Duration,
    ) -> Result<(), String> {
        if aliases.is_empty() {
            return Ok(());
        }
        let deadline = Instant::now() + timeout;
        let previous = {
            let mut installed = self.aliases.lock().unwrap_or_else(PoisonError::into_inner);
            aliases
                .iter()
                .map(|(key, value)| (key.clone(), installed.insert(key.clone(), value.clone())))
                .collect::<Vec<_>>()
        };
        let result = (|| {
            let (acknowledgement, installed) = mpsc::sync_channel(0);
            self.enqueue_command_with_deadline(
                PlayHistoryCommand::AliasBarrier(acknowledgement),
                deadline,
            )?;
            let remaining = deadline.saturating_duration_since(Instant::now());
            installed
                .recv_timeout(remaining)
                .map_err(|error| match error {
                    mpsc::RecvTimeoutError::Timeout => {
                        "play history writer did not acknowledge track aliases before timeout"
                            .to_string()
                    }
                    mpsc::RecvTimeoutError::Disconnected => {
                        "play history writer stopped before aliases were installed".to_string()
                    }
                })
        })();
        if result.is_err() {
            let mut installed = self.aliases.lock().unwrap_or_else(PoisonError::into_inner);
            for (key, previous_value) in previous {
                match previous_value {
                    Some(value) => {
                        installed.insert(key, value);
                    }
                    None => {
                        installed.remove(&key);
                    }
                }
            }
        }
        result
    }

    /// Remove previously installed track ID aliases synchronously so a failed
    /// reconciliation restores duplicate IDs before the transition lock is
    /// released. Queued plays already resolved their IDs at enqueue time, and
    /// later plays enqueue behind the transition lock, so no worker round-trip
    /// is needed for rollback.
    pub(crate) fn remove_track_aliases(&self, track_ids: &[String]) -> Result<(), String> {
        if track_ids.is_empty() {
            return Ok(());
        }
        let mut installed = self.aliases.lock().unwrap_or_else(PoisonError::into_inner);
        for track_id in track_ids {
            installed.remove(track_id);
        }
        Ok(())
    }

    /// Clear history in the same FIFO as plays and wait until the clear commits.
    pub fn clear_history(&self) -> Result<(), String> {
        self.enqueue_clear()?
            .recv()
            .map_err(|_| "play history writer stopped before clear completed".to_string())?
    }

    fn enqueue_command_with_backpressure(
        &self,
        mut command: PlayHistoryCommand,
    ) -> Result<(), String> {
        loop {
            let send_result = {
                let sender = self.sender.lock().unwrap_or_else(PoisonError::into_inner);
                let Some(sender) = sender.as_ref() else {
                    return Err("play history writer has stopped".to_string());
                };
                self.stats.pending_commands.fetch_add(1, Ordering::SeqCst);
                sender.try_send(command)
            };
            match send_result {
                Ok(()) => return Ok(()),
                Err(TrySendError::Full(returned_command)) => {
                    self.stats.pending_commands.fetch_sub(1, Ordering::SeqCst);
                    command = returned_command;
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(TrySendError::Disconnected(_)) => {
                    self.stats.pending_commands.fetch_sub(1, Ordering::SeqCst);
                    return Err("play history writer has stopped".to_string());
                }
            }
        }
    }

    fn enqueue_command_with_deadline(
        &self,
        mut command: PlayHistoryCommand,
        deadline: Instant,
    ) -> Result<(), String> {
        loop {
            let send_result = {
                let sender = self.sender.lock().unwrap_or_else(PoisonError::into_inner);
                let Some(sender) = sender.as_ref() else {
                    return Err("play history writer has stopped".to_string());
                };
                self.stats.pending_commands.fetch_add(1, Ordering::SeqCst);
                sender.try_send(command)
            };
            match send_result {
                Ok(()) => return Ok(()),
                Err(TrySendError::Full(returned_command)) => {
                    self.stats.pending_commands.fetch_sub(1, Ordering::SeqCst);
                    command = returned_command;
                    if Instant::now() >= deadline {
                        return Err(
                            "play history writer did not accept track aliases before timeout"
                                .to_string(),
                        );
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(TrySendError::Disconnected(_)) => {
                    self.stats.pending_commands.fetch_sub(1, Ordering::SeqCst);
                    return Err("play history writer has stopped".to_string());
                }
            }
        }
    }

    fn enqueue_clear(&self) -> Result<Receiver<Result<(), String>>, String> {
        let (acknowledgement, received) = mpsc::sync_channel(0);
        self.enqueue_command_with_backpressure(PlayHistoryCommand::Clear(acknowledgement))?;
        Ok(received)
    }

    /// Stop accepting commands and wait at most two seconds for the accepted
    /// FIFO to drain. A timed-out worker is detached so Drop cannot extend the
    /// deadline with a second blocking join. Accepted work can still complete
    /// later if a database lock is released; the returned pending counts and
    /// log message describe what had not completed when the deadline expired.
    pub(crate) fn shutdown(&self) -> PlayHistoryShutdownOutcome {
        self.shutdown_with_timeout(PLAY_HISTORY_SHUTDOWN_TIMEOUT)
    }

    fn shutdown_with_timeout(&self, timeout: Duration) -> PlayHistoryShutdownOutcome {
        self.sender
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();

        let deadline = Instant::now() + timeout;
        let mut state = self
            .worker_shutdown
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let WorkerShutdownState::Complete(outcome) = *state {
            return outcome;
        }

        let WorkerShutdownState::Running(worker_slot) = &mut *state else {
            unreachable!("complete shutdown state returned above");
        };
        let Some(worker) = worker_slot.as_ref() else {
            let outcome = self.completed_outcome();
            *state = WorkerShutdownState::Complete(outcome);
            return outcome;
        };

        loop {
            if worker.is_finished() {
                let worker = worker_slot
                    .take()
                    .expect("running state must contain the worker handle");
                let outcome = if worker.join().is_ok() {
                    self.completed_outcome()
                } else {
                    let outcome = self.pending_outcome(true);
                    eprintln!(
                        "[PlayHistory] Writer thread panicked; {} command(s), including {} play(s), may be unfinished",
                        pending_commands(&outcome),
                        pending_records(&outcome)
                    );
                    outcome
                };
                *state = WorkerShutdownState::Complete(outcome);
                return outcome;
            }

            let now = Instant::now();
            if now >= deadline {
                let outcome = self.pending_outcome(false);
                eprintln!(
                    "[PlayHistory] Shutdown deadline expired; {} command(s), including {} play(s), remain unfinished ({} play(s) failed); worker detached",
                    pending_commands(&outcome),
                    pending_records(&outcome),
                    failed_records(&outcome)
                );
                // Dropping a JoinHandle detaches the worker. This is deliberate:
                // a later Drop must not reintroduce an unbounded join.
                drop(worker_slot.take());
                *state = WorkerShutdownState::Complete(outcome);
                return outcome;
            }

            std::thread::sleep((deadline - now).min(Duration::from_millis(10)));
        }
    }

    fn completed_outcome(&self) -> PlayHistoryShutdownOutcome {
        PlayHistoryShutdownOutcome::Completed {
            persisted_records: self.stats.persisted_records.load(Ordering::SeqCst),
            failed_records: self.stats.failed_records.load(Ordering::SeqCst),
        }
    }

    fn pending_outcome(&self, panicked: bool) -> PlayHistoryShutdownOutcome {
        let pending_commands = self.stats.pending_commands.load(Ordering::SeqCst);
        let pending_records = self.stats.pending_records.load(Ordering::SeqCst);
        let failed_records = self.stats.failed_records.load(Ordering::SeqCst);
        if panicked {
            PlayHistoryShutdownOutcome::WorkerPanicked {
                pending_commands,
                pending_records,
                failed_records,
            }
        } else {
            PlayHistoryShutdownOutcome::TimedOut {
                pending_commands,
                pending_records,
                failed_records,
            }
        }
    }
}

impl Drop for PlayHistoryWriter {
    fn drop(&mut self) {
        self.sender
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .take();

        let state = self
            .worker_shutdown
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        if let WorkerShutdownState::Running(worker) = state {
            let pending_commands = self.stats.pending_commands.load(Ordering::SeqCst);
            if pending_commands > 0 {
                eprintln!(
                    "[PlayHistory] Writer dropped without a completed shutdown; {pending_commands} accepted command(s), including {} play(s), may remain unfinished",
                    self.stats.pending_records.load(Ordering::SeqCst)
                );
            }
            // Drop detaches instead of waiting indefinitely for a database lock.
            drop(worker.take());
        }
    }
}

fn pending_commands(outcome: &PlayHistoryShutdownOutcome) -> usize {
    match outcome {
        PlayHistoryShutdownOutcome::TimedOut {
            pending_commands, ..
        }
        | PlayHistoryShutdownOutcome::WorkerPanicked {
            pending_commands, ..
        } => *pending_commands,
        PlayHistoryShutdownOutcome::Completed { .. } => 0,
    }
}

fn pending_records(outcome: &PlayHistoryShutdownOutcome) -> usize {
    match outcome {
        PlayHistoryShutdownOutcome::TimedOut {
            pending_records, ..
        }
        | PlayHistoryShutdownOutcome::WorkerPanicked {
            pending_records, ..
        } => *pending_records,
        PlayHistoryShutdownOutcome::Completed { .. } => 0,
    }
}

fn failed_records(outcome: &PlayHistoryShutdownOutcome) -> usize {
    match outcome {
        PlayHistoryShutdownOutcome::Completed { failed_records, .. }
        | PlayHistoryShutdownOutcome::TimedOut { failed_records, .. }
        | PlayHistoryShutdownOutcome::WorkerPanicked { failed_records, .. } => *failed_records,
    }
}

/// Best-effort enqueue used by playback transitions. Failures are logged and
/// never hold up playback; successful writes are serialized by the worker.
pub(crate) fn queue_play_history(app: &AppHandle, track_id: &str, context: &str) {
    let Some(writer) = app.try_state::<PlayHistoryWriter>() else {
        eprintln!("[PlayHistory] Writer unavailable for {track_id} from {context}");
        return;
    };
    if let Err(error) = writer.try_record_play(track_id, context) {
        eprintln!("[PlayHistory] Could not enqueue {track_id} from {context}: {error}");
    }
}

#[cfg(test)]
mod tests;
