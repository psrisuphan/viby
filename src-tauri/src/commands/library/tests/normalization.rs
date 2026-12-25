use super::super::{
    NormalizationOutcome, analyze_and_store_normalization, analyze_tracks,
    normalization_worker_count,
};
use super::*;
use crate::audio::normalization::NormalizationAnalysis;
use crate::models::NormalizationProgress;
use std::sync::Condvar;

fn track(index: usize) -> Track {
    Track {
        id: format!("track-{index}"),
        title: format!("Track {index}"),
        artist: "Artist".to_string(),
        album: "Album".to_string(),
        album_artist: "Artist".to_string(),
        genre: "Unknown".to_string(),
        year: None,
        track_number: None,
        disc_number: None,
        duration_secs: 1.0,
        file_path: format!("/music/{index}.flac"),
        file_size: 1,
        replaygain_track_gain: None,
        replaygain_track_peak: None,
        normalization_source: None,
        file_modified_unix: Some(1),
        date_added: "2024-01-01T00:00:00Z".to_string(),
    }
}

fn analysis() -> NormalizationAnalysis {
    NormalizationAnalysis {
        gain_db: -4.0,
        peak: 0.5,
    }
}

/// Run a round over `count` tracks and return every progress event.
fn run_round<W>(count: usize, worker_count: usize, worker: W) -> Vec<NormalizationProgress>
where
    W: Fn(Track) -> Result<NormalizationOutcome, String> + Send + Sync + 'static,
{
    let mut events = Vec::new();
    tauri::async_runtime::block_on(analyze_tracks(
        (0..count).map(track).collect(),
        worker_count,
        worker,
        |progress| events.push(progress.clone()),
    ));
    events
}

fn processed(progress: &NormalizationProgress) -> usize {
    progress.analyzed + progress.skipped + progress.failed
}

#[test]
fn normalization_workers_use_half_the_cores_up_to_three() {
    let counts = [0, 1, 2, 3, 4, 6, 8, 64].map(normalization_worker_count);
    assert_eq!(counts, [1, 1, 1, 1, 2, 3, 3, 3]);
}

/// Highest number of workers that were active at once. Each worker waits for
/// `bound` of them to overlap, so a sequential run times out and reports 1.
fn max_active_workers(bound: usize) -> usize {
    #[derive(Default)]
    struct Active {
        now: usize,
        max: usize,
    }
    let state = Arc::new((Mutex::new(Active::default()), Condvar::new()));
    let worker_state = Arc::clone(&state);
    let events = run_round(9, bound, move |_| {
        let (active, changed) = &*worker_state;
        let mut guard = active.lock().unwrap();
        guard.now += 1;
        guard.max = guard.max.max(guard.now);
        changed.notify_all();
        let (guard, _) = changed
            .wait_timeout_while(guard, Duration::from_secs(5), |active| active.max < bound)
            .unwrap();
        // Stay active briefly without the lock, so a worker started beyond
        // the bound would be counted.
        drop(guard);
        thread::sleep(Duration::from_millis(5));
        active.lock().unwrap().now -= 1;
        Ok(NormalizationOutcome::Analyzed)
    });
    assert_eq!(events.last().unwrap().analyzed, 9);
    state.0.lock().unwrap().max
}

#[test]
fn normalization_runs_songs_concurrently_up_to_the_bound() {
    assert_eq!(max_active_workers(1), 1);
    assert_eq!(max_active_workers(3), 3);
}

#[test]
fn failing_and_panicking_tracks_do_not_stop_the_round() {
    let events = run_round(12, 3, |track| match track.id.as_str() {
        "track-1" => Err("fixture analysis failure".to_string()),
        "track-2" => panic!("fixture analysis panic"),
        "track-3" => Ok(NormalizationOutcome::Skipped),
        _ => Ok(NormalizationOutcome::Analyzed),
    });

    let last = events.last().unwrap();
    assert_eq!((last.analyzed, last.skipped, last.failed), (9, 1, 2));
    assert_eq!(processed(last), last.total);
}

#[test]
fn normalization_progress_is_reported_first_every_ten_and_at_the_end() {
    for (total, expected) in [
        (0, vec![0]),
        (3, vec![0, 3]),
        (20, vec![0, 10, 20]),
        (23, vec![0, 10, 20, 23]),
    ] {
        let events = run_round(total, 3, |_| Ok(NormalizationOutcome::Analyzed));
        assert_eq!(events.iter().map(processed).collect::<Vec<_>>(), expected);
        assert!(events.iter().all(|event| event.total == total));
    }
}

#[test]
fn analysis_is_stored_for_a_current_snapshot() {
    let db = Database::open(":memory:").unwrap();
    let snapshot = track(0);
    db.upsert_track(&snapshot).unwrap();

    let outcome = analyze_and_store_normalization(&db, &snapshot, |path| {
        assert_eq!(path, "/music/0.flac");
        Ok(Some(analysis()))
    });

    assert_eq!(outcome, Ok(NormalizationOutcome::Analyzed));
    let stored = db.get_track_by_path("/music/0.flac").unwrap().unwrap();
    assert_eq!(stored.replaygain_track_gain, Some(-4.0));
    assert_eq!(stored.replaygain_track_peak, Some(0.5));
    assert_eq!(stored.normalization_source.as_deref(), Some("analysis"));
}

#[test]
fn rescan_during_analysis_is_kept_and_counted_as_skipped() {
    let db = Database::open(":memory:").unwrap();
    let snapshot = track(0);
    db.upsert_track(&snapshot).unwrap();
    let rescanned = Track {
        file_size: 2,
        file_modified_unix: Some(2),
        replaygain_track_gain: Some(1.5),
        replaygain_track_peak: Some(0.9),
        normalization_source: Some("tag".to_string()),
        ..snapshot.clone()
    };

    let outcome = analyze_and_store_normalization(&db, &snapshot, |_| {
        db.upsert_track(&rescanned).unwrap();
        Ok(Some(analysis()))
    });

    assert_eq!(outcome, Ok(NormalizationOutcome::Skipped));
    let stored = db.get_track_by_path("/music/0.flac").unwrap().unwrap();
    assert_eq!(stored.replaygain_track_gain, Some(1.5));
    assert_eq!(stored.replaygain_track_peak, Some(0.9));
    assert_eq!(stored.normalization_source.as_deref(), Some("tag"));
}

#[test]
fn unmeasurable_and_unreadable_tracks_are_not_stored() {
    let db = Database::open(":memory:").unwrap();
    let snapshot = track(0);
    db.upsert_track(&snapshot).unwrap();

    assert_eq!(
        analyze_and_store_normalization(&db, &snapshot, |_| Ok(None)),
        Ok(NormalizationOutcome::Skipped)
    );
    assert_eq!(
        analyze_and_store_normalization(&db, &snapshot, |_| Err("unreadable".to_string())),
        Err("unreadable".to_string())
    );
    let stored = db.get_track_by_path("/music/0.flac").unwrap().unwrap();
    assert_eq!(stored.replaygain_track_gain, None);
}
