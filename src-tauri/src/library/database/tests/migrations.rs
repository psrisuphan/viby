use super::*;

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

fn valid_backup_path(directory: &Path, database_name: &str) -> PathBuf {
    directory.join(format!(
        "{database_name}.pre-migration-{}.bak",
        uuid::Uuid::new_v4()
    ))
}

fn directory_paths(directory: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(directory)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .collect();
    paths.sort();
    paths
}

#[test]
fn successful_migration_prunes_older_backups_and_leaves_unrelated_files() {
    let directory = test_database_dir();
    let database_path = directory.join("library.db");
    prepare_v4_database_with_user_data(&database_path);

    let old_one = valid_backup_path(&directory, "library.db");
    let old_two = valid_backup_path(&directory, "library.db");
    std::fs::write(&old_one, b"old one").unwrap();
    std::fs::write(&old_two, b"old two").unwrap();
    let invalid_backup = directory.join("library.db.pre-migration-not-a-uuid.bak");
    let wrong_extension = directory.join(format!(
        "library.db.pre-migration-{}.bak.tmp",
        uuid::Uuid::new_v4()
    ));
    let other_database = valid_backup_path(&directory, "other.db");
    let unrelated = directory.join("library.db.backup");
    let matching_directory = valid_backup_path(&directory, "library.db");
    for path in [
        &invalid_backup,
        &wrong_extension,
        &other_database,
        &unrelated,
    ] {
        std::fs::write(path, b"unrelated").unwrap();
    }
    std::fs::create_dir_all(&matching_directory).unwrap();
    let before = directory_paths(&directory);

    let conn = Connection::open(&database_path).unwrap();
    run_migrations_with_hooks(
        &conn,
        create_verified_migration_backup,
        || Ok(()),
        |tx, version| tx.execute_batch(&format!("PRAGMA user_version = {version};")),
    )
    .unwrap();
    assert_eq!(schema_version(&conn).unwrap(), CURRENT_SCHEMA_VERSION);
    assert!(!old_one.exists());
    assert!(!old_two.exists());
    for preserved in [
        &invalid_backup,
        &wrong_extension,
        &other_database,
        &unrelated,
        &matching_directory,
    ] {
        assert!(
            preserved.exists(),
            "{} should be preserved",
            preserved.display()
        );
    }

    let created: Vec<PathBuf> = directory_paths(&directory)
        .into_iter()
        .filter(|path| {
            !before.contains(path)
                && path.file_name().is_some_and(|name| {
                    name.to_string_lossy()
                        .starts_with("library.db.pre-migration-")
                })
        })
        .collect();
    assert_eq!(
        created.len(),
        1,
        "expected exactly one fresh backup: {created:?}"
    );
    let fresh = &created[0];
    assert!(fresh.exists());
    verify_migration_backup_at(fresh, 4).unwrap();
    let backup = Connection::open(fresh).unwrap();
    assert_eq!(schema_version(&backup).unwrap(), 4);
    drop(backup);
    drop(conn);
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn failed_migration_keeps_existing_backups_and_the_fresh_backup() {
    let directory = test_database_dir();
    let database_path = directory.join("library.db");
    prepare_v4_database_with_user_data(&database_path);
    let existing_backup = valid_backup_path(&directory, "library.db");
    std::fs::write(&existing_backup, b"existing backup").unwrap();
    let before = directory_paths(&directory);

    let conn = Connection::open(&database_path).unwrap();
    let result = run_migrations_with_hooks(
        &conn,
        create_verified_migration_backup,
        || Err(migration_diagnostic("injected after first v5 ALTER")),
        |tx, version| tx.execute_batch(&format!("PRAGMA user_version = {version};")),
    );
    assert!(result.is_err());
    assert_eq!(schema_version(&conn).unwrap(), 4);
    assert!(existing_backup.exists());
    let created: Vec<PathBuf> = directory_paths(&directory)
        .into_iter()
        .filter(|path| {
            !before.contains(path)
                && path.file_name().is_some_and(|name| {
                    name.to_string_lossy()
                        .starts_with("library.db.pre-migration-")
                })
        })
        .collect();
    assert_eq!(
        created.len(),
        1,
        "expected fresh failure backup: {created:?}"
    );
    verify_migration_backup_at(&created[0], 4).unwrap();
    drop(conn);
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn no_pending_migration_does_not_prune_existing_backups() {
    let directory = test_database_dir();
    let database_path = directory.join("library.db");
    drop(Database::open(&database_path).unwrap());
    let existing_backup = valid_backup_path(&directory, "library.db");
    std::fs::write(&existing_backup, b"existing backup").unwrap();

    let conn = Connection::open(&database_path).unwrap();
    run_migrations_with_hooks(
        &conn,
        create_verified_migration_backup,
        || Ok(()),
        |tx, version| tx.execute_batch(&format!("PRAGMA user_version = {version};")),
    )
    .unwrap();
    assert_eq!(schema_version(&conn).unwrap(), CURRENT_SCHEMA_VERSION);
    assert!(existing_backup.exists());
    let backups: Vec<PathBuf> = directory_paths(&directory)
        .into_iter()
        .filter(|path| {
            path.file_name().is_some_and(|name| {
                name.to_string_lossy()
                    .starts_with("library.db.pre-migration-")
            })
        })
        .collect();
    assert_eq!(backups, vec![existing_backup.clone()]);
    drop(conn);
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn v8_migration_converts_second_precision_mtimes_to_nanoseconds() {
    let directory = test_database_dir();
    let database_path = directory.join("library.db");
    {
        let db = Database::open(&database_path).unwrap();
        db.upsert_track(&sample_track("dated", "/music/dated.mp3"))
            .unwrap();
        db.upsert_track(&sample_track("undated", "/music/undated.mp3"))
            .unwrap();
        // Rewind to the v7 shape: whole-second mtimes, user_version 7.
        db.writer()
            .execute_batch(
                "UPDATE tracks SET file_modified_unix=1704067200 WHERE id='dated';
                 UPDATE tracks SET file_modified_unix=NULL WHERE id='undated';
                 PRAGMA user_version=7;",
            )
            .unwrap();
    }

    let reopened = Database::open(&database_path).unwrap();
    assert_eq!(
        schema_version(&reopened.writer()).unwrap(),
        CURRENT_SCHEMA_VERSION
    );
    assert_eq!(CURRENT_SCHEMA_VERSION, 10);
    assert_eq!(
        reopened
            .get_track("dated")
            .unwrap()
            .unwrap()
            .file_modified_unix,
        Some(1_704_067_200_000_000_000)
    );
    assert_eq!(
        reopened
            .get_track("undated")
            .unwrap()
            .unwrap()
            .file_modified_unix,
        None
    );

    // The pre-migration backup is the v7 database with second values intact.
    let backup_path = find_migration_backup(&database_path);
    let backup = Connection::open(&backup_path).unwrap();
    assert_eq!(schema_version(&backup).unwrap(), 7);
    assert_eq!(
        backup
            .query_row(
                "SELECT file_modified_unix FROM tracks WHERE id='dated'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        1_704_067_200
    );
    drop(backup);
    drop(reopened);
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn v9_migration_clears_stale_analysis_gains_only() {
    let directory = test_database_dir();
    let database_path = directory.join("library.db");
    {
        let db = Database::open(&database_path).unwrap();
        db.upsert_track(&sample_track("analyzed", "/music/analyzed.mp3"))
            .unwrap();
        db.upsert_track(&sample_track("tagged", "/music/tagged.mp3"))
            .unwrap();
        // Rewind to the v8 shape: one analysis-sourced gain written with
        // the old pre-clamp math, one tag-sourced gain that must survive.
        db.writer()
            .execute_batch(
                "UPDATE tracks SET replaygain_track_gain=1.5, replaygain_track_peak=0.9,
                    normalization_source='analysis' WHERE id='analyzed';
                 UPDATE tracks SET replaygain_track_gain=-2.0, replaygain_track_peak=0.8,
                    normalization_source='tag' WHERE id='tagged';
                 PRAGMA user_version=8;",
            )
            .unwrap();
    }

    let reopened = Database::open(&database_path).unwrap();
    assert_eq!(
        schema_version(&reopened.writer()).unwrap(),
        CURRENT_SCHEMA_VERSION
    );
    let analyzed = reopened.get_track("analyzed").unwrap().unwrap();
    assert_eq!(analyzed.replaygain_track_gain, None);
    assert_eq!(analyzed.replaygain_track_peak, None);
    assert_eq!(analyzed.normalization_source, None);
    let tagged = reopened.get_track("tagged").unwrap().unwrap();
    assert_eq!(tagged.replaygain_track_gain, Some(-2.0));
    assert_eq!(tagged.replaygain_track_peak, Some(0.8));
    assert_eq!(tagged.normalization_source.as_deref(), Some("tag"));

    drop(reopened);
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn v10_migration_clears_analysis_of_files_that_can_hold_opus() {
    let directory = test_database_dir();
    let database_path = directory.join("library.db");
    // (id, path, source before, whether the gain survives)
    let tracks = [
        ("opus", "/music/a.opus", "analysis", false),
        ("upper", "/music/b.OPUS", "analysis", false),
        ("ogg", "/music/c.ogg", "analysis", false),
        ("mp4", "/music/d.mp4", "analysis", false),
        ("tagged", "/music/e.opus", "tag", true),
        ("mp3", "/music/f.mp3", "analysis", true),
        ("m4a", "/music/g.m4a", "analysis", true),
        ("folder", "/music/live.opus/h.flac", "analysis", true),
    ];
    {
        let db = Database::open(&database_path).unwrap();
        for (id, path, source, _) in tracks {
            let mut track = sample_track(id, path);
            track.replaygain_track_gain = Some(-2.0);
            track.replaygain_track_peak = Some(0.8);
            track.normalization_source = Some(source.to_string());
            db.upsert_track(&track).unwrap();
        }
        db.writer().execute_batch("PRAGMA user_version=9;").unwrap();
    }

    let reopened = Database::open(&database_path).unwrap();
    assert_eq!(
        schema_version(&reopened.writer()).unwrap(),
        CURRENT_SCHEMA_VERSION
    );
    for (id, _, source, survives) in tracks {
        let track = reopened.get_track(id).unwrap().unwrap();
        let expected = survives.then_some(source);
        assert_eq!(track.normalization_source.as_deref(), expected, "{id}");
        assert_eq!(track.replaygain_track_gain.is_some(), survives, "{id}");
        assert_eq!(track.replaygain_track_peak.is_some(), survives, "{id}");
    }

    drop(reopened);
    std::fs::remove_dir_all(directory).unwrap();
}
