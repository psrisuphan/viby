use super::*;

#[test]
fn eof_survives_a_queue_edit_between_validation_and_commit() {
    let tickets = PlaybackTransitionTickets::default();
    let source = tickets.issue_play();
    tickets.commit_source(source);
    let eof = NextTransition::Source(source);
    let explicit = NextTransition::Explicit(source);
    assert!(eof.is_current(&tickets));
    tickets.issue_queue_edit();
    assert!(eof.is_current(&tickets));
    assert!(!explicit.is_current(&tickets));
    tickets.issue_stop();
    assert!(!eof.is_current(&tickets));
}

#[test]
fn commit_selected_track_reads_eq_override_without_sqlite_lookup() {
    use crate::audio::player::{AudioCommand, AudioPlayer};
    use crate::library::database::Database;
    use crate::library::database::test_support::{
        clear_track_read_hooks_for_test, set_before_track_read_hook_for_test,
    };
    use crate::models::{Track, TrackEqOverride};
    use crate::playback::preferences::PlaybackPreferencesStore;
    use crate::playback::transition::test_support::{
        playback_transition_is_locked, serialize_playback_transition_test,
    };
    use crate::playback::transition::{PLAYBACK_TRANSITION_TICKETS, lock_playback_transition};
    use std::cell::Cell;
    use std::rc::Rc;

    let _serial = serialize_playback_transition_test();
    let db = Database::open(":memory:").expect("open database");
    let track = Track {
        id: "advance-eq".to_string(),
        title: "Advance EQ".to_string(),
        artist: "Artist".to_string(),
        album: "Album".to_string(),
        album_artist: "Artist".to_string(),
        genre: String::new(),
        year: None,
        track_number: None,
        disc_number: None,
        duration_secs: 180.0,
        file_path: "/music/advance-eq.flac".to_string(),
        file_size: 0,
        replaygain_track_gain: None,
        replaygain_track_peak: None,
        normalization_source: None,
        file_modified_unix: None,
        date_added: "2024-01-01T00:00:00Z".to_string(),
    };
    db.upsert_track(&track).expect("seed track");
    let saved_override = TrackEqOverride {
        track_id: track.id.clone(),
        enabled: true,
        preamp_db: -3.0,
        gains: vec![0.25; 10],
        updated_at: "2024-02-01T00:00:00Z".to_string(),
    };
    db.save_track_eq_override(&saved_override)
        .expect("save override");

    let prefs_path =
        std::env::temp_dir().join(format!("viby-advance-eq-{}.json", uuid::Uuid::new_v4()));
    let preferences = PlaybackPreferencesStore::open(&prefs_path);
    let (player, commands) = AudioPlayer::new_without_audio_thread(&preferences);
    let sqlite_read_under_lock = Rc::new(Cell::new(None));
    let observed = Rc::clone(&sqlite_read_under_lock);
    set_before_track_read_hook_for_test(Box::new(move || {
        observed.set(Some(playback_transition_is_locked()));
    }));

    let ticket = PLAYBACK_TRANSITION_TICKETS.issue_play();
    let transition = lock_playback_transition().expect("transition lock");
    assert!(commit_selected_track(&player, &db, ticket, &track).expect("commit selected track"));
    drop(transition);

    assert_eq!(
        sqlite_read_under_lock.get(),
        None,
        "advance must read the EQ override from the in-memory mirror, not SQLite"
    );
    clear_track_read_hooks_for_test();
    let AudioCommand::LoadTrack(request) = commands.try_recv().expect("enqueued load") else {
        panic!("expected a load command");
    };
    let eq_override = request.track_eq_override.expect("cached eq override");
    assert!(eq_override.enabled);
    assert_eq!(eq_override.preamp_db, saved_override.preamp_db);
    assert_eq!(eq_override.gains, saved_override.gains);
    assert_eq!(eq_override.updated_at, saved_override.updated_at);
    let _ = std::fs::remove_file(prefs_path);
}
