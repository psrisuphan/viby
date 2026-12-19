use super::{
    AliasRemap, AliasRemapHook, FULLSCREEN_ARTWORK_SIZE, MAX_SCAN_ERROR_DETAILS, OwnedScanGuard,
    STANDARD_ARTWORK_SIZE, ScanEvent, ScanGuard, ScanIssue, ScanSummary, THUMBNAIL_ARTWORK_SIZE,
    artwork_size_from_query, artwork_source_key, build_reveal_command, fetch_raw_artwork,
    fetch_sized_artwork, finish_scan, normalize_windows_explorer_path, prune_scanned_roots,
    read_bounded_artwork, register_library_folders, resize_artwork, resolve_track_path_to_reveal,
    run_bounded_scan_tasks, run_clear_play_history_blocking, run_guarded_library_scan_with,
    run_guarded_worker, scan_folders, scan_library_inner_guarded,
    scan_library_inner_with_folders_guarded, scan_worker_count, unregister_library_folder,
    windows_explorer_raw_arg,
};
use crate::error::AppError;
use crate::library::database::Database;
use crate::library::play_history::{PlayHistoryShutdownOutcome, PlayHistoryWriter};
use crate::models::{ScanPayload, ScanRootOutcome, ScanRootStatus, ScanStatus, Track};
use crate::{ArtworkCache, ScanLock};
use image::{DynamicImage, ImageFormat};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::io::Cursor;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

async fn scan_library_inner<F>(
    db: &Database,
    summary: &mut ScanSummary,
    emit_progress: F,
) -> Result<(), AppError>
where
    F: FnMut(&ScanSummary, ScanStatus) + Send,
{
    scan_library_inner_guarded(db, summary, None, None, emit_progress).await
}

async fn scan_library_inner_with_folders<F>(
    db: &Database,
    summary: &mut ScanSummary,
    folders: Vec<String>,
    emit_progress: F,
) -> Result<(), AppError>
where
    F: FnMut(&ScanSummary, ScanStatus) + Send,
{
    scan_library_inner_with_folders_guarded(db, summary, folders, None, None, emit_progress).await
}

impl ScanEvent {
    fn as_str(self) -> &'static str {
        match self {
            Self::Progress => "scan-progress",
            Self::Complete => "scan-complete",
        }
    }
}

fn write_valid_wav(path: &Path) {
    let sample_rate = 8_000u32;
    let data = vec![128u8; 800];
    let mut wav = Vec::with_capacity(44 + data.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36u32 + data.len() as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&8u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
    wav.extend_from_slice(&data);
    std::fs::write(path, wav).unwrap();
}

struct TestTempDir {
    path: std::path::PathBuf,
}

impl TestTempDir {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!("{prefix}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self {
            path: path.canonicalize().unwrap(),
        }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn join(&self, relative: &str) -> std::path::PathBuf {
        self.path.join(relative)
    }
}

impl Drop for TestTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn add_library_root(db: &Database, root: &Path) {
    db.add_library_folder(root.to_string_lossy().as_ref())
        .unwrap();
}

fn scan_roots(db: &Database, roots: &[&Path]) -> ScanPayload {
    let mut summary = ScanSummary::default();
    let outcome = tauri::async_runtime::block_on(scan_library_inner_with_folders(
        db,
        &mut summary,
        roots
            .iter()
            .map(|root| root.to_string_lossy().into_owned())
            .collect(),
        |_, _| {},
    ));
    finish_scan(&summary, outcome, |_, _| {}).unwrap()
}

fn scan_registered_roots(db: &Database) -> ScanPayload {
    let mut summary = ScanSummary::default();
    let outcome = tauri::async_runtime::block_on(scan_library_inner(db, &mut summary, |_, _| {}));
    finish_scan(&summary, outcome, |_, _| {}).unwrap()
}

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

fn insert_rejection_trigger(db_path: &Path) {
    let conn = rusqlite::Connection::open(db_path).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER reject_track_insert
         BEFORE INSERT ON tracks
         BEGIN SELECT RAISE(ABORT, 'forced upsert failure'); END;",
    )
    .unwrap();
}

fn delete_rejection_trigger(db_path: &Path, track_id: &str) {
    let conn = rusqlite::Connection::open(db_path).unwrap();
    let escaped_track_id = track_id.replace('\'', "''");
    conn.execute_batch(&format!(
        "CREATE TRIGGER reject_track_delete
         BEFORE DELETE ON tracks WHEN OLD.id = '{escaped_track_id}'
         BEGIN SELECT RAISE(ABORT, 'forced prune failure'); END"
    ))
    .unwrap();
}

#[test]
fn held_writer_clear_runs_off_executor_and_preserves_fifo_order() {
    let database = Database::open(":memory:").expect("in-memory database");
    database
        .upsert_track(&track_for_path("before", Path::new("/before")))
        .unwrap();
    database
        .upsert_track(&track_for_path("after", Path::new("/after")))
        .unwrap();
    let writer = Arc::new(PlayHistoryWriter::new(database.clone()).unwrap());

    let (locked, locked_rx) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    let lock_database = database.clone();
    let lock_thread = thread::spawn(move || {
        lock_database.with_writer_lock_for_test(|| {
            locked.send(()).unwrap();
            release_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("test should release held database writer");
        });
    });
    locked_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("test writer did not acquire database lock");

    writer.try_record_play("before", "test").unwrap();

    let clear_writer = Arc::clone(&writer);
    let (executor_thread_tx, executor_thread_rx) = mpsc::channel();
    let (clear_thread_tx, clear_thread_rx) = mpsc::channel();
    let clear = tauri::async_runtime::spawn(async move {
        executor_thread_tx.send(thread::current().id()).unwrap();
        run_clear_play_history_blocking(move || {
            clear_thread_tx.send(thread::current().id()).unwrap();
            clear_writer.clear_history().map_err(AppError::Database)
        })
        .await
    });
    let executor_thread = executor_thread_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("clear command should start on the async executor");
    let clear_thread = clear_thread_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("clear should start on a blocking worker");
    assert_ne!(clear_thread, executor_thread);

    let (responsive_tx, responsive_rx) = mpsc::channel();
    let responsive = tauri::async_runtime::spawn(async move {
        responsive_tx
            .send(())
            .expect("another async action should run while clear waits");
    });
    responsive_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("async executor stalled while clear waited on the writer");

    let deadline = Instant::now() + Duration::from_secs(2);
    while writer.pending_commands_for_test() < 2 {
        assert!(
            Instant::now() < deadline,
            "clear was not accepted behind the held record"
        );
        thread::yield_now();
    }

    writer.try_record_play("after", "test").unwrap();

    release.send(()).unwrap();
    lock_thread.join().unwrap();
    tauri::async_runtime::block_on(async {
        clear.await.expect("clear command task panicked").unwrap();
        responsive
            .await
            .expect("responsive async action task panicked");
    });
    writer.flush_for_test();

    assert_eq!(
        database.play_history_track_ids_for_test().unwrap(),
        ["after".to_string()]
    );
    writer.shutdown();
}

#[test]
fn clear_play_history_blocking_worker_preserves_errors() {
    let error = tauri::async_runtime::block_on(run_clear_play_history_blocking(|| {
        Err::<(), _>(AppError::Database("clear failed".to_string()))
    }))
    .unwrap_err();

    assert!(matches!(error, AppError::Database(message) if message == "clear failed"));
}

