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

#[cfg(unix)]
fn seed_indexed_track_with_eq_override(
    db: &Database,
    id: &str,
    stored_path: &std::path::Path,
    preamp_db: f32,
) -> Track {
    let mut track = sample_track(id);
    track.file_path = stored_path.to_string_lossy().into_owned();
    db.upsert_track(&track).expect("seed indexed track");
    db.save_track_eq_override(&TrackEqOverride {
        track_id: id.to_string(),
        enabled: true,
        preamp_db,
        gains: vec![0.25; 10],
        updated_at: "2024-01-01T00:00:00Z".to_string(),
    })
    .expect("save EQ override");
    track
}

#[cfg(unix)]
fn resolve_indexed_for_open(db: &Database, input: &std::path::Path) -> Option<Track> {
    let canonical = input.canonicalize().expect("open input exists");
    let mut lookup = OpenedFileLookup::new(db);
    lookup
        .find_indexed(input, &canonical)
        .expect("resolve indexed track")
}

#[cfg(unix)]
#[test]
fn opening_canonical_target_resolves_symlink_file_track_and_applies_eq_override() {
    use crate::audio::player::{AudioCommand, AudioPlayer};
    use crate::library::scanner;
    use crate::playback::queue::{PlaybackQueue, QueueState};
    use std::os::unix::fs::symlink;
    use std::sync::Mutex;

    let _serial = serialize_playback_transition_test();
    let temp = std::env::temp_dir().join(format!("viby-open-external-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(temp.join("external")).expect("create external directory");
    std::fs::create_dir_all(temp.join("library")).expect("create library directory");
    let directory = temp.canonicalize().expect("canonical temp directory");
    let external_song = directory.join("external").join("song.wav");
    write_valid_wav(&external_song);
    let alias = directory.join("library").join("song.wav");
    symlink(&external_song, &alias).expect("create symlink file");

    // Scanning the library root stores the lexical symlink path.
    let scanned = scanner::scan_directory(&directory.join("library").to_string_lossy())
        .expect("scan library root");
    assert_eq!(scanned, vec![alias.to_string_lossy().into_owned()]);

    let db = Database::open(":memory:").expect("open library database");
    let indexed = seed_indexed_track_with_eq_override(&db, "indexed-external", &alias, -4.0);

    let canonical_target = external_song.canonicalize().expect("canonical target");
    assert_ne!(canonical_target, alias);
    let resolved = resolve_indexed_for_open(&db, &canonical_target).expect("indexed alias track");
    assert_eq!(resolved.id, indexed.id);
    assert_eq!(resolved.file_path, alias.to_string_lossy().into_owned());
    assert_eq!(
        crate::playback::support::track_eq_override_for_play(&db, &resolved.id)
            .map(|eq_override| eq_override.preamp_db),
        Some(-4.0)
    );

    let (player, commands) = AudioPlayer::new_for_test();
    let queue = QueueState(Mutex::new(PlaybackQueue::new()));
    let tickets = PlaybackTransitionTickets::default();
    let ticket = tickets.issue_play();
    let mut applied = None;
    run_latest_prepare_and_apply_with_tickets(
        &tickets,
        ticket,
        || {
            db.wait_for_track_rows_idle();
            let epoch = db.track_rows_epoch();
            let mut lookup = OpenedFileLookup::new(&db);
            let track = lookup
                .find_indexed(&canonical_target, &canonical_target)?
                .ok_or_else(|| AppError::Other("expected indexed track".to_string()))?;
            let prepared_path = track.file_path.clone();
            let prepared_source =
                crate::audio::decoder::open_track(&prepared_path).map_err(AppError::Other)?;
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

    let (payload, played_id) = applied.expect("opened track is applied");
    assert_eq!(played_id.as_deref(), Some(indexed.id.as_str()));
    assert_eq!(payload.tracks.len(), 1);
    assert_eq!(payload.tracks[0].id, indexed.id);
    assert_eq!(
        payload.tracks[0].file_path,
        alias.to_string_lossy().into_owned()
    );
    let current = player.get_state().current_track.expect("current track");
    assert_eq!(current.id, indexed.id);

    let AudioCommand::LoadTrack(request) = commands.try_recv().expect("enqueued load") else {
        panic!("expected a load command");
    };
    assert_eq!(request.track.id, indexed.id);
    assert_eq!(request.path, alias.to_string_lossy().into_owned());
    let eq_override = request
        .track_eq_override
        .expect("indexed EQ override applies");
    assert!(eq_override.enabled);
    assert_eq!(eq_override.track_id, indexed.id);
    assert_eq!(eq_override.preamp_db, -4.0);

    std::fs::remove_dir_all(directory).expect("remove temp directory");
}

#[cfg(unix)]
#[test]
fn opening_lexical_symlink_dir_path_resolves_indexed_track() {
    use crate::library::scanner;
    use std::os::unix::fs::symlink;

    let temp = std::env::temp_dir().join(format!("viby-open-symlink-dir-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(temp.join("external")).expect("create external directory");
    std::fs::create_dir_all(temp.join("library")).expect("create library directory");
    let directory = temp.canonicalize().expect("canonical temp directory");
    let external_song = directory.join("external").join("song.wav");
    write_valid_wav(&external_song);
    let linked_dir = directory.join("library").join("linked-dir");
    symlink(directory.join("external"), &linked_dir).expect("create symlink directory");
    let stored_lexical = linked_dir.join("song.wav");

    // Scanning through the symlinked directory stores its lexical path.
    let scanned = scanner::scan_directory(&directory.join("library").to_string_lossy())
        .expect("scan library root");
    assert_eq!(scanned, vec![stored_lexical.to_string_lossy().into_owned()]);

    let db = Database::open(":memory:").expect("open library database");
    let indexed =
        seed_indexed_track_with_eq_override(&db, "indexed-dir-alias", &stored_lexical, -2.0);

    // The direct lexical open still resolves the scanned track.
    let resolved_lexical =
        resolve_indexed_for_open(&db, &stored_lexical).expect("indexed lexical track");
    assert_eq!(resolved_lexical.id, indexed.id);
    assert_eq!(
        resolved_lexical.file_path,
        stored_lexical.to_string_lossy().into_owned()
    );
    assert_eq!(
        crate::playback::support::track_eq_override_for_play(&db, &resolved_lexical.id)
            .map(|eq_override| eq_override.preamp_db),
        Some(-2.0)
    );

    // Opening the real target resolves the same track via canonical alias.
    let resolved_canonical =
        resolve_indexed_for_open(&db, &external_song).expect("indexed alias track");
    assert_eq!(resolved_canonical.id, indexed.id);
    assert_eq!(
        resolved_canonical.file_path,
        stored_lexical.to_string_lossy().into_owned()
    );

    // An existing but unindexed file stays on the temporary-track path.
    let unindexed = directory.join("external").join("other.wav");
    write_valid_wav(&unindexed);
    assert!(resolve_indexed_for_open(&db, &unindexed).is_none());

    std::fs::remove_dir_all(directory).expect("remove temp directory");
}

#[cfg(unix)]
#[test]
fn opening_target_with_duplicate_alias_tracks_picks_preferred_alias() {
    use std::os::unix::fs::symlink;

    let temp = std::env::temp_dir().join(format!("viby-open-duplicate-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(temp.join("external")).expect("create external directory");
    std::fs::create_dir_all(temp.join("library")).expect("create library directory");
    let directory = temp.canonicalize().expect("canonical temp directory");
    let external_song = directory.join("external").join("song.wav");
    write_valid_wav(&external_song);
    let alias_a = directory.join("library").join("a-alias.wav");
    let alias_z = directory.join("library").join("z-alias.wav");
    symlink(&external_song, &alias_a).expect("create first symlink alias");
    symlink(&external_song, &alias_z).expect("create second symlink alias");

    let db = Database::open(":memory:").expect("open library database");
    // Legacy duplicate rows for one physical file, as scan admission or
    // reconciliation would collapse to a single preferred spelling.
    seed_indexed_track_with_eq_override(&db, "alias-a", &alias_a, -1.0);
    seed_indexed_track_with_eq_override(&db, "alias-z", &alias_z, -2.0);

    // Neither the lexical nor the canonical spelling is stored, so the
    // alias fallback picks the preferred (lexicographically smallest, as
    // no direct spelling is stored) alias deterministically.
    let resolved = resolve_indexed_for_open(&db, &external_song).expect("indexed alias track");
    assert_eq!(resolved.id, "alias-a");
    assert_eq!(resolved.file_path, alias_a.to_string_lossy().into_owned());

    // Opening a stored lexical spelling directly keeps that identity.
    let resolved_z = resolve_indexed_for_open(&db, &alias_z).expect("indexed lexical track");
    assert_eq!(resolved_z.id, "alias-z");
    assert_eq!(resolved_z.file_path, alias_z.to_string_lossy().into_owned());

    // An already-canonical, directly indexed file keeps the fast path.
    let direct_song = directory.join("external").join("other.wav");
    write_valid_wav(&direct_song);
    let direct_canonical = direct_song.canonicalize().expect("canonical direct song");
    let direct = seed_indexed_track_with_eq_override(&db, "direct", &direct_canonical, -3.0);
    let resolved_direct =
        resolve_indexed_for_open(&db, &direct_canonical).expect("indexed direct track");
    assert_eq!(resolved_direct.id, direct.id);
    assert_eq!(
        resolved_direct.file_path,
        direct_canonical.to_string_lossy().into_owned()
    );

    std::fs::remove_dir_all(directory).expect("remove temp directory");
}

#[cfg(unix)]
#[test]
fn opened_indexed_symlink_to_extensionless_destination_is_included() {
    use crate::library::scanner;
    use std::os::unix::fs::symlink;

    let temp =
        std::env::temp_dir().join(format!("viby-open-extensionless-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(temp.join("storage")).expect("create storage directory");
    std::fs::create_dir_all(temp.join("library")).expect("create library directory");
    let directory = temp.canonicalize().expect("canonical temp directory");
    // Real WAV bytes at a destination with no audio extension.
    let destination = directory.join("storage").join("object");
    write_valid_wav(&destination);
    let alias = directory.join("library").join("song.wav");
    symlink(&destination, &alias).expect("create symlink file");
    let duplicate_alias = directory.join("library").join("song-duplicate.wav");
    symlink(&destination, &duplicate_alias).expect("create duplicate symlink file");

    assert!(scanner::is_audio_file(&alias));
    assert!(!scanner::is_audio_file(&destination));

    // The scanner admits the walked link by its link name.
    let scanned = scanner::scan_directory(&directory.join("library").to_string_lossy())
        .expect("scan library root");
    assert!(scanned.contains(&alias.to_string_lossy().into_owned()));

    let db = Database::open(":memory:").expect("open library database");
    let mut indexed = sample_track("extensionless-destination");
    indexed.file_path = alias.to_string_lossy().into_owned();
    db.upsert_track(&indexed).expect("seed indexed track");

    // Through the opened-files gate: the indexed lookup succeeds before the
    // canonical destination extension is considered, and the duplicate
    // canonical target is deduped.
    let resolved =
        resolve_opened_files(&db, &[alias.clone(), duplicate_alias]).expect("resolve opened files");
    assert_eq!(resolved.len(), 1);
    let (track, indexed_flag) = &resolved[0];
    assert!(*indexed_flag);
    assert_eq!(track.id, indexed.id);
    assert_eq!(track.file_path, alias.to_string_lossy().into_owned());

    std::fs::remove_dir_all(directory).expect("remove temp directory");
}

#[cfg(unix)]
#[test]
fn opened_unindexed_symlink_to_extensionless_destination_is_excluded() {
    use crate::library::scanner;
    use std::os::unix::fs::symlink;

    let temp = std::env::temp_dir().join(format!("viby-open-unindexed-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(temp.join("storage")).expect("create storage directory");
    std::fs::create_dir_all(temp.join("library")).expect("create library directory");
    let directory = temp.canonicalize().expect("canonical temp directory");
    let destination = directory.join("storage").join("object");
    write_valid_wav(&destination);
    let alias = directory.join("library").join("song.wav");
    symlink(&destination, &alias).expect("create symlink file");

    // Scanner admission alone must not open an unindexed file: without an
    // indexed track, the canonical destination still needs an audio
    // extension before the metadata-extraction fallback runs.
    let scanned = scanner::scan_directory(&directory.join("library").to_string_lossy())
        .expect("scan library root");
    assert_eq!(scanned, vec![alias.to_string_lossy().into_owned()]);

    let db = Database::open(":memory:").expect("open library database");
    let resolved = resolve_opened_files(&db, &[alias]).expect("resolve opened files");
    assert!(resolved.is_empty());

    std::fs::remove_dir_all(directory).expect("remove temp directory");
}
