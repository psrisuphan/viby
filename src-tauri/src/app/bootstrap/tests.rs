use super::*;

#[test]
fn artwork_cache_enforces_byte_and_entry_limits() {
    let mut cache = ArtworkCache::new(2, 6);
    let epoch = cache.epoch();

    cache.insert_if_current(epoch, "one".into(), (vec![1; 3], "image/jpeg".into()));
    cache.insert_if_current(epoch, "two".into(), (vec![2; 3], "image/jpeg".into()));
    cache.insert_if_current(epoch, "three".into(), (vec![3; 3], "image/jpeg".into()));

    assert!(cache.get("one").is_none());
    assert!(cache.get("two").is_some());
    assert!(cache.get("three").is_some());
    assert_eq!(cache.current_bytes, 6);

    cache.clear();
    assert_eq!(cache.current_bytes, 0);
    assert!(cache.entries.is_empty());
}

#[test]
fn artwork_cache_memory_clear_keeps_revision_until_explicit_invalidation() {
    let mut cache = ArtworkCache::new(4, 64);
    let epoch = cache.epoch();
    cache.insert_if_current(epoch, "one".into(), (vec![1; 3], "image/png".into()));
    assert_eq!(cache.revision(), 0);

    cache.clear();
    assert!(cache.get("one").is_none());
    assert_eq!(cache.revision(), 0);
    assert!(cache.epoch() > epoch);

    let revision = cache.invalidate();
    assert_eq!(revision, 1);
    assert_eq!(cache.revision(), 1);
}

#[test]
fn artwork_cache_rejects_raw_and_sized_writes_from_before_clear() {
    let mut cache = ArtworkCache::new(4, 64);
    let before_clear = cache.epoch();
    cache.clear();
    let after_clear = cache.epoch();
    for key in ["raw:track:a", "sized:128:track:a"] {
        cache.insert_if_current(before_clear, key.into(), (vec![1], "image/png".into()));
        assert!(cache.get(key).is_none());
        cache.insert_if_current(after_clear, key.into(), (vec![2], "image/png".into()));
        cache.insert_if_current(before_clear, key.into(), (vec![1], "image/png".into()));
        assert_eq!(cache.get(key).unwrap().0, vec![2]);
    }
}

#[test]
fn artwork_protocol_never_caches_hits_misses_or_failures() {
    let hit = artwork_protocol_response(Ok(Some((vec![1], "image/png".into()))));
    let miss = artwork_protocol_response(Ok(None));
    let failure = artwork_protocol_response(Err(crate::error::AppError::Other("bad image".into())));
    assert_eq!(hit.status(), tauri::http::StatusCode::OK);
    assert_eq!(hit.headers()["content-type"], "image/png");
    assert_eq!(hit.body().as_slice(), &[1]);
    assert_eq!(miss.status(), tauri::http::StatusCode::NOT_FOUND);
    assert_eq!(
        failure.status(),
        tauri::http::StatusCode::INTERNAL_SERVER_ERROR
    );
    assert!(miss.body().is_empty());
    assert!(failure.body().is_empty());
    for response in [hit, miss, failure] {
        assert_eq!(response.headers()["cache-control"], "no-store");
    }
}

#[test]
fn artwork_request_track_id_strips_slash_and_localhost_host() {
    assert_eq!(artwork_request_track_id("/track-1"), "track-1");
    assert_eq!(artwork_request_track_id("/localhost/track-1"), "track-1");
    assert_eq!(artwork_request_track_id("track-1"), "track-1");
}

#[test]
fn playback_debug_diagnostic_contains_only_non_identifying_signals() {
    let diagnostic = playback_debug_diagnostic(true, 12.345);

    assert_eq!(diagnostic, "Event: playing=true, pos=12.35s");
    assert!(!diagnostic.contains("title"));
}
