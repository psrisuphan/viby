mod shutdown;
mod transport;

use crate::audio::eq::{BAND_COUNT, EqParams, TrackEqProfile};
use crate::audio::session::normalized_seek_position;
use crate::integrations::media::prune_artwork_files;
use crate::models::Track;
use crate::playback::preferences::{PlaybackPreferences, PlaybackPreferencesStore};

use super::playback_progress_due;
use super::{
    AudioCommand, AudioPlayer, AudioPlayerInner, LoadId, PAUSED_AUDIO_RELEASE_DELAY, TrackedMutex,
    advance_progress_generation, apply_volume_command, apply_volume_transition,
    audio_command_timeout, audio_output_should_release, clear_playback_if_owned,
    default_playback_state, media_progress_due, refresh_track_metadata_in_state, toggle_mute_state,
    update_command_media_controls,
};
use crate::playback::transition::PlaybackTransitionTicket;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

impl LoadId {
    pub(crate) const fn new(value: u64) -> Self {
        Self(value)
    }
}

impl AudioPlayer {
    /// Build a player whose command queue is drained by the test rather than an audio thread.
    pub(crate) fn new_without_audio_thread(
        preferences: &PlaybackPreferencesStore,
    ) -> (Self, mpsc::Receiver<AudioCommand>) {
        let (tx, rx) = mpsc::channel::<AudioCommand>();
        (Self::with_command_sender(tx, &preferences.snapshot()), rx)
    }

    pub(crate) fn new_for_test() -> (Self, mpsc::Receiver<AudioCommand>) {
        let (tx, rx) = mpsc::channel::<AudioCommand>();
        (
            Self::with_command_sender(tx, &PlaybackPreferences::default()),
            rx,
        )
    }

    /// Place a track in the current slot as if it had been loaded and paused at `position_secs`.
    pub(crate) fn seed_current_track_for_tests(&self, track: Track, position_secs: f64) {
        let mut state = self.inner.lock().expect("state lock");
        state.current_path = Some(track.file_path.clone());
        state.current_track = Some(track);
        state.position_secs = position_secs;
    }

    /// Place a track in the preloaded next slot.
    pub(crate) fn seed_queued_track_for_tests(&self, track: Track) {
        let mut state = self.inner.lock().expect("state lock");
        state.queued_path = Some(track.file_path.clone());
        state.queued_track = Some(track);
    }

    pub(crate) fn seed_playing_state_for_tests(&self, is_playing: bool) {
        let mut state = self.inner.lock().expect("state lock");
        state.is_playing = is_playing;
    }

    pub(crate) fn with_inner_for_tests<R>(
        &self,
        f: impl FnOnce(&TrackedMutex<AudioPlayerInner>) -> R,
    ) -> R {
        f(&self.inner)
    }

    /// Advance progress state as a seek does without changing track slots.
    pub(crate) fn record_seek_progress_for_tests(&self, position_secs: f64) {
        let mut state = self.inner.lock().expect("state lock");
        state.position_secs = position_secs;
        advance_progress_generation(&mut state);
    }

    pub(crate) fn track_paths_for_tests(&self) -> (Option<String>, Option<String>) {
        self.inner
            .lock()
            .map(|state| (state.current_path.clone(), state.queued_path.clone()))
            .unwrap_or((None, None))
    }

    pub(crate) fn seed_active_track_eq_for_tests(&self, track: Track, eq: Arc<EqParams>) {
        let mut state = self.inner.lock().expect("state lock");
        state.current_track = Some(track);
        state.active_track_eq = Some(eq);
    }

    /// Load and play a track using a test command queue.
    pub(crate) fn load_track(&self, path: &str, track: Track) -> Result<(), String> {
        self.enqueue_track(
            path,
            track,
            None,
            None,
            PlaybackTransitionTicket::INITIAL,
            false,
        )
    }
}

