use super::*;
use crate::audio::player::AudioPlayer;
use crate::integrations::media::submit_current_track;

#[test]
fn cancelling_scan_caller_stops_events_and_holds_guard_until_worker_finishes() {
    tauri::async_runtime::block_on(async {
        let db = Database::open(":memory:").unwrap();
        let lock = Arc::new(ScanLock(AtomicBool::new(false)));
        assert!(lock.try_acquire());
        let events = Arc::new(Mutex::new(Vec::<&'static str>::new()));
        let caller_events = Arc::clone(&events);
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let (finished_tx, finished_rx) = tokio::sync::oneshot::channel();
        let (released_tx, released_rx) = mpsc::channel();
        let release_lock = Arc::clone(&lock);
        let guard = OwnedScanGuard::from_release(move || {
            release_lock.release();
            let _ = released_tx.send(());
        });
        let caller = tauri::async_runtime::spawn(async move {
            let guard = Some(guard);
            let worker = run_guarded_worker(guard.as_ref(), "Scan regression", move || {
                started_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                finished_tx.send(()).unwrap();
            });
            let _ = worker.await;
            let _guard = guard;
            caller_events.lock().unwrap().push("terminal");
        });

        started_rx.await.unwrap();
        caller.abort();
        assert!(caller.await.is_err());
        assert!(matches!(
            register_library_folders(&db, &lock, &["/blocked".into()]),
            Err(AppError::ScanBusy)
        ));
        release_tx.send(()).unwrap();
        finished_rx.await.unwrap();
        // The worker drops its guard clone as it unwinds after signalling
        // completion; the release callback tells us when that landed.
        released_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("worker did not release the scan guard");
        register_library_folders(&db, &lock, &["/unblocked".into()]).unwrap();
        assert!(events.lock().unwrap().is_empty());
    });
}

#[test]
fn scan_guard_stays_held_through_terminal_events() {
    tauri::async_runtime::block_on(async {
        let db = Database::open(":memory:").unwrap();
        let lock = Arc::new(ScanLock(AtomicBool::new(false)));
        assert!(lock.try_acquire());
        let release_lock = Arc::clone(&lock);
        let guard = OwnedScanGuard::from_release(move || release_lock.release());
        let events = Arc::new(Mutex::new(Vec::new()));
        let terminal_events = Arc::clone(&events);
        let alias_hook: AliasRemapHook = Arc::new(|_, _| Ok(AliasRemap::noop()));
        let before_terminal_lock = Arc::clone(&lock);
        let terminal_lock = Arc::clone(&lock);
        let before_terminal_db = db.clone();
        let terminal_db = db.clone();
        let result = run_guarded_library_scan_with(
            &db,
            guard,
            alias_hook,
            |_, _| {},
            move |_| {
                assert!(matches!(
                    register_library_folders(
                        &before_terminal_db,
                        &before_terminal_lock,
                        &["/blocked".into()]
                    ),
                    Err(AppError::ScanBusy)
                ));
            },
            move |event, _| {
                assert!(matches!(
                    register_library_folders(&terminal_db, &terminal_lock, &["/blocked".into()]),
                    Err(AppError::ScanBusy)
                ));
                terminal_events.lock().unwrap().push(event.as_str());
            },
        )
        .await
        .unwrap();

        assert_eq!(*events.lock().unwrap(), ["scan-progress", "scan-complete"]);
        assert_eq!(result.status, ScanStatus::Complete);
        register_library_folders(&db, &lock, &["/unblocked".into()]).unwrap();
    });
}

#[test]
fn completed_scan_refreshes_only_a_loaded_track_even_if_just_its_cover_changed() {
    let dir = TestTempDir::new("viby-scan-cover-refresh");
    let song = dir.join("song.wav");
    let cover = dir.join("cover.png");
    write_valid_wav(&song);
    std::fs::write(&cover, artwork_png(8, 8)).unwrap();
    let db = Database::open(":memory:").unwrap();
    add_library_root(&db, dir.path());
    scan_registered_roots(&db);
    let loaded = db
        .get_track_by_path(&song.to_string_lossy())
        .unwrap()
        .unwrap();

    let cache = Mutex::new(ArtworkCache::new(8, 4 * 1024 * 1024));
    let current_cover = || {
        fetch_raw_artwork(&loaded.id, &db, &cache)
            .unwrap()
            .unwrap()
            .0
    };
    let (player, _commands) = AudioPlayer::new_for_test();
    let scan = || {
        let mut notified = 0;
        let mut submitted = Vec::new();
        let result = tauri::async_runtime::block_on(run_guarded_library_scan_with(
            &db,
            OwnedScanGuard::from_release(|| {}),
            Arc::new(|_, _| Ok(AliasRemap::noop())),
            |_, _| {},
            |_| {
                refresh_artwork_after_scan(
                    &cache,
                    |_| notified += 1,
                    || {
                        submit_current_track(
                            &Mutex::new(()),
                            || player.get_state().current_track,
                            |track| submitted.push((track.id, current_cover())),
                        );
                    },
                );
            },
            |_, _| {},
        ))
        .unwrap();
        assert_eq!(result.status, ScanStatus::Complete);
        assert_eq!((result.new_tracks, result.changed_tracks), (0, 0));
        assert_eq!(notified, 1);
        submitted
    };

    assert!(scan().is_empty(), "nothing is loaded");

    // Cache the old cover, as publishing the track when it started does.
    let old_cover = current_cover();
    let new_cover = artwork_png(16, 16);
    std::fs::write(&cover, &new_cover).unwrap();
    assert_eq!(current_cover(), old_cover);

    player.seed_current_track_for_tests(loaded.clone(), 0.0);
    assert_eq!(scan(), [(loaded.id.clone(), new_cover)]);
}

#[test]
fn root_mutations_reject_a_busy_scan_and_succeed_after_it_finishes() {
    let base = std::env::temp_dir().join(format!("viby-scan-mutation-{}", uuid::Uuid::new_v4()));
    let root = base.join("music");
    let added_root = base.join("other");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&added_root).unwrap();
    let wav = root.join("new.wav");
    write_valid_wav(&wav);

    let db = Database::open(":memory:").unwrap();
    let scan_lock = ScanLock(AtomicBool::new(false));
    let root = root.to_string_lossy().into_owned();
    let added_paths = [added_root.to_string_lossy().into_owned()];
    let wav = wav.to_string_lossy();
    register_library_folders(&db, &scan_lock, std::slice::from_ref(&root)).unwrap();

    let mut attempted_mutations = false;
    {
        let _guard = ScanGuard::acquire(&scan_lock).unwrap();
        let mut summary = ScanSummary::default();
        tauri::async_runtime::block_on(scan_library_inner(&db, &mut summary, |_, _| {
            if attempted_mutations {
                return;
            }
            // Discovery has captured the root, but this scan has not written the track.
            assert!(db.get_track_by_path(&wav).unwrap().is_none());
            assert!(matches!(
                unregister_library_folder(&db, &scan_lock, &root),
                Err(AppError::ScanBusy)
            ));
            assert!(matches!(
                register_library_folders(&db, &scan_lock, &added_paths),
                Err(AppError::ScanBusy)
            ));
            assert_eq!(db.get_library_folders().unwrap(), vec![root.clone()]);
            attempted_mutations = true;
        }))
        .unwrap();
    }
    assert!(attempted_mutations);
    assert!(db.get_track_by_path(&wav).unwrap().is_some());

    unregister_library_folder(&db, &scan_lock, &root).unwrap();
    register_library_folders(&db, &scan_lock, &added_paths).unwrap();
    assert_eq!(db.get_library_folders().unwrap(), added_paths.to_vec());
    assert!(db.get_track_by_path(&wav).unwrap().is_none());
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn scan_workers_are_bounded() {
    assert_eq!(scan_worker_count(1), 1);
    assert_eq!(scan_worker_count(8), 4);
}

#[test]
fn scan_workers_report_fast_results_without_exceeding_the_bound() {
    let fast_result_reported = std::sync::Arc::new(AtomicBool::new(false));
    let slow_worker_started = std::sync::Arc::new(AtomicBool::new(false));
    let worker_count = std::sync::Arc::new(AtomicUsize::new(0));
    let max_workers = std::sync::Arc::new(AtomicUsize::new(0));
    let results = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));

    let worker_fast_reported = std::sync::Arc::clone(&fast_result_reported);
    let worker_slow_started = std::sync::Arc::clone(&slow_worker_started);
    let worker_active = std::sync::Arc::clone(&worker_count);
    let worker_max = std::sync::Arc::clone(&max_workers);
    let worker = move |name: &'static str| {
        let active = worker_active.fetch_add(1, Ordering::SeqCst) + 1;
        worker_max.fetch_max(active, Ordering::SeqCst);
        if name == "slow" {
            worker_slow_started.store(true, Ordering::SeqCst);
            let deadline = Instant::now() + Duration::from_secs(1);
            while !worker_fast_reported.load(Ordering::SeqCst) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
        } else if name == "fast" {
            let deadline = Instant::now() + Duration::from_secs(1);
            while !worker_slow_started.load(Ordering::SeqCst) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        if name == "failure" {
            worker_active.fetch_sub(1, Ordering::SeqCst);
            return Err("fixture metadata failure".to_string());
        }
        worker_active.fetch_sub(1, Ordering::SeqCst);
        Ok(name)
    };

    let jobs = ["slow", "fast", "failure", "last"]
        .into_iter()
        .map(|name| (name.to_string(), name))
        .collect::<Vec<_>>();
    let result_sink = std::sync::Arc::clone(&results);
    let callback_fast_reported = std::sync::Arc::clone(&fast_result_reported);

    tauri::async_runtime::block_on(run_bounded_scan_tasks(
        jobs,
        2,
        "Metadata worker",
        worker,
        move |path, result| {
            if path == "fast" {
                callback_fast_reported.store(true, Ordering::SeqCst);
            }
            result_sink.lock().unwrap().push((path, result));
        },
    ));

    let results = results.lock().unwrap();
    assert_eq!(results.len(), 4);
    assert_eq!(results[0].0, "fast");
    assert_eq!(max_workers.load(Ordering::SeqCst), 2);
    assert!(results.iter().any(|(path, result)| {
        path == "failure" && result.as_ref().unwrap_err() == "fixture metadata failure"
    }));
    assert!(
        results
            .iter()
            .any(|(path, result)| path == "last" && result.is_ok())
    );
}

