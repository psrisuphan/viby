use super::{MetadataQueue, NativeMetadataWorker, publish_metadata_if_current};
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