fn track_for_path(id: &str, path: &Path) -> Track {
    let file_metadata = std::fs::metadata(path).ok();
    let file_size = file_metadata
        .as_ref()
        .map(|metadata| metadata.len() as i64)
        .unwrap_or(0);
    let file_modified_unix = file_metadata
        .and_then(|metadata| metadata.modified().ok())
        .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs() as i64);
    Track {
        id: id.to_string(),
        title: format!("Track {id}"),
        artist: "Artist".to_string(),
        album: "Album".to_string(),
        album_artist: "Artist".to_string(),
        genre: "Unknown".to_string(),
        year: None,
        track_number: None,
        disc_number: None,
        duration_secs: 0.0,
        file_path: path.to_string_lossy().into_owned(),
        file_size,
        replaygain_track_gain: None,
        replaygain_track_peak: None,
        normalization_source: None,
        file_modified_unix,
        date_added: "2024-01-01T00:00:00Z".to_string(),
    }
}

fn root_outcome<'a>(payload: &'a ScanPayload, path: &str) -> &'a ScanRootOutcome {
    payload
        .root_outcomes
        .iter()
        .find(|outcome| outcome.path == path)
        .unwrap_or_else(|| panic!("missing scan outcome for root {path}"))
}

fn status_name(status: ScanStatus) -> &'static str {
    match status {
        ScanStatus::Scanning => "scanning",
        ScanStatus::Processing => "processing",
        ScanStatus::Complete => "complete",
        ScanStatus::Error => "error",
    }
}

fn test_track(path: &Path) -> Track {
    Track {
        id: "track-id".to_string(),
        title: "Test Track".to_string(),
        artist: "Test Artist".to_string(),
        album: "Test Album".to_string(),
        album_artist: "Test Artist".to_string(),
        genre: "Unknown".to_string(),
        year: None,
        track_number: None,
        disc_number: None,
        duration_secs: 180.0,
        file_path: path.to_string_lossy().into_owned(),
        file_size: 0,
        replaygain_track_gain: None,
        replaygain_track_peak: None,
        normalization_source: None,
        file_modified_unix: None,
        date_added: "2026-10-18T00:00:00Z".to_string(),
    }
}

