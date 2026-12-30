use super::library::{LexicalPathRoots, TRACK_ID_QUERY_CHUNK_SIZE, path_is_same_or_within};
use super::migrations::{
    CURRENT_SCHEMA_VERSION, apply_migration, create_verified_migration_backup,
    create_verified_migration_backup_at, migration_diagnostic, run_migrations_with_hooks,
    schema_version, verify_migration_backup_at,
};
use super::test_support::set_after_track_eq_write_hook_for_test;
use super::*;
use crate::models::{Playlist, Track, TrackEqOverride};
use std::collections::HashSet;
use std::path::PathBuf;

mod aliases;
mod eq_mirror;
mod library_folders;
mod migrations;
mod pruning;
mod schema_queries;

impl Database {
    pub(crate) fn with_writer_lock_for_test(&self, action: impl FnOnce()) {
        let _writer = self.writer();
        action();
    }

    pub(crate) fn execute_batch_for_test(&self, sql: &str) -> SqlResult<()> {
        self.writer().execute_batch(sql)
    }

    pub(crate) fn add_library_folder(&self, path: &str) -> SqlResult<()> {
        self.add_library_folders(&[path.to_owned()])
    }

    pub(crate) fn get_playlist_tracks(&self, playlist_id: &str) -> SqlResult<Vec<Track>> {
        Ok(self
            .get_playlist_entries(playlist_id)?
            .into_iter()
            .map(|entry| entry.track)
            .collect())
    }

    pub(crate) fn play_history_track_ids_for_test(&self) -> SqlResult<Vec<String>> {
        let conn = self.reader();
        let mut stmt = conn.prepare("SELECT track_id FROM play_history ORDER BY id")?;
        Ok(stmt
            .query_map([], |row| row.get(0))?
            .collect::<SqlResult<Vec<_>>>()?)
    }

    pub(crate) fn play_history_entries_for_test(&self) -> SqlResult<Vec<(String, i64)>> {
        let conn = self.reader();
        let mut stmt = conn.prepare("SELECT track_id, played_at FROM play_history ORDER BY id")?;
        Ok(stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<SqlResult<Vec<_>>>()?)
    }
}

fn open_in_memory() -> Database {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
    run_migrations(&conn).unwrap();
    Database {
        conn: Arc::new(Mutex::new(conn)),
        read_conn: None,
        track_eq_profiles: Arc::new(RwLock::new(HashMap::new())),
        track_rows_write_gate: Arc::new(TrackRowsWriteGate::new()),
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

mod listening;
