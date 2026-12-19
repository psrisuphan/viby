use super::QueueTransaction;
use crate::models::Track;
use crate::playback::queue::PlaybackQueue;

fn track(id: &str) -> Track {
    Track {
        id: id.to_string(),
        title: id.to_string(),
        artist: "Artist".to_string(),
        album: "Album".to_string(),
        album_artist: "Artist".to_string(),
        genre: String::new(),
        year: None,
        track_number: None,
        disc_number: None,
        duration_secs: 180.0,
        file_path: format!("/music/{id}.flac"),
        file_size: 0,
        replaygain_track_gain: None,
        replaygain_track_peak: None,
        normalization_source: None,
        file_modified_unix: None,
        date_added: "2024-01-01T00:00:00Z".to_string(),
    }
}

#[test]
fn rollback_allocates_fresh_revision_and_invalidates_preloaded_tokens() {
    let mut queue = PlaybackQueue::new();
    queue.replace(vec![track("A"), track("B")]);
    let before = queue.revision();
    let (token, _) = queue.preload_candidate().expect("preload candidate");

    {
        let mut transaction = QueueTransaction::begin(&mut queue);
        assert_eq!(
            transaction
                .queue_mut()
                .next(true)
                .map(|track| track.id.as_str()),
            Some("B")
        );
        assert_eq!(transaction.queue().get_current_index(), Some(1));
    }

    assert_eq!(queue.get_current_index(), Some(0));
    assert!(
        queue.revision() >= before + 2,
        "mutation and rollback must both advance the payload revision"
    );
    assert!(
        !token.is_current(),
        "pre-rollback preload token must not revive"
    );
    let (fresh, _) = queue.preload_candidate().expect("fresh candidate");
    assert!(fresh.is_current());
    assert_eq!(
        queue
            .commit_preloaded_next(fresh)
            .map(|track| track.id.as_str()),
        Some("B")
    );
}