#[test]
fn cancelling_scan_workers_does_not_submit_the_queued_files() {
    let started = std::sync::Arc::new(AtomicUsize::new(0));
    let worker_started = std::sync::Arc::clone(&started);
    let jobs = (0..8)
        .map(|index| (format!("file-{index}"), index))
        .collect::<Vec<_>>();
    let result = tauri::async_runtime::block_on(async {
        tokio::time::timeout(
            Duration::from_millis(10),
            run_bounded_scan_tasks(
                jobs,
                2,
                "Metadata worker",
                move |index| {
                    worker_started.fetch_add(1, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(100));
                    Ok(index)
                },
                |_, _| {},
            ),
        )
        .await
    });

    assert!(result.is_err());
    std::thread::sleep(Duration::from_millis(120));
    assert!(started.load(Ordering::SeqCst) <= 2);
}

#[test]
fn metadata_failure_preserves_tracks_in_affected_root() {
    let db = Database::open(":memory:").unwrap();
    let track = Track {
        id: "incomplete-scan".to_string(),
        title: "Track".to_string(),
        artist: "Artist".to_string(),
        album: "Album".to_string(),
        album_artist: "Artist".to_string(),
        genre: "Unknown".to_string(),
        year: None,
        track_number: None,
        disc_number: None,
        duration_secs: 0.0,
        file_path: "/music/deleted.mp3".to_string(),
        file_size: 1,
        replaygain_track_gain: None,
        replaygain_track_peak: None,
        normalization_source: None,
        file_modified_unix: None,
        date_added: "2024-01-01T00:00:00Z".to_string(),
    };
    db.upsert_track(&track).unwrap();

    let scanned_roots = vec![("/music".to_string(), vec!["/music/present.mp3".to_string()])];
    assert_eq!(
        prune_scanned_roots(
            &db,
            &scanned_roots,
            &[],
            &[],
            &[ScanIssue {
                path: "/music/unreadable.mp3".to_string(),
                error: "fixture failure".to_string(),
            }],
            &HashSet::new(),
        )
        .unwrap(),
        0
    );
    assert!(db.get_track(&track.id).unwrap().is_some());
}

