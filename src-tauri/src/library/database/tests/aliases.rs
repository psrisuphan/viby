use super::*;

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
    assert!(db.cached_track_eq_override(&alias_track.id).is_none());
    let cached = db
        .cached_track_eq_profile(&target_track.id)
        .expect("merged survivor profile is mirrored");
    assert_eq!(cached.enabled, merged_override.enabled);
    assert_eq!(cached.preamp_db, merged_override.preamp_db);
    assert_eq!(cached.gains_db, [2.0; 10]);
    let cached_override = db
        .cached_track_eq_override(&target_track.id)
        .expect("merged survivor override is mirrored");
    assert_eq!(cached_override.track_id, merged_override.track_id);
    assert_eq!(cached_override.enabled, merged_override.enabled);
    assert_eq!(cached_override.preamp_db, merged_override.preamp_db);
    assert_eq!(cached_override.gains, merged_override.gains);
    assert_eq!(cached_override.updated_at, merged_override.updated_at);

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
    db.update_track_normalization(&alias_track, -8.5, 0.75, "analysis")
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
    db.update_track_normalization(&alias_track, -8.5, 0.75, "analysis")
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

#[test]
fn pass2_new_tag_wins_over_pending_analysis() {
    let db = Database::open(":memory:").unwrap();
    let mut track = sample_track("track", "/music/a.wav");
    db.upsert_track(&track).unwrap();
    let snapshot = db.get_tracks_missing_normalization().unwrap().remove(0);
    track.file_modified_unix = Some(1_704_067_210);
    track.replaygain_track_gain = Some(-8.0);
    track.normalization_source = Some("replaygain".into());
    db.upsert_track(&track).unwrap();
    let updated = db
        .update_track_normalization(&snapshot, 3.0, 0.5, "analysis")
        .unwrap();
    assert!(!updated);
    assert_eq!(
        db.get_track(&track.id)
            .unwrap()
            .unwrap()
            .replaygain_track_gain,
        Some(-8.0)
    );
}

#[test]
fn normalization_writeback_applies_for_an_unchanged_snapshot() {
    let db = Database::open(":memory:").unwrap();
    let track = sample_track("track", "/music/a.wav");
    db.upsert_track(&track).unwrap();
    let snapshot = db.get_tracks_missing_normalization().unwrap().remove(0);

    let updated = db
        .update_track_normalization(&snapshot, 3.0, 0.5, "analysis")
        .unwrap();

    assert!(updated);
    let stored = db.get_track(&track.id).unwrap().unwrap();
    assert_eq!(stored.replaygain_track_gain, Some(3.0));
    assert_eq!(stored.replaygain_track_peak, Some(0.5));
    assert_eq!(stored.normalization_source.as_deref(), Some("analysis"));
}

#[test]
fn normalization_writeback_skips_a_changed_fingerprint_without_a_gain() {
    let db = Database::open(":memory:").unwrap();
    let mut track = sample_track("track", "/music/a.wav");
    db.upsert_track(&track).unwrap();
    let snapshot = db.get_tracks_missing_normalization().unwrap().remove(0);

    // A rescan touched the file (same size, newer fingerprint) but found
    // no tag gain: the pending analysis result is for the old file bytes.
    track.file_modified_unix = Some(1_704_067_210);
    db.upsert_track(&track).unwrap();

    let updated = db
        .update_track_normalization(&snapshot, 3.0, 0.5, "analysis")
        .unwrap();

    assert!(!updated);
    assert_eq!(
        db.get_track(&track.id)
            .unwrap()
            .unwrap()
            .replaygain_track_gain,
        None
    );
}

#[test]
fn normalization_writeback_reports_a_deleted_row_as_not_updated() {
    let db = Database::open(":memory:").unwrap();
    let track = sample_track("track", "/music/a.wav");
    db.upsert_track(&track).unwrap();
    let snapshot = db.get_tracks_missing_normalization().unwrap().remove(0);
    db.execute_batch_for_test("DELETE FROM tracks WHERE id='track'")
        .unwrap();

    let updated = db
        .update_track_normalization(&snapshot, 3.0, 0.5, "analysis")
        .unwrap();

    assert!(!updated);
    assert!(db.get_track(&track.id).unwrap().is_none());
}
