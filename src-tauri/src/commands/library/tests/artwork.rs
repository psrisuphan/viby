use super::*;

#[test]
fn artwork_size_query_accepts_only_supported_sizes() {
    assert_eq!(artwork_size_from_query(None), STANDARD_ARTWORK_SIZE);
    assert_eq!(
        artwork_size_from_query(Some("size=128")),
        THUMBNAIL_ARTWORK_SIZE
    );
    assert_eq!(
        artwork_size_from_query(Some("size=768")),
        FULLSCREEN_ARTWORK_SIZE
    );
    assert_eq!(
        artwork_size_from_query(Some("size=7001")),
        STANDARD_ARTWORK_SIZE
    );
}

#[test]
fn artwork_resize_bounds_longest_edge_without_upscaling() {
    let source = artwork_png(800, 400);
    let (resized, mime) = resize_artwork(&source, Some(STANDARD_ARTWORK_SIZE)).unwrap();
    let resized = image::load_from_memory(&resized.unwrap()).unwrap();
    assert_eq!((resized.width(), resized.height()), (384, 192));
    assert_eq!(mime, "image/png");

    let (unchanged, mime) = resize_artwork(&source, Some(1024)).unwrap();
    assert!(unchanged.is_none());
    assert_eq!(mime, "image/png");
}

#[test]
fn artwork_cache_keys_do_not_collide_on_delimiter_tags_or_unknown_albums() {
    let mut a = track_for_path("a", Path::new("a.wav"));
    let mut b = track_for_path("b", Path::new("b.wav"));
    assert_eq!(artwork_source_key(&a), artwork_source_key(&b));
    a.album = "a||b".into();
    a.album_artist = "c".into();
    b.album = "a".into();
    b.album_artist = "b||c".into();
    assert_ne!(artwork_source_key(&a), artwork_source_key(&b));

    a.album = "Unknown Album".into();
    b.album = a.album.clone();
    b.album_artist = a.album_artist.clone();
    assert_ne!(artwork_source_key(&a), artwork_source_key(&b));
    a.album = "Known Album".into();
    b.album = a.album.clone();
    a.album_artist = "Unknown Artist".into();
    b.album_artist = a.album_artist.clone();
    assert_ne!(artwork_source_key(&a), artwork_source_key(&b));
}

