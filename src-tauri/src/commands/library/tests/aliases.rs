use super::*;

#[cfg(unix)]
#[test]
fn new_symlink_aliases_are_deduplicated_by_physical_file() {
    use std::os::unix::fs::symlink;

    let temp = TestTempDir::new("viby-scan-alias-dedup");
    let external_song = temp.join("external/song.wav");
    std::fs::create_dir_all(external_song.parent().unwrap()).unwrap();
    write_valid_wav(&external_song);

    // A new direct spelling wins over a new symlink spelling regardless
    // of which registered root is scanned first.
    let target_root = temp.join("direct/target-root");
    let alias_root = temp.join("direct/alias-root");
    std::fs::create_dir_all(&target_root).unwrap();
    std::fs::create_dir_all(&alias_root).unwrap();
    let target = target_root.join("song.wav");
    let alias = alias_root.join("song.wav");
    write_valid_wav(&target);
    symlink(&target, &alias).unwrap();
    for roots in [
        [alias_root.as_path(), target_root.as_path()],
        [target_root.as_path(), alias_root.as_path()],
    ] {
        let db = Database::open(":memory:").unwrap();
        let terminal = scan_roots(&db, &roots);
        assert_eq!(
            (
                terminal.total_files,
                terminal.processed_files,
                terminal.new_tracks,
                terminal.removed_tracks,
            ),
            (2, 2, 1, 0)
        );
        assert_eq!(
            db.get_all_file_paths().unwrap(),
            vec![target.to_string_lossy().into_owned()]
        );
        let rescanned = scan_roots(&db, &roots);
        assert_eq!((rescanned.new_tracks, rescanned.changed_tracks), (0, 0));
    }

    // Two new symlinks to an unwalked external file still describe one
    // physical track.
    let alias_a_root = temp.join("two/a-root");
    let alias_b_root = temp.join("two/b-root");
    std::fs::create_dir_all(&alias_a_root).unwrap();
    std::fs::create_dir_all(&alias_b_root).unwrap();
    let link_a = alias_a_root.join("song.wav");
    let link_b = alias_b_root.join("song.wav");
    symlink(&external_song, &link_a).unwrap();
    symlink(&external_song, &link_b).unwrap();
    for roots in [
        [alias_a_root.as_path(), alias_b_root.as_path()],
        [alias_b_root.as_path(), alias_a_root.as_path()],
    ] {
        let db = Database::open(":memory:").unwrap();
        let terminal = scan_roots(&db, &roots);
        assert_eq!(
            (
                terminal.total_files,
                terminal.processed_files,
                terminal.new_tracks,
            ),
            (2, 2, 1)
        );
        assert_eq!(
            db.get_all_file_paths().unwrap(),
            vec![link_a.to_string_lossy().into_owned()]
        );
        assert_eq!(scan_roots(&db, &roots).new_tracks, 0);
    }

    // A symlinked directory spelling plus a direct symlink file spelling
    // in one root must not admit two tracks for the same external file.
    let dir_alias_library = temp.join("dir-alias/library");
    std::fs::create_dir_all(&dir_alias_library).unwrap();
    let directory_link = dir_alias_library.join("linked-dir");
    let direct_alias = dir_alias_library.join("direct-alias.wav");
    symlink(external_song.parent().unwrap(), &directory_link).unwrap();
    symlink(&external_song, &direct_alias).unwrap();
    let db = Database::open(":memory:").unwrap();
    let terminal = scan_roots(&db, &[&dir_alias_library]);
    assert_eq!(
        (
            terminal.total_files,
            terminal.processed_files,
            terminal.new_tracks,
        ),
        (2, 2, 1)
    );
    assert_eq!(
        db.get_all_file_paths().unwrap(),
        vec![direct_alias.to_string_lossy().into_owned()]
    );
    assert_eq!(scan_roots(&db, &[&dir_alias_library]).new_tracks, 0);
}

