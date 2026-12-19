use super::*;

fn write_valid_wav(path: &std::path::Path) {
    let sample_rate = 8_000u32;
    let data = vec![128u8; 800];
    let mut wav = Vec::with_capacity(44 + data.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36u32 + data.len() as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&8u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
    wav.extend_from_slice(&data);
    std::fs::write(path, wav).unwrap();
}

#[test]
fn open_audio_files_rejects_stale_merged_duplicate_without_overwriting_reconciled_state() {
    use crate::audio::player::AudioPlayer;
    use crate::library::database::Database;
    use crate::library::path_identity::CanonicalTargetCache;
    use crate::playback::metadata_refresh::test_support::reconcile_playback_tracks_after_commit_for_tests;
    use crate::playback::queue::{PlaybackQueue, QueueState};
    use crate::playback::transition::lock_playback_transition;
    use crate::playback::transition::test_support::serialize_playback_transition_test;
    use std::sync::Mutex;

    let _serial = serialize_playback_transition_test();
    let directory = std::env::temp_dir().join(format!("viby-open-stale-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(directory.join("nested")).expect("create temp directory");
    let directory = directory.canonicalize().expect("canonical temp directory");
    let target = directory.join("song.wav");
    write_valid_wav(&target);
    let alias_path = directory.join("nested").join("..").join("song.wav");

    let db = Database::open(":memory:").expect("open library database");
    let mut survivor = sample_track("survivor");
    survivor.title = "Survivor title".to_string();
    survivor.file_path = target.to_string_lossy().into_owned();
    survivor.date_added = "2024-01-01T00:00:00Z".to_string();
    let mut duplicate = sample_track("duplicate");
    duplicate.title = "Duplicate title".to_string();
    duplicate.file_path = alias_path.to_string_lossy().into_owned();
    duplicate.date_added = "2024-02-01T00:00:00Z".to_string();
    duplicate.replaygain_track_gain = Some(-5.0);
    duplicate.replaygain_track_peak = Some(0.8);
    duplicate.normalization_source = Some("replaygain".to_string());
    duplicate.file_modified_unix = Some(20);
    db.upsert_track(&survivor).expect("seed survivor");
    db.upsert_track(&duplicate).expect("seed duplicate");
    let mut cache = CanonicalTargetCache::default();
    let plan = db
        .plan_duplicate_alias_reconciliation(&mut cache)
        .expect("plan reconciliation");
    let replacements = plan.replacements();
    assert_eq!(replacements[&duplicate.id].id, survivor.id);

    let (player, _commands) = AudioPlayer::new_for_test();
    player.seed_current_track_for_tests(duplicate.clone(), 4.0);
    let queue = QueueState(Mutex::new(PlaybackQueue::new()));
    queue.0.lock().expect("queue lock").add(duplicate.clone());

    db.apply_duplicate_alias_reconciliation(&plan)
        .expect("commit merge");
    reconcile_playback_tracks_after_commit_for_tests(&player, &queue, &replacements)
        .expect("reconcile live playback");
    assert_eq!(
        player.get_state().current_track.expect("current").id,
        survivor.id
    );

    let prepared_source =
        crate::audio::decoder::open_track(&target.to_string_lossy()).expect("open wav");
    let transition = lock_playback_transition().expect("transition lock");
    let tickets = PlaybackTransitionTickets::default();
    let ticket = tickets.issue_play();
    let result = load_prepared_open_audio_locked(
        &db,
        &player,
        &queue,
        &duplicate.file_path,
        prepared_source,
        vec![(duplicate.clone(), true)],
        &tickets,
        ticket,
    );
    drop(transition);

    assert!(matches!(
        result,
        Err(AppError::Other(message)) if message.contains("retry playback")
    ));
    let current = player.get_state().current_track.expect("current track");
    assert_eq!(current.id, survivor.id);
    assert_eq!(current.normalization_source.as_deref(), Some("replaygain"));
    let tracks = queue.0.lock().expect("queue lock").get_tracks().to_vec();
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].id, survivor.id);
    assert_eq!(
        tracks[0].normalization_source.as_deref(),
        Some("replaygain")
    );
    std::fs::remove_dir_all(directory).expect("remove temp directory");
}

#[test]
fn open_audio_files_revalidates_selected_tracks_under_transition_lock() {
    use crate::audio::player::AudioPlayer;
    use crate::library::database::Database;
    use crate::playback::queue::{PlaybackQueue, QueueState};
    use crate::playback::transition::lock_playback_transition;
    use crate::playback::transition::test_support::serialize_playback_transition_test;
    use std::sync::Mutex;

    let _serial = serialize_playback_transition_test();
    let directory =
        std::env::temp_dir().join(format!("viby-open-revalidate-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&directory).expect("create temp directory");
    let directory = directory.canonicalize().expect("canonical temp directory");
    let target = directory.join("song.wav");
    write_valid_wav(&target);

    let db = Database::open(":memory:").expect("open library database");
    let mut prepared = sample_track("track");
    prepared.title = "Old title".to_string();
    prepared.file_path = target.to_string_lossy().into_owned();
    db.upsert_track(&prepared).expect("seed old row");
    let mut fresh = prepared.clone();
    fresh.title = "Fresh title".to_string();
    fresh.normalization_source = Some("replaygain".to_string());
    fresh.replaygain_track_gain = Some(-3.0);
    db.upsert_track(&fresh)
        .expect("update row during preparation");

    let (player, _commands) = AudioPlayer::new_for_test();
    let queue = QueueState(Mutex::new(PlaybackQueue::new()));
    {
        let mut q = queue.0.lock().expect("queue lock");
        q.add(prepared.clone());
    }
    let prepared_path = target.to_string_lossy().into_owned();
    let prepared_source = crate::audio::decoder::open_track(&prepared_path).expect("open wav");
    let transition = lock_playback_transition().expect("transition lock");
    let tickets = PlaybackTransitionTickets::default();
    let ticket = tickets.issue_play();
    let (payload, played_id) = load_prepared_open_audio_locked(
        &db,
        &player,
        &queue,
        &prepared_path,
        prepared_source,
        vec![(prepared, true)],
        &tickets,
        ticket,
    )
    .expect("fresh row is loaded")
    .expect("current ticket commits");
    drop(transition);

    assert_eq!(played_id.as_deref(), Some("track"));
    assert_eq!(payload.tracks.len(), 1);
    assert_eq!(payload.tracks[0].title, "Fresh title");
    assert_eq!(
        payload.tracks[0].normalization_source.as_deref(),
        Some("replaygain")
    );
    let current = player.get_state().current_track.expect("current track");
    assert_eq!(current.title, "Fresh title");
    assert_eq!(current.replaygain_track_gain, Some(-3.0));
    assert_eq!(
        queue
            .0
            .lock()
            .expect("queue lock")
            .current()
            .map(|t| t.title.as_str()),
        Some("Fresh title")
    );
    std::fs::remove_dir_all(directory).expect("remove temp directory");
}
