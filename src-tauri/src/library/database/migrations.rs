use rusqlite::{Connection, Result as SqlResult};
use std::path::{Path, PathBuf};

pub(super) const CURRENT_SCHEMA_VERSION: u32 = 11;

pub(super) fn schema_version(conn: &Connection) -> SqlResult<u32> {
    conn.query_row("PRAGMA user_version", [], |row| row.get(0))
}

pub(super) fn apply_migration<F>(
    conn: &Connection,
    target_version: u32,
    migration: F,
) -> SqlResult<()>
where
    F: FnOnce(&rusqlite::Transaction<'_>) -> SqlResult<()>,
{
    apply_migration_with_version_writer(conn, target_version, migration, |tx, version| {
        tx.execute_batch(&format!("PRAGMA user_version = {version};"))
    })
}

fn apply_migration_with_version_writer<F, W>(
    conn: &Connection,
    target_version: u32,
    migration: F,
    write_version: W,
) -> SqlResult<()>
where
    F: FnOnce(&rusqlite::Transaction<'_>) -> SqlResult<()>,
    W: FnOnce(&rusqlite::Transaction<'_>, u32) -> SqlResult<()>,
{
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    migration(&tx)?;
    write_version(&tx, target_version)?;
    tx.commit()
}

pub(super) fn migration_diagnostic(message: impl Into<String>) -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_ERROR),
        Some(message.into()),
    )
}

fn with_migration_context(
    result: SqlResult<()>,
    source_version: u32,
    target_version: u32,
    backup_path: Option<&Path>,
) -> SqlResult<()> {
    result.map_err(|error| {
        let backup = backup_path.map_or_else(
            || "no verified on-disk backup was created".to_string(),
            |path| format!("verified pre-migration backup: {}", path.display()),
        );
        migration_diagnostic(format!(
            "database migration from schema version {source_version} to {target_version} failed; {backup}; cause: {error}"
        ))
    })
}

fn main_database_path(conn: &Connection) -> SqlResult<Option<PathBuf>> {
    let path: String = conn.query_row("PRAGMA database_list", [], |row| row.get(2))?;
    Ok((!path.is_empty()).then(|| PathBuf::from(path)))
}

fn has_application_schema(conn: &Connection) -> SqlResult<bool> {
    conn.query_row(
        "SELECT EXISTS(
             SELECT 1 FROM sqlite_schema
             WHERE name NOT LIKE 'sqlite_%'
         )",
        [],
        |row| row.get(0),
    )
}

const MIGRATION_BACKUP_MARKER: &str = ".pre-migration-";

fn migration_backup_path(database_path: &Path) -> PathBuf {
    let mut file_name = database_path
        .file_name()
        .unwrap_or_else(|| std::ffi::OsStr::new("viby.db"))
        .to_os_string();
    file_name.push(format!(
        "{MIGRATION_BACKUP_MARKER}{}.bak",
        uuid::Uuid::new_v4()
    ));
    database_path.with_file_name(file_name)
}

/// Parse a generated pre-migration backup name as `(database file name, uuid)`.
fn migration_backup_identity(name: &str) -> Option<(&str, &str)> {
    let stem = name.strip_suffix(".bak")?;
    let (database_name, uuid) = stem.rsplit_once(MIGRATION_BACKUP_MARKER)?;
    if database_name.is_empty() {
        return None;
    }
    uuid::Uuid::parse_str(uuid).ok()?;
    Some((database_name, uuid))
}

