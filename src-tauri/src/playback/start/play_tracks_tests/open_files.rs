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
fn alias_merge_during_preparation_retries_without_overwriting_reconciled_state() {
    use crate::audio::player::AudioPlayer;
    use crate::library::database::Database;
    use crate::library::path_identity::CanonicalTargetCache;
    use crate::playback::metadata_refresh::test_support::reconcile_playback_tracks_after_commit_for_tests;
    use crate::playback::queue::{PlaybackQueue, QueueState};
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

    let tickets = PlaybackTransitionTickets::default();
    let ticket = tickets.issue_play();
    let mut prepare_attempts = 0usize;
    let mut apply_called = false;
    let result: Result<Option<()>, AppError> = run_latest_prepare_and_apply_with_tickets(
        &tickets,
        ticket,
        || {
            prepare_attempts += 1;
            if prepare_attempts == 1 {
                db.wait_for_track_rows_idle();
                let epoch = db.track_rows_epoch();
                let stale = db
                    .get_track(&duplicate.id)
                    .map_err(AppError::from)?
                    .expect("duplicate row before merge");
                db.apply_duplicate_alias_reconciliation(&plan)
                    .map_err(AppError::from)?;
                reconcile_playback_tracks_after_commit_for_tests(&player, &queue, &replacements)
                    .expect("reconcile live playback");
                assert_eq!(
                    player.get_state().current_track.expect("current").id,
                    survivor.id
                );
                Ok((epoch, stale))
            } else {
                let epoch = db.track_rows_epoch();
                match db.get_track(&duplicate.id).map_err(AppError::from)? {
                    Some(track) => Ok((epoch, track)),
                    None => Err(AppError::Other(
                        "Track changed while audio was being prepared; retry playback".to_string(),
                    )),
                }
            }
        },
        |(epoch, _)| db.track_rows_epoch_is_stable(*epoch),
        |_| {
            apply_called = true;
            Ok(())
        },
    );

    assert!(matches!(
        result,
        Err(AppError::Other(message)) if message.contains("retry playback")
    ));
    assert_eq!(prepare_attempts, 2);
    assert!(!apply_called);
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
fn open_audio_files_retries_after_track_rows_change_during_preparation() {
    use crate::audio::player::AudioPlayer;
    use crate::library::database::Database;
    use crate::playback::queue::{PlaybackQueue, QueueState};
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

    let (player, _commands) = AudioPlayer::new_for_test();
    let queue = QueueState(Mutex::new(PlaybackQueue::new()));
    {
        let mut q = queue.0.lock().expect("queue lock");
        q.add(prepared.clone());
    }
    let tickets = PlaybackTransitionTickets::default();
    let ticket = tickets.issue_play();
    let mut prepare_attempts = 0usize;
    let mut applied = None;
    run_latest_prepare_and_apply_with_tickets(
        &tickets,
        ticket,
        || {
            prepare_attempts += 1;
            db.wait_for_track_rows_idle();
            let epoch = db.track_rows_epoch();
            let track = db
                .get_track("track")
                .map_err(AppError::from)?
                .expect("seeded track");
            let prepared_path = track.file_path.clone();
            let prepared_source =
                crate::audio::decoder::open_track(&prepared_path).map_err(AppError::Other)?;
            if prepare_attempts == 1 {
                db.upsert_track(&fresh)
                    .expect("update row during preparation");
            }
            Ok((epoch, prepared_path, prepared_source, track))
        },
        |(epoch, _, _, _)| db.track_rows_epoch_is_stable(*epoch),
        |(_, prepared_path, prepared_source, track)| {
            let Some(result) = load_prepared_open_audio_locked(
                &db,
                &player,
                &queue,
                &prepared_path,
                prepared_source,
                vec![(track, true)],
                &tickets,
                ticket,
            )?
            else {
                return Ok(());
            };
            applied = Some(result);
            Ok(())
        },
    )
    .expect("transition should complete")
    .expect("current ticket commits");

    assert_eq!(prepare_attempts, 2);
    let (payload, played_id) = applied.expect("fresh row is applied");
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