#[test]
fn artwork_failures_and_misses_do_not_poison_shared_album_entries() {
    let base = std::env::temp_dir().join(format!("viby-artwork-{}", uuid::Uuid::new_v4()));
    let empty_dir = base.join("empty");
    let covered_dir = base.join("covered");
    std::fs::create_dir_all(&empty_dir).unwrap();
    std::fs::create_dir_all(&covered_dir).unwrap();
    let empty_path = empty_dir.join("empty.wav");
    let covered_path = covered_dir.join("covered.wav");
    let cover = covered_dir.join("cover.png");
    write_valid_wav(&empty_path);
    write_valid_wav(&covered_path);

    let db = Database::open(":memory:").unwrap();
    db.upsert_track(&track_for_path("empty", &empty_path))
        .unwrap();
    db.upsert_track(&track_for_path("covered", &covered_path))
        .unwrap();
    let cache = Mutex::new(ArtworkCache::new(8, 1_000_000));
    let size = THUMBNAIL_ARTWORK_SIZE;

    assert!(
        fetch_sized_artwork("empty", size, &db, &cache)
            .unwrap()
            .is_none()
    );
    std::fs::File::create(&cover)
        .unwrap()
        .set_len(crate::library::metadata::MAX_ARTWORK_BYTES as u64 + 1)
        .unwrap();
    assert!(fetch_sized_artwork("covered", size, &db, &cache).is_err());
    std::fs::write(&cover, b"\x89PNG\r\n\x1a\n").unwrap();
    assert!(fetch_sized_artwork("covered", size, &db, &cache).is_err());
    assert!(fetch_raw_artwork("covered", &db, &cache).is_err());
    assert!(cache.lock().unwrap().entries.is_empty());

    let original = artwork_png(32, 16);
    std::fs::write(&cover, &original).unwrap();
    let payload = (original, "image/png".to_string());
    assert_eq!(
        fetch_sized_artwork("covered", size, &db, &cache)
            .unwrap()
            .as_ref(),
        Some(&payload)
    );
    assert_eq!(
        fetch_sized_artwork("empty", size, &db, &cache)
            .unwrap()
            .as_ref(),
        Some(&payload)
    );
    assert_eq!(
        fetch_raw_artwork("empty", &db, &cache).unwrap().as_ref(),
        Some(&payload)
    );

    // Simulate the frontend's post-scan clear: neither variant may keep the old cover.
    let replacement = artwork_png(64, 32);
    std::fs::write(&cover, &replacement).unwrap();
    cache.lock().unwrap().clear();
    let payload = Some((replacement, "image/png".to_string()));
    assert_eq!(fetch_raw_artwork("covered", &db, &cache).unwrap(), payload);
    assert_eq!(
        fetch_sized_artwork("covered", size, &db, &cache).unwrap(),
        payload
    );
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn artwork_reader_rejects_oversized_files() {
    let path =
        std::env::temp_dir().join(format!("viby-artwork-limit-{}.jpg", uuid::Uuid::new_v4()));
    let file = std::fs::File::create(&path).unwrap();
    file.set_len(crate::library::metadata::MAX_ARTWORK_BYTES as u64 + 1)
        .unwrap();

    assert!(read_bounded_artwork(&path).is_err());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn artwork_fallback_resolver_prefers_own_artwork_then_deterministic_siblings() {
    let track = track_for_path("representative", Path::new("/music/album/rep.wav"));
    let no_artwork = track_for_path("no-artwork", Path::new("/music/album/empty.wav"));
    let with_artwork = track_for_path("with-artwork", Path::new("/music/album/cover.wav"));
    let later_artwork = track_for_path("later-artwork", Path::new("/music/album/later.wav"));
    let candidates = vec![no_artwork, with_artwork, later_artwork];

    let sibling = resolve_artwork_source(&track, &candidates, |path| {
        Ok((path == "/music/album/cover.wav").then(|| vec![1, 2, 3]))
    })
    .unwrap();
    assert_eq!(sibling, Some(vec![1, 2, 3]));

    let own = resolve_artwork_source(&track, &candidates, |path| {
        Ok((path == "/music/album/rep.wav").then(|| vec![9]))
    })
    .unwrap();
    assert_eq!(own, Some(vec![9]));

    let missing = resolve_artwork_source(&track, &candidates, |_| Ok(None)).unwrap();
    assert_eq!(missing, None);

    let recovered = resolve_artwork_source(&track, &candidates, |path| match path {
        "/music/album/rep.wav" | "/music/album/empty.wav" => Ok(None),
        "/music/album/cover.wav" => Err(AppError::Other("broken sibling".into())),
        "/music/album/later.wav" => Ok(Some(vec![7])),
        _ => Ok(None),
    })
    .unwrap();
    assert_eq!(recovered, Some(vec![7]));

    let error = resolve_artwork_source(&track, &candidates, |path| match path {
        "/music/album/rep.wav" | "/music/album/empty.wav" => Ok(None),
        _ => Err(AppError::Other(format!("broken {path}"))),
    })
    .unwrap_err();
    assert!(matches!(error, AppError::Other(message) if message.contains("cover.wav")));
}

#[test]
fn artwork_fallback_candidates_put_same_album_before_same_artist_without_duplicates() {
    let db = Database::open(":memory:").unwrap();
    let mut representative = track_for_path("representative", Path::new("/music/rep.wav"));
    representative.artist = "Artist One".into();
    representative.album = "Album One".into();
    representative.album_artist = "Artist One".into();
    representative.track_number = Some(2);
    let mut same_album = track_for_path("same-album", Path::new("/music/same.wav"));
    same_album.artist = "Artist One".into();
    same_album.album = "Album One".into();
    same_album.album_artist = "Artist One".into();
    same_album.track_number = Some(1);
    let mut other_album = track_for_path("other-album", Path::new("/music/other.wav"));
    other_album.artist = "Artist One".into();
    other_album.album = "Album Two".into();
    other_album.album_artist = "Artist One".into();
    let mut unrelated = track_for_path("unrelated", Path::new("/music/unrelated.wav"));
    unrelated.artist = "Artist Two".into();
    unrelated.album = "Album One".into();
    unrelated.album_artist = "Artist Two".into();
    for track in [&representative, &same_album, &other_album, &unrelated] {
        db.upsert_track(track).unwrap();
    }

    let candidates = artwork_fallback_candidates(&db, &representative).unwrap();
    assert_eq!(
        candidates
            .iter()
            .map(|track| track.id.as_str())
            .collect::<Vec<_>>(),
        vec!["same-album", "other-album"]
    );
}

#[test]
fn representative_artwork_falls_back_to_sibling_cover_file() {
    let base = std::env::temp_dir().join(format!("viby-artwork-fallback-{}", uuid::Uuid::new_v4()));
    let empty_dir = base.join("empty");
    let covered_dir = base.join("covered");
    std::fs::create_dir_all(&empty_dir).unwrap();
    std::fs::create_dir_all(&covered_dir).unwrap();
    let empty_path = empty_dir.join("rep.wav");
    let covered_path = covered_dir.join("sibling.wav");
    write_valid_wav(&empty_path);
    write_valid_wav(&covered_path);
    let cover = artwork_png(32, 16);
    std::fs::write(covered_dir.join("cover.png"), &cover).unwrap();

    let db = Database::open(":memory:").unwrap();
    let mut representative = track_for_path("a-representative", &empty_path);
    representative.album = "Shared Album".into();
    representative.album_artist = "Shared Artist".into();
    representative.artist = "Shared Artist".into();
    let mut sibling = track_for_path("z-sibling", &covered_path);
    sibling.album = "Shared Album".into();
    sibling.album_artist = "Shared Artist".into();
    sibling.artist = "Shared Artist".into();
    db.upsert_track(&representative).unwrap();
    db.upsert_track(&sibling).unwrap();
    db.record_play(&representative.id).unwrap();

    let albums = db.get_albums().unwrap();
    assert_eq!(albums.len(), 1);
    assert_eq!(
        albums[0].artwork_track_id.as_deref(),
        Some(representative.id.as_str())
    );
    let top_artists = db.get_top_artists_played(8).unwrap();
    assert_eq!(top_artists.len(), 1);
    assert_eq!(
        top_artists[0].artwork_track_id.as_deref(),
        Some(representative.id.as_str())
    );

    let cache = Mutex::new(ArtworkCache::new(8, 4 * 1024 * 1024));
    let expected = Some((cover.clone(), "image/png".to_string()));
    assert_eq!(
        fetch_raw_artwork(&representative.id, &db, &cache).unwrap(),
        expected
    );
    assert_eq!(
        fetch_sized_artwork(&representative.id, THUMBNAIL_ARTWORK_SIZE, &db, &cache).unwrap(),
        expected
    );
    assert_eq!(cache.lock().unwrap().entries.len(), 2);
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn artwork_fallback_uses_same_artist_other_album_and_missing_artwork_stays_none() {
    let base = std::env::temp_dir().join(format!(
        "viby-artwork-artist-fallback-{}",
        uuid::Uuid::new_v4()
    ));
    let representative_dir = base.join("representative");
    let sibling_dir = base.join("sibling");
    let missing_dir = base.join("missing");
    std::fs::create_dir_all(&representative_dir).unwrap();
    std::fs::create_dir_all(&sibling_dir).unwrap();
    std::fs::create_dir_all(&missing_dir).unwrap();
    let representative_path = representative_dir.join("rep.wav");
    let sibling_path = sibling_dir.join("sibling.wav");
    let missing_path = missing_dir.join("missing.wav");
    write_valid_wav(&representative_path);
    write_valid_wav(&sibling_path);
    write_valid_wav(&missing_path);
    let cover = artwork_png(16, 16);
    std::fs::write(sibling_dir.join("cover.png"), &cover).unwrap();

    let db = Database::open(":memory:").unwrap();
    let mut representative = track_for_path("a-representative", &representative_path);
    representative.artist = "Shared Artist".into();
    representative.album = "First Album".into();
    representative.album_artist = "Shared Artist".into();
    let mut sibling = track_for_path("z-sibling", &sibling_path);
    sibling.artist = "Shared Artist".into();
    sibling.album = "Second Album".into();
    sibling.album_artist = "Shared Artist".into();
    let mut missing = track_for_path("missing-artwork", &missing_path);
    missing.artist = "Other Artist".into();
    missing.album = "Quiet Album".into();
    missing.album_artist = "Other Artist".into();
    for track in [&representative, &sibling, &missing] {
        db.upsert_track(track).unwrap();
    }

    let cache = Mutex::new(ArtworkCache::new(8, 4 * 1024 * 1024));
    assert_eq!(
        fetch_raw_artwork(&representative.id, &db, &cache).unwrap(),
        Some((cover, "image/png".to_string()))
    );
    assert!(
        fetch_raw_artwork(&missing.id, &db, &cache)
            .unwrap()
            .is_none()
    );
    assert!(
        fetch_sized_artwork(&missing.id, THUMBNAIL_ARTWORK_SIZE, &db, &cache)
            .unwrap()
            .is_none()
    );
    assert_eq!(cache.lock().unwrap().entries.len(), 1);
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn artwork_decode_workers_are_bounded_like_scan_workers() {
    use crate::library::artwork::concurrency::artwork_worker_count;
    assert_eq!(artwork_worker_count(0), 1);
    assert_eq!(artwork_worker_count(1), 1);
    assert_eq!(artwork_worker_count(8), 4);
}

#[test]
fn artwork_permits_exhaust_at_the_worker_bound() {
    use crate::library::artwork::concurrency::{acquire_artwork_permit, artwork_worker_count};
    tauri::async_runtime::block_on(async {
        let bound = artwork_worker_count(
            std::thread::available_parallelism()
                .map(|count| count.get())
                .unwrap_or(2),
        );
        let mut permits = Vec::new();
        for _ in 0..bound {
            permits.push(acquire_artwork_permit().await);
        }
        // Every slot is held by this test, so the next acquire must wait.
        let waiting = tokio::time::timeout(
            std::time::Duration::from_millis(100),
            acquire_artwork_permit(),
        )
        .await;
        assert!(waiting.is_err());
        permits.pop();
        let _reusable =
            tokio::time::timeout(std::time::Duration::from_secs(2), acquire_artwork_permit())
                .await
                .expect("released artwork permit must be reusable");
    });
}