/// Keep only the freshly verified backup after a successful migration.
///
/// Only regular files generated for the same database file name are removed;
/// the fresh backup itself and unrelated or malformed files are left intact.
pub(super) fn prune_older_migration_backups(fresh_backup: &Path) {
    let Some(fresh_name) = fresh_backup.file_name().and_then(|name| name.to_str()) else {
        return;
    };
    let Some((database_name, _)) = migration_backup_identity(fresh_name) else {
        return;
    };
    let directory = fresh_backup
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) => {
            eprintln!(
                "[Database] Could not scan {} for old pre-migration backups: {error}",
                directory.display()
            );
            return;
        }
    };
    for entry in entries {
        let Ok(entry) = entry else {
            continue;
        };
        let entry_name = entry.file_name();
        let Some(entry_name) = entry_name.to_str() else {
            continue;
        };
        if entry_name == fresh_name {
            continue;
        }
        let Some((candidate_database_name, _)) = migration_backup_identity(entry_name) else {
            continue;
        };
        if candidate_database_name != database_name {
            continue;
        }
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let path = entry.path();
        if path.as_path() == fresh_backup {
            continue;
        }
        if let Err(error) = std::fs::remove_file(&path) {
            eprintln!(
                "[Database] Could not remove old pre-migration backup at {}: {error}",
                path.display()
            );
        }
    }
}

/// Create a self-contained SQLite backup and verify its integrity and version.
/// The SQLite backup API includes committed WAL content in its consistent copy.
pub(super) fn create_verified_migration_backup(conn: &Connection) -> SqlResult<Option<PathBuf>> {
    let Some(database_path) = main_database_path(conn)? else {
        return Ok(None);
    };
    let backup_path = migration_backup_path(&database_path);
    create_verified_migration_backup_at(conn, &backup_path)?;
    Ok(Some(backup_path))
}

pub(super) fn create_verified_migration_backup_at(
    conn: &Connection,
    backup_path: &Path,
) -> SqlResult<()> {
    let source_version = schema_version(conn)?;

    let backup_result = (|| {
        conn.backup(rusqlite::MAIN_DB, backup_path, rusqlite::backup::NO_PROGRESS)
            .map_err(|error| {
                migration_diagnostic(format!(
                    "could not create pre-migration backup at {} from schema version {source_version}: {error}",
                    backup_path.display()
                ))
            })?;
        verify_migration_backup_at(backup_path, source_version)
    })();

    if let Err(error) = backup_result {
        let _ = std::fs::remove_file(backup_path);
        return Err(error);
    }

    Ok(())
}

pub(super) fn verify_migration_backup_at(backup_path: &Path, source_version: u32) -> SqlResult<()> {
    let backup = Connection::open(backup_path).map_err(|error| {
        migration_diagnostic(format!(
            "could not open pre-migration backup at {} for verification (expected schema version {source_version}): {error}",
            backup_path.display()
        ))
    })?;
    let integrity: String = backup
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .map_err(|error| {
            migration_diagnostic(format!(
                "integrity_check failed for pre-migration backup at {} (source/expected schema version {source_version}): {error}",
                backup_path.display()
            ))
        })?;
    let backup_version = schema_version(&backup).map_err(|error| {
        migration_diagnostic(format!(
            "could not read schema version from pre-migration backup at {} (detected integrity_check={integrity:?}, expected schema version {source_version}): {error}",
            backup_path.display()
        ))
    })?;
    if integrity != "ok" || backup_version != source_version {
        return Err(migration_diagnostic(format!(
            "pre-migration backup verification failed at {}: detected integrity_check={integrity:?}, detected schema version {backup_version}, expected schema version {source_version}",
            backup_path.display()
        )));
    }

    Ok(())
}

/// Run all pending migrations in order. Each migration and its version bump
/// commit atomically; failures roll back the schema changes for that version.
pub(super) fn run_migrations(conn: &Connection) -> SqlResult<()> {
    run_migrations_with_hooks(
        conn,
        create_verified_migration_backup,
        || Ok(()),
        |tx, version| tx.execute_batch(&format!("PRAGMA user_version = {version};")),
    )
}

