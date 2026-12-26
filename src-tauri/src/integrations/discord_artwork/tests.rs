use super::{
    ArtworkInfo, CACHE_VERSION, CacheEntry, DiscordArtworkCache, Inner, MAX_CACHE_FILE_BYTES,
    cache_key,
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
        track_url: None,
        collection_url: Some("https://example.com/album".into()),
        artist_url: None,
    };
    let hit = cache_key("artist", "artist", "album", "TH");
    let miss = cache_key("artist", "artist", "missing", "TH");
    inner.insert(hit.clone(), Some(info.clone()));
    inner.insert(miss.clone(), None);
    inner.save();

    let loaded = Inner::load(path.clone());
    assert_eq!(loaded.get(&hit), Some(Some(info)));
    assert_eq!(loaded.get(&miss), Some(None));
    assert_eq!(
        loaded.get(&cache_key("artist", "artist", "missing", "US")),
        None
    );
    std::fs::remove_file(path).unwrap();
}

#[test]
fn transient_failures_expire_before_confirmed_misses() {
    let now = super::unix_now();
    let transient = CacheEntry {
        info: None,
        fetched_at: now.saturating_sub(super::TRANSIENT_FAILURE_TTL_SECS),
        cache_version: CACHE_VERSION,
        transient_failure: true,
    };
    let not_found = CacheEntry {
        info: None,
        fetched_at: now.saturating_sub(super::TRANSIENT_FAILURE_TTL_SECS),
        cache_version: CACHE_VERSION,
        transient_failure: false,
    };

    assert!(!transient.is_valid());
    assert!(not_found.is_valid());
}

#[test]
fn load_discards_legacy_matches_misses_and_failures_from_disk() {
    let path = std::env::temp_dir().join(format!("viby-art-cache-{}.json", uuid::Uuid::new_v4()));
    let now = super::unix_now();
    let legacy = serde_json::json!({
        "artist||album": {
            "info": {"art_url": "https://example.com/wrong.jpg", "track_url": "https://example.com/song"},
            "fetched_at": now,
            "negative_cache_version": 1
        },
        "artist||missing": {"info": null, "fetched_at": now, "negative_cache_version": 1},
        "artist||failed": {"info": null, "fetched_at": now, "negative_cache_version": 1, "transient_failure": true}
    });
    std::fs::write(&path, legacy.to_string()).unwrap();

    assert!(Inner::load(path.clone()).entries.is_empty());
    let saved: HashMap<String, CacheEntry> =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert!(saved.is_empty());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn cache_key_distinguishes_credits_and_escapes_tag_delimiters() {
    let key = |artist, album_artist, album| cache_key(artist, album_artist, album, "US");
    assert_ne!(key("a", "b", "c"), key("a", "d", "c"));
    assert_ne!(key("a||b", "c", "d"), key("a", "b||c", "d"));
    assert_ne!(key("a%7Cb", "c", "d"), key("a|b", "c", "d"));
    assert_eq!(
        key(" Artist ", " Band ", " Album "),
        key("artist", "band", "album")
    );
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
        |inner| {
            inner.insert(
                cache_key("artist", "artist", "album", "TH"),
                Some(info.clone()),
            )
        },
        |_, json| {
            observed_unlocked = cache.inner.try_read().is_ok();
            assert!(json.contains("artist||album"));
        },
    );
    assert!(observed_unlocked);
    assert_eq!(
        cache.get(&cache_key("artist", "artist", "album", "TH")),
        Some(Some(info))
    );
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
    cache.insert_and_save(
        cache_key("artist", "artist", "album", "TH"),
        Some(info.clone()),
    );
    assert_eq!(
        cache.get(&cache_key("artist", "artist", "album", "TH")),
        Some(Some(info))
    );
    cache.record_failure(cache_key("artist", "artist", "missing", "TH"));

    let loaded = Inner::load(path.clone());
    assert!(
        loaded
            .get(&cache_key("artist", "artist", "album", "TH"))
            .is_some_and(|entry| entry.is_some())
    );
    assert!(loaded.get(&cache_key("artist", "artist", "missing", "TH")) == Some(None));
    let _ = std::fs::remove_file(path);
}