pub(crate) fn test_track(id: &str, duration_secs: f64) -> Track {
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

fn make_track(id: &str, title: &str) -> Track {
    Track {
        id: id.to_string(),
        title: title.to_string(),
        artist: "Artist".to_string(),
        album: "Album".to_string(),
        album_artist: "Artist".to_string(),
        genre: "Genre".to_string(),
        year: Some(2024),
        track_number: Some(1),
        disc_number: Some(1),
        duration_secs: 180.0,
        file_path: format!("/music/{id}.mp3"),
        file_size: 1024,
        replaygain_track_gain: None,
        replaygain_track_peak: None,
        normalization_source: None,
        file_modified_unix: None,
        date_added: "2024-01-01T00:00:00Z".to_string(),
    }
}

#[test]
fn command_state_clear_is_queued_for_the_metadata_worker() {
    let stopped = default_playback_state();
    let mut playback_updates = 0;
    let mut metadata_updates = Vec::new();
    update_command_media_controls(
        &stopped,
        |_| playback_updates += 1,
        |track| metadata_updates.push(track),
    );
    assert_eq!(playback_updates, 1);
    assert_eq!(metadata_updates.len(), 1);
    assert!(metadata_updates[0].is_none());

    let mut playing = stopped;
    playing.is_playing = true;
    playing.current_track = Some(make_track("track-1", "Title"));
    let mut playback_updates = 0;
    let mut metadata_updates = 0;
    update_command_media_controls(
        &playing,
        |_| playback_updates += 1,
        |_| metadata_updates += 1,
    );
    assert_eq!(playback_updates, 1);
    assert_eq!(metadata_updates, 0);
}

#[test]
fn media_progress_is_immediate_for_state_changes_and_throttled_otherwise() {
    let now = Instant::now();
    assert!(media_progress_due(Some(now), now, true));
    assert!(!media_progress_due(
        Some(now),
        now + Duration::from_millis(999),
        false
    ));
    assert!(media_progress_due(
        Some(now),
        now + Duration::from_secs(1),
        false
    ));
}

#[test]
fn frontend_playback_progress_is_limited_to_ten_hertz_while_playing() {
    let last = Instant::now();
    assert!(!playback_progress_due(
        last,
        last + Duration::from_millis(99),
        true
    ));
    assert!(playback_progress_due(
        last,
        last + Duration::from_millis(100),
        true
    ));
    assert!(!playback_progress_due(
        last,
        last + Duration::from_secs(1),
        false
    ));
}

#[test]
fn audio_thread_polls_while_playing_and_times_out_a_long_pause() {
    let now = Instant::now();
    assert_eq!(audio_command_timeout(false, None, now), None);
    assert_eq!(
        audio_command_timeout(true, None, now),
        Some(Duration::from_millis(50))
    );
    assert_eq!(
        audio_command_timeout(false, Some(now), now),
        Some(PAUSED_AUDIO_RELEASE_DELAY)
    );
    assert_eq!(
        audio_command_timeout(false, Some(now - PAUSED_AUDIO_RELEASE_DELAY), now),
        Some(Duration::ZERO)
    );
}

#[test]
fn media_artwork_disk_cache_is_bounded() {
    let dir = std::env::temp_dir().join(format!("viby-artwork-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for index in 0..4 {
        std::fs::write(dir.join(format!("{index}.jpg")), [index]).unwrap();
    }

    let keep = dir.join("3.jpg");
    prune_artwork_files(&dir, &keep, 2, u64::MAX);

    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
    prune_artwork_files(&dir, &keep, usize::MAX, 1);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn audio_output_is_kept_for_pause_but_released_for_stop_or_track_end() {
    assert!(!audio_output_should_release(true, false));
    assert!(audio_output_should_release(false, false));
    assert!(audio_output_should_release(true, true));
}

#[test]
fn seek_position_is_finite_and_bounded_by_duration() {
    assert_eq!(normalized_seek_position(-1.0, 120.0), Some(0.0));
    assert_eq!(normalized_seek_position(42.0, 120.0), Some(42.0));
    assert_eq!(normalized_seek_position(180.0, 120.0), Some(120.0));
    assert_eq!(normalized_seek_position(f64::NAN, 120.0), None);
    assert_eq!(normalized_seek_position(f64::MAX, 120.0), Some(120.0));
    assert_eq!(normalized_seek_position(f64::MAX, f64::MAX), None);
    assert_eq!(normalized_seek_position(1.0, f64::INFINITY), None);
}

#[test]
fn failed_load_resets_player_state_to_stopped() {
    let mut state = AudioPlayerInner {
        load_id: LoadId::INITIAL,
        is_playing: true,
        current_track: None,
        current_path: Some("/music/broken.flac".into()),
        pending_load: None,
        queued_track: None,
        active_track_eq: Some(Arc::new(EqParams::new())),
        queued_track_eq: Some(Arc::new(EqParams::new())),
        queued_path: Some("/music/next.flac".into()),
        position_secs: 12.0,
        duration_secs: 180.0,
        progress_generation: 0,
        track_revision: 0,
        progress_sequence: 0,
        volume: 0.5,
        is_muted: false,
        previous_volume: 0.5,
        sample_rate: 96_000,
        channels: 6,
        bits_per_sample: Some(24),
        queued_sample_rate: Some(44_100),
        queued_channels: Some(2),
        queued_bits_per_sample: Some(16),
        output_sample_rate: Some(48_000),
        output_channels: Some(2),
        output_sample_format: Some("f32".into()),
        output_fallback_reason: None,
        seek_position_offset: 3.0,
        sink_baseline_secs: 1.5,
        seek_guard_until: Some(Instant::now()),
    };

    assert!(!clear_playback_if_owned(&mut state, LoadId::new(1)));
    assert_eq!(state.current_path.as_deref(), Some("/music/broken.flac"));
    assert!(state.is_playing);
    assert!(clear_playback_if_owned(&mut state, LoadId::INITIAL));

    assert!(!state.is_playing);
    assert!(state.current_track.is_none());
    assert_eq!(state.current_path, None);
    assert!(state.queued_track.is_none());
    assert!(state.active_track_eq.is_none());
    assert!(state.queued_track_eq.is_none());
    assert_eq!(state.queued_path, None);
    assert_eq!(state.position_secs, 0.0);
    assert_eq!(state.duration_secs, 0.0);
    assert_eq!(state.sample_rate, 48_000);
    assert_eq!(state.channels, 2);
    assert_eq!(state.bits_per_sample, None);
    assert_eq!(state.seek_position_offset, 0.0);
    assert!(state.seek_guard_until.is_none());
    assert_eq!(state.sink_baseline_secs, 0.0);
    assert_eq!(state.queued_sample_rate, None);
    assert_eq!(state.queued_channels, None);
    assert_eq!(state.queued_bits_per_sample, None);
    assert_eq!(state.output_sample_rate, None);
    assert_eq!(state.output_channels, None);
    assert_eq!(state.output_sample_format, None);
    assert_eq!(state.volume, 0.5);
}

#[test]
fn cleared_or_failed_session_audio_path_matches_global_eq() {
    use crate::audio::eq::PEQ_BAND_COUNT;
    use crate::audio::player::playback_state_from_inner;

    let global = Arc::new(EqParams::new());
    global.set_peq(true, 2.0, [(true, 0, 1000.0, 1.0, 1.0); PEQ_BAND_COUNT]);
    let track_eq = Arc::new(EqParams::for_track(Arc::clone(&global)));
    track_eq.set_track_override(Some(TrackEqProfile::new(false, -3.0, [1.0; BAND_COUNT])));
    let mut state = crate::audio::player::initial_inner_state(&PlaybackPreferences::default());
    state.current_track = Some(make_track("active", "Active"));
    state.active_track_eq = Some(Arc::clone(&track_eq));

    let active = playback_state_from_inner(&state, state.active_eq_params(&global));
    assert!(!active.audio_path.dsp_enabled);
    assert_eq!(active.audio_path.eq_mode, "graphic");

    let load_id = state.load_id;
    assert!(clear_playback_if_owned(&mut state, load_id));
    let cleared = playback_state_from_inner(&state, state.active_eq_params(&global));
    assert_eq!(cleared.audio_path.status, "idle");
    assert!(cleared.audio_path.dsp_enabled);
    assert_eq!(cleared.audio_path.eq_mode, "parametric");
}

#[test]
fn track_eq_edits_require_the_active_track_and_follow_an_identical_queued_track() {
    let (player, _queue) = AudioPlayer::new_for_test();
    let active_eq = Arc::new(EqParams::new());
    let queued_eq = Arc::new(EqParams::new());
    {
        let mut state = player.inner.lock().expect("state lock");
        state.current_track = Some(make_track("active", "Active"));
        state.active_track_eq = Some(Arc::clone(&active_eq));
        state.queued_track = Some(make_track("other", "Other"));
        state.queued_track_eq = Some(Arc::clone(&queued_eq));
    }

    let stale = player.apply_current_track_eq_profile(
        "other",
        Some(TrackEqProfile::new(true, 4.0, [1.0; BAND_COUNT])),
    );
    assert!(stale.is_err());
    assert!(!queued_eq.snapshot().enabled);

    // Persistence-style update is a no-op on runtime params for a target
    // that is neither active nor preloaded.
    assert!(
        !player
            .apply_track_eq_profile(
                "unrelated",
                Some(TrackEqProfile::new(true, 4.0, [1.0; BAND_COUNT])),
            )
            .expect("inactive update")
    );
    assert!(!queued_eq.snapshot().enabled);

    player
        .apply_current_track_eq_profile(
            "active",
            Some(TrackEqProfile::new(true, 2.0, [1.0; BAND_COUNT])),
        )
        .expect("active track edit");
    assert!(active_eq.snapshot().enabled);
    assert!(!queued_eq.snapshot().enabled);

    {
        let mut state = player.inner.lock().expect("state lock");
        state.queued_track = Some(make_track("active", "Active again"));
    }
    player
        .apply_current_track_eq_profile(
            "active",
            Some(TrackEqProfile::new(false, 4.0, [-2.0; BAND_COUNT])),
        )
        .expect("active and queued edit");
    assert_eq!(active_eq.snapshot().preamp_db, 4.0);
    assert_eq!(queued_eq.snapshot().preamp_db, 4.0);
    assert!(!active_eq.snapshot().enabled);
    assert!(!queued_eq.snapshot().enabled);
}

#[test]
fn track_eq_persistence_updates_preloaded_next_track_even_while_another_track_is_active() {
    let (player, _queue) = AudioPlayer::new_for_test();
    let global = Arc::new(EqParams::new());
    global.set(true, 5.0, [0.5; BAND_COUNT]);
    let active_eq = Arc::new(EqParams::for_track(Arc::clone(&global)));
    let queued_eq = Arc::new(EqParams::for_track(Arc::clone(&global)));
    {
        let mut state = player.inner.lock().expect("state lock");
        state.current_track = Some(make_track("active", "Active"));
        state.active_track_eq = Some(Arc::clone(&active_eq));
        state.queued_track = Some(make_track("next", "Next"));
        state.queued_track_eq = Some(Arc::clone(&queued_eq));
    }

    assert!(
        !player
            .apply_track_eq_profile(
                "next",
                Some(TrackEqProfile::new(false, -2.0, [1.0; BAND_COUNT])),
            )
            .expect("save preloaded override")
    );
    let active_snapshot = active_eq.snapshot();
    assert!(active_snapshot.enabled);
    assert_eq!(active_snapshot.preamp_db, 5.0);
    let queued_snapshot = queued_eq.snapshot();
    assert!(!queued_snapshot.enabled);
    assert_eq!(queued_snapshot.preamp_db, -2.0);
    assert_eq!(queued_snapshot.gains_db, [1.0; BAND_COUNT]);

    assert!(
        !player
            .apply_track_eq_profile("next", None)
            .expect("delete preloaded override")
    );
    let restored = queued_eq.snapshot();
    assert!(restored.enabled);
    assert_eq!(restored.preamp_db, 5.0);
    assert_eq!(restored.gains_db, [0.5; BAND_COUNT]);
}

#[test]
fn track_eq_update_checks_target_identity_after_lock_handoff() {
    let (player, _queue) = AudioPlayer::new_for_test();
    let active_eq = Arc::new(EqParams::new());
    {
        let mut state = player.inner.lock().expect("state lock");
        state.current_track = Some(make_track("active", "Active"));
        state.active_track_eq = Some(Arc::clone(&active_eq));
    }
    // Simulate a track change after a save was prepared but before its
    // runtime update: the new active track must not receive old settings.
    {
        let mut state = player.inner.lock().expect("state lock");
        state.current_track = Some(make_track("next", "Next"));
        state.active_track_eq = Some(Arc::new(EqParams::new()));
    }
    assert!(
        !player
            .apply_track_eq_profile(
                "active",
                Some(TrackEqProfile::new(true, 6.0, [3.0; BAND_COUNT])),
            )
            .expect("stale save update")
    );
    assert!(!active_eq.snapshot().enabled);
    let state = player.inner.lock().expect("state lock");
    assert!(
        !state
            .active_track_eq
            .as_deref()
            .expect("next active eq")
            .snapshot()
            .enabled
    );
}

#[test]
fn volume_state_preserves_previous_level_and_restores_after_mute() {
    let mut state = AudioPlayerInner {
        load_id: LoadId::INITIAL,
        is_playing: false,
        current_track: None,
        current_path: None,
        pending_load: None,
        queued_track: None,
        active_track_eq: None,
        queued_track_eq: None,
        queued_path: None,
        position_secs: 0.0,
        duration_secs: 0.0,
        progress_generation: 0,
        track_revision: 0,
        progress_sequence: 0,
        volume: 0.5,
        is_muted: false,
        previous_volume: 0.5,
        sample_rate: 48_000,
        channels: 2,
        bits_per_sample: None,
        queued_sample_rate: None,
        queued_channels: None,
        queued_bits_per_sample: None,
        output_sample_rate: None,
        output_channels: None,
        output_sample_format: None,
        output_fallback_reason: None,
        seek_position_offset: 0.0,
        sink_baseline_secs: 0.0,
        seek_guard_until: None,
    };

    assert_eq!(toggle_mute_state(&mut state), 0.0);
    assert!(state.is_muted);
    assert_eq!(state.volume, 0.0);
    assert_eq!(state.previous_volume, 0.5);

    assert_eq!(toggle_mute_state(&mut state), 0.5);
    assert!(!state.is_muted);
    assert_eq!(state.volume, 0.5);
    assert_eq!(state.previous_volume, 0.5);

    let queued_commands = [
        AudioCommand::SetVolume(0.3),
        AudioCommand::ToggleMute,
        AudioCommand::ToggleMute,
    ];
    for command in &queued_commands {
        assert!(apply_volume_command(&mut state, command).is_some());
    }
    assert_eq!(state.volume, 0.3);
    assert_eq!(state.previous_volume, 0.3);
    assert!(!state.is_muted);

    let (restore_done, _restore_result) = mpsc::channel();
    let restore = AudioCommand::RestoreVolumePreferences(
        PlaybackPreferences {
            volume: 0.8,
            is_muted: false,
            previous_volume: 0.6,
            shuffle: false,
            repeat_mode: "off".to_string(),
        },
        restore_done,
    );
    assert!(apply_volume_command(&mut state, &restore).is_some());
    assert_eq!(state.volume, 0.8);
    assert_eq!(state.previous_volume, 0.6);

    let user_control = AudioCommand::SetVolume(0.25);
    assert!(apply_volume_command(&mut state, &user_control).is_some());
    assert_eq!(state.volume, 0.25);
    assert_eq!(state.previous_volume, 0.25);
}

#[test]
fn queued_volume_and_mute_commands_apply_in_runtime_order() {
    let path = std::env::temp_dir().join(format!(
        "viby-volume-authority-{}.json",
        uuid::Uuid::new_v4()
    ));
    let preferences = PlaybackPreferencesStore::open(&path);
    preferences.update_volume(0.5, false, 0.5);
    let (player, queue) = AudioPlayer::new_without_audio_thread(&preferences);

    // Pending SetVolume(0.2), then two toggles, all still waiting on the command queue.
    player.set_volume(0.2);
    player.toggle_mute();
    player.toggle_mute();

    // Queuing alone must not touch the authoritative state.
    {
        let state = player.inner.lock().expect("state lock");
        assert_eq!(state.volume, 0.5);
        assert!(!state.is_muted);
    }

    // Drain in channel order, the same order the audio thread uses.
    let mut state = player.inner.lock().expect("state lock");
    while let Ok(command) = queue.try_recv() {
        assert!(apply_volume_transition(&mut state, &command, &preferences).is_some());
    }
    assert_eq!(state.volume, 0.2);
    assert_eq!(state.previous_volume, 0.2);
    assert!(!state.is_muted);

    let persisted = preferences.snapshot();
    assert_eq!(persisted.volume, 0.2);
    assert_eq!(persisted.previous_volume, 0.2);
    assert!(!persisted.is_muted);
    let _ = std::fs::remove_file(path);
}

#[test]
fn metadata_refresh_updates_current_and_preloaded_tracks_without_resetting_progress() {
    let mut state = AudioPlayerInner {
        load_id: LoadId::INITIAL,
        is_playing: true,
        current_track: Some(make_track("current", "Old current")),
        current_path: Some("/music/current.mp3".into()),
        pending_load: None,
        queued_track: Some(make_track("queued", "Old queued")),
        active_track_eq: None,
        queued_track_eq: None,
        queued_path: Some("/music/queued.mp3".into()),
        position_secs: 42.0,
        duration_secs: 180.0,
        progress_generation: 4,
        track_revision: 0,
        progress_sequence: 9,
        volume: 0.5,
        is_muted: false,
        previous_volume: 0.5,
        sample_rate: 48_000,
        channels: 2,
        bits_per_sample: Some(16),
        queued_sample_rate: Some(44_100),
        queued_channels: Some(2),
        queued_bits_per_sample: Some(16),
        output_sample_rate: Some(48_000),
        output_channels: Some(2),
        output_sample_format: Some("f32".into()),
        output_fallback_reason: None,
        seek_position_offset: 0.0,
        sink_baseline_secs: 0.0,
        seek_guard_until: None,
    };

    let mut current = make_track("current", "Edited current");
    current.normalization_source = Some("replaygain".to_string());
    current.file_modified_unix = Some(1_700_000_000);
    let refreshed = [current, make_track("queued", "Edited queued")];
    assert!(refresh_track_metadata_in_state(&mut state, &refreshed));
    assert_eq!(
        state.current_track.as_ref().unwrap().title,
        "Edited current"
    );
    assert_eq!(state.queued_track.as_ref().unwrap().title, "Edited queued");
    assert_eq!(
        state
            .current_track
            .as_ref()
            .unwrap()
            .normalization_source
            .as_deref(),
        Some("replaygain")
    );
    assert_eq!(
        state.current_track.as_ref().unwrap().file_modified_unix,
        Some(1_700_000_000)
    );
    assert_eq!(state.position_secs, 42.0);
    assert_eq!(state.duration_secs, 180.0);
    assert!(!refresh_track_metadata_in_state(&mut state, &refreshed));
}
