use std::collections::HashMap;
use std::path::Path;
// Track paths are lexical identities; canonical paths only guide alias
// reconciliation (see crate::library::path_identity).
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::Duration;

use rusqlite::{Connection, Result as SqlResult};

use crate::audio::eq::TrackEqProfile;
use crate::models::TrackEqOverride;

mod history;
mod library;
pub(crate) use library::DuplicateAliasMerge;
mod migrations;
mod playlists;
pub(crate) use playlists::normalize_playlist_name;

#[cfg(test)]
pub(crate) mod test_support;

use migrations::run_migrations;

const DATABASE_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
pub struct TrackFingerprint {
    pub id: String,
    pub file_path: String,
    pub file_size: i64,
    /// Modification time in nanoseconds since the Unix epoch (schema v8+).
    pub file_modified_unix: Option<i64>,
    pub date_added: String,
}

#[derive(Clone)]
pub(super) struct CachedTrackEqOverride {
    profile: TrackEqProfile,
    override_: TrackEqOverride,
}

impl CachedTrackEqOverride {
    pub(super) fn from_override(override_: TrackEqOverride) -> Self {
        let profile =
            TrackEqProfile::from_slice(override_.enabled, override_.preamp_db, &override_.gains);
        Self { profile, override_ }
    }

    pub(super) fn profile(&self) -> TrackEqProfile {
        self.profile
    }
}

struct TrackRowsWriteGate {
    epoch: AtomicU64,
    idle: Mutex<()>,
    idle_changed: Condvar,
}

impl TrackRowsWriteGate {
    fn new() -> Self {
        Self {
            epoch: AtomicU64::new(0),
            idle: Mutex::new(()),
            idle_changed: Condvar::new(),
        }
    }
}

struct TrackRowsWriteGuard<'a> {
    gate: &'a TrackRowsWriteGate,
}

impl Drop for TrackRowsWriteGuard<'_> {
    fn drop(&mut self) {
        let _idle = self
            .gate
            .idle
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let previous = self.gate.epoch.fetch_add(1, Ordering::SeqCst);
        debug_assert!(
            !previous.is_multiple_of(2),
            "track row write epoch must be odd while a writer owns it"
        );
        self.gate.idle_changed.notify_all();
    }
}

#[derive(Clone)]
pub struct Database {
    conn: Arc<Mutex<Connection>>,
    read_conn: Option<Arc<Mutex<Connection>>>,
    /// In-memory mirror of `track_eq_overrides`, pre-resolved to fixed-size
    /// profiles on command/load thread so the audio thread can copy one
    /// without SQLite work or a heap clone on its preload path.
    track_eq_profiles: Arc<RwLock<HashMap<String, CachedTrackEqOverride>>>,
    /// Sequence gate around writes to `tracks`. Writers mark the epoch odd
    /// before touching SQLite and even after committing, so playback callers
    /// can preload rows without the transition lock and reject stale snapshots
    /// under the lock without waiting on SQLite.
    track_rows_write_gate: Arc<TrackRowsWriteGate>,
}

impl Database {
    /// Open (or create) the database and run all pending migrations.
    pub fn open(db_path: impl AsRef<std::path::Path>) -> SqlResult<Self> {
        let db_path = db_path.as_ref();
        let conn = Connection::open(db_path)?;
        conn.busy_timeout(DATABASE_BUSY_TIMEOUT)?;
        conn.execute_batch("PRAGMA journal_mode=WAL;")?;
        conn.execute_batch("PRAGMA foreign_keys=ON;")?;
        run_migrations(&conn)?;

        let read_conn = if db_path == Path::new(":memory:") {
            None
        } else {
            let read_conn =
                Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            read_conn.busy_timeout(DATABASE_BUSY_TIMEOUT)?;
            read_conn.execute_batch("PRAGMA foreign_keys=ON; PRAGMA query_only=ON;")?;
            Some(Arc::new(Mutex::new(read_conn)))
        };

        let db = Database {
            conn: Arc::new(Mutex::new(conn)),
            read_conn,
            track_eq_profiles: Arc::new(RwLock::new(HashMap::new())),
            track_rows_write_gate: Arc::new(TrackRowsWriteGate::new()),
        };
        db.reload_track_eq_overrides()?;
        Ok(db)
    }

    /// Read a previously persisted track EQ profile without touching SQLite.
    /// The profile is Copy, so this copies no heap data for the audio thread's
    /// preloader; callers still take the short mirror read lock.
    pub(crate) fn cached_track_eq_profile(&self, track_id: &str) -> Option<TrackEqProfile> {
        self.track_eq_profiles
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(track_id)
            .map(CachedTrackEqOverride::profile)
    }

    /// Read a persisted track EQ override without touching SQLite so playback
    /// transitions do not run database work while holding synchronization locks.
    pub(crate) fn cached_track_eq_override(&self, track_id: &str) -> Option<TrackEqOverride> {
        self.track_eq_profiles
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(track_id)
            .map(|entry| entry.override_.clone())
    }

    fn writer(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn reader(&self) -> MutexGuard<'_, Connection> {
        self.read_conn
            .as_ref()
            .unwrap_or(&self.conn)
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Mark the start of a write that may change rows in `tracks`. Callers
    /// must already hold the writer connection lock so only one writer owns
    /// the odd epoch at a time.
    fn begin_track_rows_write(&self) -> TrackRowsWriteGuard<'_> {
        let gate = &self.track_rows_write_gate;
        let _idle = gate.idle.lock().unwrap_or_else(PoisonError::into_inner);
        let previous = gate.epoch.fetch_add(1, Ordering::SeqCst);
        debug_assert!(
            previous.is_multiple_of(2),
            "track row writes must not nest or overlap"
        );
        TrackRowsWriteGuard { gate }
    }

    pub(crate) fn track_rows_epoch(&self) -> u64 {
        self.track_rows_write_gate.epoch.load(Ordering::SeqCst)
    }

    pub(crate) fn track_rows_epoch_is_stable(&self, expected: u64) -> bool {
        expected.is_multiple_of(2) && self.track_rows_epoch() == expected
    }

    /// Wait outside playback locks for an in-flight track write to finish.
    pub(crate) fn wait_for_track_rows_idle(&self) {
        let gate = &self.track_rows_write_gate;
        if gate.epoch.load(Ordering::SeqCst).is_multiple_of(2) {
            return;
        }
        let mut idle = gate.idle.lock().unwrap_or_else(PoisonError::into_inner);
        while !gate.epoch.load(Ordering::SeqCst).is_multiple_of(2) {
            idle = gate
                .idle_changed
                .wait(idle)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

#[cfg(test)]
mod tests;
