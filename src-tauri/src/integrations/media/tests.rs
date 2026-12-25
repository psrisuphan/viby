use super::{
    FileUriPrefix, MetadataQueue, NativeMetadataWorker, build_file_uri, path_to_file_uri,
    prune_artwork_files, publish_metadata_if_current, store_artwork_file,
};
use crate::models::Track;

fn test_track(title: &str) -> Track {
    Track {
        id: title.into(),
        title: title.into(),
        artist: "Artist".into(),
        album: "Album".into(),
        album_artist: "Artist".into(),
        genre: String::new(),
        year: None,
        track_number: None,
        disc_number: None,
        duration_secs: 0.0,
        file_path: format!("/music/{title}.flac"),
        file_size: 0,
        replaygain_track_gain: None,
        replaygain_track_peak: None,
        normalization_source: None,
        file_modified_unix: None,
        date_added: "2024-01-01T00:00:00Z".into(),
    }
}

#[test]
fn slow_dequeued_track_cannot_publish_after_a_clear_is_queued() {
    let queue = std::sync::Mutex::new(MetadataQueue::default());
    assert!(queue.lock().unwrap().submit(Some(test_track("old track"))));

    let mut queue = queue.lock().unwrap();
    let old = queue.next().unwrap();
    assert_eq!(
        old.track.as_ref().map(|track| track.title.as_str()),
        Some("old track")
    );
    assert!(queue.is_current(old.generation));

    assert!(!queue.submit(None));
    assert!(!queue.is_current(old.generation));

    let clear = queue.next().unwrap();
    assert!(clear.track.is_none());
    assert!(queue.is_current(clear.generation));
    assert!(queue.next().is_none());
    assert!(queue.submit(None));
}

#[test]
fn intermediate_requests_are_replaced_and_only_the_newest_runs() {
    let queue = std::sync::Mutex::new(MetadataQueue::default());
    assert!(queue.lock().unwrap().submit(Some(test_track("first"))));
    for index in 0..99 {
        assert!(
            !queue
                .lock()
                .unwrap()
                .submit(Some(test_track(&format!("intermediate {index}"))))
        );
    }
    assert!(!queue.lock().unwrap().submit(None));

    let mut queue = queue.lock().unwrap();
    let request = queue.next().unwrap();
    assert!(request.track.is_none());
    assert!(queue.is_current(request.generation));
    assert!(queue.next().is_none());
}

#[test]
fn publish_helper_discards_stale_generation_and_publishes_current() {
    let worker = NativeMetadataWorker::default();
    assert!(
        worker
            .0
            .lock()
            .unwrap()
            .submit(Some(test_track("old track")))
    );
    let old = worker.0.lock().unwrap().next().unwrap();
    assert!(!worker.0.lock().unwrap().submit(None));

    let published = std::sync::Mutex::new(Vec::new());
    publish_metadata_if_current(&published, &worker.0, old.generation, |titles| {
        titles.push("stale")
    });
    assert!(published.lock().unwrap().is_empty());

    let current = worker.0.lock().unwrap().next().unwrap();
    assert!(current.track.is_none());
    publish_metadata_if_current(&published, &worker.0, current.generation, |titles| {
        titles.push("current")
    });
    assert_eq!(*published.lock().unwrap(), vec!["current"]);
}

fn uri_from_parts(prefix: Option<FileUriPrefix>, parts: &[&str]) -> String {
    let segments = parts
        .iter()
        .map(|part| (*part).to_owned())
        .collect::<Vec<_>>();
    build_file_uri(prefix, &segments)
}

#[test]
fn unix_file_uri_preserves_absolute_paths_and_encodes_special_characters() {
    assert_eq!(
        path_to_file_uri(std::path::Path::new("/Users/me/Music/Cover Art #1.jpg")),
        "file:///Users/me/Music/Cover%20Art%20%231.jpg"
    );
    assert_eq!(
        path_to_file_uri(std::path::Path::new("/music/caf\u{e9}.flac")),
        "file:///music/caf%C3%A9.flac"
    );
    assert_eq!(path_to_file_uri(std::path::Path::new("/")), "file:///");
}

