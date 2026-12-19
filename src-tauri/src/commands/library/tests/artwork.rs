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
