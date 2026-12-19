use super::{
    ArtworkInfo, CacheEntry, DiscordArtworkCache, Inner, MAX_CACHE_FILE_BYTES,
    NEGATIVE_CACHE_VERSION, cache_key,
};
use std::collections::HashMap;

#[test]
fn oversized_cache_files_are_ignored() {
    let path = std::env::temp_dir().join(format!("viby-art-cache-{}.json", uuid::Uuid::new_v4()));
    let file = std::fs::File::create(&path).unwrap();
    file.set_len(MAX_CACHE_FILE_BYTES + 1).unwrap();
    assert!(Inner::load(path.clone()).entries.is_empty());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn cache_roundtrips_artwork_info() {
    let path = std::env::temp_dir().join(format!("viby-art-cache-{}.json", uuid::Uuid::new_v4()));
    let mut inner = Inner::load(path.clone());
    let info = ArtworkInfo {
        art_url: Some("https://example.com/art.jpg".into()),
        track_url: Some("https://example.com/track".into()),
        collection_url: Some("https://example.com/album".into()),
        artist_url: None,
    };
    inner.insert("artist||album".into(), Some(info.clone()));
    assert_eq!(inner.get("artist||album"), Some(Some(info)));
    // Negative hits are cached as None until the TTL expires.
    inner.insert("nope||nope".into(), None);
    assert_eq!(inner.get("nope||nope"), Some(None));
    let _ = std::fs::remove_file(path);
}

#[test]
fn transient_failures_expire_before_confirmed_misses() {
    let now = super::unix_now();
    let transient = CacheEntry {
        info: None,
        fetched_at: now.saturating_sub(super::TRANSIENT_FAILURE_TTL_SECS),
        negative_cache_version: NEGATIVE_CACHE_VERSION,
        transient_failure: true,
    };
    let not_found = CacheEntry {
        info: None,
        fetched_at: now.saturating_sub(super::TRANSIENT_FAILURE_TTL_SECS),
        negative_cache_version: NEGATIVE_CACHE_VERSION,
        transient_failure: false,
    };

    assert!(!transient.is_valid());
    assert!(not_found.is_valid());
}

#[test]
fn load_discards_old_negative_entries_but_keeps_positive_hits() {
    let path = std::env::temp_dir().join(format!("viby-art-cache-{}.json", uuid::Uuid::new_v4()));
    let info = ArtworkInfo {
        art_url: Some("https://example.com/art.jpg".into()),
        track_url: None,
        collection_url: None,
        artist_url: None,
    };
    let entries: HashMap<String, CacheEntry> = HashMap::from([
        (
            "old-negative".into(),
            CacheEntry {
                info: None,
                fetched_at: super::unix_now(),
                negative_cache_version: 0,
                transient_failure: false,
            },
        ),
        (
            "current-negative".into(),
            CacheEntry {
                info: None,
                fetched_at: super::unix_now(),
                negative_cache_version: NEGATIVE_CACHE_VERSION,
                transient_failure: false,
            },
        ),
        (
            "positive".into(),
            CacheEntry {
                info: Some(info),
                fetched_at: super::unix_now(),
                negative_cache_version: 0,
                transient_failure: false,
            },
        ),
    ]);
    std::fs::write(&path, serde_json::to_string(&entries).unwrap()).unwrap();

    let inner = Inner::load(path.clone());
    assert!(inner.get("old-negative").is_none());
    assert_eq!(inner.get("current-negative"), Some(None));
    assert!(inner.get("positive").unwrap().is_some());
    let _ = std::fs::remove_file(path);
}

#[test]
fn cache_key_does_not_collide_when_tags_contain_delimiters_or_escapes() {
    assert_ne!(cache_key("a||b", "c"), cache_key("a", "b||c"));
    assert_ne!(cache_key("a%7Cb", "c"), cache_key("a|b", "c"));
    // Ordinary tags keep the historical key format so existing cache files stay usable.
    assert_eq!(cache_key(" Artist ", " Album "), "artist||album");
}

#[test]
fn cache_writes_release_state_lock_before_filesystem_io() {
    let path = std::env::temp_dir().join(format!("viby-art-cache-{}.json", uuid::Uuid::new_v4()));
    let cache = DiscordArtworkCache::load(path.clone());

    let info = ArtworkInfo {
        art_url: Some("https://example.com/art.jpg".into()),
        track_url: None,
        collection_url: None,
        artist_url: None,
    };
    let mut observed_unlocked = false;
    cache.update_and_save(
        |inner| inner.insert(cache_key("artist", "album"), Some(info.clone())),
        |_, json| {
            observed_unlocked = cache.inner.try_read().is_ok();
            assert!(json.contains("artist||album"));
        },
    );
    assert!(observed_unlocked);
    assert_eq!(cache.get(&cache_key("artist", "album")), Some(Some(info)));
    let _ = std::fs::remove_file(path);
}

#[test]
fn cache_updates_recover_from_poisoned_locks() {
    let path = std::env::temp_dir().join(format!("viby-art-cache-{}.json", uuid::Uuid::new_v4()));
    let cache = DiscordArtworkCache::load(path.clone());

    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = cache.inner.write().unwrap();
        panic!("poison state");
    }));
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = cache.save.lock().unwrap();
        panic!("poison save");
    }));
    assert!(cache.inner.is_poisoned());
    assert!(cache.save.is_poisoned());

    let info = ArtworkInfo {
        art_url: Some("https://example.com/art.jpg".into()),
        track_url: None,
        collection_url: None,
        artist_url: None,
    };
    cache.insert_and_save(cache_key("artist", "album"), Some(info.clone()));
    assert_eq!(cache.get(&cache_key("artist", "album")), Some(Some(info)));
    cache.record_failure(cache_key("artist", "missing"));

    let loaded = Inner::load(path.clone());
    assert!(
        loaded
            .get(&cache_key("artist", "album"))
            .is_some_and(|entry| entry.is_some())
    );
    assert!(loaded.get(&cache_key("artist", "missing")) == Some(None));
    let _ = std::fs::remove_file(path);
}
