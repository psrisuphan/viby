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
mod tests {
    use super::library::{
        TRACK_ID_QUERY_CHUNK_SIZE, path_is_same_or_within, set_after_track_eq_write_hook_for_test,
    };
    use super::migrations::{
        CURRENT_SCHEMA_VERSION, apply_migration, create_verified_migration_backup,
        create_verified_migration_backup_at, migration_diagnostic, run_migrations_with_hooks,
        schema_version, verify_migration_backup_at,
    };
    use super::*;
    use crate::models::{Playlist, Track, TrackEqOverride};
    use std::path::PathBuf;

    fn open_in_memory() -> Database {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        run_migrations(&conn).unwrap();
        Database {
            conn: Arc::new(Mutex::new(conn)),
            read_conn: None,
            track_eq_profiles: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    fn sample_track(id: &str, path: &str) -> Track {
        Track {
            id: id.to_string(),
            title: format!("Track {}", id),
            artist: "Test Artist".to_string(),
            album: "Test Album".to_string(),
            album_artist: "Test Artist".to_string(),
            genre: "Rock".to_string(),
            year: Some(2024),
            track_number: Some(1),
            disc_number: Some(1),
            duration_secs: 200.0,
            file_path: path.to_string(),
            file_size: 2048,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            normalization_source: None,
            file_modified_unix: Some(1_704_067_200),
            date_added: "2024-01-01T00:00:00Z".to_string(),
        }
    }

    fn test_database_dir() -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("viby-migration-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    fn prepare_v4_database_with_user_data(database_path: &Path) {
        use crate::models::Playlist;

        let db = Database::open(database_path).unwrap();
        let track = sample_track("migration-track", "/music/migration.mp3");
        db.upsert_track(&track).unwrap();
        db.create_playlist(&Playlist {
            id: "migration-playlist".to_string(),
            name: "Keep through migration".to_string(),
            track_count: 0,
            created_at: "2024-01-01T00:00:00Z".to_string(),
            updated_at: "2024-01-01T00:00:00Z".to_string(),
        })
        .unwrap();
        db.add_tracks_to_playlist("migration-playlist", &[track.id])
            .unwrap();
        db.record_play("migration-track").unwrap();
        drop(db);

        // Rewind this fully populated database to the real v4 shape. This
        // gives tests a valid pre-v5 application schema with user data.
        let conn = Connection::open(database_path).unwrap();
        conn.execute_batch(
            "DROP TABLE track_eq_overrides;
             ALTER TABLE tracks DROP COLUMN file_modified_unix;
             ALTER TABLE tracks DROP COLUMN normalization_source;
             ALTER TABLE tracks DROP COLUMN replaygain_track_peak;
             ALTER TABLE tracks DROP COLUMN replaygain_track_gain;
             PRAGMA user_version=4;",
        )
        .unwrap();
    }

    fn has_column(conn: &Connection, table: &str, column: &str) -> bool {
        let mut statement = conn
            .prepare(&format!("PRAGMA table_info({table})"))
            .unwrap();
        statement
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .collect::<SqlResult<Vec<_>>>()
            .unwrap()
            .iter()
            .any(|name| name == column)
    }

    fn schema_signature(conn: &Connection) -> Vec<(String, String)> {
        let mut statement = conn
            .prepare(
                "SELECT name, COALESCE(sql, '') FROM sqlite_schema
                 WHERE name NOT LIKE 'sqlite_%' ORDER BY name",
            )
            .unwrap();
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<SqlResult<Vec<_>>>()
            .unwrap()
    }

    fn find_migration_backup(database_path: &Path) -> PathBuf {
        let prefix = format!(
            "{}.pre-migration-",
            database_path.file_name().unwrap().to_string_lossy()
        );
        std::fs::read_dir(database_path.parent().unwrap())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .find(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with(&prefix))
            })
            .expect("migration should leave a verified pre-migration backup")
    }

