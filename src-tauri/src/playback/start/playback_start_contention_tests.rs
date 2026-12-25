use super::prepare_playback_track;
use crate::audio::player::{AudioCommand, AudioPlayer};
use crate::library::database::Database;
use crate::library::play_history::PlayHistoryWriter;
use crate::models::{Track, TrackEqOverride};
use std::sync::{Arc, mpsc};
use std::time::Duration;

fn sample_track() -> Track {
    Track {
        id: "queued".to_string(),
        title: "Track queued".to_string(),
        artist: "Test Artist".to_string(),
        album: "Test Album".to_string(),
        album_artist: "Test Artist".to_string(),
        genre: "Rock".to_string(),
        year: Some(2024),
        track_number: Some(1),
        disc_number: Some(1),
        duration_secs: 200.0,
        file_path: "/music/queued.flac".to_string(),
        file_size: 2048,
        replaygain_track_gain: None,
        replaygain_track_peak: None,
        normalization_source: None,
        file_modified_unix: None,
        date_added: "2024-01-01T00:00:00Z".to_string(),
    }
}

#[test]
fn playback_start_and_seek_progress_while_scan_writer_is_held_then_flush_history() {
    let base =
        std::env::temp_dir().join(format!("viby-playback-contention-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&base).unwrap();
    let database = Database::open(base.join("library.sqlite")).unwrap();
    let track = sample_track();
    database.upsert_track(&track).unwrap();
    database
        .save_track_eq_override(&TrackEqOverride {
            track_id: track.id.clone(),
            enabled: true,
            preamp_db: -1.0,
            gains: vec![0.0; 10],
            updated_at: "2024-01-01T00:00:00Z".to_string(),
        })
        .unwrap();

    let history = Arc::new(PlayHistoryWriter::new(database.clone()).unwrap());
    let (player, audio_commands) = AudioPlayer::new_for_test();
    let player = Arc::new(player);

    let (writer_locked_tx, writer_locked_rx) = mpsc::channel();
    let (release_writer_tx, release_writer_rx) = mpsc::channel();
    let writer_database = database.clone();
    let scan_writer = std::thread::spawn(move || {
        writer_database.with_writer_lock_for_test(|| {
            writer_locked_tx.send(()).unwrap();
            release_writer_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("test should release the scan writer");
        });
    });
    writer_locked_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("scan writer did not acquire the lock");

    let (playback_done_tx, playback_done_rx) = mpsc::channel();
    let playback_database = database.clone();
    let playback_history = Arc::clone(&history);
    let playback_player = Arc::clone(&player);
    let playback_track = track.clone();
    let playback = std::thread::spawn(move || {
        let result = prepare_playback_track(&playback_database, &playback_track.id)
            .and_then(|prepared| {
                assert_eq!(prepared.track.file_path, playback_track.file_path);
                let eq_override = playback_database
                    .get_track_eq_override(&playback_track.id)
                    .map_err(crate::error::AppError::from)?;
                playback_player
                    .load_track_with_eq_override(
                        &prepared.track.file_path,
                        prepared.track.clone(),
                        eq_override,
                        crate::playback::transition::PlaybackTransitionTicket::INITIAL,
                        false,
                    )
                    .map_err(crate::error::AppError::Other)?;
                playback_player.seek(37.0);
                playback_history
                    .try_record_play(&playback_track.id, "play_track")
                    .map_err(|error| crate::error::AppError::Other(error.to_string()))?;
                Ok::<_, crate::error::AppError>(playback_track.id)
            })
            .map_err(|error| error.to_string());
        let _ = playback_done_tx.send(result);
    });

    let started_before_writer_release = playback_done_rx
        .recv_timeout(Duration::from_millis(500))
        .ok()
        .and_then(Result::ok)
        .is_some_and(|id| id == track.id);
    let commands: Vec<_> = audio_commands.try_iter().collect();
    let load_was_sent = commands.iter().any(|command| {
        matches!(command, AudioCommand::LoadTrack(request)
            if request.path == track.file_path && request.track.id == track.id)
    });
    let seek_was_sent = commands
        .iter()
        .any(|command| matches!(command, AudioCommand::Seek { position_secs, .. } if *position_secs == 37.0));

    release_writer_tx.send(()).unwrap();
    scan_writer.join().unwrap();
    playback.join().unwrap();
    history.flush_for_test();
    let recorded = database
        .get_recently_played(10)
        .unwrap()
        .into_iter()
        .map(|track| track.id)
        .collect::<Vec<_>>();
    let history = Arc::try_unwrap(history).ok().unwrap();
    history.shutdown();
    drop(player);
    drop(database);
    std::fs::remove_dir_all(base).unwrap();

    assert!(
        started_before_writer_release,
        "playback preparation waited for the scan DB writer"
    );
    assert!(
        load_was_sent,
        "audio start command was not sent before release"
    );
    assert!(seek_was_sent, "seek command was not sent before release");
    assert_eq!(recorded, ["queued"]);
}