#[cfg(unix)]
#[test]
fn suppressed_alias_is_readmitted_after_direct_root_removal() {
    use std::os::unix::fs::symlink;

    let temp = TestTempDir::new("viby-scan-readmit-alias");
    let target_root = temp.join("target-root");
    let alias_root = temp.join("alias-root");
    std::fs::create_dir_all(&target_root).unwrap();
    std::fs::create_dir_all(&alias_root).unwrap();
    let target = target_root.join("song.wav");
    let alias = alias_root.join("song.wav");
    write_valid_wav(&target);
    symlink(&target, &alias).unwrap();

    // A suppressed alias must become eligible when the direct path is no
    // longer under a registered root. Removal follows lexical coverage,
    // so the old direct track is removed rather than silently renamed.
    let db = Database::open(":memory:").unwrap();
    add_library_root(&db, &target_root);
    add_library_root(&db, &alias_root);
    assert_eq!(scan_registered_roots(&db).new_tracks, 1);
    let target_id = db
        .get_track_by_path(&target.to_string_lossy())
        .unwrap()
        .unwrap()
        .id;
    db.remove_library_folder(&target_root.to_string_lossy())
        .unwrap();
    assert!(db.get_track(&target_id).unwrap().is_none());
    assert_eq!(scan_registered_roots(&db).new_tracks, 1);
    let admitted_alias = db
        .get_track_by_path(&alias.to_string_lossy())
        .unwrap()
        .unwrap();
    assert_ne!(admitted_alias.id, target_id);
    assert_eq!(scan_registered_roots(&db).new_tracks, 0);
    assert_eq!(
        db.get_track_by_path(&alias.to_string_lossy())
            .unwrap()
            .unwrap()
            .id,
        admitted_alias.id
    );
}

#[cfg(unix)]
#[test]
fn legacy_alias_identity_and_relations_survive_when_direct_target_is_walked() {
    use crate::models::TrackEqOverride;
    use std::os::unix::fs::symlink;

    let temp = TestTempDir::new("viby-scan-legacy-alias");
    let target_root = temp.join("target-root");
    let alias_root = temp.join("alias-root");
    std::fs::create_dir_all(&target_root).unwrap();
    std::fs::create_dir_all(&alias_root).unwrap();
    let target = target_root.join("song.wav");
    let alias = alias_root.join("song.wav");
    write_valid_wav(&target);
    symlink(&target, &alias).unwrap();

    for roots in [
        [alias_root.as_path(), target_root.as_path()],
        [target_root.as_path(), alias_root.as_path()],
    ] {
        let db = Database::open(":memory:").unwrap();
        let legacy = track_for_path("legacy-alias", &alias);
        db.upsert_track(&legacy).unwrap();
        db.create_playlist(&crate::models::Playlist {
            id: "legacy-list".into(),
            name: "Legacy list".into(),
            track_count: 0,
            created_at: legacy.date_added.clone(),
            updated_at: legacy.date_added.clone(),
        })
        .unwrap();
        db.add_tracks_to_playlist("legacy-list", std::slice::from_ref(&legacy.id))
            .unwrap();
        db.record_play(&legacy.id).unwrap();
        db.save_track_eq_override(&TrackEqOverride {
            track_id: legacy.id.clone(),
            enabled: true,
            preamp_db: -2.0,
            gains: vec![0.0; 10],
            updated_at: legacy.date_added.clone(),
        })
        .unwrap();

        let terminal = scan_roots(&db, &roots);
        assert_eq!(
            (
                terminal.total_files,
                terminal.processed_files,
                terminal.new_tracks,
                terminal.changed_tracks,
                terminal.removed_tracks,
            ),
            (2, 2, 0, 0, 0)
        );
        assert_eq!(
            db.get_all_file_paths().unwrap(),
            vec![alias.to_string_lossy().into_owned()]
        );
        let stored = db.get_track(&legacy.id).unwrap().unwrap();
        assert_eq!(stored.file_path, alias.to_string_lossy());
        assert_eq!(stored.date_added, legacy.date_added);
        assert!(
            db.get_track_by_path(&target.to_string_lossy())
                .unwrap()
                .is_none()
        );
        assert_eq!(
            db.get_playlist_tracks("legacy-list").unwrap()[0].id,
            legacy.id
        );
        assert_eq!(db.get_recently_played(10).unwrap()[0].id, legacy.id);
        assert_eq!(
            db.get_track_eq_override(&legacy.id)
                .unwrap()
                .unwrap()
                .preamp_db,
            -2.0
        );
    }
}