#[test]
fn windows_drive_prefix_is_preserved_in_file_uri() {
    assert_eq!(
        uri_from_parts(
            Some(FileUriPrefix::Drive(b'C')),
            &[
                "Users",
                "Alice",
                "AppData",
                "Roaming",
                "com.viby.app",
                "mpris-artwork",
                "cover 1#.png",
            ],
        ),
        "file:///C:/Users/Alice/AppData/Roaming/com.viby.app/mpris-artwork/cover%201%23.png"
    );
    assert_eq!(
        uri_from_parts(Some(FileUriPrefix::Drive(b'D')), &[]),
        "file:///D:/"
    );
}

#[test]
fn windows_unc_prefix_uses_server_and_share_in_file_uri() {
    assert_eq!(
        uri_from_parts(
            Some(FileUriPrefix::Unc {
                server: "fileserver".into(),
                share: "Music".into(),
            }),
            &["Covers", "caf\u{e9} art.jpg"],
        ),
        "file://fileserver/Music/Covers/caf%C3%A9%20art.jpg"
    );
}

#[test]
fn publish_helper_recovers_from_poisoned_worker_and_controls_locks() {
    let worker = NativeMetadataWorker::default();
    assert!(worker.0.lock().unwrap().submit(None));
    let current = worker.0.lock().unwrap().next().unwrap();

    let controls = std::sync::Mutex::new(Vec::new());
    poison_mutex(&worker.0);
    poison_mutex(&controls);
    assert!(controls.is_poisoned());
    assert!(worker.0.is_poisoned());

    publish_metadata_if_current(&controls, &worker.0, current.generation, |titles| {
        titles.push("recovered")
    });
    assert_eq!(
        *controls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
        vec!["recovered"]
    );
}

fn poison_mutex<T>(mutex: &std::sync::Mutex<T>) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = mutex.lock().unwrap();
        panic!("poison mutex");
    }));
}

struct ArtworkDir(std::path::PathBuf);

impl ArtworkDir {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("viby-media-artwork-{}", uuid::Uuid::new_v4())))
    }

    fn file_count(&self) -> usize {
        std::fs::read_dir(&self.0).unwrap().count()
    }
}

impl Drop for ArtworkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn changed_cover_gets_a_new_file_and_identical_covers_share_one() {
    let dir = ArtworkDir::new();
    let old = store_artwork_file(&dir.0, b"old cover", "jpg").unwrap();
    // Same length, so only the content can tell them apart.
    let new = store_artwork_file(&dir.0, b"new cover", "jpg").unwrap();
    assert_ne!(old, new);
    assert_eq!(std::fs::read(&old).unwrap(), b"old cover");
    assert_eq!(std::fs::read(&new).unwrap(), b"new cover");

    let modified = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000);
    let file = std::fs::File::options().write(true).open(&new).unwrap();
    file.set_modified(modified).unwrap();
    drop(file);
    assert_eq!(
        store_artwork_file(&dir.0, b"new cover", "jpg").unwrap(),
        new
    );
    // An untouched timestamp shows the file was reused, not rewritten.
    assert_eq!(
        std::fs::metadata(&new).unwrap().modified().unwrap(),
        modified
    );
    // No temporary file is left behind either.
    assert_eq!(dir.file_count(), 2);
}

#[test]
fn truncated_cover_is_written_again() {
    let dir = ArtworkDir::new();
    let path = store_artwork_file(&dir.0, b"complete cover", "png").unwrap();
    std::fs::write(&path, b"comp").unwrap();

    assert_eq!(
        store_artwork_file(&dir.0, b"complete cover", "png").unwrap(),
        path
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"complete cover");
}

#[test]
fn storing_a_cover_prunes_old_files_but_keeps_the_returned_one() {
    let dir = ArtworkDir::new();
    std::fs::create_dir_all(&dir.0).unwrap();
    // Make every other file look newer than the one about to be stored.
    let future = std::time::SystemTime::now() + std::time::Duration::from_secs(3_600);
    for index in 0..100 {
        let file = std::fs::File::create(dir.0.join(format!("{index}.jpg"))).unwrap();
        file.set_modified(future).unwrap();
    }

    let path = store_artwork_file(&dir.0, b"cover", "jpg").unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"cover");
    assert_eq!(dir.file_count(), 96);

    // Even a cover that exceeds the byte limit by itself is kept.
    prune_artwork_files(&dir.0, &path, 96, 1);
    assert!(path.exists());
    assert_eq!(dir.file_count(), 1);
}
