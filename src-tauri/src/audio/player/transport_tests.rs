use super::*;

fn track(id: &str, duration_secs: f64) -> Track {
    Track {
        id: id.into(),
        title: id.into(),
        artist: "Artist".into(),
        album: "Album".into(),
        album_artist: "Artist".into(),
        genre: String::new(),
        year: None,
        track_number: None,
        disc_number: None,
        duration_secs,
        file_path: format!("/music/{id}.flac"),
        file_size: 0,
        replaygain_track_gain: None,
        replaygain_track_peak: None,
        normalization_source: None,
        file_modified_unix: None,
        date_added: "2024-01-01T00:00:00Z".into(),
    }
}

fn player_with_current_track() -> (AudioPlayer, mpsc::Receiver<AudioCommand>) {
    let (player, commands) = AudioPlayer::new_for_test();
    let current = track("current", 180.0);
    {
        // Seed a snapshot as if the worker had already opened this track.
        let mut state = player.inner.lock().expect("player state lock");
        state.current_path = Some(current.file_path.clone());
        state.duration_secs = current.duration_secs;
        state.current_track = Some(current);
        state.is_playing = true;
        state.position_secs = 12.5;
        state.progress_generation = 4;
        state.progress_sequence = 9;
    }
    (player, commands)
}

fn assert_current_snapshot(player: &AudioPlayer, is_playing: bool) {
    let state = player.get_state();
    assert_eq!(state.is_playing, is_playing);
    assert_eq!(player.is_playing(), is_playing);
    assert_eq!(
        state.current_track.as_ref().map(|t| t.id.as_str()),
        Some("current")
    );
    assert_eq!(state.position_secs, 12.5);
    assert_eq!(state.duration_secs, 180.0);
    assert_eq!(state.progress_generation, 4);
    assert_eq!(state.progress_sequence, 9);
}

#[test]
fn load_dispatches_request_and_updates_pending_track_snapshot() {
    let (player, commands) = player_with_current_track();
    {
        let mut state = player.inner.lock().expect("player state lock");
        let queued = track("queued", 120.0);
        state.is_playing = false;
        state.queued_path = Some(queued.file_path.clone());
        state.queued_track = Some(queued);
    }
    let replacement = track("replacement", 95.5);
    let path = "/resolved/replacement.flac";

    player.load_track(path, replacement).expect("queue load");

    // Only the worker changes playback status; the selected track is already visible.
    let state = player.get_state();
    assert!(!state.is_playing);
    assert_eq!(
        state.current_track.as_ref().map(|t| t.id.as_str()),
        Some("replacement")
    );
    assert_eq!(state.position_secs, 0.0);
    assert_eq!(state.duration_secs, 95.5);
    assert_eq!(state.progress_generation, 5);
    assert_eq!(state.progress_sequence, 10);
    {
        let inner = player.inner.lock().expect("player state lock");
        assert!(inner.queued_track.is_none());
        assert!(inner.queued_path.is_none());
    }

    let AudioCommand::LoadTrack(request) = commands.try_recv().expect("load command") else {
        panic!("expected LoadTrack");
    };
    assert_eq!(request.path, path);
    assert_eq!(request.track.id, "replacement");
    assert_eq!(request.track.file_path, "/music/replacement.flac");
    assert!(request.prepared_source.is_none());
    assert!(request.track_eq_override.is_none());
    assert!(matches!(
        commands.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    drop(commands); // No worker is present to acknowledge shutdown.
}

#[test]
fn load_rejected_by_disconnected_channel_preserves_current_snapshot() {
    let (player, commands) = player_with_current_track();
    drop(commands);

    assert!(
        player
            .load_track("/music/replacement.flac", track("replacement", 95.5))
            .is_err()
    );

    assert_current_snapshot(&player, true);
}

#[test]
fn seek_forwards_requested_position_without_updating_snapshot() {
    let (player, commands) = player_with_current_track();
    // Only the worker bounds the request to the track duration.
    let target = 240.25;

    player.seek(target);

    assert_current_snapshot(&player, true);
    assert!(matches!(commands.try_recv(), Ok(AudioCommand::Seek(position)) if position == target));
    assert!(matches!(
        commands.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    drop(commands);
}

#[test]
fn pause_resume_and_stop_dispatch_in_order_without_updating_snapshot() {
    let (player, commands) = player_with_current_track();

    player.pause();
    assert_current_snapshot(&player, true);

    // Seed a paused snapshot so an eager resume cannot pass unnoticed.
    player.inner.lock().expect("player state lock").is_playing = false;
    player.resume();
    assert_current_snapshot(&player, false);

    player.inner.lock().expect("player state lock").is_playing = true;
    player.stop();
    assert_current_snapshot(&player, true);

    assert!(matches!(commands.try_recv(), Ok(AudioCommand::Pause)));
    assert!(matches!(commands.try_recv(), Ok(AudioCommand::Resume)));
    assert!(matches!(commands.try_recv(), Ok(AudioCommand::Stop)));
    assert!(matches!(
        commands.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    drop(commands);
}