#[cfg(unix)]
#[test]
fn duplicate_legacy_alias_rows_are_merged_without_losing_relations() {
    use crate::models::TrackEqOverride;
    use std::os::unix::fs::symlink;

    let temp = TestTempDir::new("viby-scan-duplicate-alias");
    let library = temp.join("library");
    std::fs::create_dir_all(&library).unwrap();
    let target = library.join("song.wav");
    let alias = library.join("alias.wav");
    write_valid_wav(&target);
    symlink(&target, &alias).unwrap();

    let db = Database::open(":memory:").unwrap();
    let target_track = track_for_path("legacy-target", &target);
    let alias_track = track_for_path("legacy-alias", &alias);
    db.upsert_track(&target_track).unwrap();
    db.upsert_track(&alias_track).unwrap();
    db.create_playlist(&crate::models::Playlist {
        id: "shared-list".into(),
        name: "Shared list".into(),
        track_count: 0,
        created_at: target_track.date_added.clone(),
        updated_at: target_track.date_added.clone(),
    })
    .unwrap();
    db.add_tracks_to_playlist(
        "shared-list",
        &[target_track.id.clone(), alias_track.id.clone()],
    )
    .unwrap();
    let entries_before: Vec<(String, u32)> = db
        .get_playlist_entries("shared-list")
        .unwrap()
        .into_iter()
        .map(|entry| (entry.id, entry.position))
        .collect();
    db.record_play(&alias_track.id).unwrap();
    db.save_track_eq_override(&TrackEqOverride {
        track_id: alias_track.id.clone(),
        enabled: true,
        preamp_db: -2.0,
        gains: vec![0.0; 10],
        updated_at: alias_track.date_added.clone(),
    })
    .unwrap();

    let terminal = scan_roots(&db, &[&library]);
    assert_eq!(
        (
            terminal.total_files,
            terminal.processed_files,
            terminal.new_tracks,
            terminal.changed_tracks,
            terminal.removed_tracks,
        ),
        (2, 2, 0, 0, 1)
    );
    assert_eq!(
        db.get_all_file_paths().unwrap(),
        vec![target.to_string_lossy().into_owned()]
    );
    assert!(db.get_track(&alias_track.id).unwrap().is_none());
    let survivor = db.get_track(&target_track.id).unwrap().unwrap();
    assert_eq!(survivor.file_path, target.to_string_lossy());
    let entries_after = db.get_playlist_entries("shared-list").unwrap();
    assert_eq!(entries_after.len(), entries_before.len());
    for (after, (entry_id, position)) in entries_after.iter().zip(entries_before) {
        assert_eq!(after.id, entry_id);
        assert_eq!(after.position, position);
        assert_eq!(after.track.id, target_track.id);
    }
    assert_eq!(db.get_recently_played(10).unwrap()[0].id, target_track.id);
    assert_eq!(
        db.get_track_eq_override(&target_track.id)
            .unwrap()
            .unwrap()
            .preamp_db,
        -2.0
    );
}

