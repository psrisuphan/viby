use super::*;

#[test]
fn paused_activity_uses_listening_without_timestamps() {
    let state = playback_state(false);
    let activity = build_activity(&state, None, false).expect("activity");
    let value = serde_json::to_value(activity).expect("activity json");

    assert_eq!(value["type"], 2);
    assert!(value.get("timestamps").is_none());
    assert_eq!(value["assets"]["small_image"], "paused");
    assert_eq!(value["assets"]["small_text"], "Paused");
}

#[test]
fn playing_activity_uses_listening_with_timestamps() {
    let state = playback_state(true);
    let activity = build_activity(&state, None, false).expect("activity");
    let value = serde_json::to_value(activity).expect("activity json");

    assert_eq!(value["type"], 2);
    assert!(value["timestamps"]["start"].is_i64());
    assert!(value["timestamps"]["end"].is_i64());
    assert_eq!(value["assets"]["small_image"], "playing");
    assert_eq!(value["assets"]["small_text"], "Playing");
}

#[test]
fn activity_includes_playback_quality_when_enabled() {
    let state = playback_state(true);
    let activity = build_activity(&state, None, true).expect("activity");
    let value = serde_json::to_value(activity).expect("activity json");

    assert_eq!(value["state"], "Test Artist • 16-bit • 44.1 kHz");
}

#[test]
fn activity_omits_playback_quality_when_disabled() {
    let state = playback_state(true);
    let activity = build_activity(&state, None, false).expect("activity");
    let value = serde_json::to_value(activity).expect("activity json");

    assert_eq!(value["state"], "Test Artist");
}

#[test]
fn activity_links_track_artist_and_album_pages() {
    let state = playback_state(true);
    let info = ArtworkInfo {
        art_url: Some("https://example.com/art.jpg".into()),
        track_url: Some("https://music.apple.com/track".into()),
        collection_url: Some("https://music.apple.com/album".into()),
        artist_url: Some("https://music.apple.com/artist".into()),
    };
    let activity = build_activity(&state, Some(&info), false).expect("activity");
    let value = serde_json::to_value(activity).expect("activity json");

    assert_eq!(value["details_url"], "https://music.apple.com/track");
    assert_eq!(value["state_url"], "https://music.apple.com/artist");
    assert_eq!(
        value["assets"]["large_image"],
        "https://example.com/art.jpg"
    );
    assert_eq!(
        value["assets"]["large_url"],
        "https://music.apple.com/album"
    );
}

#[test]
fn activity_falls_back_to_logo_without_artwork() {
    let state = playback_state(true);
    let activity = build_activity(&state, None, false).expect("activity");
    let value = serde_json::to_value(activity).expect("activity json");

    assert_eq!(value["assets"]["large_image"], "viby_logo");
    assert!(value.get("details_url").is_none());
    assert!(value.get("state_url").is_none());
    assert!(value["assets"].get("large_url").is_none());
}

#[test]
fn finished_track_clears_activity() {
    let mut state = playback_state(false);
    state.position_secs = state.duration_secs;

    assert!(build_activity(&state, None, false).is_none());
}

#[test]
fn activity_updates_are_limited_to_discords_rate() {
    let now = Instant::now();

    assert!(activity_update_due(None, now));
    assert!(!activity_update_due(
        Some(now),
        now + Duration::from_secs(3)
    ));
    assert!(activity_update_due(
        Some(now),
        now + MIN_ACTIVITY_UPDATE_INTERVAL
    ));
}

#[test]
fn artwork_arrival_is_detected_as_a_presence_change() {
    let info = ArtworkInfo {
        art_url: Some("https://example.com/art.jpg".to_string()),
        track_url: None,
        collection_url: None,
        artist_url: None,
    };
    let cached_artwork_url = artwork_url(Some(&info)).map(str::to_owned);
    let last_artwork_url: Option<String> = None;

    assert_ne!(cached_artwork_url, last_artwork_url);
    assert_eq!(artwork_url(None), None);
}
