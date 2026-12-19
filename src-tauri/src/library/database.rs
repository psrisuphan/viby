use std::collections::HashMap;
use std::path::Path;
// Track paths are lexical identities; canonical paths only guide alias
// reconciliation (see crate::library::path_identity).
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::Duration;

use rusqlite::{Connection, Result as SqlResult};

use crate::audio::eq::TrackEqProfile;

mod history;
mod library;
pub(crate) use library::DuplicateAliasMerge;
mod migrations;
mod playlists;

use migrations::run_migrations;

const DATABASE_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
pub struct TrackFingerprint {
    pub id: String,
    pub file_path: String,
    pub file_size: i64,
    pub file_modified_unix: Option<i64>,
    pub date_added: String,
}

#[derive(Clone)]
pub struct Database {
    conn: Arc<Mutex<Connection>>,
    read_conn: Option<Arc<Mutex<Connection>>>,
    /// In-memory mirror of `track_eq_overrides`, pre-resolved to fixed-size
    /// profiles on command/load thread so the audio thread can copy one
    /// without SQLite work or a heap clone on its preload path.
    track_eq_profiles: Arc<RwLock<HashMap<String, TrackEqProfile>>>,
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
            .copied()
    }

    fn writer(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    pub(crate) fn with_writer_lock_for_test(&self, action: impl FnOnce()) {
        let _writer = self.writer();
        action();
    }

    #[cfg(test)]
    pub(crate) fn execute_batch_for_test(&self, sql: &str) -> SqlResult<()> {
        self.writer().execute_batch(sql)
    }

    fn reader(&self) -> MutexGuard<'_, Connection> {
        self.read_conn
            .as_ref()
            .unwrap_or(&self.conn)
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests;