#[cfg(unix)]
#[test]
fn queued_play_history_for_duplicate_aliases_is_preserved_under_survivor() {
    use std::os::unix::fs::symlink;

    let temp = TestTempDir::new("viby-scan-history-alias");
    let library = temp.join("library");
    std::fs::create_dir_all(&library).unwrap();
    let target = library.join("song.wav");
    let alias = library.join("alias.wav");
    write_valid_wav(&target);
    symlink(&target, &alias).unwrap();

    let db = Database::open(temp.join("library.sqlite")).unwrap();
    let target_track = track_for_path("legacy-target", &target);
    let alias_track = track_for_path("legacy-alias", &alias);
    db.upsert_track(&target_track).unwrap();
    db.upsert_track(&alias_track).unwrap();
    let writer = Arc::new(PlayHistoryWriter::new(db.clone()).unwrap());

    // Hold the database writer so the queued duplicate play cannot insert
    // until reconciliation has installed the alias mapping in the worker.
    let (locked_tx, locked_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let lock_db = db.clone();
    let lock_thread = thread::spawn(move || {
        lock_db.with_writer_lock_for_test(|| {
            locked_tx.send(()).unwrap();
            release_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("test should release database writer");
        });
    });
    locked_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("test writer did not acquire database lock");
    writer
        .try_record_play("legacy-alias", "before-reconcile")
        .unwrap();

    let (hook_called_tx, hook_called_rx) = mpsc::channel();
    let scan_writer = Arc::clone(&writer);
    let alias_hook: AliasRemapHook = Arc::new(
        move |aliases: &HashMap<String, String>, _replacements: &HashMap<String, Track>| {
            hook_called_tx.send(()).unwrap();
            scan_writer.install_track_aliases(aliases).unwrap();
            Ok(AliasRemap::noop())
        },
    );
    let scan_db = db.clone();
    let scan_thread = thread::spawn(move || {
        let mut summary = ScanSummary::default();
        let outcome = tauri::async_runtime::block_on(scan_library_inner_with_folders_guarded(
            &scan_db,
            &mut summary,
            vec![library.to_string_lossy().into_owned()],
            None,
            Some(alias_hook),
            |_, _| {},
        ));
        finish_scan(&summary, outcome, |_, _| {}).unwrap()
    });

    hook_called_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("scan did not reach alias reconciliation");
    release_tx.send(()).unwrap();
    lock_thread.join().unwrap();
    let terminal = scan_thread.join().unwrap();

    assert_eq!(
        (
            terminal.new_tracks,
            terminal.changed_tracks,
            terminal.removed_tracks,
        ),
        (0, 0, 1)
    );
    assert!(db.get_track(&alias_track.id).unwrap().is_none());
    assert!(db.get_track(&target_track.id).unwrap().is_some());

    // A currently playing duplicate ID can still enqueue after the merge;
    // the installed mapping routes it to the surviving track as well.
    writer
        .try_record_play("legacy-alias", "after-reconcile")
        .unwrap();
    assert_eq!(
        writer.shutdown(),
        PlayHistoryShutdownOutcome::Completed {
            persisted_records: 2,
            failed_records: 0,
        }
    );
    let entries = db.play_history_entries_for_test().unwrap();
    assert_eq!(entries.len(), 2);
    assert!(
        entries
            .iter()
            .all(|(track_id, _)| track_id == "legacy-target")
    );
}

#[cfg(unix)]
#[test]
fn alias_hook_failure_aborts_reconciliation_without_deleting_duplicates() {
    use std::os::unix::fs::symlink;

    let temp = TestTempDir::new("viby-scan-hook-failure");
    let library = temp.join("library");
    std::fs::create_dir_all(&library).unwrap();
    let target = library.join("song.wav");
    let alias = library.join("alias.wav");
    write_valid_wav(&target);
    symlink(&target, &alias).unwrap();

    let db = Database::open(":memory:").unwrap();
    let target_track = track_for_path("legacy-target", &target);
    let alias_track = track_for_path("legacy-alias", &alias);
    db.upsert_track(&target_track).unwrap();
    db.upsert_track(&alias_track).unwrap();

    let hook_saw_alias = Arc::new(AtomicBool::new(false));
    let check = Arc::clone(&hook_saw_alias);
    let alias_hook: AliasRemapHook = Arc::new(move |aliases, _replacements| {
        if aliases.get("legacy-alias").map(String::as_str) == Some("legacy-target") {
            check.store(true, Ordering::SeqCst);
        }
        Err(AppError::Other("injected alias hook failure".to_string()))
    });
    let scan_db = db.clone();
    let outcome = thread::spawn(move || {
        let mut summary = ScanSummary::default();
        let outcome = tauri::async_runtime::block_on(scan_library_inner_with_folders_guarded(
            &scan_db,
            &mut summary,
            vec![library.to_string_lossy().into_owned()],
            None,
            Some(alias_hook),
            |_, _| {},
        ));
        finish_scan(&summary, outcome, |_, _| {})
    })
    .join()
    .unwrap();

    assert!(outcome.is_err());
    assert!(hook_saw_alias.load(Ordering::SeqCst));
    assert!(db.get_track(&target_track.id).unwrap().is_some());
    assert!(db.get_track(&alias_track.id).unwrap().is_some());
}

#[cfg(unix)]
#[test]
fn failed_merge_transaction_rolls_back_installed_aliases_and_keeps_duplicates() {
    use std::os::unix::fs::symlink;

    let temp = TestTempDir::new("viby-scan-merge-failure");
    let library = temp.join("library");
    std::fs::create_dir_all(&library).unwrap();
    let target = library.join("song.wav");
    let alias = library.join("alias.wav");
    write_valid_wav(&target);
    symlink(&target, &alias).unwrap();

    let db = Database::open(":memory:").unwrap();
    let target_track = track_for_path("legacy-target", &target);
    let alias_track = track_for_path("legacy-alias", &alias);
    db.upsert_track(&target_track).unwrap();
    db.upsert_track(&alias_track).unwrap();
    db.execute_batch_for_test(
        "CREATE TRIGGER reject_duplicate_delete
         BEFORE DELETE ON tracks WHEN OLD.id='legacy-alias'
         BEGIN SELECT RAISE(ABORT, 'injected reconciliation failure'); END;",
    )
    .unwrap();
    let writer = Arc::new(PlayHistoryWriter::new(db.clone()).unwrap());

    let hook_writer = Arc::clone(&writer);
    let alias_hook: AliasRemapHook = Arc::new(move |aliases, _replacements| {
        hook_writer.install_track_aliases(aliases).unwrap();
        let rollback_writer = Arc::clone(&hook_writer);
        let alias_keys: Vec<String> = aliases.keys().cloned().collect();
        Ok(AliasRemap::new(
            Box::new(|apply| apply().map(|merge| merge.removed_tracks)),
            Box::new(move || {
                rollback_writer.remove_track_aliases(&alias_keys).unwrap();
            }),
        ))
    });
    let scan_db = db.clone();
    let outcome = thread::spawn(move || {
        let mut summary = ScanSummary::default();
        let outcome = tauri::async_runtime::block_on(scan_library_inner_with_folders_guarded(
            &scan_db,
            &mut summary,
            vec![library.to_string_lossy().into_owned()],
            None,
            Some(alias_hook),
            |_, _| {},
        ));
        finish_scan(&summary, outcome, |_, _| {})
    })
    .join()
    .unwrap();

    assert!(outcome.is_err());
    assert!(db.get_track(&target_track.id).unwrap().is_some());
    assert!(db.get_track(&alias_track.id).unwrap().is_some());

    writer
        .try_record_play("legacy-alias", "after-failed-merge")
        .unwrap();
    assert_eq!(
        writer.shutdown(),
        PlayHistoryShutdownOutcome::Completed {
            persisted_records: 1,
            failed_records: 0,
        }
    );
    let entries = db.play_history_entries_for_test().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].0, "legacy-alias");
}

