use super::*;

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
        let tx =
            rusqlite::Transaction::new_unchecked(&conn, rusqlite::TransactionBehavior::Immediate)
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
fn playlist_names_are_trimmed_non_blank_and_unique_case_insensitively() {
    assert_eq!(
        super::normalize_playlist_name("  Road Trip  ").unwrap(),
        "Road Trip"
    );
    assert!(super::normalize_playlist_name("").is_err());
    assert!(super::normalize_playlist_name("   \t\n ").is_err());
    assert!(
        super::normalize_playlist_name(&"a".repeat(super::playlists::MAX_PLAYLIST_NAME_CHARS + 1))
            .is_err()
    );

    let db = open_in_memory();
    let playlist = |id: &str, name: &str| Playlist {
        id: id.into(),
        name: name.into(),
        track_count: 0,
        created_at: "2024-01-01T00:00:00Z".into(),
        updated_at: "2024-01-01T00:00:00Z".into(),
    };

    db.create_playlist_checked(&playlist("one", "  Focus  "))
        .unwrap();
    assert_eq!(db.get_playlists().unwrap()[0].name, "Focus");
    assert!(
        db.create_playlist_checked(&playlist("two", "focus"))
            .unwrap_err()
            .contains("already exists")
    );
    assert!(
        db.create_playlist_checked(&playlist("three", "   "))
            .is_err()
    );
    assert_eq!(db.get_playlists().unwrap().len(), 1);

    db.create_playlist_checked(&playlist("two", "Relax"))
        .unwrap();
    assert!(
        db.rename_playlist_checked("one", "RELAX")
            .unwrap_err()
            .contains("already exists")
    );
    assert!(db.rename_playlist_checked("one", "").is_err());
    assert!(db.rename_playlist_checked("missing", "Fresh").is_err());
    db.rename_playlist_checked("one", "  FOCUS  ").unwrap();
    db.rename_playlist_checked("one", "focus").unwrap();
    let names: Vec<_> = db
        .get_playlists()
        .unwrap()
        .into_iter()
        .map(|playlist| playlist.name)
        .collect();
    assert_eq!(names, vec!["focus", "Relax"]);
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
fn get_all_file_paths_returns_correct_paths() {
    let db = open_in_memory();
    db.upsert_track(&sample_track("1", "/music/a.mp3")).unwrap();
    db.upsert_track(&sample_track("2", "/music/b.mp3")).unwrap();
    let paths = db.get_all_file_paths().unwrap();
    assert!(paths.contains(&"/music/a.mp3".to_string()));
    assert!(paths.contains(&"/music/b.mp3".to_string()));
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
