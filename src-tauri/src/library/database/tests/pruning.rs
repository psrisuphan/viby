use super::*;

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
        .remove_missing_tracks_from_scanned_roots(
            &[(root_string, scan.audio_files)],
            &[],
            &[],
            &HashSet::new(),
        )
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
    let root = std::env::temp_dir().join(format!("viby-nested-offline-{}", uuid::Uuid::new_v4()));
    let unregistered_mount = root.join("offline-unregistered");
    let registered_mount = root.join("offline-registered");
    std::fs::create_dir_all(&unregistered_mount).unwrap();
    std::fs::create_dir_all(&registered_mount).unwrap();
    let present_path = root.join("present.mp3");
    std::fs::write(&present_path, b"present").unwrap();

    let unregistered_path = unregistered_mount.join("song.mp3");
    let registered_path = registered_mount.join("song.mp3");
    let unregistered = sample_track("offline-unregistered", unregistered_path.to_str().unwrap());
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
    let parent_scan = crate::library::scanner::scan_directory_with_subtrees(&root_string).unwrap();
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
            &HashSet::new(),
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
            &HashSet::new(),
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

    let unavailable = std::env::temp_dir().join(format!("viby-offline-{}", uuid::Uuid::new_v4()));
    assert!(crate::library::scanner::scan_directory(unavailable.to_str().unwrap()).is_err());
    assert_eq!(
        db.remove_missing_tracks_from_scanned_roots(&[], &[], &[], &HashSet::new())
            .unwrap(),
        0
    );
    assert_eq!(
        db.remove_missing_tracks_from_scanned_roots(
            &[("/offline/music".to_string(), Vec::new())],
            &[],
            &[],
            &HashSet::new(),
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
        .remove_missing_tracks_from_scanned_roots(
            &scanned_roots,
            &[],
            &failed_roots,
            &HashSet::new(),
        )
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
            &HashSet::new(),
        )
        .is_err()
    );
    assert!(db.get_track("first").unwrap().is_some());
    assert!(db.get_track("second").unwrap().is_some());
}