#[cfg(unix)]
#[test]
fn legacy_symlink_spelling_keeps_id_across_scan_and_root_removal_orders() {
    use std::os::unix::fs::symlink;

    let temp = TestTempDir::new("viby-scan-alias-roots");
    let parent = temp.join("parent");
    let child = parent.join("child");
    let alias = parent.join("alias");
    std::fs::create_dir_all(&child).unwrap();
    symlink(&child, &alias).unwrap();
    let target_file = child.join("song.wav");
    let alias_file = alias.join("song.wav");
    write_valid_wav(&target_file);
    assert_eq!(
        alias_file.canonicalize().unwrap(),
        target_file.canonicalize().unwrap()
    );
    let parent_root = parent.to_string_lossy().into_owned();
    let child_root = child.to_string_lossy().into_owned();
    let alias_root = alias.to_string_lossy().into_owned();

    for parent_removed_first in [false, true] {
        let db = Database::open(":memory:").unwrap();
        for root in [&parent, &child, &alias] {
            add_library_root(&db, root);
        }
        let mut linked = track_for_path("legacy-alias", &alias_file);
        // Force metadata refresh on the legacy entry on the first scan.
        linked.file_size = 0;
        db.upsert_track(&linked).unwrap();

        let terminal = scan_registered_roots(&db);
        assert_eq!(
            (
                terminal.total_files,
                terminal.processed_files,
                terminal.new_tracks,
                terminal.changed_tracks,
                terminal.removed_tracks,
            ),
            (2, 2, 0, 1, 0)
        );
        let stored = db.get_track(&linked.id).unwrap().unwrap();
        assert_eq!(stored.file_path, alias_file.to_string_lossy());
        assert_eq!(stored.date_added, linked.date_added);
        assert_eq!(
            db.get_all_file_paths().unwrap(),
            vec![alias_file.to_string_lossy().into_owned()]
        );

        // Removing the legacy alias registration does not delete the alias
        // entry while the parent still covers its spelling.
        db.remove_library_folder(&alias_root).unwrap();
        assert!(db.get_track(&linked.id).unwrap().is_some());
        if parent_removed_first {
            // No remaining root covers the alias spelling. Once the root
            // removal drops the alias entry, the remaining direct root
            // admits a fresh track for the target spelling.
            db.remove_library_folder(&parent_root).unwrap();
            assert!(db.get_track(&linked.id).unwrap().is_none());
            let terminal = scan_registered_roots(&db);
            assert_eq!((terminal.new_tracks, terminal.removed_tracks), (1, 0));
            let admitted = db
                .get_track_by_path(&target_file.to_string_lossy())
                .unwrap()
                .unwrap();
            assert_ne!(admitted.id, linked.id);
            db.remove_library_folder(&child_root).unwrap();
        } else {
            db.remove_library_folder(&child_root).unwrap();
            let terminal = scan_registered_roots(&db);
            assert_eq!(
                (
                    terminal.new_tracks,
                    terminal.changed_tracks,
                    terminal.removed_tracks,
                ),
                (0, 0, 0)
            );
            assert_eq!(
                db.get_all_file_paths().unwrap(),
                vec![alias_file.to_string_lossy().into_owned()]
            );
            db.remove_library_folder(&parent_root).unwrap();
        }
        assert!(db.get_all_file_paths().unwrap().is_empty());
    }
}

