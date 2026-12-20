use super::*;

#[test]
fn overlapping_roots_import_once_and_keep_the_same_track_and_relations_on_reversed_rescan() {
    use crate::models::{Playlist, TrackEqOverride};

    let base = std::env::temp_dir().join(format!("viby-scan-overlap-{}", uuid::Uuid::new_v4()));
    let parent_root = base.join("library");
    let nested_root = parent_root.join("nested");
    std::fs::create_dir_all(&nested_root).unwrap();
    let wav = nested_root.join("new.wav");
    write_valid_wav(&wav);

    let database = Database::open(":memory:").unwrap();
    add_library_root(&database, &parent_root);
    add_library_root(&database, &nested_root);
    let parent = parent_root.to_string_lossy().into_owned();
    let nested = nested_root.to_string_lossy().into_owned();

    let mut first_summary = ScanSummary::default();
    let first_outcome = tauri::async_runtime::block_on(scan_library_inner_with_folders(
        &database,
        &mut first_summary,
        vec![parent.clone(), nested.clone()],
        |_, _| {},
    ));
    let first = finish_scan(&first_summary, first_outcome, |_, _| {}).unwrap();

    assert_eq!(first.status, ScanStatus::Complete);
    assert_eq!(first.total_files, 1);
    assert_eq!(first.processed_files, 1);
    assert_eq!(first.new_tracks, 1);
    assert_eq!(root_outcome(&first, &parent).discovered_files, 1);
    assert_eq!(root_outcome(&first, &nested).discovered_files, 1);
    assert_eq!(database.get_all_file_paths().unwrap().len(), 1);
    let first_track = database
        .get_track_by_path(&wav.to_string_lossy())
        .unwrap()
        .unwrap();
    let track_id = first_track.id.clone();

    database
        .create_playlist(&Playlist {
            id: "overlap-playlist".to_string(),
            name: "Keep scanned track".to_string(),
            track_count: 0,
            created_at: "2024-01-01T00:00:00Z".to_string(),
            updated_at: "2024-01-01T00:00:00Z".to_string(),
        })
        .unwrap();
    database
        .add_tracks_to_playlist("overlap-playlist", std::slice::from_ref(&track_id))
        .unwrap();
    database.record_play(&track_id).unwrap();
    database
        .save_track_eq_override(&TrackEqOverride {
            track_id: track_id.clone(),
            enabled: true,
            preamp_db: -1.0,
            gains: vec![0.0; 10],
            updated_at: "2024-01-01T00:00:00Z".to_string(),
        })
        .unwrap();

    let mut reversed_summary = ScanSummary::default();
    let reversed_outcome = tauri::async_runtime::block_on(scan_library_inner_with_folders(
        &database,
        &mut reversed_summary,
        vec![nested.clone(), parent.clone()],
        |_, _| {},
    ));
    let reversed = finish_scan(&reversed_summary, reversed_outcome, |_, _| {}).unwrap();

    assert_eq!(reversed.status, ScanStatus::Complete);
    assert_eq!(reversed.total_files, 1);
    assert_eq!(reversed.processed_files, 1);
    assert_eq!(reversed.new_tracks, 0);
    assert_eq!(reversed.changed_tracks, 0);
    let remaining_paths = database.get_all_file_paths().unwrap();
    assert_eq!(remaining_paths.len(), 1);
    let rescanned_track = database
        .get_track_by_path(&wav.to_string_lossy())
        .unwrap()
        .unwrap();
    assert_eq!(rescanned_track.id, track_id);
    assert_eq!(
        database
            .get_playlist_tracks("overlap-playlist")
            .unwrap()
            .len(),
        1
    );
    assert_eq!(database.get_recently_played(10).unwrap().len(), 1);
    assert!(
        database
            .get_track_eq_override(&rescanned_track.id)
            .unwrap()
            .is_some()
    );

    drop(database);
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn overlapping_roots_import_once_when_nested_root_is_first() {
    let base = std::env::temp_dir().join(format!(
        "viby-scan-overlap-reversed-{}",
        uuid::Uuid::new_v4()
    ));
    let parent_root = base.join("library");
    let nested_root = parent_root.join("nested");
    std::fs::create_dir_all(&nested_root).unwrap();
    let wav = nested_root.join("new.wav");
    write_valid_wav(&wav);

    let database = Database::open(":memory:").unwrap();
    add_library_root(&database, &parent_root);
    add_library_root(&database, &nested_root);
    let mut summary = ScanSummary::default();
    let outcome = tauri::async_runtime::block_on(scan_library_inner_with_folders(
        &database,
        &mut summary,
        vec![
            nested_root.to_string_lossy().into_owned(),
            parent_root.to_string_lossy().into_owned(),
        ],
        |_, _| {},
    ));
    let terminal = finish_scan(&summary, outcome, |_, _| {}).unwrap();

    assert_eq!(terminal.status, ScanStatus::Complete);
    assert_eq!(terminal.total_files, 1);
    assert_eq!(terminal.processed_files, 1);
    assert_eq!(terminal.new_tracks, 1);
    assert_eq!(database.get_all_file_paths().unwrap().len(), 1);
    let imported = database
        .get_track_by_path(&wav.to_string_lossy())
        .unwrap()
        .unwrap();
    assert!(!imported.id.is_empty());

    drop(database);
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn failed_outer_root_does_not_protect_completed_nested_root() {
    let db = Database::open(":memory:").unwrap();
    let stale_nested = track_for_path("stale-nested", Path::new("/outer/child/removed.mp3"));
    let unseen_outer = track_for_path("unseen-outer", Path::new("/outer/other/removed.mp3"));
    db.upsert_track(&stale_nested).unwrap();
    db.upsert_track(&unseen_outer).unwrap();

    let removed = prune_scanned_roots(
        &db,
        &[(
            "/outer/child".to_string(),
            vec!["/outer/child/present.mp3".to_string()],
        )],
        &[],
        &[ScanIssue {
            path: "/outer".to_string(),
            error: "fixture outer root failure".to_string(),
        }],
        &[],
        &HashSet::new(),
    )
    .unwrap();

    assert_eq!(removed, 1);
    assert!(db.get_track(&stale_nested.id).unwrap().is_none());
    assert!(db.get_track(&unseen_outer.id).unwrap().is_some());
}

#[test]
fn overlapping_partial_scan_keeps_root_pruning_protection_and_committed_counts() {
    let base = std::env::temp_dir().join(format!(
        "viby-scan-overlap-partial-{}",
        uuid::Uuid::new_v4()
    ));
    let parent_root = base.join("library");
    let nested_root = parent_root.join("nested");
    let empty_child = nested_root.join("empty-mount");
    std::fs::create_dir_all(&empty_child).unwrap();
    let wav = nested_root.join("new.wav");
    let corrupt = nested_root.join("corrupt.mp3");
    write_valid_wav(&wav);
    std::fs::write(&corrupt, b"invalid audio fixture").unwrap();

    let database = Database::open(":memory:").unwrap();
    add_library_root(&database, &parent_root);
    add_library_root(&database, &nested_root);
    let stale_nested = track_for_path("stale-overlap", &nested_root.join("removed.mp3"));
    let stale_empty = track_for_path("stale-empty-mount", &empty_child.join("removed.mp3"));
    database.upsert_track(&stale_nested).unwrap();
    database.upsert_track(&stale_empty).unwrap();

    let parent = parent_root.to_string_lossy().into_owned();
    let nested = nested_root.to_string_lossy().into_owned();
    let mut summary = ScanSummary::default();
    let outcome = tauri::async_runtime::block_on(scan_library_inner_with_folders(
        &database,
        &mut summary,
        vec![parent.clone(), nested.clone()],
        |_, _| {},
    ));
    let terminal = finish_scan(&summary, outcome, |_, _| {}).unwrap();

    assert_eq!(terminal.status, ScanStatus::Complete);
    assert!(terminal.partial_success);
    assert_eq!(terminal.total_files, 2);
    assert_eq!(terminal.processed_files, 2);
    assert_eq!(terminal.new_tracks, 1);
    assert_eq!(terminal.skipped_files, 1);
    assert_eq!(terminal.file_errors.len(), 1);
    assert_eq!(terminal.file_errors[0].path, corrupt.to_string_lossy());
    for root in [&parent, &nested] {
        let outcome = root_outcome(&terminal, root);
        assert_eq!(outcome.status, ScanRootStatus::Partial);
        assert_eq!(outcome.skipped_files, 1);
        assert!(outcome.pruning_skipped);
        assert!(outcome.protected_empty_subtrees > 0);
    }
    assert!(database.get_track(&stale_nested.id).unwrap().is_some());
    assert!(database.get_track(&stale_empty.id).unwrap().is_some());
    assert!(
        database
            .get_track_by_path(&wav.to_string_lossy())
            .unwrap()
            .is_some()
    );
    assert_eq!(database.get_all_file_paths().unwrap().len(), 3);

    drop(database);
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn empty_configuration_completes_with_one_terminal_result() {
    let database = Database::open(":memory:").unwrap();
    let mut summary = ScanSummary::default();
    let outcome =
        tauri::async_runtime::block_on(scan_library_inner(&database, &mut summary, |_, _| {}));
    let mut events = Vec::new();
    let terminal = finish_scan(&summary, outcome, |name, payload| {
        events.push((name.as_str().to_string(), payload.clone()));
    })
    .unwrap();

    assert_eq!(events.len(), 2);
    assert_eq!(events[0].0, "scan-progress");
    assert_eq!(events[1].0, "scan-complete");
    assert_eq!(events[0].1.status, ScanStatus::Complete);
    assert_eq!(events[1].1.status, ScanStatus::Complete);
    assert_eq!(
        terminal.message.as_deref(),
        Some("No library folders configured. Add a folder first.")
    );
    assert_eq!(terminal.total_tracks, Some(0));
    assert!(terminal.root_outcomes.is_empty());
}

#[test]
fn empty_root_completes_without_pruning_existing_tracks() {
    let base = std::env::temp_dir().join(format!("viby-scan-empty-{}", uuid::Uuid::new_v4()));
    let root = base.join("empty");
    std::fs::create_dir_all(&root).unwrap();
    let database = Database::open(base.join("library.sqlite")).unwrap();
    add_library_root(&database, &root);
    let stale = track_for_path("stale-empty", &root.join("removed.mp3"));
    database.upsert_track(&stale).unwrap();
    let database_owner = database;

    let mut summary = ScanSummary::default();
    let outcome = tauri::async_runtime::block_on(scan_library_inner(
        &database_owner,
        &mut summary,
        |_, _| {},
    ));
    let terminal = finish_scan(&summary, outcome, |_, _| {}).unwrap();

    assert_eq!(terminal.status, ScanStatus::Complete);
    let root_result = root_outcome(&terminal, &root.to_string_lossy());
    assert_eq!(root_result.status, ScanRootStatus::Complete);
    assert!(root_result.pruning_skipped);
    assert_eq!(root_result.protected_empty_subtrees, 1);
    assert_eq!(terminal.removed_tracks, 0);
    assert!(database_owner.get_track(&stale.id).unwrap().is_some());
    drop(database_owner);
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn all_roots_failing_emits_terminal_error_without_pruning() {
    let base = std::env::temp_dir().join(format!("viby-scan-offline-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&base).unwrap();
    let root = base.join("offline");
    let database = Database::open(base.join("library.sqlite")).unwrap();
    add_library_root(&database, &root);
    let stale = track_for_path("stale-offline", &root.join("removed.mp3"));
    database.upsert_track(&stale).unwrap();
    let database_owner = database;

    let mut summary = ScanSummary::default();
    let outcome = tauri::async_runtime::block_on(scan_library_inner(
        &database_owner,
        &mut summary,
        |_, _| {},
    ));
    let mut events = Vec::new();
    let terminal = finish_scan(&summary, outcome, |name, payload| {
        events.push((name.as_str().to_string(), payload.clone()));
    });

    assert!(terminal.is_err());
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].0, "scan-progress");
    assert_eq!(events[1].0, "scan-complete");
    assert_eq!(events[1].1.status, ScanStatus::Error);
    assert_eq!(events[1].1.failed_folders, 1);
    assert_eq!(
        root_outcome(&events[1].1, &root.to_string_lossy()).status,
        ScanRootStatus::Error
    );
    assert!(database_owner.get_track(&stale.id).unwrap().is_some());
    drop(database_owner);
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn failed_upsert_reports_only_committed_track_counts() {
    let base = std::env::temp_dir().join(format!("viby-scan-upsert-{}", uuid::Uuid::new_v4()));
    let root = base.join("music");
    std::fs::create_dir_all(&root).unwrap();
    let wav = root.join("new.wav");
    write_valid_wav(&wav);
    let db_path = base.join("library.sqlite");
    let database = Database::open(&db_path).unwrap();
    add_library_root(&database, &root);
    insert_rejection_trigger(&db_path);
    let database_owner = database;

    let mut summary = ScanSummary::default();
    let outcome = tauri::async_runtime::block_on(scan_library_inner(
        &database_owner,
        &mut summary,
        |_, _| {},
    ));
    let mut events = Vec::new();
    let terminal = finish_scan(&summary, outcome, |name, payload| {
        events.push((name.as_str().to_string(), payload.clone()));
    });

    assert!(terminal.is_err());
    assert_eq!(events.len(), 2);
    let terminal_payload = &events[1].1;
    assert_eq!(terminal_payload.status, ScanStatus::Error);
    assert_eq!(terminal_payload.new_tracks, 0);
    assert_eq!(terminal_payload.changed_tracks, 0);
    assert_eq!(terminal_payload.removed_tracks, 0);
    assert!(
        database_owner
            .get_track_by_path(&wav.to_string_lossy())
            .unwrap()
            .is_none()
    );
    drop(database_owner);
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn prune_failure_reports_committed_upsert_and_retains_stale_track() {
    let base = std::env::temp_dir().join(format!("viby-scan-prune-{}", uuid::Uuid::new_v4()));
    let root = base.join("music");
    std::fs::create_dir_all(&root).unwrap();
    let wav = root.join("new.wav");
    write_valid_wav(&wav);
    let db_path = base.join("library.sqlite");
    let database = Database::open(&db_path).unwrap();
    add_library_root(&database, &root);
    let stale = track_for_path("stale-prune", &root.join("removed.mp3"));
    database.upsert_track(&stale).unwrap();
    delete_rejection_trigger(&db_path, &stale.id);
    let database_owner = database;

    let mut summary = ScanSummary::default();
    let outcome = tauri::async_runtime::block_on(scan_library_inner(
        &database_owner,
        &mut summary,
        |_, _| {},
    ));
    let mut events = Vec::new();
    let terminal = finish_scan(&summary, outcome, |name, payload| {
        events.push((name.as_str().to_string(), payload.clone()));
    });

    assert!(terminal.is_err());
    assert_eq!(events.len(), 2);
    let terminal_payload = &events[1].1;
    assert_eq!(terminal_payload.status, ScanStatus::Error);
    assert_eq!(terminal_payload.new_tracks, 1);
    assert_eq!(terminal_payload.changed_tracks, 0);
    assert_eq!(terminal_payload.removed_tracks, 0);
    assert_eq!(
        root_outcome(terminal_payload, &root.to_string_lossy()).status,
        ScanRootStatus::Aborted
    );
    assert!(
        database_owner
            .get_track_by_path(&wav.to_string_lossy())
            .unwrap()
            .is_some()
    );
    assert!(database_owner.get_track(&stale.id).unwrap().is_some());
    drop(database_owner);
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn successful_partial_scan_and_fatal_scan_both_emit_terminal_events() {
    let mut summary = ScanSummary {
        total_files: 3,
        processed_files: 3,
        new_tracks: 1,
        folder_errors: vec![ScanIssue {
            path: "/offline/music".to_string(),
            error: "unavailable root".to_string(),
        }],
        file_errors: vec![ScanIssue {
            path: "/music/bad.mp3".to_string(),
            error: "unsupported file".to_string(),
        }],
        ..ScanSummary::default()
    };
    let mut events = Vec::new();
    let result = finish_scan(&summary, Ok(()), |name, payload| {
        events.push((name.as_str().to_string(), payload.clone()));
    })
    .unwrap();

    assert_eq!(events.len(), 2);
    assert_eq!(events[0].0, "scan-progress");
    assert_eq!(events[1].0, "scan-complete");
    assert_eq!(result.status, ScanStatus::Complete);
    assert!(result.partial_success);
    assert_eq!(result.skipped_files, 1);
    assert_eq!(result.failed_folders, 1);
    assert_eq!(result.file_errors[0].path, "/music/bad.mp3");
    assert_eq!(events[1].1, result);

    events.clear();
    summary.file_errors.clear();
    let error = AppError::Other("database read failed".to_string());
    assert!(
        finish_scan(&summary, Err(error), |name, payload| {
            events.push((name.as_str().to_string(), payload.clone()));
        })
        .is_err()
    );
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].1.status, ScanStatus::Error);
    assert_eq!(events[0].1.error.as_deref(), Some("database read failed"));
    assert_eq!(events[1].0, "scan-complete");
    assert!(!events[1].1.partial_success);
}

#[test]
fn scan_terminal_error_details_are_bounded_but_counts_are_complete() {
    let summary = ScanSummary {
        file_errors: (0..MAX_SCAN_ERROR_DETAILS + 1)
            .map(|index| ScanIssue {
                path: format!("/music/{index}.mp3"),
                error: "fixture failure".to_string(),
            })
            .collect(),
        ..ScanSummary::default()
    };

    let payload = summary.payload(ScanStatus::Complete, None, true);

    assert_eq!(payload.skipped_files, MAX_SCAN_ERROR_DETAILS + 1);
    assert_eq!(payload.file_errors.len(), MAX_SCAN_ERROR_DETAILS);
    assert!(payload.error_details_truncated);
}

#[test]
fn successful_parent_prunes_its_stale_tracks_but_protects_failed_nested_root() {
    use crate::models::{Playlist, TrackEqOverride};

    let temp = TestTempDir::new("viby-scan-parent");
    let base = temp.path();
    let nested = base.join("offline");
    write_valid_wav(&base.join("present.wav"));
    let db = Database::open(":memory:").unwrap();
    add_library_root(&db, base);
    // The nested root is configured but absent, so only the parent walk
    // can complete. A similarly named sibling is not protected.
    add_library_root(&db, &nested);
    let stale = track_for_path("stale-sibling", &base.join("offline-other/removed.mp3"));
    let retained = track_for_path("retained", &nested.join("previous.mp3"));
    db.upsert_track(&stale).unwrap();
    db.upsert_track(&retained).unwrap();
    db.create_playlist(&Playlist {
        id: "retained-list".into(),
        name: "Retained list".into(),
        track_count: 0,
        created_at: retained.date_added.clone(),
        updated_at: retained.date_added.clone(),
    })
    .unwrap();
    db.add_tracks_to_playlist("retained-list", std::slice::from_ref(&retained.id))
        .unwrap();
    db.record_play(&retained.id).unwrap();
    db.save_track_eq_override(&TrackEqOverride {
        track_id: retained.id.clone(),
        enabled: true,
        preamp_db: -2.0,
        gains: vec![0.0; 10],
        updated_at: retained.date_added.clone(),
    })
    .unwrap();

    let mut summary = ScanSummary::default();
    let outcome = tauri::async_runtime::block_on(scan_library_inner(&db, &mut summary, |_, _| {}));
    let terminal = finish_scan(&summary, outcome, |_, _| {}).unwrap();
    assert_eq!(terminal.status, ScanStatus::Complete);
    assert!(terminal.partial_success);
    assert_eq!(terminal.failed_folders, 1);
    assert_eq!(
        root_outcome(&terminal, &base.to_string_lossy()).status,
        ScanRootStatus::Complete
    );
    assert_eq!(
        root_outcome(&terminal, &nested.to_string_lossy()).status,
        ScanRootStatus::Error
    );
    assert_eq!(terminal.new_tracks, 1);
    assert_eq!(terminal.removed_tracks, 1);
    assert!(db.get_track(&stale.id).unwrap().is_none());
    assert!(db.get_track(&retained.id).unwrap().is_some());
    assert_eq!(
        db.get_playlist_tracks("retained-list").unwrap()[0].id,
        retained.id
    );
    assert_eq!(db.get_recently_played(10).unwrap()[0].id, retained.id);
    assert_eq!(
        db.get_track_eq_override(&retained.id)
            .unwrap()
            .unwrap()
            .preamp_db,
        -2.0
    );
}

#[test]
fn metadata_error_in_nested_successful_root_keeps_failed_ancestor_protection() {
    let db = Database::open(":memory:").unwrap();
    let stale_nested = track_for_path("stale-failed-sub", Path::new("/music/bad/sub/removed.mp3"));
    let stale_parent = track_for_path("stale-parent", Path::new("/music/removed.mp3"));
    db.upsert_track(&stale_nested).unwrap();
    db.upsert_track(&stale_parent).unwrap();

    let scanned_roots = vec![
        ("/music".to_string(), vec!["/music/present.mp3".to_string()]),
        (
            "/music/bad/sub".to_string(),
            vec!["/music/bad/sub/present.mp3".to_string()],
        ),
    ];
    let removed = prune_scanned_roots(
        &db,
        &scanned_roots,
        &[],
        &[ScanIssue {
            path: "/music/bad".to_string(),
            error: "fixture nested root failure".to_string(),
        }],
        &[ScanIssue {
            path: "/music/bad/sub/corrupt.mp3".to_string(),
            error: "fixture metadata failure".to_string(),
        }],
        &HashSet::new(),
    )
    .unwrap();

    assert_eq!(removed, 0);
    assert!(db.get_track(&stale_nested.id).unwrap().is_some());
    assert!(db.get_track(&stale_parent.id).unwrap().is_some());
}

#[test]
fn partial_scan_prunes_healthy_roots_and_preserves_failed_root() {
    let db = Database::open(":memory:").unwrap();
    let healthy = crate::models::Track {
        id: "stale-healthy".to_string(),
        title: "Stale healthy root".to_string(),
        artist: "Artist".to_string(),
        album: "Album".to_string(),
        album_artist: "Artist".to_string(),
        genre: "Unknown".to_string(),
        year: None,
        track_number: None,
        disc_number: None,
        duration_secs: 0.0,
        file_path: "/healthy/deleted.mp3".to_string(),
        file_size: 1,
        replaygain_track_gain: None,
        replaygain_track_peak: None,
        normalization_source: None,
        file_modified_unix: None,
        date_added: "2024-01-01T00:00:00Z".to_string(),
    };
    let failed = crate::models::Track {
        id: "stale-failed".to_string(),
        file_path: "/failed/deleted.mp3".to_string(),
        ..healthy.clone()
    };
    db.upsert_track(&healthy).unwrap();
    db.upsert_track(&failed).unwrap();
    let roots = vec![
        (
            "/healthy".to_string(),
            vec!["/healthy/present.mp3".to_string()],
        ),
        (
            "/failed".to_string(),
            vec!["/failed/unreadable.mp3".to_string()],
        ),
    ];

    let removed = prune_scanned_roots(
        &db,
        &roots,
        &[],
        &[],
        &[ScanIssue {
            path: "/failed/unreadable.mp3".to_string(),
            error: "fixture failure".to_string(),
        }],
        &HashSet::new(),
    )
    .unwrap();

    assert_eq!(removed, 1);
    assert!(db.get_track(&healthy.id).unwrap().is_none());
    assert!(db.get_track(&failed.id).unwrap().is_some());
}
