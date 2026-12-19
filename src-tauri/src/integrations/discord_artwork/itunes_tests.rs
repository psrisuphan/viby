use super::{ArtworkFetchError, ItunesResult, fetch_itunes_attempts, merge_itunes_results};
use std::cell::{Cell, RefCell};
use std::future::ready;

#[test]
fn revoked_before_lookup_never_calls_the_transport() {
    let called = Cell::new(false);
    let result = tauri::async_runtime::block_on(fetch_itunes_attempts(
        true,
        || false,
        |_| {
            called.set(true);
            ready(Ok(None))
        },
    ));
    assert!(!called.get());
    assert!(matches!(result, Err(ArtworkFetchError::Cancelled)));
}

#[test]
fn revoked_after_song_never_attempts_the_album_fallback() {
    let consent = Cell::new(true);
    let calls = RefCell::new(Vec::new());
    let result = tauri::async_runtime::block_on(fetch_itunes_attempts(
        true,
        || consent.get(),
        |entity| {
            calls.borrow_mut().push(entity);
            consent.set(false);
            ready(Ok(None))
        },
    ));
    assert_eq!(*calls.borrow(), ["song"]);
    assert!(matches!(result, Err(ArtworkFetchError::Cancelled)));
}

#[test]
fn current_consent_allows_both_attempts() {
    let mut calls = Vec::new();
    let result = tauri::async_runtime::block_on(fetch_itunes_attempts(
        true,
        || true,
        |entity| {
            calls.push(entity);
            ready(Ok(None))
        },
    ));
    assert_eq!(calls, ["song", "album"]);
    assert!(matches!(result, Ok(None)));
}

fn result(artwork_url_100: Option<&str>) -> ItunesResult {
    ItunesResult {
        artwork_url_100: artwork_url_100.map(str::to_string),
        track_view_url: Some("https://music.apple.com/track".to_string()),
        collection_view_url: Some("https://music.apple.com/album".to_string()),
        artist_view_url: Some("https://music.apple.com/artist".to_string()),
    }
}

#[test]
fn album_result_supplies_artwork_when_song_result_has_none() {
    let info = merge_itunes_results(
        Some(result(None)),
        Some(result(Some("https://example.com/100x100bb.jpg"))),
    )
    .expect("merged artwork info");

    assert_eq!(
        info.art_url.as_deref(),
        Some("https://example.com/1024x1024bb.jpg")
    );
    assert_eq!(
        info.track_url.as_deref(),
        Some("https://music.apple.com/track")
    );
}

#[test]
fn empty_results_use_the_viby_logo_fallback() {
    assert!(merge_itunes_results(None, None).is_none());
}