#[test]
fn case_only_rename_preserves_track_id_and_relations() {
    use crate::models::TrackEqOverride;
    let temp = TestTempDir::new("viby-scan-case-rename");
    let root = temp.join("library");
    std::fs::create_dir_all(&root).unwrap();
    let a = root.join("song.wav");
    let b = root.join("Song.wav");
    write_valid_wav(&a);
    let db = Database::open(":memory:").unwrap();
    scan_roots(&db, &[&root]);
    let old = db.get_track_by_path(a.to_str().unwrap()).unwrap().unwrap();
    db.create_playlist(&crate::models::Playlist {
        id: "list".into(),
        name: "List".into(),
        track_count: 0,
        created_at: old.date_added.clone(),
        updated_at: old.date_added.clone(),
    })
    .unwrap();
    db.add_tracks_to_playlist("list", std::slice::from_ref(&old.id))
        .unwrap();
    db.record_play(&old.id).unwrap();
    db.save_track_eq_override(&TrackEqOverride {
        track_id: old.id.clone(),
        enabled: true,
        preamp_db: -2.0,
        gains: vec![0.0; 10],
        updated_at: old.date_added.clone(),
    })
    .unwrap();
    std::fs::rename(&a, &b).unwrap();
    if !a.exists() || a.canonicalize().unwrap() != b.canonicalize().unwrap() {
        eprintln!("Skipped on case-sensitive volume");
        return;
    }
    for _ in 1..=2 {
        let result = scan_roots(&db, &[&root]);
        assert_eq!((result.new_tracks, result.removed_tracks), (0, 0));
        assert!(db.get_track(&old.id).unwrap().is_some());
        assert_eq!(db.get_playlist_entries("list").unwrap().len(), 1);
        assert_eq!(db.play_history_entries_for_test().unwrap().len(), 1);
        assert!(db.get_track_eq_override(&old.id).unwrap().is_some());
    }
    assert!(db.get_track(&old.id).unwrap().is_some());
    assert_eq!(db.get_playlist_entries("list").unwrap().len(), 1);
    assert_eq!(db.play_history_entries_for_test().unwrap().len(), 1);
    assert!(db.get_track_eq_override(&old.id).unwrap().is_some());

    // A genuine content change after the case-only rename must still be
    // picked up: the discovered spelling pairs with the existing row by
    // canonical target, so its fingerprint is checked against that row.
    use std::io::Write;
    std::fs::OpenOptions::new()
        .append(true)
        .open(&b)
        .unwrap()
        .write_all(&[0; 64])
        .unwrap();
    let changed = scan_roots(&db, &[&root]);
    assert_eq!(
        (
            changed.new_tracks,
            changed.changed_tracks,
            changed.removed_tracks
        ),
        (0, 1, 0),
        "edited WAV after case-only rename"
    );
    let stored = db.get_track(&old.id).unwrap().unwrap();
    assert_eq!(stored.file_path, old.file_path);
    assert_eq!(db.get_playlist_entries("list").unwrap().len(), 1);
    assert_eq!(db.play_history_entries_for_test().unwrap().len(), 1);
    assert!(db.get_track_eq_override(&old.id).unwrap().is_some());

    // The fingerprint update is persisted, so an immediate rescan is stable.
    let rescanned = scan_roots(&db, &[&root]);
    assert_eq!(
        (
            rescanned.new_tracks,
            rescanned.changed_tracks,
            rescanned.removed_tracks
        ),
        (0, 0, 0)
    );
    assert!(db.get_track(&old.id).unwrap().is_some());
    assert_eq!(db.get_playlist_entries("list").unwrap().len(), 1);
    assert_eq!(db.play_history_entries_for_test().unwrap().len(), 1);
    assert!(db.get_track_eq_override(&old.id).unwrap().is_some());
}