#[test]
fn reveal_lookup_resolves_only_a_known_track_id() {
    let db = Database::open(":memory:").unwrap();
    let path = std::env::temp_dir().join(format!("viby-reveal-{}.flac", uuid::Uuid::new_v4()));
    std::fs::write(&path, b"audio").unwrap();
    db.upsert_track(&test_track(&path)).unwrap();

    let resolved = resolve_track_path_to_reveal(&db, "track-id").unwrap();
    assert_eq!(resolved, std::fs::canonicalize(&path).unwrap());
    assert!(resolve_track_path_to_reveal(&db, "untrusted-path").is_err());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn reveal_lookup_reports_missing_track_files() {
    let db = Database::open(":memory:").unwrap();
    let path = std::env::temp_dir().join(format!("viby-missing-{}.flac", uuid::Uuid::new_v4()));
    db.upsert_track(&test_track(&path)).unwrap();

    assert!(resolve_track_path_to_reveal(&db, "track-id").is_err());
}

#[test]
fn reveal_command_keeps_paths_as_arguments() {
    let path = Path::new("/music/Artist & Album/01 - Track.flac");
    let command = build_reveal_command(path).unwrap();
    let program = command.get_program().to_string_lossy();
    let args: Vec<_> = command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();

    #[cfg(target_os = "macos")]
    assert_eq!(
        (program.as_ref(), args),
        ("open", vec!["-R".to_string(), path.display().to_string()])
    );
    #[cfg(target_os = "windows")]
    assert_eq!(program.as_ref(), "explorer.exe");
    #[cfg(target_os = "linux")]
    assert_eq!(
        (program.as_ref(), args),
        (
            "xdg-open",
            vec![path.parent().unwrap().display().to_string()]
        )
    );
}

#[test]
fn windows_reveal_argument_quotes_the_path_as_one_raw_argument() {
    let path = Path::new(r"C:\Music Library\Artist & Album\01 - Track.flac");
    let argument = windows_explorer_raw_arg(path.as_os_str()).unwrap();
    assert_eq!(
        argument.to_string_lossy(),
        r#"/select,"C:\Music Library\Artist & Album\01 - Track.flac""#
    );
}

#[test]
fn windows_explorer_path_normalization_handles_verbatim_drive_and_unc_paths() {
    let drive = r"\\?\C:\Music Library\Track.flac";
    let normalized_drive =
        normalize_windows_explorer_path(&drive.encode_utf16().collect::<Vec<_>>());
    assert_eq!(
        String::from_utf16(&normalized_drive).unwrap(),
        r"C:\Music Library\Track.flac"
    );

    let unc = r"\\?\UNC\server\share\Music Library\Track.flac";
    let normalized_unc = normalize_windows_explorer_path(&unc.encode_utf16().collect::<Vec<_>>());
    assert_eq!(
        String::from_utf16(&normalized_unc).unwrap(),
        r"\\server\share\Music Library\Track.flac"
    );
}

#[test]
fn windows_explorer_path_normalization_preserves_regular_paths() {
    let path = r"C:\Music Library\Track.flac";
    let normalized = normalize_windows_explorer_path(&path.encode_utf16().collect::<Vec<_>>());
    assert_eq!(String::from_utf16(&normalized).unwrap(), path);
}

#[test]
fn windows_explorer_rejects_paths_that_exceed_the_safe_length() {
    let at_limit = format!(r"C:\{}", "a".repeat(256));
    assert_eq!(at_limit.encode_utf16().count(), 259);
    assert!(windows_explorer_raw_arg(OsStr::new(&at_limit)).is_ok());

    let over_limit = format!(r"C:\{}", "a".repeat(257));
    assert_eq!(over_limit.encode_utf16().count(), 260);
    let error = windows_explorer_raw_arg(OsStr::new(&over_limit)).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("too long for reliable Windows Explorer selection")
    );
    assert!(error.to_string().contains("Open a shorter parent folder"));

    let verbatim_unc = format!(r"\\?\UNC\server\share\{}", "a".repeat(250));
    assert!(windows_explorer_raw_arg(OsStr::new(&verbatim_unc)).is_err());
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

#[test]
fn overlapping_roots_import_once_and_keep_the_same_track_and_relations_on_reversed_rescan() {
    use crate::models::{Playlist, TrackEqOverride};

    let base = std::env::temp_dir().join(format!("viby-scan-overlap-{}", uuid::Uuid::new_v4()));
    let parent_root = base.join("library");
    let nested_root = parent_root.join("nested");
    std::fs::create_dir_all(&nested_root).unwrap();
    let wav = nested_root.join("new.wav");
    write_valid_wav(&wav);

    let database = Database::open(":memory:").unwrap();
    add_library_root(&database, &parent_root);
    add_library_root(&database, &nested_root);
    let parent = parent_root.to_string_lossy().into_owned();
    let nested = nested_root.to_string_lossy().into_owned();

    let mut first_summary = ScanSummary::default();
    let first_outcome = tauri::async_runtime::block_on(scan_library_inner_with_folders(
        &database,
        &mut first_summary,
        vec![parent.clone(), nested.clone()],
        |_, _| {},
    ));
    let first = finish_scan(&first_summary, first_outcome, |_, _| {}).unwrap();

    assert_eq!(first.status, ScanStatus::Complete);
    assert_eq!(first.total_files, 1);
    assert_eq!(first.processed_files, 1);
    assert_eq!(first.new_tracks, 1);
    assert_eq!(root_outcome(&first, &parent).discovered_files, 1);
    assert_eq!(root_outcome(&first, &nested).discovered_files, 1);
    assert_eq!(database.get_all_file_paths().unwrap().len(), 1);
    let first_track = database
        .get_track_by_path(&wav.to_string_lossy())
        .unwrap()
        .unwrap();
    let track_id = first_track.id.clone();

    database
        .create_playlist(&Playlist {
            id: "overlap-playlist".to_string(),
            name: "Keep scanned track".to_string(),
            track_count: 0,
            created_at: "2024-01-01T00:00:00Z".to_string(),
            updated_at: "2024-01-01T00:00:00Z".to_string(),
        })
        .unwrap();
    database
        .add_tracks_to_playlist("overlap-playlist", std::slice::from_ref(&track_id))
        .unwrap();
    database.record_play(&track_id).unwrap();
    database
        .save_track_eq_override(&TrackEqOverride {
            track_id: track_id.clone(),
            enabled: true,
            preamp_db: -1.0,
            gains: vec![0.0; 10],
            updated_at: "2024-01-01T00:00:00Z".to_string(),
        })
        .unwrap();

    let mut reversed_summary = ScanSummary::default();
    let reversed_outcome = tauri::async_runtime::block_on(scan_library_inner_with_folders(
        &database,
        &mut reversed_summary,
        vec![nested.clone(), parent.clone()],
        |_, _| {},
    ));
    let reversed = finish_scan(&reversed_summary, reversed_outcome, |_, _| {}).unwrap();

    assert_eq!(reversed.status, ScanStatus::Complete);
    assert_eq!(reversed.total_files, 1);
    assert_eq!(reversed.processed_files, 1);
    assert_eq!(reversed.new_tracks, 0);
    assert_eq!(reversed.changed_tracks, 0);
    let remaining_paths = database.get_all_file_paths().unwrap();
    assert_eq!(remaining_paths.len(), 1);
    let rescanned_track = database
        .get_track_by_path(&wav.to_string_lossy())
        .unwrap()
        .unwrap();
    assert_eq!(rescanned_track.id, track_id);
    assert_eq!(
        database
            .get_playlist_tracks("overlap-playlist")
            .unwrap()
            .len(),
        1
    );
    assert_eq!(database.get_recently_played(10).unwrap().len(), 1);
    assert!(
        database
            .get_track_eq_override(&rescanned_track.id)
            .unwrap()
            .is_some()
    );

    drop(database);
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn overlapping_roots_import_once_when_nested_root_is_first() {
    let base = std::env::temp_dir().join(format!(
        "viby-scan-overlap-reversed-{}",
        uuid::Uuid::new_v4()
    ));
    let parent_root = base.join("library");
    let nested_root = parent_root.join("nested");
    std::fs::create_dir_all(&nested_root).unwrap();
    let wav = nested_root.join("new.wav");
    write_valid_wav(&wav);

    let database = Database::open(":memory:").unwrap();
    add_library_root(&database, &parent_root);
    add_library_root(&database, &nested_root);
    let mut summary = ScanSummary::default();
    let outcome = tauri::async_runtime::block_on(scan_library_inner_with_folders(
        &database,
        &mut summary,
        vec![
            nested_root.to_string_lossy().into_owned(),
            parent_root.to_string_lossy().into_owned(),
        ],
        |_, _| {},
    ));
    let terminal = finish_scan(&summary, outcome, |_, _| {}).unwrap();

    assert_eq!(terminal.status, ScanStatus::Complete);
    assert_eq!(terminal.total_files, 1);
    assert_eq!(terminal.processed_files, 1);
    assert_eq!(terminal.new_tracks, 1);
    assert_eq!(database.get_all_file_paths().unwrap().len(), 1);
    let imported = database
        .get_track_by_path(&wav.to_string_lossy())
        .unwrap()
        .unwrap();
    assert!(!imported.id.is_empty());

    drop(database);
    std::fs::remove_dir_all(base).unwrap();
}

#[cfg(unix)]
#[test]
fn new_symlink_aliases_are_deduplicated_by_physical_file() {
    use std::os::unix::fs::symlink;

    let temp = TestTempDir::new("viby-scan-alias-dedup");
    let external_song = temp.join("external/song.wav");
    std::fs::create_dir_all(external_song.parent().unwrap()).unwrap();
    write_valid_wav(&external_song);

    // A new direct spelling wins over a new symlink spelling regardless
    // of which registered root is scanned first.
    let target_root = temp.join("direct/target-root");
    let alias_root = temp.join("direct/alias-root");
    std::fs::create_dir_all(&target_root).unwrap();
    std::fs::create_dir_all(&alias_root).unwrap();
    let target = target_root.join("song.wav");
    let alias = alias_root.join("song.wav");
    write_valid_wav(&target);
    symlink(&target, &alias).unwrap();
    for roots in [
        [alias_root.as_path(), target_root.as_path()],
        [target_root.as_path(), alias_root.as_path()],
    ] {
        let db = Database::open(":memory:").unwrap();
        let terminal = scan_roots(&db, &roots);
        assert_eq!(
            (
                terminal.total_files,
                terminal.processed_files,
                terminal.new_tracks,
                terminal.removed_tracks,
            ),
            (2, 2, 1, 0)
        );
        assert_eq!(
            db.get_all_file_paths().unwrap(),
            vec![target.to_string_lossy().into_owned()]
        );
        let rescanned = scan_roots(&db, &roots);
        assert_eq!((rescanned.new_tracks, rescanned.changed_tracks), (0, 0));
    }

    // Two new symlinks to an unwalked external file still describe one
    // physical track.
    let alias_a_root = temp.join("two/a-root");
    let alias_b_root = temp.join("two/b-root");
    std::fs::create_dir_all(&alias_a_root).unwrap();
    std::fs::create_dir_all(&alias_b_root).unwrap();
    let link_a = alias_a_root.join("song.wav");
    let link_b = alias_b_root.join("song.wav");
    symlink(&external_song, &link_a).unwrap();
    symlink(&external_song, &link_b).unwrap();
    for roots in [
        [alias_a_root.as_path(), alias_b_root.as_path()],
        [alias_b_root.as_path(), alias_a_root.as_path()],
    ] {
        let db = Database::open(":memory:").unwrap();
        let terminal = scan_roots(&db, &roots);
        assert_eq!(
            (
                terminal.total_files,
                terminal.processed_files,
                terminal.new_tracks,
            ),
            (2, 2, 1)
        );
        assert_eq!(
            db.get_all_file_paths().unwrap(),
            vec![link_a.to_string_lossy().into_owned()]
        );
        assert_eq!(scan_roots(&db, &roots).new_tracks, 0);
    }

    // A symlinked directory spelling plus a direct symlink file spelling
    // in one root must not admit two tracks for the same external file.
    let dir_alias_library = temp.join("dir-alias/library");
    std::fs::create_dir_all(&dir_alias_library).unwrap();
    let directory_link = dir_alias_library.join("linked-dir");
    let direct_alias = dir_alias_library.join("direct-alias.wav");
    symlink(external_song.parent().unwrap(), &directory_link).unwrap();
    symlink(&external_song, &direct_alias).unwrap();
    let db = Database::open(":memory:").unwrap();
    let terminal = scan_roots(&db, &[&dir_alias_library]);
    assert_eq!(
        (
            terminal.total_files,
            terminal.processed_files,
            terminal.new_tracks,
        ),
        (2, 2, 1)
    );
    assert_eq!(
        db.get_all_file_paths().unwrap(),
        vec![direct_alias.to_string_lossy().into_owned()]
    );
    assert_eq!(scan_roots(&db, &[&dir_alias_library]).new_tracks, 0);
}

#[cfg(unix)]
#[test]
fn suppressed_alias_is_readmitted_after_direct_root_removal() {
    use std::os::unix::fs::symlink;

    let temp = TestTempDir::new("viby-scan-readmit-alias");
    let target_root = temp.join("target-root");
    let alias_root = temp.join("alias-root");
    std::fs::create_dir_all(&target_root).unwrap();
    std::fs::create_dir_all(&alias_root).unwrap();
    let target = target_root.join("song.wav");
    let alias = alias_root.join("song.wav");
    write_valid_wav(&target);
    symlink(&target, &alias).unwrap();

    // A suppressed alias must become eligible when the direct path is no
    // longer under a registered root. Removal follows lexical coverage,
    // so the old direct track is removed rather than silently renamed.
    let db = Database::open(":memory:").unwrap();
    add_library_root(&db, &target_root);
    add_library_root(&db, &alias_root);
    assert_eq!(scan_registered_roots(&db).new_tracks, 1);
    let target_id = db
        .get_track_by_path(&target.to_string_lossy())
        .unwrap()
        .unwrap()
        .id;
    db.remove_library_folder(&target_root.to_string_lossy())
        .unwrap();
    assert!(db.get_track(&target_id).unwrap().is_none());
    assert_eq!(scan_registered_roots(&db).new_tracks, 1);
    let admitted_alias = db
        .get_track_by_path(&alias.to_string_lossy())
        .unwrap()
        .unwrap();
    assert_ne!(admitted_alias.id, target_id);
    assert_eq!(scan_registered_roots(&db).new_tracks, 0);
    assert_eq!(
        db.get_track_by_path(&alias.to_string_lossy())
            .unwrap()
            .unwrap()
            .id,
        admitted_alias.id
    );
}

#[cfg(unix)]
#[test]
fn legacy_alias_identity_and_relations_survive_when_direct_target_is_walked() {
    use crate::models::TrackEqOverride;
    use std::os::unix::fs::symlink;

    let temp = TestTempDir::new("viby-scan-legacy-alias");
    let target_root = temp.join("target-root");
    let alias_root = temp.join("alias-root");
    std::fs::create_dir_all(&target_root).unwrap();
    std::fs::create_dir_all(&alias_root).unwrap();
    let target = target_root.join("song.wav");
    let alias = alias_root.join("song.wav");
    write_valid_wav(&target);
    symlink(&target, &alias).unwrap();

    for roots in [
        [alias_root.as_path(), target_root.as_path()],
        [target_root.as_path(), alias_root.as_path()],
    ] {
        let db = Database::open(":memory:").unwrap();
        let legacy = track_for_path("legacy-alias", &alias);
        db.upsert_track(&legacy).unwrap();
        db.create_playlist(&crate::models::Playlist {
            id: "legacy-list".into(),
            name: "Legacy list".into(),
            track_count: 0,
            created_at: legacy.date_added.clone(),
            updated_at: legacy.date_added.clone(),
        })
        .unwrap();
        db.add_tracks_to_playlist("legacy-list", std::slice::from_ref(&legacy.id))
            .unwrap();
        db.record_play(&legacy.id).unwrap();
        db.save_track_eq_override(&TrackEqOverride {
            track_id: legacy.id.clone(),
            enabled: true,
            preamp_db: -2.0,
            gains: vec![0.0; 10],
            updated_at: legacy.date_added.clone(),
        })
        .unwrap();

        let terminal = scan_roots(&db, &roots);
        assert_eq!(
            (
                terminal.total_files,
                terminal.processed_files,
                terminal.new_tracks,
                terminal.changed_tracks,
                terminal.removed_tracks,
            ),
            (2, 2, 0, 0, 0)
        );
        assert_eq!(
            db.get_all_file_paths().unwrap(),
            vec![alias.to_string_lossy().into_owned()]
        );
        let stored = db.get_track(&legacy.id).unwrap().unwrap();
        assert_eq!(stored.file_path, alias.to_string_lossy());
        assert_eq!(stored.date_added, legacy.date_added);
        assert!(
            db.get_track_by_path(&target.to_string_lossy())
                .unwrap()
                .is_none()
        );
        assert_eq!(
            db.get_playlist_tracks("legacy-list").unwrap()[0].id,
            legacy.id
        );
        assert_eq!(db.get_recently_played(10).unwrap()[0].id, legacy.id);
        assert_eq!(
            db.get_track_eq_override(&legacy.id)
                .unwrap()
                .unwrap()
                .preamp_db,
            -2.0
        );
    }
}

#[cfg(unix)]
#[test]
fn duplicate_legacy_alias_rows_are_merged_without_losing_relations() {
    use crate::models::TrackEqOverride;
    use std::os::unix::fs::symlink;

    let temp = TestTempDir::new("viby-scan-duplicate-alias");
    let library = temp.join("library");
    std::fs::create_dir_all(&library).unwrap();
    let target = library.join("song.wav");
    let alias = library.join("alias.wav");
    write_valid_wav(&target);
    symlink(&target, &alias).unwrap();

    let db = Database::open(":memory:").unwrap();
    let target_track = track_for_path("legacy-target", &target);
    let alias_track = track_for_path("legacy-alias", &alias);
    db.upsert_track(&target_track).unwrap();
    db.upsert_track(&alias_track).unwrap();
    db.create_playlist(&crate::models::Playlist {
        id: "shared-list".into(),
        name: "Shared list".into(),
        track_count: 0,
        created_at: target_track.date_added.clone(),
        updated_at: target_track.date_added.clone(),
    })
    .unwrap();
    db.add_tracks_to_playlist(
        "shared-list",
        &[target_track.id.clone(), alias_track.id.clone()],
    )
    .unwrap();
    let entries_before: Vec<(String, u32)> = db
        .get_playlist_entries("shared-list")
        .unwrap()
        .into_iter()
        .map(|entry| (entry.id, entry.position))
        .collect();
    db.record_play(&alias_track.id).unwrap();
    db.save_track_eq_override(&TrackEqOverride {
        track_id: alias_track.id.clone(),
        enabled: true,
        preamp_db: -2.0,
        gains: vec![0.0; 10],
        updated_at: alias_track.date_added.clone(),
    })
    .unwrap();

    let terminal = scan_roots(&db, &[&library]);
    assert_eq!(
        (
            terminal.total_files,
            terminal.processed_files,
            terminal.new_tracks,
            terminal.changed_tracks,
            terminal.removed_tracks,
        ),
        (2, 2, 0, 0, 1)
    );
    assert_eq!(
        db.get_all_file_paths().unwrap(),
        vec![target.to_string_lossy().into_owned()]
    );
    assert!(db.get_track(&alias_track.id).unwrap().is_none());
    let survivor = db.get_track(&target_track.id).unwrap().unwrap();
    assert_eq!(survivor.file_path, target.to_string_lossy());
    let entries_after = db.get_playlist_entries("shared-list").unwrap();
    assert_eq!(entries_after.len(), entries_before.len());
    for (after, (entry_id, position)) in entries_after.iter().zip(entries_before) {
        assert_eq!(after.id, entry_id);
        assert_eq!(after.position, position);
        assert_eq!(after.track.id, target_track.id);
    }
    assert_eq!(db.get_recently_played(10).unwrap()[0].id, target_track.id);
    assert_eq!(
        db.get_track_eq_override(&target_track.id)
            .unwrap()
            .unwrap()
            .preamp_db,
        -2.0
    );
}

#[cfg(unix)]
#[test]
fn queued_play_history_for_duplicate_aliases_is_preserved_under_survivor() {
    use std::os::unix::fs::symlink;

    let temp = TestTempDir::new("viby-scan-history-alias");
    let library = temp.join("library");
    std::fs::create_dir_all(&library).unwrap();
    let target = library.join("song.wav");
    let alias = library.join("alias.wav");
    write_valid_wav(&target);
    symlink(&target, &alias).unwrap();

    let db = Database::open(temp.join("library.sqlite")).unwrap();
    let target_track = track_for_path("legacy-target", &target);
    let alias_track = track_for_path("legacy-alias", &alias);
    db.upsert_track(&target_track).unwrap();
    db.upsert_track(&alias_track).unwrap();
    let writer = Arc::new(PlayHistoryWriter::new(db.clone()).unwrap());

    // Hold the database writer so the queued duplicate play cannot insert
    // until reconciliation has installed the alias mapping in the worker.
    let (locked_tx, locked_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let lock_db = db.clone();
    let lock_thread = thread::spawn(move || {
        lock_db.with_writer_lock_for_test(|| {
            locked_tx.send(()).unwrap();
            release_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("test should release database writer");
        });
    });
    locked_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("test writer did not acquire database lock");
    writer
        .try_record_play("legacy-alias", "before-reconcile")
        .unwrap();

    let (hook_called_tx, hook_called_rx) = mpsc::channel();
    let scan_writer = Arc::clone(&writer);
    let alias_hook: AliasRemapHook = Arc::new(
        move |aliases: &HashMap<String, String>, _replacements: &HashMap<String, Track>| {
            hook_called_tx.send(()).unwrap();
            scan_writer.install_track_aliases(aliases).unwrap();
            Ok(AliasRemap::noop())
        },
    );
    let scan_db = db.clone();
    let scan_thread = thread::spawn(move || {
        let mut summary = ScanSummary::default();
        let outcome = tauri::async_runtime::block_on(scan_library_inner_with_folders_guarded(
            &scan_db,
            &mut summary,
            vec![library.to_string_lossy().into_owned()],
            None,
            Some(alias_hook),
            |_, _| {},
        ));
        finish_scan(&summary, outcome, |_, _| {}).unwrap()
    });

    hook_called_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("scan did not reach alias reconciliation");
    release_tx.send(()).unwrap();
    lock_thread.join().unwrap();
    let terminal = scan_thread.join().unwrap();

    assert_eq!(
        (
            terminal.new_tracks,
            terminal.changed_tracks,
            terminal.removed_tracks,
        ),
        (0, 0, 1)
    );
    assert!(db.get_track(&alias_track.id).unwrap().is_none());
    assert!(db.get_track(&target_track.id).unwrap().is_some());

    // A currently playing duplicate ID can still enqueue after the merge;
    // the installed mapping routes it to the surviving track as well.
    writer
        .try_record_play("legacy-alias", "after-reconcile")
        .unwrap();
    assert_eq!(
        writer.shutdown(),
        PlayHistoryShutdownOutcome::Completed {
            persisted_records: 2,
            failed_records: 0,
        }
    );
    let entries = db.play_history_entries_for_test().unwrap();
    assert_eq!(entries.len(), 2);
    assert!(
        entries
            .iter()
            .all(|(track_id, _)| track_id == "legacy-target")
    );
}

#[cfg(unix)]
#[test]
fn alias_hook_failure_aborts_reconciliation_without_deleting_duplicates() {
    use std::os::unix::fs::symlink;

    let temp = TestTempDir::new("viby-scan-hook-failure");
    let library = temp.join("library");
    std::fs::create_dir_all(&library).unwrap();
    let target = library.join("song.wav");
    let alias = library.join("alias.wav");
    write_valid_wav(&target);
    symlink(&target, &alias).unwrap();

    let db = Database::open(":memory:").unwrap();
    let target_track = track_for_path("legacy-target", &target);
    let alias_track = track_for_path("legacy-alias", &alias);
    db.upsert_track(&target_track).unwrap();
    db.upsert_track(&alias_track).unwrap();

    let hook_saw_alias = Arc::new(AtomicBool::new(false));
    let check = Arc::clone(&hook_saw_alias);
    let alias_hook: AliasRemapHook = Arc::new(move |aliases, _replacements| {
        if aliases.get("legacy-alias").map(String::as_str) == Some("legacy-target") {
            check.store(true, Ordering::SeqCst);
        }
        Err(AppError::Other("injected alias hook failure".to_string()))
    });
    let scan_db = db.clone();
    let outcome = thread::spawn(move || {
        let mut summary = ScanSummary::default();
        let outcome = tauri::async_runtime::block_on(scan_library_inner_with_folders_guarded(
            &scan_db,
            &mut summary,
            vec![library.to_string_lossy().into_owned()],
            None,
            Some(alias_hook),
            |_, _| {},
        ));
        finish_scan(&summary, outcome, |_, _| {})
    })
    .join()
    .unwrap();

    assert!(outcome.is_err());
    assert!(hook_saw_alias.load(Ordering::SeqCst));
    assert!(db.get_track(&target_track.id).unwrap().is_some());
    assert!(db.get_track(&alias_track.id).unwrap().is_some());
}

#[cfg(unix)]
#[test]
fn failed_merge_transaction_rolls_back_installed_aliases_and_keeps_duplicates() {
    use std::os::unix::fs::symlink;

    let temp = TestTempDir::new("viby-scan-merge-failure");
    let library = temp.join("library");
    std::fs::create_dir_all(&library).unwrap();
    let target = library.join("song.wav");
    let alias = library.join("alias.wav");
    write_valid_wav(&target);
    symlink(&target, &alias).unwrap();

    let db = Database::open(":memory:").unwrap();
    let target_track = track_for_path("legacy-target", &target);
    let alias_track = track_for_path("legacy-alias", &alias);
    db.upsert_track(&target_track).unwrap();
    db.upsert_track(&alias_track).unwrap();
    db.execute_batch_for_test(
        "CREATE TRIGGER reject_duplicate_delete
         BEFORE DELETE ON tracks WHEN OLD.id='legacy-alias'
         BEGIN SELECT RAISE(ABORT, 'injected reconciliation failure'); END;",
    )
    .unwrap();
    let writer = Arc::new(PlayHistoryWriter::new(db.clone()).unwrap());

    let hook_writer = Arc::clone(&writer);
    let alias_hook: AliasRemapHook = Arc::new(move |aliases, _replacements| {
        hook_writer.install_track_aliases(aliases).unwrap();
        let rollback_writer = Arc::clone(&hook_writer);
        let alias_keys: Vec<String> = aliases.keys().cloned().collect();
        Ok(AliasRemap::new(
            Box::new(|apply| apply().map(|merge| merge.removed_tracks)),
            Box::new(move || {
                rollback_writer.remove_track_aliases(&alias_keys).unwrap();
            }),
        ))
    });
    let scan_db = db.clone();
    let outcome = thread::spawn(move || {
        let mut summary = ScanSummary::default();
        let outcome = tauri::async_runtime::block_on(scan_library_inner_with_folders_guarded(
            &scan_db,
            &mut summary,
            vec![library.to_string_lossy().into_owned()],
            None,
            Some(alias_hook),
            |_, _| {},
        ));
        finish_scan(&summary, outcome, |_, _| {})
    })
    .join()
    .unwrap();

    assert!(outcome.is_err());
    assert!(db.get_track(&target_track.id).unwrap().is_some());
    assert!(db.get_track(&alias_track.id).unwrap().is_some());

    writer
        .try_record_play("legacy-alias", "after-failed-merge")
        .unwrap();
    assert_eq!(
        writer.shutdown(),
        PlayHistoryShutdownOutcome::Completed {
            persisted_records: 1,
            failed_records: 0,
        }
    );
    let entries = db.play_history_entries_for_test().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].0, "legacy-alias");
}

#[cfg(unix)]
#[test]
fn legacy_symlink_spelling_keeps_id_across_scan_and_root_removal_orders() {
    use std::os::unix::fs::symlink;

    let temp = TestTempDir::new("viby-scan-alias-roots");
    let parent = temp.join("parent");
    let child = parent.join("child");
    let alias = parent.join("alias");
    std::fs::create_dir_all(&child).unwrap();
    symlink(&child, &alias).unwrap();
    let target_file = child.join("song.wav");
    let alias_file = alias.join("song.wav");
    write_valid_wav(&target_file);
    assert_eq!(
        alias_file.canonicalize().unwrap(),
        target_file.canonicalize().unwrap()
    );
    let parent_root = parent.to_string_lossy().into_owned();
    let child_root = child.to_string_lossy().into_owned();
    let alias_root = alias.to_string_lossy().into_owned();

    for parent_removed_first in [false, true] {
        let db = Database::open(":memory:").unwrap();
        for root in [&parent, &child, &alias] {
            add_library_root(&db, root);
        }
        let mut linked = track_for_path("legacy-alias", &alias_file);
        // Force metadata refresh on the legacy entry on the first scan.
        linked.file_size = 0;
        db.upsert_track(&linked).unwrap();

        let terminal = scan_registered_roots(&db);
        assert_eq!(
            (
                terminal.total_files,
                terminal.processed_files,
                terminal.new_tracks,
                terminal.changed_tracks,
                terminal.removed_tracks,
            ),
            (2, 2, 0, 1, 0)
        );
        let stored = db.get_track(&linked.id).unwrap().unwrap();
        assert_eq!(stored.file_path, alias_file.to_string_lossy());
        assert_eq!(stored.date_added, linked.date_added);
        assert_eq!(
            db.get_all_file_paths().unwrap(),
            vec![alias_file.to_string_lossy().into_owned()]
        );

        // Removing the legacy alias registration does not delete the alias
        // entry while the parent still covers its spelling.
        db.remove_library_folder(&alias_root).unwrap();
        assert!(db.get_track(&linked.id).unwrap().is_some());
        if parent_removed_first {
            // No remaining root covers the alias spelling. Once the root
            // removal drops the alias entry, the remaining direct root
            // admits a fresh track for the target spelling.
            db.remove_library_folder(&parent_root).unwrap();
            assert!(db.get_track(&linked.id).unwrap().is_none());
            let terminal = scan_registered_roots(&db);
            assert_eq!((terminal.new_tracks, terminal.removed_tracks), (1, 0));
            let admitted = db
                .get_track_by_path(&target_file.to_string_lossy())
                .unwrap()
                .unwrap();
            assert_ne!(admitted.id, linked.id);
            db.remove_library_folder(&child_root).unwrap();
        } else {
            db.remove_library_folder(&child_root).unwrap();
            let terminal = scan_registered_roots(&db);
            assert_eq!(
                (
                    terminal.new_tracks,
                    terminal.changed_tracks,
                    terminal.removed_tracks,
                ),
                (0, 0, 0)
            );
            assert_eq!(
                db.get_all_file_paths().unwrap(),
                vec![alias_file.to_string_lossy().into_owned()]
            );
            db.remove_library_folder(&parent_root).unwrap();
        }
        assert!(db.get_all_file_paths().unwrap().is_empty());
    }
}

#[test]
fn failed_outer_root_does_not_protect_completed_nested_root() {
    let db = Database::open(":memory:").unwrap();
    let stale_nested = track_for_path("stale-nested", Path::new("/outer/child/removed.mp3"));
    let unseen_outer = track_for_path("unseen-outer", Path::new("/outer/other/removed.mp3"));
    db.upsert_track(&stale_nested).unwrap();
    db.upsert_track(&unseen_outer).unwrap();

    let removed = prune_scanned_roots(
        &db,
        &[(
            "/outer/child".to_string(),
            vec!["/outer/child/present.mp3".to_string()],
        )],
        &[],
        &[ScanIssue {
            path: "/outer".to_string(),
            error: "fixture outer root failure".to_string(),
        }],
        &[],
    )
    .unwrap();

    assert_eq!(removed, 1);
    assert!(db.get_track(&stale_nested.id).unwrap().is_none());
    assert!(db.get_track(&unseen_outer.id).unwrap().is_some());
}

#[test]
fn overlapping_partial_scan_keeps_root_pruning_protection_and_committed_counts() {
    let base = std::env::temp_dir().join(format!(
        "viby-scan-overlap-partial-{}",
        uuid::Uuid::new_v4()
    ));
    let parent_root = base.join("library");
    let nested_root = parent_root.join("nested");
    let empty_child = nested_root.join("empty-mount");
    std::fs::create_dir_all(&empty_child).unwrap();
    let wav = nested_root.join("new.wav");
    let corrupt = nested_root.join("corrupt.mp3");
    write_valid_wav(&wav);
    std::fs::write(&corrupt, b"invalid audio fixture").unwrap();

    let database = Database::open(":memory:").unwrap();
    add_library_root(&database, &parent_root);
    add_library_root(&database, &nested_root);
    let stale_nested = track_for_path("stale-overlap", &nested_root.join("removed.mp3"));
    let stale_empty = track_for_path("stale-empty-mount", &empty_child.join("removed.mp3"));
    database.upsert_track(&stale_nested).unwrap();
    database.upsert_track(&stale_empty).unwrap();

    let parent = parent_root.to_string_lossy().into_owned();
    let nested = nested_root.to_string_lossy().into_owned();
    let mut summary = ScanSummary::default();
    let outcome = tauri::async_runtime::block_on(scan_library_inner_with_folders(
        &database,
        &mut summary,
        vec![parent.clone(), nested.clone()],
        |_, _| {},
    ));
    let terminal = finish_scan(&summary, outcome, |_, _| {}).unwrap();

    assert_eq!(terminal.status, ScanStatus::Complete);
    assert!(terminal.partial_success);
    assert_eq!(terminal.total_files, 2);
    assert_eq!(terminal.processed_files, 2);
    assert_eq!(terminal.new_tracks, 1);
    assert_eq!(terminal.skipped_files, 1);
    assert_eq!(terminal.file_errors.len(), 1);
    assert_eq!(terminal.file_errors[0].path, corrupt.to_string_lossy());
    for root in [&parent, &nested] {
        let outcome = root_outcome(&terminal, root);
        assert_eq!(outcome.status, ScanRootStatus::Partial);
        assert_eq!(outcome.skipped_files, 1);
        assert!(outcome.pruning_skipped);
        assert!(outcome.protected_empty_subtrees > 0);
    }
    assert!(database.get_track(&stale_nested.id).unwrap().is_some());
    assert!(database.get_track(&stale_empty.id).unwrap().is_some());
    assert!(
        database
            .get_track_by_path(&wav.to_string_lossy())
            .unwrap()
            .is_some()
    );
    assert_eq!(database.get_all_file_paths().unwrap().len(), 3);

    drop(database);
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn empty_configuration_completes_with_one_terminal_result() {
    let database = Database::open(":memory:").unwrap();
    let mut summary = ScanSummary::default();
    let outcome =
        tauri::async_runtime::block_on(scan_library_inner(&database, &mut summary, |_, _| {}));
    let mut events = Vec::new();
    let terminal = finish_scan(&summary, outcome, |name, payload| {
        events.push((name.as_str().to_string(), payload.clone()));
    })
    .unwrap();

    assert_eq!(events.len(), 2);
    assert_eq!(events[0].0, "scan-progress");
    assert_eq!(events[1].0, "scan-complete");
    assert_eq!(events[0].1.status, ScanStatus::Complete);
    assert_eq!(events[1].1.status, ScanStatus::Complete);
    assert_eq!(
        terminal.message.as_deref(),
        Some("No library folders configured. Add a folder first.")
    );
    assert_eq!(terminal.total_tracks, Some(0));
    assert!(terminal.root_outcomes.is_empty());
}

#[test]
fn empty_root_completes_without_pruning_existing_tracks() {
    let base = std::env::temp_dir().join(format!("viby-scan-empty-{}", uuid::Uuid::new_v4()));
    let root = base.join("empty");
    std::fs::create_dir_all(&root).unwrap();
    let database = Database::open(base.join("library.sqlite")).unwrap();
    add_library_root(&database, &root);
    let stale = track_for_path("stale-empty", &root.join("removed.mp3"));
    database.upsert_track(&stale).unwrap();
    let database_owner = database;

    let mut summary = ScanSummary::default();
    let outcome = tauri::async_runtime::block_on(scan_library_inner(
        &database_owner,
        &mut summary,
        |_, _| {},
    ));
    let terminal = finish_scan(&summary, outcome, |_, _| {}).unwrap();

    assert_eq!(terminal.status, ScanStatus::Complete);
    let root_result = root_outcome(&terminal, &root.to_string_lossy());
    assert_eq!(root_result.status, ScanRootStatus::Complete);
    assert!(root_result.pruning_skipped);
    assert_eq!(root_result.protected_empty_subtrees, 1);
    assert_eq!(terminal.removed_tracks, 0);
    assert!(database_owner.get_track(&stale.id).unwrap().is_some());
    drop(database_owner);
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn all_roots_failing_emits_terminal_error_without_pruning() {
    let base = std::env::temp_dir().join(format!("viby-scan-offline-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&base).unwrap();
    let root = base.join("offline");
    let database = Database::open(base.join("library.sqlite")).unwrap();
    add_library_root(&database, &root);
    let stale = track_for_path("stale-offline", &root.join("removed.mp3"));
    database.upsert_track(&stale).unwrap();
    let database_owner = database;

    let mut summary = ScanSummary::default();
    let outcome = tauri::async_runtime::block_on(scan_library_inner(
        &database_owner,
        &mut summary,
        |_, _| {},
    ));
    let mut events = Vec::new();
    let terminal = finish_scan(&summary, outcome, |name, payload| {
        events.push((name.as_str().to_string(), payload.clone()));
    });

    assert!(terminal.is_err());
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].0, "scan-progress");
    assert_eq!(events[1].0, "scan-complete");
    assert_eq!(events[1].1.status, ScanStatus::Error);
    assert_eq!(events[1].1.failed_folders, 1);
    assert_eq!(
        root_outcome(&events[1].1, &root.to_string_lossy()).status,
        ScanRootStatus::Error
    );
    assert!(database_owner.get_track(&stale.id).unwrap().is_some());
    drop(database_owner);
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn failed_upsert_reports_only_committed_track_counts() {
    let base = std::env::temp_dir().join(format!("viby-scan-upsert-{}", uuid::Uuid::new_v4()));
    let root = base.join("music");
    std::fs::create_dir_all(&root).unwrap();
    let wav = root.join("new.wav");
    write_valid_wav(&wav);
    let db_path = base.join("library.sqlite");
    let database = Database::open(&db_path).unwrap();
    add_library_root(&database, &root);
    insert_rejection_trigger(&db_path);
    let database_owner = database;

    let mut summary = ScanSummary::default();
    let outcome = tauri::async_runtime::block_on(scan_library_inner(
        &database_owner,
        &mut summary,
        |_, _| {},
    ));
    let mut events = Vec::new();
    let terminal = finish_scan(&summary, outcome, |name, payload| {
        events.push((name.as_str().to_string(), payload.clone()));
    });

    assert!(terminal.is_err());
    assert_eq!(events.len(), 2);
    let terminal_payload = &events[1].1;
    assert_eq!(terminal_payload.status, ScanStatus::Error);
    assert_eq!(terminal_payload.new_tracks, 0);
    assert_eq!(terminal_payload.changed_tracks, 0);
    assert_eq!(terminal_payload.removed_tracks, 0);
    assert!(
        database_owner
            .get_track_by_path(&wav.to_string_lossy())
            .unwrap()
            .is_none()
    );
    drop(database_owner);
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn prune_failure_reports_committed_upsert_and_retains_stale_track() {
    let base = std::env::temp_dir().join(format!("viby-scan-prune-{}", uuid::Uuid::new_v4()));
    let root = base.join("music");
    std::fs::create_dir_all(&root).unwrap();
    let wav = root.join("new.wav");
    write_valid_wav(&wav);
    let db_path = base.join("library.sqlite");
    let database = Database::open(&db_path).unwrap();
    add_library_root(&database, &root);
    let stale = track_for_path("stale-prune", &root.join("removed.mp3"));
    database.upsert_track(&stale).unwrap();
    delete_rejection_trigger(&db_path, &stale.id);
    let database_owner = database;

    let mut summary = ScanSummary::default();
    let outcome = tauri::async_runtime::block_on(scan_library_inner(
        &database_owner,
        &mut summary,
        |_, _| {},
    ));
    let mut events = Vec::new();
    let terminal = finish_scan(&summary, outcome, |name, payload| {
        events.push((name.as_str().to_string(), payload.clone()));
    });

    assert!(terminal.is_err());
    assert_eq!(events.len(), 2);
    let terminal_payload = &events[1].1;
    assert_eq!(terminal_payload.status, ScanStatus::Error);
    assert_eq!(terminal_payload.new_tracks, 1);
    assert_eq!(terminal_payload.changed_tracks, 0);
    assert_eq!(terminal_payload.removed_tracks, 0);
    assert_eq!(
        root_outcome(terminal_payload, &root.to_string_lossy()).status,
        ScanRootStatus::Aborted
    );
    assert!(
        database_owner
            .get_track_by_path(&wav.to_string_lossy())
            .unwrap()
            .is_some()
    );
    assert!(database_owner.get_track(&stale.id).unwrap().is_some());
    drop(database_owner);
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn successful_partial_scan_and_fatal_scan_both_emit_terminal_events() {
    let mut summary = ScanSummary {
        total_files: 3,
        processed_files: 3,
        new_tracks: 1,
        folder_errors: vec![ScanIssue {
            path: "/offline/music".to_string(),
            error: "unavailable root".to_string(),
        }],
        file_errors: vec![ScanIssue {
            path: "/music/bad.mp3".to_string(),
            error: "unsupported file".to_string(),
        }],
        ..ScanSummary::default()
    };
    let mut events = Vec::new();
    let result = finish_scan(&summary, Ok(()), |name, payload| {
        events.push((name.as_str().to_string(), payload.clone()));
    })
    .unwrap();

    assert_eq!(events.len(), 2);
    assert_eq!(events[0].0, "scan-progress");
    assert_eq!(events[1].0, "scan-complete");
    assert_eq!(result.status, ScanStatus::Complete);
    assert!(result.partial_success);
    assert_eq!(result.skipped_files, 1);
    assert_eq!(result.failed_folders, 1);
    assert_eq!(result.file_errors[0].path, "/music/bad.mp3");
    assert_eq!(events[1].1, result);

    events.clear();
    summary.file_errors.clear();
    let error = AppError::Other("database read failed".to_string());
    assert!(
        finish_scan(&summary, Err(error), |name, payload| {
            events.push((name.as_str().to_string(), payload.clone()));
        })
        .is_err()
    );
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].1.status, ScanStatus::Error);
    assert_eq!(events[0].1.error.as_deref(), Some("database read failed"));
    assert_eq!(events[1].0, "scan-complete");
    assert!(!events[1].1.partial_success);
}

#[test]
fn scan_terminal_error_details_are_bounded_but_counts_are_complete() {
    let summary = ScanSummary {
        file_errors: (0..MAX_SCAN_ERROR_DETAILS + 1)
            .map(|index| ScanIssue {
                path: format!("/music/{index}.mp3"),
                error: "fixture failure".to_string(),
            })
            .collect(),
        ..ScanSummary::default()
    };

    let payload = summary.payload(ScanStatus::Complete, None, true);

    assert_eq!(payload.skipped_files, MAX_SCAN_ERROR_DETAILS + 1);
    assert_eq!(payload.file_errors.len(), MAX_SCAN_ERROR_DETAILS);
    assert!(payload.error_details_truncated);
}

#[test]
fn successful_parent_prunes_its_stale_tracks_but_protects_failed_nested_root() {
    use crate::models::{Playlist, TrackEqOverride};

    let temp = TestTempDir::new("viby-scan-parent");
    let base = temp.path();
    let nested = base.join("offline");
    write_valid_wav(&base.join("present.wav"));
    let db = Database::open(":memory:").unwrap();
    add_library_root(&db, base);
    // The nested root is configured but absent, so only the parent walk
    // can complete. A similarly named sibling is not protected.
    add_library_root(&db, &nested);
    let stale = track_for_path("stale-sibling", &base.join("offline-other/removed.mp3"));
    let retained = track_for_path("retained", &nested.join("previous.mp3"));
    db.upsert_track(&stale).unwrap();
    db.upsert_track(&retained).unwrap();
    db.create_playlist(&Playlist {
        id: "retained-list".into(),
        name: "Retained list".into(),
        track_count: 0,
        created_at: retained.date_added.clone(),
        updated_at: retained.date_added.clone(),
    })
    .unwrap();
    db.add_tracks_to_playlist("retained-list", std::slice::from_ref(&retained.id))
        .unwrap();
    db.record_play(&retained.id).unwrap();
    db.save_track_eq_override(&TrackEqOverride {
        track_id: retained.id.clone(),
        enabled: true,
        preamp_db: -2.0,
        gains: vec![0.0; 10],
        updated_at: retained.date_added.clone(),
    })
    .unwrap();

    let mut summary = ScanSummary::default();
    let outcome = tauri::async_runtime::block_on(scan_library_inner(&db, &mut summary, |_, _| {}));
    let terminal = finish_scan(&summary, outcome, |_, _| {}).unwrap();
    assert_eq!(terminal.status, ScanStatus::Complete);
    assert!(terminal.partial_success);
    assert_eq!(terminal.failed_folders, 1);
    assert_eq!(
        root_outcome(&terminal, &base.to_string_lossy()).status,
        ScanRootStatus::Complete
    );
    assert_eq!(
        root_outcome(&terminal, &nested.to_string_lossy()).status,
        ScanRootStatus::Error
    );
    assert_eq!(terminal.new_tracks, 1);
    assert_eq!(terminal.removed_tracks, 1);
    assert!(db.get_track(&stale.id).unwrap().is_none());
    assert!(db.get_track(&retained.id).unwrap().is_some());
    assert_eq!(
        db.get_playlist_tracks("retained-list").unwrap()[0].id,
        retained.id
    );
    assert_eq!(db.get_recently_played(10).unwrap()[0].id, retained.id);
    assert_eq!(
        db.get_track_eq_override(&retained.id)
            .unwrap()
            .unwrap()
            .preamp_db,
        -2.0
    );
}

#[test]
fn shared_alias_rollback_runs_once_across_commit_failure_and_remap_cleanup() {
    let calls = Arc::new(AtomicUsize::new(0));
    let callback_calls = Arc::clone(&calls);
    let rollback = super::idempotent_rollback(move || {
        callback_calls.fetch_add(1, Ordering::SeqCst);
    });
    let for_commit = Arc::clone(&rollback);
    let for_remap = Arc::clone(&rollback);
    let remap = AliasRemap::new(
        Box::new(move |_apply| {
            for_commit();
            Err(AppError::Other("injected merge failure".to_string()))
        }),
        Box::new(move || for_remap()),
    );
    let result = remap.commit(|| {
        Ok(crate::library::database::DuplicateAliasMerge {
            removed_tracks: 0,
            replacements: HashMap::new(),
        })
    });
    assert!(result.is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn metadata_error_in_nested_successful_root_keeps_failed_ancestor_protection() {
    let db = Database::open(":memory:").unwrap();
    let stale_nested = track_for_path("stale-failed-sub", Path::new("/music/bad/sub/removed.mp3"));
    let stale_parent = track_for_path("stale-parent", Path::new("/music/removed.mp3"));
    db.upsert_track(&stale_nested).unwrap();
    db.upsert_track(&stale_parent).unwrap();

    let scanned_roots = vec![
        ("/music".to_string(), vec!["/music/present.mp3".to_string()]),
        (
            "/music/bad/sub".to_string(),
            vec!["/music/bad/sub/present.mp3".to_string()],
        ),
    ];
    let removed = prune_scanned_roots(
        &db,
        &scanned_roots,
        &[],
        &[ScanIssue {
            path: "/music/bad".to_string(),
            error: "fixture nested root failure".to_string(),
        }],
        &[ScanIssue {
            path: "/music/bad/sub/corrupt.mp3".to_string(),
            error: "fixture metadata failure".to_string(),
        }],
    )
    .unwrap();

    assert_eq!(removed, 0);
    assert!(db.get_track(&stale_nested.id).unwrap().is_some());
    assert!(db.get_track(&stale_parent.id).unwrap().is_some());
}

#[test]
fn partial_scan_prunes_healthy_roots_and_preserves_failed_root() {
    let db = Database::open(":memory:").unwrap();
    let healthy = crate::models::Track {
        id: "stale-healthy".to_string(),
        title: "Stale healthy root".to_string(),
        artist: "Artist".to_string(),
        album: "Album".to_string(),
        album_artist: "Artist".to_string(),
        genre: "Unknown".to_string(),
        year: None,
        track_number: None,
        disc_number: None,
        duration_secs: 0.0,
        file_path: "/healthy/deleted.mp3".to_string(),
        file_size: 1,
        replaygain_track_gain: None,
        replaygain_track_peak: None,
        normalization_source: None,
        file_modified_unix: None,
        date_added: "2024-01-01T00:00:00Z".to_string(),
    };
    let failed = crate::models::Track {
        id: "stale-failed".to_string(),
        file_path: "/failed/deleted.mp3".to_string(),
        ..healthy.clone()
    };
    db.upsert_track(&healthy).unwrap();
    db.upsert_track(&failed).unwrap();
    let roots = vec![
        (
            "/healthy".to_string(),
            vec!["/healthy/present.mp3".to_string()],
        ),
        (
            "/failed".to_string(),
            vec!["/failed/unreadable.mp3".to_string()],
        ),
    ];

    let removed = prune_scanned_roots(
        &db,
        &roots,
        &[],
        &[],
        &[ScanIssue {
            path: "/failed/unreadable.mp3".to_string(),
            error: "fixture failure".to_string(),
        }],
    )
    .unwrap();

    assert_eq!(removed, 1);
    assert!(db.get_track(&healthy.id).unwrap().is_none());
    assert!(db.get_track(&failed.id).unwrap().is_some());
}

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

fn artwork_png(width: u32, height: u32) -> Vec<u8> {
    let mut source = Cursor::new(Vec::new());
    DynamicImage::new_rgb8(width, height)
        .write_to(&mut source, ImageFormat::Png)
        .unwrap();
    source.into_inner()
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
