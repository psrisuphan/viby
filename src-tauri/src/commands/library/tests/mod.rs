use super::{
    build_reveal_command, normalize_windows_explorer_path, refresh_artwork_after_scan,
    register_library_folders, resolve_track_path_to_reveal, run_clear_play_history_blocking,
    unregister_library_folder, windows_explorer_raw_arg,
};
use crate::error::AppError;
use crate::library::artwork::resize::resize_artwork;
use crate::library::artwork::selection::{
    artwork_fallback_candidates, artwork_source_key, read_bounded_artwork, resolve_artwork_source,
};
use crate::library::artwork::{
    FULLSCREEN_ARTWORK_SIZE, STANDARD_ARTWORK_SIZE, THUMBNAIL_ARTWORK_SIZE,
    artwork_size_from_query, fetch_raw_artwork, fetch_sized_artwork,
};
use crate::library::database::Database;
use crate::library::play_history::{PlayHistoryShutdownOutcome, PlayHistoryWriter};
use crate::library::scan::{
    AliasRemap, AliasRemapHook, MAX_SCAN_ERROR_DETAILS, OwnedScanGuard, ScanEvent, ScanGuard,
    ScanSummary, collect_scan_candidates, finish_scan, prune_scanned_roots, run_bounded_scan_tasks,
    run_guarded_library_scan_with, run_guarded_worker, scan_folders, scan_library_inner_guarded,
    scan_library_inner_with_folders_guarded, scan_worker_count,
};
use crate::models::{ScanIssue, ScanPayload, ScanRootOutcome, ScanRootStatus, ScanStatus, Track};
use crate::{ArtworkCache, ScanLock};
use image::{DynamicImage, ImageFormat};
use std::collections::{HashMap, HashSet};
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

mod aliases;
mod artwork;
mod history;
mod normalization;
mod overlapping_pruning;
mod reveal;
mod scan_lifecycle;
mod search;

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

fn track_for_path(id: &str, path: &Path) -> Track {
    let fingerprint = crate::library::metadata::FileFingerprint::for_path(path);
    let file_size = fingerprint.file_size;
    let file_modified_unix = fingerprint.file_modified_unix_ns;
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

fn artwork_png(width: u32, height: u32) -> Vec<u8> {
    let mut source = Cursor::new(Vec::new());
    DynamicImage::new_rgb8(width, height)
        .write_to(&mut source, ImageFormat::Png)
        .unwrap();
    source.into_inner()
}

#[test]
fn scan_candidate_detects_a_subsecond_mtime_change_at_the_same_size() {
    let directory = TestTempDir::new("viby-fingerprint-test");
    let path = directory.join("song.wav");
    write_valid_wav(&path);
    let path_string = path.to_string_lossy().into_owned();
    let fingerprint = crate::library::metadata::FileFingerprint::for_path(&path);
    let stored_ns = fingerprint.file_modified_unix_ns.expect("file mtime");

    let fingerprint_row = |modified_unix_ns: i64| {
        HashMap::from([(
            path_string.clone(),
            crate::library::database::TrackFingerprint {
                id: "existing".to_string(),
                file_path: path_string.clone(),
                file_size: fingerprint.file_size,
                file_modified_unix: Some(modified_unix_ns),
                date_added: "2024-01-01T00:00:00Z".to_string(),
            },
        )])
    };

    // A stored nanosecond value one tick older (as a same-size edit within
    // the same second would leave) must be re-read as a changed candidate.
    let mut cache = crate::library::path_identity::CanonicalTargetCache::default();
    let (changed, _seen_targets) = collect_scan_candidates(
        vec![path_string.clone()],
        &fingerprint_row(stored_ns - 1),
        &mut cache,
    );
    assert_eq!(changed.len(), 1);
    assert!(changed[0].is_changed);
    assert_eq!(changed[0].id, "existing");

    // The exact stored fingerprint stays out of the candidate set.
    let mut cache = crate::library::path_identity::CanonicalTargetCache::default();
    let (unchanged, _seen_targets) = collect_scan_candidates(
        vec![path_string.clone()],
        &fingerprint_row(stored_ns),
        &mut cache,
    );
    assert!(unchanged.is_empty());
}