#[test]
fn true_deletion_still_prunes_track_and_relations() {
    use crate::models::TrackEqOverride;
    let temp = TestTempDir::new("viby-scan-true-deletion");
    let root = temp.join("library");
    std::fs::create_dir_all(&root).unwrap();
    let keep = root.join("keep.wav");
    let a = root.join("song.wav");
    write_valid_wav(&keep);
    write_valid_wav(&a);
    let db = Database::open(":memory:").unwrap();
    scan_roots(&db, &[&root]);
    let old = db.get_track_by_path(a.to_str().unwrap()).unwrap().unwrap();
    db.create_playlist(&crate::models::Playlist {
        id: "delete-list".into(),
        name: "Delete list".into(),
        track_count: 0,
        created_at: old.date_added.clone(),
        updated_at: old.date_added.clone(),
    })
    .unwrap();
    db.add_tracks_to_playlist("delete-list", std::slice::from_ref(&old.id))
        .unwrap();
    db.record_play(&old.id).unwrap();
    db.save_track_eq_override(&TrackEqOverride {
        track_id: old.id.clone(),
        enabled: true,
        preamp_db: -2.0,
        gains: vec![0.0; 10],
        updated_at: old.date_added.clone(),
    })
    .unwrap();

    std::fs::remove_file(&a).unwrap();
    let result = scan_roots(&db, &[&root]);

    assert_eq!((result.new_tracks, result.removed_tracks), (0, 1));
    assert!(db.get_track(&old.id).unwrap().is_none());
    assert_eq!(db.get_playlist_entries("delete-list").unwrap().len(), 0);
    assert_eq!(db.play_history_entries_for_test().unwrap().len(), 0);
    assert!(db.get_track_eq_override(&old.id).unwrap().is_none());
    assert!(
        db.get_track_by_path(keep.to_str().unwrap())
            .unwrap()
            .is_some()
    );
}