    #[test]
    fn supported_v1_schema_migrates_and_keeps_a_verified_backup() {
        let directory = test_database_dir();
        let database_path = directory.join("library.db");
        {
            let conn = Connection::open(&database_path).unwrap();
            conn.execute_batch(
                "
                PRAGMA foreign_keys=ON;
                CREATE TABLE tracks (
                    id TEXT PRIMARY KEY,
                    title TEXT NOT NULL,
                    artist TEXT NOT NULL DEFAULT 'Unknown Artist',
                    album TEXT NOT NULL DEFAULT 'Unknown Album',
                    album_artist TEXT NOT NULL DEFAULT 'Unknown Artist',
                    genre TEXT NOT NULL DEFAULT 'Unknown',
                    year INTEGER,
                    track_number INTEGER,
                    disc_number INTEGER,
                    duration_secs REAL NOT NULL DEFAULT 0.0,
                    file_path TEXT NOT NULL UNIQUE,
                    file_size INTEGER NOT NULL DEFAULT 0,
                    artwork_hash TEXT,
                    date_added TEXT NOT NULL
                );
                CREATE TABLE playlists (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                CREATE TABLE playlist_tracks (
                    id TEXT PRIMARY KEY,
                    playlist_id TEXT NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
                    track_id TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
                    position INTEGER NOT NULL
                );
                CREATE TABLE library_folders (
                    id TEXT PRIMARY KEY,
                    path TEXT NOT NULL UNIQUE
                );
                INSERT INTO tracks (
                    id, title, artist, album, album_artist, genre, duration_secs,
                    file_path, file_size, date_added
                ) VALUES (
                    'legacy', 'Legacy Track', 'Legacy Artist', 'Legacy Album',
                    'Legacy Artist', 'Rock', 180.0, '/music/legacy.mp3', 4096,
                    '2024-01-01T00:00:00Z'
                );
                INSERT INTO tracks (id, title, file_path, date_added)
                VALUES ('second', 'Second Track', '/music/second.mp3', '2024-01-01T00:00:00Z');
                INSERT INTO playlists (
                    id, name, created_at, updated_at
                ) VALUES (
                    'legacy-list', 'Legacy Playlist', '2024-01-01T00:00:00Z',
                    '2024-01-01T00:00:00Z'
                );
                INSERT INTO playlist_tracks (id, playlist_id, track_id, position)
                VALUES ('entry-a-repeat', 'legacy-list', 'legacy', 2),
                       ('entry-z-first', 'legacy-list', 'legacy', 0),
                       ('entry-m-middle', 'legacy-list', 'second', 1);
                INSERT INTO library_folders (id, path)
                VALUES ('legacy-folder', '/music');
                PRAGMA user_version=1;
                ",
            )
            .unwrap();
        }

        let db = Database::open(&database_path).unwrap();
        assert_eq!(
            schema_version(&db.writer()).unwrap(),
            CURRENT_SCHEMA_VERSION
        );
        assert_eq!(
            db.get_track("legacy").unwrap().unwrap().title,
            "Legacy Track"
        );
        let expected_entries = [
            ("entry-z-first", "legacy", 0),
            ("entry-m-middle", "second", 1),
            ("entry-a-repeat", "legacy", 2),
        ]
        .map(|(id, track, position)| (id.to_string(), track.to_string(), position));
        let entries = db
            .get_playlist_entries("legacy-list")
            .unwrap()
            .into_iter()
            .map(|entry| (entry.id, entry.track.id, entry.position))
            .collect::<Vec<_>>();
        assert_eq!(entries, expected_entries);
        assert_eq!(db.get_library_folders().unwrap(), vec!["/music"]);
        assert_eq!(db.search_tracks("Legacy").unwrap().len(), 1);

        let backup_path = find_migration_backup(&database_path);
        let backup = Connection::open(&backup_path).unwrap();
        let integrity: String = backup
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap();
        assert_eq!(integrity, "ok");
        assert_eq!(schema_version(&backup).unwrap(), 1);
        assert_eq!(
            backup
                .query_row("SELECT title FROM tracks WHERE id='legacy'", [], |row| {
                    row.get::<_, String>(0)
                },)
                .unwrap(),
            "Legacy Track"
        );
        let backup_entries = backup
            .prepare(
                "SELECT id, track_id, position FROM playlist_tracks
                 WHERE playlist_id='legacy-list' ORDER BY position, id",
            )
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<SqlResult<Vec<(String, String, u32)>>>()
            .unwrap();
        assert_eq!(backup_entries, expected_entries);

        drop(backup);
        drop(db);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn migration_backup_includes_committed_wal_data_with_source_open() {
        let directory = test_database_dir();
        let database_path = directory.join("library.db");
        let conn = Connection::open(&database_path).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA wal_autocheckpoint=0;
             CREATE TABLE marker (value TEXT NOT NULL);
             INSERT INTO marker VALUES ('committed in WAL');
             PRAGMA user_version=4;",
        )
        .unwrap();

        let wal_path = PathBuf::from(format!("{}-wal", database_path.display()));
        assert!(wal_path.metadata().unwrap().len() > 32);
        let backup_path = create_verified_migration_backup(&conn).unwrap().unwrap();
        let backup = Connection::open(&backup_path).unwrap();
        assert_eq!(schema_version(&backup).unwrap(), 4);
        assert_eq!(
            backup
                .query_row("SELECT value FROM marker", [], |row| row
                    .get::<_, String>(0))
                .unwrap(),
            "committed in WAL"
        );

        drop(backup);
        drop(conn);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn backup_verification_error_reports_integrity_version_and_path() {
        let directory = test_database_dir();
        let backup_path = directory.join("unexpected-version.bak");
        let backup = Connection::open(&backup_path).unwrap();
        backup
            .execute_batch("CREATE TABLE marker (value TEXT); PRAGMA user_version=3;")
            .unwrap();
        drop(backup);

        let error = verify_migration_backup_at(&backup_path, 4)
            .unwrap_err()
            .to_string();
        assert!(error.contains("integrity_check=\"ok\""), "{error}");
        assert!(error.contains("detected schema version 3"), "{error}");
        assert!(error.contains("expected schema version 4"), "{error}");
        assert!(
            error.contains(&backup_path.display().to_string()),
            "{error}"
        );

        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn backup_error_aborts_migration_without_changing_schema_or_data() {
        let directory = test_database_dir();
        let database_path = directory.join("library.db");
        prepare_v4_database_with_user_data(&database_path);
        let conn = Connection::open(&database_path).unwrap();
        let schema_before = schema_signature(&conn);
        let missing_parent_backup_path = directory.join("missing-parent").join("failed.bak");

        let result = run_migrations_with_hooks(
            &conn,
            |source| {
                create_verified_migration_backup_at(source, &missing_parent_backup_path)?;
                Ok(Some(missing_parent_backup_path.clone()))
            },
            || Ok(()),
            |tx, version| tx.execute_batch(&format!("PRAGMA user_version = {version};")),
        );

        let error = result.unwrap_err().to_string();
        assert!(error.contains("source schema version 4"), "{error}");
        assert!(
            error.contains(&missing_parent_backup_path.display().to_string()),
            "{error}"
        );
        assert_eq!(schema_version(&conn).unwrap(), 4);
        assert_eq!(schema_signature(&conn), schema_before);
        assert_eq!(
            conn.query_row(
                "SELECT title FROM tracks WHERE id='migration-track'",
                [],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
            "Track migration-track"
        );
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM playlist_tracks", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM play_history", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert!(!has_column(&conn, "tracks", "replaygain_track_gain"));
        drop(conn);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn actual_v5_migration_failure_rolls_back_and_retries_after_reopen() {
        let directory = test_database_dir();
        let database_path = directory.join("library.db");
        prepare_v4_database_with_user_data(&database_path);

        let conn = Connection::open(&database_path).unwrap();
        assert_eq!(schema_version(&conn).unwrap(), 4);
        assert!(!has_column(&conn, "tracks", "replaygain_track_gain"));
        let failed = run_migrations_with_hooks(
            &conn,
            create_verified_migration_backup,
            || Err(migration_diagnostic("injected after first v5 ALTER")),
            |tx, version| tx.execute_batch(&format!("PRAGMA user_version = {version};")),
        );
        let error = failed.unwrap_err().to_string();
        assert!(
            error.contains("migration from schema version 4 to 5 failed"),
            "{error}"
        );
        assert!(error.contains("verified pre-migration backup:"), "{error}");
        assert!(error.contains("injected after first v5 ALTER"), "{error}");
        assert_eq!(schema_version(&conn).unwrap(), 4);
        for column in [
            "replaygain_track_gain",
            "replaygain_track_peak",
            "normalization_source",
            "file_modified_unix",
        ] {
            assert!(!has_column(&conn, "tracks", column));
        }
        assert_eq!(
            conn.query_row(
                "SELECT title FROM tracks WHERE id='migration-track'",
                [],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
            "Track migration-track"
        );
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM playlist_tracks", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM play_history", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        drop(conn);

        let reopened = Database::open(&database_path).unwrap();
        assert_eq!(
            schema_version(&reopened.writer()).unwrap(),
            CURRENT_SCHEMA_VERSION
        );
        for column in [
            "replaygain_track_gain",
            "replaygain_track_peak",
            "normalization_source",
            "file_modified_unix",
        ] {
            assert!(has_column(&reopened.writer(), "tracks", column));
        }
        assert_eq!(
            reopened
                .get_track("migration-track")
                .unwrap()
                .unwrap()
                .title,
            "Track migration-track"
        );
        assert_eq!(
            reopened
                .get_playlist_tracks("migration-playlist")
                .unwrap()
                .len(),
            1
        );
        assert_eq!(reopened.get_recently_played(10).unwrap().len(), 1);
        drop(reopened);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn actual_v5_version_bump_failure_rolls_back_and_retries_after_reopen() {
        let directory = test_database_dir();
        let database_path = directory.join("library.db");
        prepare_v4_database_with_user_data(&database_path);

        let conn = Connection::open(&database_path).unwrap();
        let failed = run_migrations_with_hooks(
            &conn,
            create_verified_migration_backup,
            || Ok(()),
            |_, version| {
                assert_eq!(version, 5);
                Err(migration_diagnostic(
                    "injected v5 user_version write failure",
                ))
            },
        );
        let error = failed.unwrap_err().to_string();
        assert!(
            error.contains("migration from schema version 4 to 5 failed"),
            "{error}"
        );
        assert!(error.contains("verified pre-migration backup:"), "{error}");
        assert!(
            error.contains("injected v5 user_version write failure"),
            "{error}"
        );
        assert_eq!(schema_version(&conn).unwrap(), 4);
        for column in [
            "replaygain_track_gain",
            "replaygain_track_peak",
            "normalization_source",
            "file_modified_unix",
        ] {
            assert!(!has_column(&conn, "tracks", column));
        }
        assert_eq!(
            conn.query_row(
                "SELECT title FROM tracks WHERE id='migration-track'",
                [],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
            "Track migration-track"
        );
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM playlist_tracks", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM play_history", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        drop(conn);

        let reopened = Database::open(&database_path).unwrap();
        assert_eq!(
            schema_version(&reopened.writer()).unwrap(),
            CURRENT_SCHEMA_VERSION
        );
        for column in [
            "replaygain_track_gain",
            "replaygain_track_peak",
            "normalization_source",
            "file_modified_unix",
        ] {
            assert!(has_column(&reopened.writer(), "tracks", column));
        }
        assert_eq!(reopened.get_recently_played(10).unwrap().len(), 1);
        drop(reopened);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn future_schema_error_reports_detected_and_supported_versions() {
        let conn = Connection::open_in_memory().unwrap();
        let detected_version = CURRENT_SCHEMA_VERSION + 1;
        conn.execute_batch(&format!("PRAGMA user_version={detected_version};"))
            .unwrap();

        let error = run_migrations_with_hooks(
            &conn,
            |_| Ok(None),
            || Ok(()),
            |tx, version| tx.execute_batch(&format!("PRAGMA user_version = {version};")),
        )
        .unwrap_err()
        .to_string();

        assert!(
            error.contains(&format!("schema version {detected_version}")),
            "{error}"
        );
        assert!(
            error.contains(&format!("supported version {CURRENT_SCHEMA_VERSION}")),
            "{error}"
        );
    }

    #[test]
    fn migration_failure_rolls_back_and_can_retry_after_reopen() {
        let directory = test_database_dir();
        let database_path = directory.join("library.db");
        let conn = Connection::open(&database_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE marker (value TEXT NOT NULL);
             INSERT INTO marker VALUES ('preserved');
             PRAGMA user_version=1;",
        )
        .unwrap();

        let failed = apply_migration(&conn, 2, |tx| {
            tx.execute_batch("CREATE TABLE rolled_back (value TEXT);")?;
            tx.execute_batch("INSERT INTO missing_table VALUES ('fail');")
        });
        assert!(failed.is_err());
        assert_eq!(schema_version(&conn).unwrap(), 1);
        assert_eq!(
            conn.query_row(
                "SELECT COUNT(*) FROM sqlite_schema WHERE name='rolled_back'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
            0
        );
        drop(conn);

        let reopened = Connection::open(&database_path).unwrap();
        apply_migration(&reopened, 2, |tx| {
            tx.execute_batch("CREATE TABLE recovered (value TEXT);")
        })
        .unwrap();
        assert_eq!(schema_version(&reopened).unwrap(), 2);
        drop(reopened);

        let verified = Connection::open(&database_path).unwrap();
        assert_eq!(schema_version(&verified).unwrap(), 2);
        assert_eq!(
            verified
                .query_row("SELECT value FROM marker", [], |row| row
                    .get::<_, String>(0))
                .unwrap(),
            "preserved"
        );
        assert_eq!(
            verified
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_schema WHERE name='recovered'",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap(),
            1
        );
        drop(verified);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn schema_version_5_adds_normalization_columns() {
        let db = open_in_memory();
        let t = sample_track("norm", "/music/norm.mp3");
        db.upsert_track(&t).unwrap();
        let loaded = db.get_track("norm").unwrap().unwrap();
        assert_eq!(loaded.replaygain_track_gain, None);
        assert_eq!(loaded.replaygain_track_peak, None);
    }

    #[test]
    fn track_eq_override_round_trips_and_deletes() {
        let db = open_in_memory();
        let t = sample_track("eq", "/music/eq.mp3");
        db.upsert_track(&t).unwrap();

        let override_ = TrackEqOverride {
            track_id: "eq".to_string(),
            enabled: true,
            preamp_db: -3.0,
            gains: vec![0.0, 1.0, 2.0, 3.0, 4.0, -1.0, -2.0, -3.0, -4.0, 0.5],
            updated_at: "2024-01-02T00:00:00Z".to_string(),
        };

        db.save_track_eq_override(&override_).unwrap();
        let loaded = db.get_track_eq_override("eq").unwrap().unwrap();
        assert!(loaded.enabled);
        assert_eq!(loaded.preamp_db, -3.0);
        assert_eq!(loaded.gains, override_.gains);
        assert_eq!(
            db.cached_track_eq_profile("eq"),
            Some(TrackEqProfile::from_slice(true, -3.0, &override_.gains))
        );

        db.delete_track_eq_override("eq").unwrap();
        assert!(db.get_track_eq_override("eq").unwrap().is_none());
        assert!(db.cached_track_eq_profile("eq").is_none());
    }

    fn eq_override(track_id: &str, preamp_db: f32, enabled: bool) -> TrackEqOverride {
        TrackEqOverride {
            track_id: track_id.to_string(),
            enabled,
            preamp_db,
            gains: vec![preamp_db / 2.0; 10],
            updated_at: "2024-01-02T00:00:00Z".to_string(),
        }
    }

    #[test]
    fn track_eq_mirror_stays_matched_across_concurrent_save_and_delete() {
        use std::sync::{Arc, mpsc};
        use std::thread;
        use std::time::Duration;

        let db = Arc::new(open_in_memory());
        db.upsert_track(&sample_track("eq", "/music/eq.mp3"))
            .unwrap();
        let override_ = eq_override("eq", 3.0, true);
        let (sql_done_tx, sql_done_rx) = mpsc::channel();
        let (delete_done_tx, delete_done_rx) = mpsc::channel();

        let save_db = Arc::clone(&db);
        let saver = thread::spawn(move || {
            set_after_track_eq_write_hook_for_test(Box::new(move || {
                sql_done_tx.send(()).unwrap();
                // With the writer lock held across the mirror update, a
                // concurrent delete cannot finish until this hook returns.
                let _ = delete_done_rx.recv_timeout(Duration::from_millis(200));
            }));
            save_db.save_track_eq_override(&override_).unwrap();
        });
        sql_done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("save SQL should complete");

        let delete_db = Arc::clone(&db);
        let deleter = thread::spawn(move || {
            delete_db.delete_track_eq_override("eq").unwrap();
            let _ = delete_done_tx.send(());
        });

        saver.join().unwrap();
        deleter.join().unwrap();
        assert!(db.get_track_eq_override("eq").unwrap().is_none());
        assert!(db.cached_track_eq_profile("eq").is_none());
    }

    #[test]
    fn track_eq_mirror_matches_sqlite_after_concurrent_profile_saves() {
        use std::sync::{Arc, Barrier};
        use std::thread;

        let db = Arc::new(open_in_memory());
        db.upsert_track(&sample_track("eq", "/music/eq.mp3"))
            .unwrap();
        for round in 0..200 {
            let barrier = Arc::new(Barrier::new(2));
            let first_db = Arc::clone(&db);
            let first_barrier = Arc::clone(&barrier);
            let first = thread::spawn(move || {
                first_barrier.wait();
                first_db
                    .save_track_eq_override(&eq_override("eq", (round % 5) as f32, true))
                    .unwrap();
            });
            let second_db = Arc::clone(&db);
            let second_barrier = Arc::clone(&barrier);
            let second = thread::spawn(move || {
                second_barrier.wait();
                second_db
                    .save_track_eq_override(&eq_override("eq", -((round % 7) as f32), false))
                    .unwrap();
            });
            first.join().unwrap();
            second.join().unwrap();

            let db_override = db.get_track_eq_override("eq").unwrap().unwrap();
            let cached = db
                .cached_track_eq_profile("eq")
                .expect("saved override remains cached");
            assert_eq!(cached.enabled, db_override.enabled);
            assert_eq!(cached.preamp_db, db_override.preamp_db);
            assert_eq!(
                cached,
                TrackEqProfile::from_slice(
                    db_override.enabled,
                    db_override.preamp_db,
                    &db_override.gains
                )
            );
        }
    }

    #[test]
    fn deleting_and_readding_a_track_clears_its_cached_eq_profile() {
        let db = open_in_memory();
        let track = sample_track("eq", "/music/eq.mp3");
        db.upsert_track(&track).unwrap();
        db.save_track_eq_override(&eq_override("eq", 4.0, true))
            .unwrap();
        assert!(db.cached_track_eq_profile("eq").is_some());

        db.delete_track("eq").unwrap();
        assert!(db.get_track_eq_override("eq").unwrap().is_none());
        assert!(db.cached_track_eq_profile("eq").is_none());

        db.upsert_track(&track).unwrap();
        assert!(db.get_track_eq_override("eq").unwrap().is_none());
        assert!(db.cached_track_eq_profile("eq").is_none());
    }

    #[test]
    fn pruning_stale_tracks_evicts_their_cached_eq_profiles() {
        let db = open_in_memory();
        db.upsert_track(&sample_track("keep", "/music/keep.mp3"))
            .unwrap();
        db.upsert_track(&sample_track("stale", "/music/stale.mp3"))
            .unwrap();
        db.save_track_eq_override(&eq_override("keep", 2.0, true))
            .unwrap();
        db.save_track_eq_override(&eq_override("stale", -2.0, true))
            .unwrap();

        let removed = db
            .remove_missing_tracks_from_scanned_roots(
                &[("/music".to_string(), vec!["/music/keep.mp3".to_string()])],
                &[],
                &[],
            )
            .unwrap();

        assert_eq!(removed, 1);
        assert!(db.get_track_eq_override("stale").unwrap().is_none());
        assert!(db.cached_track_eq_profile("stale").is_none());
        assert!(db.cached_track_eq_profile("keep").is_some());
    }

    #[test]
    fn removing_library_folder_evicts_cached_eq_profiles_and_rollback_preserves_them() {
        let db = open_in_memory();
        db.add_library_folder("/music").unwrap();
        db.upsert_track(&sample_track("inside", "/music/inside.mp3"))
            .unwrap();
        db.upsert_track(&sample_track("outside", "/elsewhere/outside.mp3"))
            .unwrap();
        db.save_track_eq_override(&eq_override("inside", 2.0, true))
            .unwrap();
        db.save_track_eq_override(&eq_override("outside", -2.0, true))
            .unwrap();

        db.remove_library_folder("/music").unwrap();
        assert!(db.get_track_eq_override("inside").unwrap().is_none());
        assert!(db.cached_track_eq_profile("inside").is_none());
        assert!(db.cached_track_eq_profile("outside").is_some());

        db.add_library_folder("/rolled-back").unwrap();
        let rollback_track = sample_track("rollback", "/rolled-back/song.mp3");
        db.upsert_track(&rollback_track).unwrap();
        db.save_track_eq_override(&eq_override("rollback", 1.0, true))
            .unwrap();
        db.writer()
            .execute_batch(
                "CREATE TRIGGER reject_rollback_folder_delete
                 BEFORE DELETE ON library_folders WHEN OLD.path='/rolled-back'
                 BEGIN SELECT RAISE(ABORT, 'injected folder delete failure'); END;",
            )
            .unwrap();
        assert!(db.remove_library_folder("/rolled-back").is_err());
        assert!(db.cached_track_eq_profile("rollback").is_some());
    }

    #[test]
    fn cached_track_eq_overrides_load_with_the_database() {
        let directory =
            std::env::temp_dir().join(format!("viby-eq-cache-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("library.sqlite");
        let override_ = TrackEqOverride {
            track_id: "eq".to_string(),
            enabled: false,
            preamp_db: 4.5,
            gains: vec![-1.0; 10],
            updated_at: "2024-01-02T00:00:00Z".to_string(),
        };
        {
            let db = Database::open(&path).unwrap();
            db.upsert_track(&sample_track("eq", "/music/eq.mp3"))
                .unwrap();
            db.save_track_eq_override(&override_).unwrap();
        }
        let reopened = Database::open(&path).unwrap();
        let cached = reopened
            .cached_track_eq_profile("eq")
            .expect("saved override loads into memory cache");
        assert!(!cached.enabled);
        assert_eq!(cached.preamp_db, 4.5);
        assert_eq!(cached.gains_db, [-1.0; crate::audio::eq::BAND_COUNT]);
        drop(reopened);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn version_7_adds_playlist_indexes_and_removes_redundant_path_index() {
        let db = open_in_memory();

        let redundant_path_index: i64 = db
            .writer()
            .query_row(
                "SELECT COUNT(*) FROM sqlite_schema WHERE type='index' AND name='idx_tracks_file_path'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(redundant_path_index, 0);

        for index_name in [
            "idx_playlist_tracks_playlist_position",
            "idx_playlist_tracks_track_id",
        ] {
            let present: i64 = db
                .writer()
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_schema WHERE type='index' AND name=?1",
                    [index_name],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(present, 1, "expected index {index_name}");
        }

        let playlist_plan: String = db
            .writer()
            .query_row(
                "EXPLAIN QUERY PLAN SELECT track_id FROM playlist_tracks
                 WHERE playlist_id='playlist' ORDER BY position",
                [],
                |row| row.get(3),
            )
            .unwrap();
        assert!(
            playlist_plan.contains("idx_playlist_tracks_playlist_position"),
            "playlist retrieval should use its composite index: {playlist_plan}"
        );

        let track_id_plan: String = db
            .writer()
            .query_row(
                "EXPLAIN QUERY PLAN SELECT id FROM playlist_tracks WHERE track_id='track'",
                [],
                |row| row.get(3),
            )
            .unwrap();
        assert!(
            track_id_plan.contains("idx_playlist_tracks_track_id"),
            "track relationship lookup should use its index: {track_id_plan}"
        );
    }

    #[test]
    fn batched_track_lookup_preserves_order_duplicates_and_missing_ids() {
        let db = open_in_memory();
        let tracks = (0..=TRACK_ID_QUERY_CHUNK_SIZE)
            .map(|index| sample_track(&format!("track-{index}"), &format!("/music/{index}.mp3")))
            .collect::<Vec<_>>();
        db.upsert_tracks_batch(&tracks).unwrap();

        let mut requested = (0..=TRACK_ID_QUERY_CHUNK_SIZE)
            .map(|index| format!("track-{index}"))
            .collect::<Vec<_>>();
        requested.push("track-0".to_string());
        requested.push("missing".to_string());
        let resolved = db.get_tracks_by_ids(&requested).unwrap();

        assert_eq!(resolved.len(), requested.len());
        for (index, track) in resolved[..=TRACK_ID_QUERY_CHUNK_SIZE].iter().enumerate() {
            assert_eq!(track.as_ref().unwrap().id, format!("track-{index}"));
        }
        assert_eq!(
            resolved[TRACK_ID_QUERY_CHUNK_SIZE + 1].as_ref().unwrap().id,
            "track-0"
        );
        assert!(resolved[TRACK_ID_QUERY_CHUNK_SIZE + 2].is_none());
    }

    #[test]
    fn open_configures_sqlite_busy_timeout() {
        let directory = test_database_dir();
        let db = Database::open(directory.join("library.db")).unwrap();
        let writer_timeout_ms: u32 = db
            .writer()
            .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
            .unwrap();
        let reader_timeout_ms: u32 = db
            .reader()
            .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
            .unwrap();
        let query_only: bool = db
            .reader()
            .query_row("PRAGMA query_only", [], |row| row.get(0))
            .unwrap();

        assert_eq!(writer_timeout_ms, DATABASE_BUSY_TIMEOUT.as_millis() as u32);
        assert_eq!(reader_timeout_ms, DATABASE_BUSY_TIMEOUT.as_millis() as u32);
        assert!(query_only);
        drop(db);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn playback_read_completes_during_scan_write_transaction() {
        use std::sync::{Arc, mpsc};

        let directory = test_database_dir();
        let db = Arc::new(Database::open(directory.join("library.db")).unwrap());
        db.upsert_track(&sample_track("current", "/music/current.mp3"))
            .unwrap();

        let (write_started_tx, write_started_rx) = mpsc::channel();
        let (finish_write_tx, finish_write_rx) = mpsc::channel();
        let writer_db = Arc::clone(&db);
        let writer = std::thread::spawn(move || {
            let conn = writer_db.writer();
            let tx = rusqlite::Transaction::new_unchecked(
                &conn,
                rusqlite::TransactionBehavior::Immediate,
            )
            .unwrap();
            tx.execute(
                "UPDATE tracks SET title='Uncommitted title' WHERE id='current'",
                [],
            )
            .unwrap();
            write_started_tx.send(()).unwrap();
            finish_write_rx.recv().unwrap();
            tx.commit().unwrap();
        });

        write_started_rx.recv().unwrap();
        let (read_result_tx, read_result_rx) = mpsc::channel();
        let reader_db = Arc::clone(&db);
        let reader = std::thread::spawn(move || {
            let result = reader_db.get_track("current").unwrap();
            read_result_tx.send(result).unwrap();
        });
        let current = read_result_rx
            .recv_timeout(Duration::from_millis(500))
            .expect("playback read should not wait for the scan write transaction")
            .unwrap();
        assert_eq!(current.title, "Track current");

        finish_write_tx.send(()).unwrap();
        writer.join().unwrap();
        reader.join().unwrap();
        assert_eq!(
            db.get_track("current").unwrap().unwrap().title,
            "Uncommitted title"
        );
        drop(db);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn upsert_is_idempotent() {
        let db = open_in_memory();
        let t = sample_track("abc", "/music/a.mp3");
        db.upsert_track(&t).unwrap();
        db.upsert_track(&t).unwrap(); // second insert = replace
        let all = db.get_all_tracks().unwrap();
        assert_eq!(
            all.len(),
            1,
            "Duplicate upsert should result in exactly 1 row"
        );
    }

    #[test]
    fn upsert_preserves_track_relationships() {
        use crate::models::Playlist;

        let db = open_in_memory();
        let mut track = sample_track("related", "/music/related.mp3");
        db.upsert_track(&track).unwrap();
        db.create_playlist(&Playlist {
            id: "playlist".to_string(),
            name: "Keep me".to_string(),
            track_count: 0,
            created_at: "2024-01-01T00:00:00Z".to_string(),
            updated_at: "2024-01-01T00:00:00Z".to_string(),
        })
        .unwrap();
        db.add_tracks_to_playlist("playlist", &[track.id.clone()])
            .unwrap();
        db.record_play(&track.id).unwrap();
        db.save_track_eq_override(&TrackEqOverride {
            track_id: track.id.clone(),
            enabled: true,
            preamp_db: -2.0,
            gains: vec![0.0; 10],
            updated_at: "2024-01-01T00:00:00Z".to_string(),
        })
        .unwrap();

        track.title = "Updated title".to_string();
        db.upsert_track(&track).unwrap();

        assert_eq!(db.get_playlist_tracks("playlist").unwrap().len(), 1);
        assert_eq!(db.get_recently_played(10).unwrap().len(), 1);
        assert!(db.get_track_eq_override(&track.id).unwrap().is_some());
        assert_eq!(
            db.get_track(&track.id).unwrap().unwrap().title,
            "Updated title"
        );
    }

    #[test]
    fn playlist_entries_support_duplicate_tracks_and_reject_invalid_ids() {
        let db = open_in_memory();
        db.upsert_track(&sample_track("one", "/music/one.mp3"))
            .unwrap();
        db.upsert_track(&sample_track("two", "/music/two.mp3"))
            .unwrap();
        for id in ["playlist", "other"] {
            db.create_playlist(&Playlist {
                id: id.to_string(),
                name: "Test".to_string(),
                track_count: 0,
                created_at: "2024-01-01T00:00:00Z".to_string(),
                updated_at: "2024-01-01T00:00:00Z".to_string(),
            })
            .unwrap();
        }
        db.add_tracks_to_playlist("playlist", &["one".into(), "two".into(), "one".into()])
            .unwrap();
        db.add_tracks_to_playlist("other", &["one".into()]).unwrap();

        let entries = |playlist_id| {
            db.get_playlist_entries(playlist_id)
                .unwrap()
                .into_iter()
                .map(|entry| (entry.id, entry.track.id, entry.position))
                .collect::<Vec<_>>()
        };
        let original = entries("playlist");
        let other = entries("other");
        let first = &original[0].0;
        let middle = &original[1].0;
        let last = &original[2].0;
        let foreign = &other[0].0;
        assert_ne!(first, last);
        assert!(db.reorder_playlist("missing", &[]).is_err());
        db.create_playlist(&Playlist {
            id: "empty".into(),
            name: "Empty".into(),
            track_count: 0,
            created_at: "2024-01-01T00:00:00Z".into(),
            updated_at: "2024-01-01T00:00:00Z".into(),
        })
        .unwrap();
        db.reorder_playlist("empty", &[]).unwrap();

        for invalid in [
            vec![],
            vec![first.clone()],
            vec![first.clone(), middle.clone(), first.clone()],
            vec![first.clone(), middle.clone(), foreign.clone()],
            vec![first.clone(), middle.clone(), "missing".into()],
        ] {
            assert!(db.reorder_playlist("playlist", &invalid).is_err());
            assert_eq!(entries("playlist"), original);
        }
        assert!(db.remove_playlist_entry("playlist", foreign).is_err());
        assert!(db.remove_playlist_entry("playlist", "missing").is_err());
        assert_eq!(entries("playlist"), original);
        assert_eq!(entries("other"), other);

        db.reorder_playlist("playlist", &[last.clone(), middle.clone(), first.clone()])
            .unwrap();
        assert_eq!(
            entries("playlist"),
            vec![
                (last.clone(), "one".into(), 0),
                (middle.clone(), "two".into(), 1),
                (first.clone(), "one".into(), 2),
            ]
        );
        db.remove_playlist_entry("playlist", last).unwrap();
        assert_eq!(
            entries("playlist"),
            vec![
                (middle.clone(), "two".into(), 1),
                (first.clone(), "one".into(), 2),
            ]
        );
        assert_eq!(entries("other"), other);
    }

    #[test]
    fn playlist_entry_changes_roll_back_when_timestamp_update_fails() {
        let db = open_in_memory();
        db.upsert_track(&sample_track("one", "/music/one.mp3"))
            .unwrap();
        db.create_playlist(&Playlist {
            id: "playlist".into(),
            name: "Test".into(),
            track_count: 0,
            created_at: "2024-01-01T00:00:00Z".into(),
            updated_at: "2024-01-01T00:00:00Z".into(),
        })
        .unwrap();
        db.add_tracks_to_playlist("playlist", &["one".into(), "one".into()])
            .unwrap();
        db.writer()
            .execute_batch(
                "CREATE TRIGGER reject_playlist_timestamp_update
                 BEFORE UPDATE OF updated_at ON playlists
                 BEGIN SELECT RAISE(ABORT, 'timestamp update rejected'); END;",
            )
            .unwrap();

        let entries = || {
            db.get_playlist_entries("playlist")
                .unwrap()
                .into_iter()
                .map(|entry| (entry.id, entry.position))
                .collect::<Vec<_>>()
        };
        let original = entries();
        let reversed = [original[1].0.clone(), original[0].0.clone()];
        assert!(db.reorder_playlist("playlist", &reversed).is_err());
        assert_eq!(entries(), original);
        assert!(
            db.remove_playlist_entry("playlist", &original[0].0)
                .is_err()
        );
        assert_eq!(entries(), original);
    }

    #[test]
    fn folder_batch_rolls_back_on_error_and_accepts_existing_paths() {
        let db = open_in_memory();
        db.add_library_folder("/existing").unwrap();
        db.writer()
            .execute_batch(
                "CREATE TRIGGER reject_folder BEFORE INSERT ON library_folders
                 WHEN NEW.path = '/rejected'
                 BEGIN SELECT RAISE(ABORT, 'folder rejected'); END;",
            )
            .unwrap();
        let mut paths = vec!["/existing".into(), "/new".into(), "/rejected".into()];
        assert!(db.add_library_folders(&paths).is_err());
        assert_eq!(db.get_library_folders().unwrap(), ["/existing"]);
        paths.pop();
        db.add_library_folders(&paths).unwrap();
        assert_eq!(db.get_library_folders().unwrap(), ["/existing", "/new"]);
    }

    #[test]
    fn get_all_file_paths_returns_correct_paths() {
        let db = open_in_memory();
        db.upsert_track(&sample_track("1", "/music/a.mp3")).unwrap();
        db.upsert_track(&sample_track("2", "/music/b.mp3")).unwrap();
        let paths = db.get_all_file_paths().unwrap();
        assert!(paths.contains(&"/music/a.mp3".to_string()));
        assert!(paths.contains(&"/music/b.mp3".to_string()));
    }

    #[test]
    fn removing_library_folder_does_not_remove_sibling_prefixes() {
        let db = open_in_memory();
        db.add_library_folder("/music").unwrap();
        db.upsert_track(&sample_track("child", "/music/album/song.mp3"))
            .unwrap();
        db.upsert_track(&sample_track("sibling", "/music-old/song.mp3"))
            .unwrap();

        db.remove_library_folder("/music").unwrap();

        assert!(db.get_track("child").unwrap().is_none());
        assert!(db.get_track("sibling").unwrap().is_some());
    }

    #[test]
    fn removing_nested_library_folder_preserves_parent_covered_track_and_relationships() {
        use crate::models::Playlist;

        let db = open_in_memory();
        db.add_library_folder("/music").unwrap();
        db.add_library_folder("/music/child/").unwrap();
        let track = sample_track("nested-track", "/music/child/song.mp3");
        db.upsert_track(&track).unwrap();
        db.create_playlist(&Playlist {
            id: "nested-playlist".to_string(),
            name: "Keep nested track".to_string(),
            track_count: 0,
            created_at: "2024-01-01T00:00:00Z".to_string(),
            updated_at: "2024-01-01T00:00:00Z".to_string(),
        })
        .unwrap();
        db.add_tracks_to_playlist("nested-playlist", &[track.id.clone()])
            .unwrap();
        db.record_play(&track.id).unwrap();
        db.save_track_eq_override(&TrackEqOverride {
            track_id: track.id.clone(),
            enabled: true,
            preamp_db: -2.0,
            gains: vec![0.0; 10],
            updated_at: "2024-01-01T00:00:00Z".to_string(),
        })
        .unwrap();

        db.remove_library_folder("/music/child/").unwrap();

        assert_eq!(db.get_library_folders().unwrap(), vec!["/music"]);
        assert_eq!(
            db.get_track(&track.id).unwrap().unwrap().file_path,
            track.file_path
        );
        assert_eq!(db.get_playlist_tracks("nested-playlist").unwrap().len(), 1);
        assert_eq!(db.get_recently_played(10).unwrap().len(), 1);
        assert!(db.get_track_eq_override(&track.id).unwrap().is_some());
    }

    #[test]
    fn removing_parent_library_folder_preserves_tracks_under_registered_nested_root() {
        let db = open_in_memory();
        db.add_library_folder("/library").unwrap();
        db.add_library_folder("/library/nested/").unwrap();
        db.upsert_track(&sample_track("parent-only", "/library/parent.mp3"))
            .unwrap();
        db.upsert_track(&sample_track("nested", "/library/nested/keep.mp3"))
            .unwrap();
        db.upsert_track(&sample_track("outside", "/elsewhere/keep.mp3"))
            .unwrap();

        db.remove_library_folder("/library").unwrap();

        assert_eq!(db.get_library_folders().unwrap(), vec!["/library/nested/"]);
        assert!(db.get_track("parent-only").unwrap().is_none());
        assert!(db.get_track("nested").unwrap().is_some());
        assert!(db.get_track("outside").unwrap().is_some());
    }

    #[test]
    fn removing_library_folder_does_not_preserve_a_sibling_prefix() {
        let db = open_in_memory();
        db.add_library_folder("/music").unwrap();
        db.add_library_folder("/music-old").unwrap();
        db.upsert_track(&sample_track("music", "/music/song.mp3"))
            .unwrap();
        db.upsert_track(&sample_track("music-old", "/music-old/song.mp3"))
            .unwrap();

        db.remove_library_folder("/music-old").unwrap();

        assert_eq!(db.get_library_folders().unwrap(), vec!["/music"]);
        assert!(db.get_track("music").unwrap().is_some());
        assert!(db.get_track("music-old").unwrap().is_none());
    }

    #[test]
    fn removing_windows_style_library_root_respects_path_boundaries() {
        let db = open_in_memory();
        db.add_library_folder("C:\\Music\\").unwrap();
        db.upsert_track(&sample_track("music", "C:\\Music\\song.mp3"))
            .unwrap();
        db.upsert_track(&sample_track("music-old", "C:\\Music-old\\song.mp3"))
            .unwrap();

        db.remove_library_folder("C:\\Music\\").unwrap();

        assert!(db.get_track("music").unwrap().is_none());
        assert!(db.get_track("music-old").unwrap().is_some());
    }

    #[test]
    fn remove_library_folder_rolls_back_track_deletes_if_registration_delete_fails() {
        let db = open_in_memory();
        db.add_library_folder("/music").unwrap();
        db.upsert_track(&sample_track("track", "/music/song.mp3"))
            .unwrap();
        db.writer()
            .execute_batch(
                "CREATE TRIGGER reject_library_folder_delete
                 BEFORE DELETE ON library_folders
                 BEGIN SELECT RAISE(ABORT, 'injected folder delete failure'); END;",
            )
            .unwrap();

        assert!(db.remove_library_folder("/music").is_err());

        assert_eq!(db.get_library_folders().unwrap(), vec!["/music"]);
        assert!(db.get_track("track").unwrap().is_some());
    }

    #[test]
    fn library_root_containment_uses_path_component_boundaries() {
        assert!(path_is_same_or_within("/music/", "/music/album/song.mp3"));
        assert!(path_is_same_or_within(
            "C:\\Music\\",
            "C:\\Music\\album\\song.mp3"
        ));
        assert!(!path_is_same_or_within("/music", "/music-old/song.mp3"));
        assert!(!path_is_same_or_within(
            "C:\\Music",
            "C:\\Music-old\\song.mp3"
        ));
        assert!(path_is_same_or_within("/", "/music/song.mp3"));
    }

    #[test]
    fn cannot_remove_an_unregistered_library_folder() {
        let db = open_in_memory();
        db.upsert_track(&sample_track("track", "/music/song.mp3"))
            .unwrap();

        assert!(db.remove_library_folder("/music").is_err());
        assert!(db.get_track("track").unwrap().is_some());
    }

    #[test]
    fn pruning_uses_real_scan_results_and_respects_path_boundaries() {
        let db = open_in_memory();
        let root = std::env::temp_dir().join(format!("viby-scan-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let keep_path = root.join("keep.mp3");
        std::fs::write(&keep_path, b"present").unwrap();
        let root_string = root.to_string_lossy().into_owned();
        let keep_string = keep_path.to_string_lossy().into_owned();
        let stale_string = root.join("removed.mp3").to_string_lossy().into_owned();
        let sibling_string = root
            .with_file_name(format!(
                "{}-archive",
                root.file_name().unwrap().to_string_lossy()
            ))
            .join("keep.mp3")
            .to_string_lossy()
            .into_owned();

        db.upsert_track(&sample_track("keep", &keep_string))
            .unwrap();
        db.upsert_track(&sample_track("removed", &stale_string))
            .unwrap();
        db.upsert_track(&sample_track("sibling", &sibling_string))
            .unwrap();

        let scan = crate::library::scanner::scan_directory_with_subtrees(&root_string).unwrap();
        assert_eq!(scan.audio_files, vec![keep_string.clone()]);
        let removed = db
            .remove_missing_tracks_from_scanned_roots(&[(root_string, scan.audio_files)], &[], &[])
            .unwrap();

        assert_eq!(removed, 1);
        assert!(db.get_track("keep").unwrap().is_some());
        assert!(db.get_track("removed").unwrap().is_none());
        assert!(db.get_track("sibling").unwrap().is_some());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn nested_audio_empty_subtrees_preserve_tracks_and_user_data() {
        use crate::models::Playlist;

        let db = open_in_memory();
        let root =
            std::env::temp_dir().join(format!("viby-nested-offline-{}", uuid::Uuid::new_v4()));
        let unregistered_mount = root.join("offline-unregistered");
        let registered_mount = root.join("offline-registered");
        std::fs::create_dir_all(&unregistered_mount).unwrap();
        std::fs::create_dir_all(&registered_mount).unwrap();
        let present_path = root.join("present.mp3");
        std::fs::write(&present_path, b"present").unwrap();

        let unregistered_path = unregistered_mount.join("song.mp3");
        let registered_path = registered_mount.join("song.mp3");
        let unregistered =
            sample_track("offline-unregistered", unregistered_path.to_str().unwrap());
        let registered = sample_track("offline-registered", registered_path.to_str().unwrap());
        db.upsert_track(&unregistered).unwrap();
        db.upsert_track(&registered).unwrap();
        db.create_playlist(&Playlist {
            id: "nested-offline-playlist".to_string(),
            name: "Keep nested offline tracks".to_string(),
            track_count: 0,
            created_at: "2024-01-01T00:00:00Z".to_string(),
            updated_at: "2024-01-01T00:00:00Z".to_string(),
        })
        .unwrap();
        db.add_tracks_to_playlist(
            "nested-offline-playlist",
            &[unregistered.id.clone(), registered.id.clone()],
        )
        .unwrap();
        db.record_play(&unregistered.id).unwrap();
        db.record_play(&registered.id).unwrap();
        for track in [&unregistered, &registered] {
            db.save_track_eq_override(&TrackEqOverride {
                track_id: track.id.clone(),
                enabled: true,
                preamp_db: -2.0,
                gains: vec![0.0; 10],
                updated_at: "2024-01-01T00:00:00Z".to_string(),
            })
            .unwrap();
        }

        let root_string = root.to_string_lossy().into_owned();
        let registered_string = registered_mount.to_string_lossy().into_owned();
        let parent_scan =
            crate::library::scanner::scan_directory_with_subtrees(&root_string).unwrap();
        assert_eq!(
            parent_scan.audio_files,
            vec![present_path.to_string_lossy().into_owned()]
        );
        assert!(
            parent_scan
                .audio_empty_subtrees
                .contains(&unregistered_mount.to_string_lossy().into_owned())
        );
        assert!(
            parent_scan
                .audio_empty_subtrees
                .contains(&registered_string)
        );

        // A nested mount that is not a configured root is protected by the
        // parent's full walk, even while another directory contains audio.
        assert_eq!(
            db.remove_missing_tracks_from_scanned_roots(
                &[(root_string.clone(), parent_scan.audio_files.clone())],
                &parent_scan.audio_empty_subtrees,
                &[],
            )
            .unwrap(),
            0
        );

        // The explicit empty nested root is protected as well; it must not be
        // overridden by the populated parent's broader starts_with scope.
        assert_eq!(
            db.remove_missing_tracks_from_scanned_roots(
                &[
                    (root_string, parent_scan.audio_files),
                    (registered_string, Vec::new()),
                ],
                &parent_scan.audio_empty_subtrees,
                &[],
            )
            .unwrap(),
            0
        );

        for track in [&unregistered, &registered] {
            assert!(db.get_track(&track.id).unwrap().is_some());
            assert!(db.get_track_eq_override(&track.id).unwrap().is_some());
        }
        assert_eq!(
            db.get_playlist_tracks("nested-offline-playlist")
                .unwrap()
                .len(),
            2
        );
        assert_eq!(db.get_recently_played(10).unwrap().len(), 2);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unavailable_and_empty_roots_preserve_tracks_and_user_data() {
        use crate::models::Playlist;

        let db = open_in_memory();
        let track = sample_track("offline", "/offline/music/song.mp3");
        db.upsert_track(&track).unwrap();
        db.create_playlist(&Playlist {
            id: "offline-playlist".to_string(),
            name: "Keep me".to_string(),
            track_count: 0,
            created_at: "2024-01-01T00:00:00Z".to_string(),
            updated_at: "2024-01-01T00:00:00Z".to_string(),
        })
        .unwrap();
        db.add_tracks_to_playlist("offline-playlist", &[track.id.clone()])
            .unwrap();
        db.record_play(&track.id).unwrap();
        db.save_track_eq_override(&TrackEqOverride {
            track_id: track.id.clone(),
            enabled: true,
            preamp_db: -2.0,
            gains: vec![0.0; 10],
            updated_at: "2024-01-01T00:00:00Z".to_string(),
        })
        .unwrap();

        let unavailable =
            std::env::temp_dir().join(format!("viby-offline-{}", uuid::Uuid::new_v4()));
        assert!(crate::library::scanner::scan_directory(unavailable.to_str().unwrap()).is_err());
        assert_eq!(
            db.remove_missing_tracks_from_scanned_roots(&[], &[], &[])
                .unwrap(),
            0
        );
        assert_eq!(
            db.remove_missing_tracks_from_scanned_roots(
                &[("/offline/music".to_string(), Vec::new())],
                &[],
                &[],
            )
            .unwrap(),
            0
        );

        assert!(db.get_track(&track.id).unwrap().is_some());
        assert_eq!(db.get_playlist_tracks("offline-playlist").unwrap().len(), 1);
        assert_eq!(db.get_recently_played(10).unwrap().len(), 1);
        assert!(db.get_track_eq_override(&track.id).unwrap().is_some());
    }

    #[test]
    fn completed_non_empty_descendant_root_waives_failed_ancestor_protection() {
        let db = open_in_memory();
        let failed_only = sample_track("failed-only", "/music/bad/removed.mp3");
        let waived = sample_track("waived", "/music/bad/sub/removed.mp3");
        let empty_descendant = sample_track("empty-descendant", "/music/bad/empty/removed.mp3");
        let healthy = sample_track("healthy", "/music/good/removed.mp3");
        for track in [&failed_only, &waived, &empty_descendant, &healthy] {
            db.upsert_track(track).unwrap();
        }

        let scanned_roots = vec![
            ("/music".to_string(), vec!["/music/present.mp3".to_string()]),
            (
                "/music/bad/sub".to_string(),
                vec!["/music/bad/sub/present.mp3".to_string()],
            ),
            ("/music/bad/empty".to_string(), Vec::new()),
            (
                "/music/good".to_string(),
                vec!["/music/good/present.mp3".to_string()],
            ),
        ];
        let failed_roots = vec!["/music/bad".to_string()];

        let removed = db
            .remove_missing_tracks_from_scanned_roots(&scanned_roots, &[], &failed_roots)
            .unwrap();

        assert_eq!(removed, 2);
        assert!(db.get_track(&failed_only.id).unwrap().is_some());
        assert!(db.get_track(&waived.id).unwrap().is_none());
        // Empty completed roots are protected subtrees and are also excluded
        // from the waiver set defensively, so they never weaken failed-ancestor
        // protection.
        assert!(db.get_track(&empty_descendant.id).unwrap().is_some());
        assert!(db.get_track(&healthy.id).unwrap().is_none());
    }

    #[test]
    fn pruning_is_transactional_when_one_delete_fails() {
        let db = open_in_memory();
        db.upsert_track(&sample_track("first", "/music/first.mp3"))
            .unwrap();
        db.upsert_track(&sample_track("second", "/music/second.mp3"))
            .unwrap();
        db.writer()
            .execute_batch(
                "CREATE TRIGGER reject_second_track_delete
                 BEFORE DELETE ON tracks WHEN OLD.id='second'
                 BEGIN SELECT RAISE(ABORT, 'injected delete failure'); END;",
            )
            .unwrap();

        assert!(
            db.remove_missing_tracks_from_scanned_roots(
                &[("/music".to_string(), vec!["/music/present.mp3".to_string()])],
                &[],
                &[],
            )
            .is_err()
        );
        assert!(db.get_track("first").unwrap().is_some());
        assert!(db.get_track("second").unwrap().is_some());
    }

    #[test]
    fn search_tracks_fts_returns_matches() {
        let db = open_in_memory();
        let mut t = sample_track("s1", "/music/needle.mp3");
        t.title = "Needle In A Haystack".to_string();
        db.upsert_track(&t).unwrap();
        db.upsert_track(&sample_track("s2", "/music/other.mp3"))
            .unwrap();

        let results = db.search_tracks("needle").unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].id, "s1");
    }

    #[test]
    fn search_tracks_multi_token_requires_all_tokens() {
        let db = open_in_memory();
        let mut t = sample_track("m1", "/music/m1.mp3");
        t.title = "Love Story".to_string();
        t.artist = "Taylor Swift".to_string();
        db.upsert_track(&t).unwrap();

        // Both tokens present → match
        assert_eq!(db.search_tracks("love taylor").unwrap().len(), 1);
        // Only one token present → no match (artist matches but title doesn't have "xyz")
        assert_eq!(db.search_tracks("love xyz").unwrap().len(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn reconcile_duplicate_alias_tracks_prefers_newer_eq_and_preserves_metadata() {
        use crate::library::database::Database;
        use std::os::unix::fs::symlink;

        let directory = test_database_dir().canonicalize().unwrap();
        let target = directory.join("target.wav");
        let alias = directory.join("alias.wav");
        std::fs::write(&target, b"audio fixture").unwrap();
        symlink(&target, &alias).unwrap();

        let db = Database::open(":memory:").unwrap();
        let mut target_track = sample_track("target", &target.to_string_lossy());
        target_track.date_added = "2024-02-01T00:00:00Z".to_string();
        target_track.file_modified_unix = Some(10);
        let mut alias_track = sample_track("alias", &alias.to_string_lossy());
        alias_track.date_added = "2024-01-01T00:00:00Z".to_string();
        alias_track.replaygain_track_gain = Some(-7.5);
        alias_track.replaygain_track_peak = Some(0.9);
        alias_track.normalization_source = Some("replaygain".to_string());
        alias_track.file_modified_unix = Some(20);
        db.upsert_track(&target_track).unwrap();
        db.upsert_track(&alias_track).unwrap();
        db.save_track_eq_override(&TrackEqOverride {
            track_id: target_track.id.clone(),
            enabled: true,
            preamp_db: -1.0,
            gains: vec![1.0; 10],
            updated_at: "2024-01-02T00:00:00Z".to_string(),
        })
        .unwrap();
        db.save_track_eq_override(&TrackEqOverride {
            track_id: alias_track.id.clone(),
            enabled: true,
            preamp_db: -3.0,
            gains: vec![2.0; 10],
            updated_at: "2024-01-03T00:00:00Z".to_string(),
        })
        .unwrap();

        assert_eq!(db.reconcile_duplicate_alias_tracks().unwrap(), 1);
        assert!(db.get_track(&alias_track.id).unwrap().is_none());
        let survivor = db.get_track(&target_track.id).unwrap().unwrap();
        assert_eq!(survivor.file_path, target.to_string_lossy().into_owned());
        assert_eq!(survivor.date_added, "2024-01-01T00:00:00Z");
        assert_eq!(survivor.replaygain_track_gain, Some(-7.5));
        assert_eq!(survivor.replaygain_track_peak, Some(0.9));
        assert_eq!(survivor.normalization_source.as_deref(), Some("replaygain"));
        assert_eq!(survivor.file_modified_unix, Some(20));
        let merged_override = db.get_track_eq_override(&target_track.id).unwrap().unwrap();
        assert_eq!(merged_override.preamp_db, -3.0);
        assert_eq!(merged_override.gains, vec![2.0; 10]);
        assert_eq!(merged_override.updated_at, "2024-01-03T00:00:00Z");
        assert!(db.cached_track_eq_profile(&alias_track.id).is_none());
        let cached = db
            .cached_track_eq_profile(&target_track.id)
            .expect("merged survivor profile is mirrored");
        assert_eq!(cached.enabled, merged_override.enabled);
        assert_eq!(cached.preamp_db, merged_override.preamp_db);
        assert_eq!(cached.gains_db, [2.0; 10]);

        drop(db);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn reconcile_duplicate_alias_tracks_keeps_normalization_provenance_atomic() {
        use crate::library::database::Database;
        use std::os::unix::fs::symlink;

        let directory = test_database_dir().canonicalize().unwrap();
        let target = directory.join("target.wav");
        let alias = directory.join("alias.wav");
        std::fs::write(&target, b"audio fixture").unwrap();
        symlink(&target, &alias).unwrap();

        let db = Database::open(":memory:").unwrap();
        let mut target_track = sample_track("target", &target.to_string_lossy());
        // Survivor has only provenance, while the duplicate has gain and peak
        // with no provenance. Independent field filling would mix them.
        target_track.normalization_source = Some("tag".to_string());
        let mut alias_track = sample_track("alias", &alias.to_string_lossy());
        alias_track.replaygain_track_gain = Some(-5.5);
        alias_track.replaygain_track_peak = Some(0.8);
        db.upsert_track(&target_track).unwrap();
        db.upsert_track(&alias_track).unwrap();

        assert_eq!(db.reconcile_duplicate_alias_tracks().unwrap(), 1);
        let survivor = db.get_track(&target_track.id).unwrap().unwrap();
        assert_eq!(survivor.replaygain_track_gain, Some(-5.5));
        assert_eq!(survivor.replaygain_track_peak, Some(0.8));
        assert_eq!(survivor.normalization_source, None);

        drop(db);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn concurrent_normalization_analysis_during_alias_merge_is_preserved() {
        use crate::library::database::Database;
        use crate::library::path_identity::CanonicalTargetCache;
        use std::os::unix::fs::symlink;

        let directory = test_database_dir().canonicalize().unwrap();
        let target = directory.join("target.wav");
        let alias = directory.join("alias.wav");
        std::fs::write(&target, b"audio fixture").unwrap();
        symlink(&target, &alias).unwrap();

        let db = Database::open(":memory:").unwrap();
        let target_track = sample_track("target", &target.to_string_lossy());
        let alias_track = sample_track("alias", &alias.to_string_lossy());
        db.upsert_track(&target_track).unwrap();
        db.upsert_track(&alias_track).unwrap();
        let mut cache = CanonicalTargetCache::default();
        let plan = db.plan_duplicate_alias_reconciliation(&mut cache).unwrap();

        // Analysis completes after the plan was built but before the merge
        // transaction deletes the duplicate row.
        db.update_track_normalization(&alias_track.id, -8.5, 0.75, "analysis")
            .unwrap();
        db.apply_duplicate_alias_reconciliation(&plan).unwrap();

        assert!(db.get_track(&alias_track.id).unwrap().is_none());
        let survivor = db.get_track(&target_track.id).unwrap().unwrap();
        assert_eq!(survivor.replaygain_track_gain, Some(-8.5));
        assert_eq!(survivor.replaygain_track_peak, Some(0.75));
        assert_eq!(survivor.normalization_source.as_deref(), Some("analysis"));

        drop(db);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn concurrent_complete_normalization_analysis_during_alias_merge_is_preserved() {
        use crate::library::database::Database;
        use crate::library::path_identity::CanonicalTargetCache;
        use std::os::unix::fs::symlink;

        let directory = test_database_dir().canonicalize().unwrap();
        let target = directory.join("target.wav");
        let alias = directory.join("alias.wav");
        std::fs::write(&target, b"audio fixture").unwrap();
        symlink(&target, &alias).unwrap();

        let db = Database::open(":memory:").unwrap();
        let mut target_track = sample_track("target", &target.to_string_lossy());
        target_track.replaygain_track_gain = Some(-4.0);
        target_track.replaygain_track_peak = Some(0.8);
        target_track.normalization_source = Some("replaygain".to_string());
        let mut alias_track = sample_track("alias", &alias.to_string_lossy());
        alias_track.replaygain_track_gain = Some(-5.0);
        alias_track.replaygain_track_peak = Some(0.9);
        alias_track.normalization_source = Some("replaygain".to_string());
        db.upsert_track(&target_track).unwrap();
        db.upsert_track(&alias_track).unwrap();
        let mut cache = CanonicalTargetCache::default();
        let plan = db.plan_duplicate_alias_reconciliation(&mut cache).unwrap();

        // Both rows are already complete at plan time. Analysis updates the
        // duplicate before the merge transaction commits; its fresh complete
        // triple must not be dropped in favor of the unchanged survivor row.
        db.update_track_normalization(&alias_track.id, -8.5, 0.75, "analysis")
            .unwrap();
        db.apply_duplicate_alias_reconciliation(&plan).unwrap();

        assert!(db.get_track(&alias_track.id).unwrap().is_none());
        let survivor = db.get_track(&target_track.id).unwrap().unwrap();
        assert_eq!(survivor.replaygain_track_gain, Some(-8.5));
        assert_eq!(survivor.replaygain_track_peak, Some(0.75));
        assert_eq!(survivor.normalization_source.as_deref(), Some("analysis"));

        drop(db);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn reconcile_duplicate_alias_tracks_keeps_survivor_eq_on_timestamp_tie() {
        use crate::library::database::Database;
        use std::os::unix::fs::symlink;

        let directory = test_database_dir().canonicalize().unwrap();
        let target = directory.join("target.wav");
        let alias = directory.join("alias.wav");
        std::fs::write(&target, b"audio fixture").unwrap();
        symlink(&target, &alias).unwrap();

        let db = Database::open(":memory:").unwrap();
        let target_track = sample_track("target", &target.to_string_lossy());
        let alias_track = sample_track("alias", &alias.to_string_lossy());
        db.upsert_track(&target_track).unwrap();
        db.upsert_track(&alias_track).unwrap();
        let same_timestamp = "2024-01-01T00:00:00Z".to_string();
        db.save_track_eq_override(&TrackEqOverride {
            track_id: target_track.id.clone(),
            enabled: true,
            preamp_db: -1.0,
            gains: vec![1.0; 10],
            updated_at: same_timestamp.clone(),
        })
        .unwrap();
        db.save_track_eq_override(&TrackEqOverride {
            track_id: alias_track.id.clone(),
            enabled: false,
            preamp_db: -4.0,
            gains: vec![4.0; 10],
            updated_at: same_timestamp.clone(),
        })
        .unwrap();

        assert_eq!(db.reconcile_duplicate_alias_tracks().unwrap(), 1);
        let survivor_override = db.get_track_eq_override(&target_track.id).unwrap().unwrap();
        assert!(survivor_override.enabled);
        assert_eq!(survivor_override.preamp_db, -1.0);
        assert_eq!(survivor_override.gains, vec![1.0; 10]);
        assert_eq!(survivor_override.updated_at, same_timestamp);

        drop(db);
        std::fs::remove_dir_all(directory).unwrap();
    }

    // Opt-in, intentionally ignored: run with
    // `cargo test --lib --release library_scale_benchmark -- --ignored --nocapture`.
    // This measures the SQLite library snapshot/search APIs only, not native app startup.
    #[ignore = "opt-in large-library benchmark; see module documentation"]
    #[test]
    fn library_scale_benchmark() {
        use std::hint::black_box;
        use std::time::Instant;

        fn current_rss_bytes() -> Option<u64> {
            #[cfg(target_os = "linux")]
            {
                let status = std::fs::read_to_string("/proc/self/status").ok()?;
                let rss = status
                    .lines()
                    .find_map(|line| line.strip_prefix("VmRSS:"))?;
                return Some(rss.split_whitespace().next()?.parse::<u64>().ok()? * 1024);
            }
            #[cfg(target_os = "macos")]
            {
                let output = std::process::Command::new("ps")
                    .args(["-o", "rss=", "-p", &std::process::id().to_string()])
                    .output()
                    .ok()?;
                let kib = String::from_utf8(output.stdout)
                    .ok()?
                    .trim()
                    .parse::<u64>()
                    .ok()?;
                return Some(kib * 1024);
            }
            #[allow(unreachable_code)]
            None
        }

        let sizes = [1_000, 10_000, 20_000, 50_000];
        let root =
            std::env::temp_dir().join(format!("viby-library-benchmark-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).expect("create benchmark directory");

        for size in sizes {
            let path = root.join(format!("library-{size}.sqlite"));
            let database = Database::open(&path).expect("open benchmark database");
            for start in (0..size).step_by(500) {
                let batch: Vec<_> = (start..start + 500)
                    .map(|index| {
                        let id = format!("bench-{index:05}");
                        sample_track(&id, &format!("/benchmark/{id}.flac"))
                    })
                    .collect();
                database.upsert_tracks_batch(&batch).expect("seed tracks");
            }
            drop(database);

            let before_rss = current_rss_bytes();
            let open_started = Instant::now();
            let database = Database::open(&path).expect("reopen benchmark database");
            let open_elapsed = open_started.elapsed();

            let snapshot_started = Instant::now();
            let snapshot = database.get_all_tracks().expect("load library snapshot");
            let snapshot_elapsed = snapshot_started.elapsed();
            assert_eq!(snapshot.len(), size);
            black_box(&snapshot);
            let after_rss = current_rss_bytes();

            let mut search_elapsed = Duration::ZERO;
            let iterations = 30;
            for _ in 0..iterations {
                let started = Instant::now();
                let found = database.search_tracks("Track bench").expect("FTS search");
                search_elapsed += started.elapsed();
                assert!(!found.is_empty());
                black_box(found);
            }

            let rss_delta = after_rss
                .zip(before_rss)
                .map(|(after, before)| after.saturating_sub(before));
            eprintln!(
                "tracks={size} open_ms={:.2} snapshot_ms={:.2} search_mean_ms={:.3} searches={iterations} rss_delta_mib={}",
                open_elapsed.as_secs_f64() * 1_000.0,
                snapshot_elapsed.as_secs_f64() * 1_000.0,
                search_elapsed.as_secs_f64() * 1_000.0 / iterations as f64,
                rss_delta
                    .map(|bytes| format!("{:.2}", bytes as f64 / (1024.0 * 1024.0)))
                    .unwrap_or_else(|| "unavailable".to_string()),
            );
            drop(snapshot);
            drop(database);
        }

        std::fs::remove_dir_all(root).expect("remove benchmark directory");
    }
}