#[test]
fn scan_folders_keeps_successful_roots_when_another_root_fails() {
    let root = std::env::temp_dir().join(format!("viby-scan-ok-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let audio_path = root.join("present.mp3");
    std::fs::write(&audio_path, b"audio fixture").unwrap();
    let unavailable = root.with_file_name(format!(
        "{}-unavailable",
        root.file_name().unwrap().to_string_lossy()
    ));
    let folders = vec![
        root.to_string_lossy().into_owned(),
        unavailable.to_string_lossy().into_owned(),
    ];

    let discovery = scan_folders(&folders);

    assert_eq!(discovery.scanned_roots.len(), 1);
    assert_eq!(
        discovery.files,
        vec![audio_path.to_string_lossy().into_owned()]
    );
    assert_eq!(discovery.folder_errors.len(), 1);
    assert_eq!(discovery.folder_errors[0].path, folders[1]);
    assert!(!discovery.folder_errors[0].error.is_empty());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn discovery_progress_precedes_stats_and_a_disappearing_file_protects_its_root() {
    let root = std::env::temp_dir().join(format!("viby-scan-stat-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let wav = root.join("present.wav");
    write_valid_wav(&wav);
    let db = Database::open(":memory:").unwrap();
    let existing = track_for_path("existing", &wav);
    db.upsert_track(&existing).unwrap();
    let root_path = root.to_string_lossy().into_owned();

    let mut summary = ScanSummary::default();
    let mut progress = Vec::new();
    let outcome = tauri::async_runtime::block_on(scan_library_inner_with_folders(
        &db,
        &mut summary,
        vec![root_path.clone()],
        |summary, status| {
            if progress.is_empty() {
                assert_eq!(summary.total_files, 1);
                std::fs::remove_file(&wav).unwrap();
            }
            progress.push((status, summary.processed_files));
        },
    ));
    let terminal = finish_scan(&summary, outcome, |_, _| {}).unwrap();

    assert_eq!(
        progress,
        [
            (ScanStatus::Scanning, 0),
            (ScanStatus::Processing, 0),
            (ScanStatus::Processing, 1),
        ]
    );
    assert_eq!(terminal.skipped_files, 1);
    assert_eq!(terminal.removed_tracks, 0);
    let root_result = root_outcome(&terminal, &root_path);
    assert_eq!(root_result.status, ScanRootStatus::Partial);
    assert!(root_result.pruning_skipped);
    assert!(db.get_track(&existing.id).unwrap().is_some());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn scan_lifecycle_reports_real_root_and_metadata_outcomes_conservatively() {
    let base = std::env::temp_dir().join(format!("viby-scan-lifecycle-{}", uuid::Uuid::new_v4()));
    let healthy_root = base.join("healthy");
    let partial_root = base.join("partial");
    let empty_child_root = base.join("empty-child");
    let unavailable_root = base.join("unavailable");
    let empty_child = empty_child_root.join("last-audio-directory");
    std::fs::create_dir_all(&healthy_root).unwrap();
    std::fs::create_dir_all(&partial_root).unwrap();
    std::fs::create_dir_all(&empty_child).unwrap();

    let unchanged_healthy = healthy_root.join("known.mp3");
    let new_healthy = healthy_root.join("new.wav");
    let corrupt_audio = partial_root.join("corrupt.mp3");
    let unchanged_empty_child_root = empty_child_root.join("known.mp3");
    std::fs::write(&unchanged_healthy, b"unchanged scan fixture").unwrap();
    write_valid_wav(&new_healthy);
    std::fs::write(&corrupt_audio, b"not a readable audio file").unwrap();
    std::fs::write(&unchanged_empty_child_root, b"unchanged scan fixture").unwrap();

    let database = Database::open(":memory:").unwrap();
    for root in [
        &healthy_root,
        &partial_root,
        &empty_child_root,
        &unavailable_root,
    ] {
        database
            .add_library_folder(root.to_string_lossy().as_ref())
            .unwrap();
    }
    let unchanged_healthy_track = track_for_path("unchanged-healthy", &unchanged_healthy);
    let unchanged_empty_track = track_for_path("unchanged-empty-root", &unchanged_empty_child_root);
    let stale_healthy = track_for_path("stale-healthy", &healthy_root.join("removed.mp3"));
    let stale_partial = track_for_path("stale-partial", &partial_root.join("removed.mp3"));
    let stale_empty_child = track_for_path(
        "stale-empty-child",
        &empty_child.join("last-file-removed.mp3"),
    );
    for track in [
        &unchanged_healthy_track,
        &unchanged_empty_track,
        &stale_healthy,
        &stale_partial,
        &stale_empty_child,
    ] {
        database.upsert_track(track).unwrap();
    }
    let mut summary = ScanSummary::default();
    let mut progress_events = Vec::new();
    let outcome = tauri::async_runtime::block_on(scan_library_inner(
        &database,
        &mut summary,
        |summary, status| {
            progress_events.push((
                status_name(status).to_string(),
                summary.payload(status, None, false),
            ));
        },
    ));

    assert!(outcome.is_ok());
    assert_eq!(summary.total_files, 4);
    assert_eq!(summary.processed_files, 4);
    assert_eq!(summary.new_tracks, 1);
    assert_eq!(summary.changed_tracks, 0);
    assert_eq!(summary.file_errors.len(), 1);
    assert_eq!(
        summary.file_errors[0].path,
        corrupt_audio.to_string_lossy().into_owned()
    );
    assert_eq!(summary.folder_errors.len(), 1);
    assert_eq!(
        summary.folder_errors[0].path,
        unavailable_root.to_string_lossy().into_owned()
    );
    assert_eq!(summary.removed_tracks, 1);
    assert!(
        progress_events
            .iter()
            .any(|(status, _)| status == "scanning")
    );
    assert!(
        progress_events
            .iter()
            .any(|(status, _)| status == "processing")
    );

    let mut terminal_events = Vec::new();
    let terminal = finish_scan(&summary, outcome, |name, payload| {
        terminal_events.push((name.as_str().to_string(), payload.clone()));
    })
    .unwrap();
    assert_eq!(terminal_events.len(), 2);
    assert_eq!(terminal_events[0].0, "scan-progress");
    assert_eq!(terminal_events[1].0, "scan-complete");
    assert!(terminal.partial_success);

    let healthy_path = healthy_root.to_string_lossy();
    let partial_path = partial_root.to_string_lossy();
    let empty_child_root_path = empty_child_root.to_string_lossy();
    let unavailable_path = unavailable_root.to_string_lossy();
    assert_eq!(
        root_outcome(&terminal, &healthy_path).status,
        ScanRootStatus::Complete
    );
    assert_eq!(
        root_outcome(&terminal, &partial_path).status,
        ScanRootStatus::Partial
    );
    assert_eq!(root_outcome(&terminal, &partial_path).skipped_files, 1);
    assert!(root_outcome(&terminal, &partial_path).pruning_skipped);
    assert_eq!(
        root_outcome(&terminal, &empty_child_root_path).protected_empty_subtrees,
        1
    );
    assert_eq!(
        root_outcome(&terminal, &unavailable_path).status,
        ScanRootStatus::Error
    );
    assert!(root_outcome(&terminal, &unavailable_path).pruning_skipped);

    assert!(database.get_track(&stale_healthy.id).unwrap().is_none());
    assert!(database.get_track(&stale_partial.id).unwrap().is_some());
    assert!(database.get_track(&stale_empty_child.id).unwrap().is_some());
    assert!(
        database
            .get_track(&unchanged_healthy_track.id)
            .unwrap()
            .is_some()
    );
    assert!(
        database
            .get_track(&unchanged_empty_track.id)
            .unwrap()
            .is_some()
    );
    assert!(
        database
            .get_track_by_path(&new_healthy.to_string_lossy())
            .unwrap()
            .is_some()
    );
    drop(database);
    std::fs::remove_dir_all(base).unwrap();
}