#[test]
fn identical_rescan_is_stable() {
    use crate::models::TrackEqOverride;
    let temp = TestTempDir::new("viby-scan-identical-rescan");
    let root = temp.join("library");
    std::fs::create_dir_all(&root).unwrap();
    let a = root.join("song.wav");
    write_valid_wav(&a);
    let db = Database::open(":memory:").unwrap();
    scan_roots(&db, &[&root]);
    let old = db.get_track_by_path(a.to_str().unwrap()).unwrap().unwrap();
    db.create_playlist(&crate::models::Playlist {
        id: "stable-list".into(),
        name: "Stable list".into(),
        track_count: 0,
        created_at: old.date_added.clone(),
        updated_at: old.date_added.clone(),
    })
    .unwrap();
    db.add_tracks_to_playlist("stable-list", std::slice::from_ref(&old.id))
        .unwrap();
    db.record_play(&old.id).unwrap();
    db.save_track_eq_override(&TrackEqOverride {
        track_id: old.id.clone(),
        enabled: true,
        preamp_db: -2.0,
        gains: vec![0.0; 10],
        updated_at: old.date_added.clone(),
    })
    .unwrap();

    for _ in 1..=2 {
        let result = scan_roots(&db, &[&root]);
        assert_eq!(
            (
                result.new_tracks,
                result.changed_tracks,
                result.removed_tracks
            ),
            (0, 0, 0)
        );
        let stored = db.get_track(&old.id).unwrap().unwrap();
        assert_eq!(stored.id, old.id);
        assert_eq!(stored.file_path, old.file_path);
        assert_eq!(db.get_playlist_entries("stable-list").unwrap().len(), 1);
        assert_eq!(db.play_history_entries_for_test().unwrap().len(), 1);
        assert!(db.get_track_eq_override(&old.id).unwrap().is_some());
    }
}

#[test]
fn shared_alias_rollback_runs_once_across_commit_failure_and_remap_cleanup() {
    let calls = Arc::new(AtomicUsize::new(0));
    let callback_calls = Arc::clone(&calls);
    let rollback = super::super::idempotent_rollback(move || {
        callback_calls.fetch_add(1, Ordering::SeqCst);
    });
    let for_commit = Arc::clone(&rollback);
    let for_remap = Arc::clone(&rollback);
    let remap = AliasRemap::new(
        Box::new(move |_apply| {
            for_commit();
            Err(AppError::Other("injected merge failure".to_string()))
        }),
        Box::new(move || for_remap()),
    );
    let result = remap.commit(|| {
        Ok(crate::library::database::DuplicateAliasMerge {
            removed_tracks: 0,
            replacements: HashMap::new(),
        })
    });
    assert!(result.is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}
