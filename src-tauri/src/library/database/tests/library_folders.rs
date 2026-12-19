use super::*;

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
    assert!(path_is_same_or_within("/music", "/music"));
    assert!(path_is_same_or_within("/music/", "/music"));
    assert!(path_is_same_or_within("/music/", "/music//song.mp3"));
    assert!(path_is_same_or_within("/music", "/music\\song.mp3"));
    assert!(path_is_same_or_within("C:\\Music", "C:\\Music/song.mp3"));
    assert!(path_is_same_or_within("C:", "C:/Music/song.mp3"));
    assert!(!path_is_same_or_within("/music", "/musicalbum/song.mp3"));
    assert!(!path_is_same_or_within("", "/music/song.mp3"));
    assert!(!path_is_same_or_within("/", "\\music"));
    assert!(!path_is_same_or_within("\\", "/music"));
}

#[test]
fn indexed_lexical_roots_match_containment_helper_on_edge_cases() {
    let roots = ["/music/", "C:\\Music\\", "/", "relative", "", "\\"];
    let indexed = LexicalPathRoots::new(roots);
    let candidates = [
        "/music/album/song.mp3",
        "/music",
        "/music-old/song.mp3",
        "C:\\Music\\album\\song.mp3",
        "C:/Music/song.mp3",
        "C:\\Music-old\\song.mp3",
        "relative/song.mp3",
        "relative-old/song.mp3",
        "/other",
        "\\other",
        "",
        "/",
        "\\",
        "C:",
    ];
    for candidate in candidates {
        let expected = roots
            .iter()
            .any(|root| path_is_same_or_within(root, candidate));
        assert_eq!(
            indexed.contains(candidate),
            expected,
            "containment mismatch for candidate {candidate:?}"
        );
    }
}

#[test]
fn cannot_remove_an_unregistered_library_folder() {
    let db = open_in_memory();
    db.upsert_track(&sample_track("track", "/music/song.mp3"))
        .unwrap();

    assert!(db.remove_library_folder("/music").is_err());
    assert!(db.get_track("track").unwrap().is_some());
}