pub(super) fn run_migrations_with_hooks<B, H, V>(
    conn: &Connection,
    create_backup: B,
    after_v5_first_alter: H,
    write_v5_version: V,
) -> SqlResult<()>
where
    B: FnOnce(&Connection) -> SqlResult<Option<PathBuf>>,
    H: FnOnce() -> SqlResult<()>,
    V: FnOnce(&rusqlite::Transaction<'_>, u32) -> SqlResult<()>,
{
    let mut version = schema_version(conn)?;
    if version > CURRENT_SCHEMA_VERSION {
        return Err(migration_diagnostic(format!(
            "database schema version {version} is newer than supported version {CURRENT_SCHEMA_VERSION}"
        )));
    }
    let backup_path = if version < CURRENT_SCHEMA_VERSION && has_application_schema(conn)? {
        let backup = create_backup(conn).map_err(|error| {
            migration_diagnostic(format!(
                "could not create a verified pre-migration backup for source schema version {version} (expected supported version {CURRENT_SCHEMA_VERSION}): {error}"
            ))
        })?;
        if let Some(path) = &backup {
            eprintln!(
                "[Database] Using verified pre-migration backup at {}",
                path.display()
            );
        }
        backup
    } else {
        None
    };

    if version < 1 {
        with_migration_context(
            apply_migration(conn, 1, |tx| {
                tx.execute_batch(
                    "
                CREATE TABLE IF NOT EXISTS tracks (
                    id              TEXT PRIMARY KEY,
                    title           TEXT NOT NULL,
                    artist          TEXT NOT NULL DEFAULT 'Unknown Artist',
                    album           TEXT NOT NULL DEFAULT 'Unknown Album',
                    album_artist    TEXT NOT NULL DEFAULT 'Unknown Artist',
                    genre           TEXT NOT NULL DEFAULT 'Unknown',
                    year            INTEGER,
                    track_number    INTEGER,
                    disc_number     INTEGER,
                    duration_secs   REAL NOT NULL DEFAULT 0.0,
                    file_path       TEXT NOT NULL UNIQUE,
                    file_size       INTEGER NOT NULL DEFAULT 0,
                    artwork_hash    TEXT,
                    date_added      TEXT NOT NULL
                );
                CREATE INDEX IF NOT EXISTS idx_tracks_file_path ON tracks(file_path);
                CREATE INDEX IF NOT EXISTS idx_tracks_artist    ON tracks(artist);
                CREATE INDEX IF NOT EXISTS idx_tracks_album     ON tracks(album);

                CREATE TABLE IF NOT EXISTS playlists (
                    id         TEXT PRIMARY KEY,
                    name       TEXT NOT NULL,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );

                CREATE TABLE IF NOT EXISTS playlist_tracks (
                    id          TEXT PRIMARY KEY,
                    playlist_id TEXT NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
                    track_id    TEXT NOT NULL REFERENCES tracks(id)    ON DELETE CASCADE,
                    position    INTEGER NOT NULL
                );

                CREATE TABLE IF NOT EXISTS library_folders (
                    id   TEXT PRIMARY KEY,
                    path TEXT NOT NULL UNIQUE
                );
                ",
                )
            }),
            version,
            1,
            backup_path.as_deref(),
        )?;
        version = 1;
    }

    if version < 2 {
        with_migration_context(
            apply_migration(conn, 2, |tx| {
                // FTS5 mirrors the searchable track fields and stays in sync through triggers.
                tx.execute_batch(
                "
                CREATE VIRTUAL TABLE IF NOT EXISTS tracks_fts USING fts5(
                    title, artist, album, album_artist, genre,
                    content=tracks,
                    content_rowid=rowid
                );

                CREATE TRIGGER IF NOT EXISTS tracks_ai AFTER INSERT ON tracks BEGIN
                    INSERT INTO tracks_fts(rowid, title, artist, album, album_artist, genre)
                    VALUES (new.rowid, new.title, new.artist, new.album, new.album_artist, new.genre);
                END;

                CREATE TRIGGER IF NOT EXISTS tracks_ad AFTER DELETE ON tracks BEGIN
                    INSERT INTO tracks_fts(tracks_fts, rowid, title, artist, album, album_artist, genre)
                    VALUES ('delete', old.rowid, old.title, old.artist, old.album, old.album_artist, old.genre);
                END;

                CREATE TRIGGER IF NOT EXISTS tracks_au AFTER UPDATE ON tracks BEGIN
                    INSERT INTO tracks_fts(tracks_fts, rowid, title, artist, album, album_artist, genre)
                    VALUES ('delete', old.rowid, old.title, old.artist, old.album, old.album_artist, old.genre);
                    INSERT INTO tracks_fts(rowid, title, artist, album, album_artist, genre)
                    VALUES (new.rowid, new.title, new.artist, new.album, new.album_artist, new.genre);
                END;

                INSERT INTO tracks_fts(rowid, title, artist, album, album_artist, genre)
                    SELECT rowid, title, artist, album, album_artist, genre FROM tracks;
                ",
            )
            }),
            version,
            2,
            backup_path.as_deref(),
        )?;
        version = 2;
    }

    if version < 3 {
        with_migration_context(
            apply_migration(conn, 3, |tx| {
                tx.execute_batch(
                "
                CREATE TABLE IF NOT EXISTS play_history (
                    id        INTEGER PRIMARY KEY AUTOINCREMENT,
                    track_id  TEXT    NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
                    played_at INTEGER NOT NULL
                );
                CREATE INDEX IF NOT EXISTS idx_play_history_played_at ON play_history(played_at DESC);
                CREATE INDEX IF NOT EXISTS idx_play_history_track_id  ON play_history(track_id);
                ",
            )
            }),
            version,
            3,
            backup_path.as_deref(),
        )?;
        version = 3;
    }

    if version < 4 {
        with_migration_context(
            apply_migration(conn, 4, |tx| {
                tx.execute_batch(
                "CREATE INDEX IF NOT EXISTS idx_tracks_album_artist ON tracks(album, album_artist);",
            )
            }),
            version,
            4,
            backup_path.as_deref(),
        )?;
        version = 4;
    }

    if version < 5 {
        let mut after_v5_first_alter = Some(after_v5_first_alter);
        let mut write_v5_version = Some(write_v5_version);
        with_migration_context(
            apply_migration_with_version_writer(
                conn,
                5,
                |tx| {
                    tx.execute_batch("ALTER TABLE tracks ADD COLUMN replaygain_track_gain REAL;")?;
                    after_v5_first_alter
                        .take()
                        .expect("v5 hook should run once")()?;
                    tx.execute_batch(
                        "
                ALTER TABLE tracks ADD COLUMN replaygain_track_peak REAL;
                ALTER TABLE tracks ADD COLUMN normalization_source TEXT;
                ALTER TABLE tracks ADD COLUMN file_modified_unix INTEGER;
                ",
                    )
                },
                |tx, version| {
                    write_v5_version
                        .take()
                        .expect("v5 version writer should run once")(tx, version)
                },
            ),
            version,
            5,
            backup_path.as_deref(),
        )?;
        version = 5;
    }

    if version < 6 {
        with_migration_context(
            apply_migration(conn, 6, |tx| {
                tx.execute_batch(
                    "
                CREATE TABLE IF NOT EXISTS track_eq_overrides (
                    track_id   TEXT PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
                    enabled    INTEGER NOT NULL,
                    preamp_db  REAL NOT NULL,
                    gains_json TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                ",
                )
            }),
            version,
            6,
            backup_path.as_deref(),
        )?;
        version = 6;
    }

    if version < 7 {
        with_migration_context(
            apply_migration(conn, 7, |tx| {
                tx.execute_batch(
                    "
                DROP INDEX IF EXISTS idx_tracks_file_path;
                CREATE INDEX IF NOT EXISTS idx_playlist_tracks_playlist_position
                    ON playlist_tracks(playlist_id, position);
                CREATE INDEX IF NOT EXISTS idx_playlist_tracks_track_id
                    ON playlist_tracks(track_id);
                ",
                )
            }),
            version,
            7,
            backup_path.as_deref(),
        )?;
        version = 7;
    }

    if version < 8 {
        // file_modified_unix changes unit from whole seconds to nanoseconds
        // so a same-size edit within one second is detected by the scan
        // fingerprint. Scaling preserves each row's second; the first scan
        // after upgrading re-reads files whose real mtime has a sub-second
        // part (one-time), after which the stored nanosecond value is exact.
        // Out-of-range values become NULL so they are re-read instead of
        // overflowing.
        with_migration_context(
            apply_migration(conn, 8, |tx| {
                tx.execute_batch(
                    "
                UPDATE tracks
                SET file_modified_unix = CASE
                    WHEN file_modified_unix BETWEEN -9223372036 AND 9223372036
                    THEN file_modified_unix * 1000000000
                    ELSE NULL
                END
                WHERE file_modified_unix IS NOT NULL;
                ",
                )
            }),
            version,
            8,
            backup_path.as_deref(),
        )?;
    }

    if version < 9 {
        // Gains written by Sound Check analysis before the peak-limit fix
        // were clamped before the target offset was applied, so they are
        // too quiet after a downward target change at the banked peak.
        // Clear only analysis-sourced rows so the next analysis round
        // recomputes them from the raw gain; tag-sourced gains are file
        // data and stay untouched.
        with_migration_context(
            apply_migration(conn, 9, |tx| {
                tx.execute_batch(
                    "
                UPDATE tracks
                SET replaygain_track_gain = NULL,
                    replaygain_track_peak = NULL,
                    normalization_source = NULL
                WHERE normalization_source = 'analysis';
                ",
                )
            }),
            8,
            9,
            backup_path.as_deref(),
        )?;
    }

    if version < 10 {
        // Opus files were analyzed without the output gain in their header,
        // and packets over 1500 bytes were analyzed as silence. Which files
        // that affects isn't recorded, so clear the analysis of every file
        // whose extension can hold Opus; the next analysis round recomputes
        // it. Tag-sourced gains are file data and stay untouched. Files named
        // .m4a or .m4b are left alone: they hold AAC or ALAC in practice, and
        // analyzing all of them again would cost a lot for nothing.
        with_migration_context(
            apply_migration(conn, 10, |tx| {
                tx.execute_batch(
                    "
                UPDATE tracks
                SET replaygain_track_gain = NULL,
                    replaygain_track_peak = NULL,
                    normalization_source = NULL
                WHERE normalization_source = 'analysis'
                  AND (file_path LIKE '%.opus'
                       OR file_path LIKE '%.ogg'
                       OR file_path LIKE '%.mp4');
                ",
                )
            }),
            9,
            10,
            backup_path.as_deref(),
        )?;
    }

    if version < 11 {
        with_migration_context(
            apply_migration(conn, 11, |tx| {
                // No foreign key: the listen outlives the library entry.
                tx.execute_batch(
                    "
                    CREATE TABLE IF NOT EXISTS listens (
                        id TEXT PRIMARY KEY,
                        track_id TEXT NOT NULL,
                        started_ms INTEGER NOT NULL,
                        offset_seconds INTEGER NOT NULL,
                        heard_ms INTEGER NOT NULL,
                        end_reason TEXT NOT NULL,
                        title TEXT NOT NULL, artist TEXT NOT NULL,
                        album TEXT NOT NULL, genre TEXT NOT NULL, year INTEGER,
                        duration_ms INTEGER NOT NULL,
                        qualifies INTEGER GENERATED ALWAYS AS (
                            heard_ms >= 30000 OR (duration_ms > 0 AND heard_ms * 2 >= duration_ms)
                        ) VIRTUAL
                    );
                    CREATE INDEX IF NOT EXISTS listens_started ON listens(started_ms);
                    CREATE TABLE IF NOT EXISTS history_preferences (
                        id INTEGER PRIMARY KEY CHECK(id=1),
                        recording INTEGER NOT NULL, disclosed INTEGER NOT NULL
                    );
                    INSERT OR IGNORE INTO history_preferences VALUES (1,1,0);
                ",
                )
            }),
            10,
            11,
            backup_path.as_deref(),
        )?;
    }

    if let Some(backup_path) = backup_path.as_deref() {
        prune_older_migration_backups(backup_path);
    }
    Ok(())
}
