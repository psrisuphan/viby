// =============================================================================
// commands/library.rs — Tauri commands for music library management
// =============================================================================
//
// These commands handle:
//   - Adding/removing library folders
//   - Scanning folders for audio files
//   - Browsing tracks, albums, artists, genres
//   - Searching the library
//   - Getting track artwork
// =============================================================================

use std::collections::{HashMap, HashSet};
#[cfg(any(target_os = "windows", test))]
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;

use crate::ArtworkCache;
use crate::NormalizationAnalysisLock;
use crate::NormalizationAnalysisStart;
use crate::ScanLock;
use crate::audio::player::AudioPlayer;
use crate::error::AppError;
use crate::library::database::{Database, DuplicateAliasMerge, TrackFingerprint};
use crate::library::metadata;
use crate::library::path_identity;
use crate::library::play_history::PlayHistoryWriter;
use crate::library::scanner;
use crate::models::{
    Album, AlbumKey, Artist, ArtworkCacheInvalidated, NormalizationAnalysisStatus,
    NormalizationProgress, ScanComplete, ScanIssue, ScanPayload, ScanProgress, ScanRootOutcome,
    ScanRootStatus, ScanStatus, SearchResults, TopArtist, Track,
};
use crate::playback::metadata_refresh;
use image::{ImageReader, Limits};
use tauri_specta::Event as _;

const MAX_SCAN_ERROR_DETAILS: usize = 100;

// Keep the scan's root snapshot valid until its track writes and pruning finish.
struct ScanGuard<'a>(&'a ScanLock);

impl<'a> ScanGuard<'a> {
    fn acquire(lock: &'a ScanLock) -> Result<Self, AppError> {
        if lock.try_acquire() {
            Ok(Self(lock))
        } else {
            Err(AppError::ScanBusy)
        }
    }
}

impl Drop for ScanGuard<'_> {
    fn drop(&mut self) {
        self.0.release();
    }
}

struct ScanLease(Option<Box<dyn FnOnce() + Send + Sync>>);

impl Drop for ScanLease {
    fn drop(&mut self) {
        if let Some(release) = self.0.take() {
            release();
        }
    }
}

/// Owned scan guard that can move into blocking workers. The last clone to
/// finish releases the lock, so cancelling the command future never unlocks
/// SQLite work that is still running.
struct OwnedScanGuard(Arc<ScanLease>);

impl Clone for OwnedScanGuard {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl OwnedScanGuard {
    fn acquire(app: &AppHandle, lock: &ScanLock) -> Result<Self, AppError> {
        if !lock.try_acquire() {
            return Err(AppError::ScanBusy);
        }
        let app = app.clone();
        Ok(Self::from_release(move || {
            if let Some(lock) = app.try_state::<ScanLock>() {
                lock.release();
            }
        }))
    }

    fn from_release(release: impl FnOnce() + Send + Sync + 'static) -> Self {
        Self(Arc::new(ScanLease(Some(Box::new(release)))))
    }
}

async fn run_guarded_worker<T: Send + 'static>(
    guard: Option<&OwnedScanGuard>,
    label: &'static str,
    task: impl FnOnce() -> T + Send + 'static,
) -> Result<T, AppError> {
    let guard = guard.cloned();
    super::worker::run_blocking_app(label, move || {
        let _guard = guard;
        task()
    })
    .await
}

// =============================================================================
// Library folder management
// =============================================================================

#[tauri::command]
#[specta::specta]
pub async fn pick_library_folders(app: AppHandle) -> Result<Vec<String>, AppError> {
    let (tx, rx) = tokio::sync::oneshot::channel();

    #[cfg(target_os = "linux")]
    {
        app.dialog()
            .file()
            .set_title("Select Music Folder")
            .pick_folder(move |res| {
                let _ = tx.send(res.map(|p| vec![p]));
            });
    }

    #[cfg(not(target_os = "linux"))]
    {
        app.dialog()
            .file()
            .set_title("Select Music Folders")
            .pick_folders(move |res| {
                let _ = tx.send(res);
            });
    }

    let Some(selected) = rx.await.unwrap_or(None) else {
        return Ok(Vec::new());
    };

    let paths = selected
        .into_iter()
        .map(|path| {
            path.into_path()
                .map_err(|_| AppError::Other("Selected folder is not local".to_string()))
        })
        .collect::<Result<Vec<_>, _>>()?;

    let worker_app = app.clone();
    super::worker::run_blocking_app(
        "Library folder registration",
        move || -> Result<Vec<String>, AppError> {
            let mut canonical_paths = Vec::with_capacity(paths.len());
            for path in paths {
                let path = path
                    .canonicalize()
                    .map_err(|e| AppError::Other(format!("Invalid music folder: {e}")))?;
                if !path.is_dir() {
                    return Err(AppError::Other(
                        "Selected path is not a directory".to_string(),
                    ));
                }
                canonical_paths.push(path.to_string_lossy().into_owned());
            }

            let db = worker_app.state::<Database>();
            let scan_lock = worker_app.state::<ScanLock>();
            register_library_folders(db.inner(), scan_lock.inner(), &canonical_paths)?;
            Ok(canonical_paths)
        },
    )
    .await?
}

fn register_library_folders(
    db: &Database,
    scan_lock: &ScanLock,
    paths: &[String],
) -> Result<(), AppError> {
    let _guard = ScanGuard::acquire(scan_lock)?;
    db.add_library_folders(paths).map_err(AppError::from)
}

/// Remove a music folder from the library.
///
/// Frontend: `invoke('remove_library_folder', { path: '/Users/me/Music' })`
#[tauri::command]
#[specta::specta]
pub async fn remove_library_folder(path: String, app: AppHandle) -> Result<(), AppError> {
    super::worker::run_blocking_app("Library folder removal", move || {
        let db = app.state::<Database>();
        let scan_lock = app.state::<ScanLock>();
        unregister_library_folder(db.inner(), scan_lock.inner(), &path)
    })
    .await?
}

fn unregister_library_folder(
    db: &Database,
    scan_lock: &ScanLock,
    path: &str,
) -> Result<(), AppError> {
    let _guard = ScanGuard::acquire(scan_lock)?;
    db.remove_library_folder(path).map_err(AppError::from)
}

/// Get all registered library folder paths.
///
/// Frontend: `const folders = await invoke('get_library_folders')`
#[tauri::command]
#[specta::specta]
pub async fn get_library_folders(db: State<'_, Database>) -> Result<Vec<String>, AppError> {
    let db = db.inner().clone();
    super::worker::run_blocking_app("Load library folders", move || {
        db.get_library_folders().map_err(AppError::from)
    })
    .await?
}

fn resolve_track_path_to_reveal(db: &Database, track_id: &str) -> Result<PathBuf, AppError> {
    let track = db
        .get_track(track_id)
        .map_err(AppError::from)?
        .ok_or_else(|| AppError::NotFound("Track not found in the library".to_string()))?;
    let path = std::fs::canonicalize(&track.file_path).map_err(|error| {
        AppError::NotFound(format!("Track file is no longer available: {error}"))
    })?;
    if !path.is_file() {
        return Err(AppError::NotFound(
            "Track file is no longer available".to_string(),
        ));
    }
    Ok(path)
}

fn build_reveal_command(path: &Path) -> Result<Command, AppError> {
    #[cfg(target_os = "macos")]
    {
        let mut command = Command::new("open");
        command.arg("-R").arg(path);
        Ok(command)
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;

        let raw_arg = windows_explorer_raw_arg(path.as_os_str())?;
        let mut command = Command::new("explorer.exe");
        command.raw_arg(raw_arg);
        Ok(command)
    }
    #[cfg(target_os = "linux")]
    {
        let parent = path.parent().ok_or_else(|| {
            AppError::Other("The track file does not have a containing folder".to_string())
        })?;
        let mut command = Command::new("xdg-open");
        command.arg(parent);
        Ok(command)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        let _ = path;
        Err(AppError::Other(
            "Revealing tracks in the file manager is not supported on this platform".to_string(),
        ))
    }
}

#[cfg(any(target_os = "windows", test))]
fn windows_explorer_raw_arg(path: &OsStr) -> Result<OsString, AppError> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};

        let normalized = normalize_windows_explorer_path(&path.encode_wide().collect::<Vec<_>>());
        ensure_windows_explorer_path_supported(&normalized)?;
        let mut argument = OsString::from("/select,\"");
        argument.push(OsString::from_wide(&normalized));
        argument.push("\"");
        Ok(argument)
    }
    #[cfg(not(windows))]
    {
        let encoded = path.to_string_lossy().encode_utf16().collect::<Vec<_>>();
        let normalized = normalize_windows_explorer_path(&encoded);
        ensure_windows_explorer_path_supported(&normalized)?;
        let normalized = String::from_utf16(&normalized).map_err(|_| {
            AppError::Other("The track path cannot be represented by Windows Explorer".to_string())
        })?;
        let mut argument = OsString::from("/select,\"");
        argument.push(normalized);
        argument.push("\"");
        Ok(argument)
    }
}

#[cfg(any(windows, test))]
fn normalize_windows_explorer_path(path: &[u16]) -> Vec<u16> {
    const VERBATIM_PREFIX: [u16; 4] = [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
    if !path.starts_with(&VERBATIM_PREFIX) {
        return path.to_vec();
    }

    let path = &path[VERBATIM_PREFIX.len()..];
    let has_unc_prefix = path.len() >= 4
        && (path[0] == b'U' as u16 || path[0] == b'u' as u16)
        && (path[1] == b'N' as u16 || path[1] == b'n' as u16)
        && (path[2] == b'C' as u16 || path[2] == b'c' as u16)
        && path[3] == b'\\' as u16;
    if has_unc_prefix {
        let mut normalized = vec![b'\\' as u16, b'\\' as u16];
        normalized.extend_from_slice(&path[4..]);
        return normalized;
    }

    path.to_vec()
}

#[cfg(any(windows, test))]
fn ensure_windows_explorer_path_supported(path: &[u16]) -> Result<(), AppError> {
    const MAX_PATH_WITH_TERMINATOR: usize = 260;
    if path.len() >= MAX_PATH_WITH_TERMINATOR {
        return Err(AppError::Other(
            "This file path is too long for reliable Windows Explorer selection. Open a shorter parent folder or shorten the path, then try again.".to_string(),
        ));
    }
    Ok(())
}

fn reveal_path_in_file_manager(path: &Path) -> Result<(), AppError> {
    let mut child = build_reveal_command(path)?.spawn()?;
    // File managers can exit non-zero after success, so the status is ignored; the wait only reaps the child.
    tauri::async_runtime::spawn_blocking(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Reveal a library track using its database ID, never a frontend-provided path.
#[tauri::command]
#[specta::specta]
pub async fn reveal_track_in_folder(track_id: String, app: AppHandle) -> Result<(), AppError> {
    super::worker::run_blocking_app("Reveal track in folder", move || {
        let path = {
            let db = app.state::<Mutex<Database>>();
            let db = db
                .lock()
                .map_err(|error| AppError::Other(error.to_string()))?;
            resolve_track_path_to_reveal(&db, &track_id)?
        };
        reveal_path_in_file_manager(&path)
    })
    .await?
}

// =============================================================================
// Library scanning
// =============================================================================

fn scan_worker_count(available_parallelism: usize) -> usize {
    available_parallelism.clamp(1, 4)
}

fn spawn_scan_task<I, O, W>(
    tasks: &mut tokio::task::JoinSet<(String, Result<O, String>)>,
    task_paths: &mut HashMap<tokio::task::Id, String>,
    path: String,
    input: I,
    worker: Arc<W>,
) where
    I: Send + 'static,
    O: Send + 'static,
    W: Fn(I) -> Result<O, String> + Send + Sync + 'static,
{
    let tracked_path = path.clone();
    let task_id = tasks.spawn_blocking(move || (path, worker(input))).id();
    task_paths.insert(task_id, tracked_path);
}

/// Run blocking scan tasks as they become available instead of submitting
/// fixed-size batches that delay fast results behind earlier slow files.
/// Dropping this future drops the JoinSet, so queued work is not submitted
/// after cancellation and at most `worker_count` jobs remain in flight.
async fn run_bounded_scan_tasks<J, I, O, W, C>(
    jobs: J,
    worker_count: usize,
    worker: W,
    mut on_result: C,
) where
    J: IntoIterator<Item = (String, I)> + Send,
    J::IntoIter: Send,
    I: Send + 'static,
    O: Send + 'static,
    W: Fn(I) -> Result<O, String> + Send + Sync + 'static,
    C: FnMut(String, Result<O, String>),
{
    let worker_count = worker_count.max(1);
    let worker = Arc::new(worker);
    let mut pending = jobs.into_iter();
    let mut tasks = tokio::task::JoinSet::new();
    let mut task_paths = HashMap::new();

    while tasks.len() < worker_count {
        let Some((path, input)) = pending.next() else {
            break;
        };
        spawn_scan_task(
            &mut tasks,
            &mut task_paths,
            path,
            input,
            Arc::clone(&worker),
        );
    }

    while let Some(result) = tasks.join_next_with_id().await {
        match result {
            Ok((task_id, (path, result))) => {
                task_paths.remove(&task_id);
                on_result(path, result);
            }
            Err(error) => {
                let path = task_paths
                    .remove(&error.id())
                    .unwrap_or_else(|| "unknown scan file".to_string());
                on_result(path, Err(format!("Metadata worker failed: {error}")));
            }
        }

        if let Some((path, input)) = pending.next() {
            spawn_scan_task(
                &mut tasks,
                &mut task_paths,
                path,
                input,
                Arc::clone(&worker),
            );
        }
    }
}

type AliasRemapCallback = Box<dyn FnOnce() + Send>;
type AliasCommitApply = Box<dyn FnOnce() -> Result<DuplicateAliasMerge, AppError> + Send>;
type AliasCommitCallback = Box<dyn FnOnce(AliasCommitApply) -> Result<usize, AppError> + Send>;

struct AliasRemap {
    on_commit: AliasCommitCallback,
    on_rollback: AliasRemapCallback,
}

impl AliasRemap {
    fn new(on_commit: AliasCommitCallback, on_rollback: AliasRemapCallback) -> Self {
        Self {
            on_commit,
            on_rollback,
        }
    }

    fn noop() -> Self {
        Self::new(
            Box::new(|apply| apply().map(|merge| merge.removed_tracks)),
            Box::new(|| {}),
        )
    }

    fn commit(
        self,
        apply: impl FnOnce() -> Result<DuplicateAliasMerge, AppError> + Send + 'static,
    ) -> Result<usize, AppError> {
        match (self.on_commit)(Box::new(apply)) {
            Ok(reconciled) => Ok(reconciled),
            Err(error) => {
                (self.on_rollback)();
                Err(error)
            }
        }
    }
}

type AliasRemapHook = Arc<
    dyn Fn(&HashMap<String, String>, &HashMap<String, Track>) -> Result<AliasRemap, AppError>
        + Send
        + Sync,
>;

fn idempotent_rollback(action: impl FnOnce() + Send + 'static) -> Arc<dyn Fn() + Send + Sync> {
    let action = Mutex::new(Some(action));
    Arc::new(move || {
        if let Some(action) = action
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            action();
        }
    })
}

#[derive(Clone, Debug, Default)]
struct ScanSummary {
    total_files: usize,
    processed_files: usize,
    current_file: String,
    new_tracks: usize,
    changed_tracks: usize,
    removed_tracks: usize,
    root_outcomes: Vec<ScanRootOutcome>,
    folder_errors: Vec<ScanIssue>,
    file_errors: Vec<ScanIssue>,
    message: Option<String>,
}

impl ScanSummary {
    fn payload(
        &self,
        status: ScanStatus,
        error: Option<&str>,
        include_failure_details: bool,
    ) -> ScanPayload {
        let partial_success = status == ScanStatus::Complete
            && (!self.folder_errors.is_empty() || !self.file_errors.is_empty());
        let folder_errors = if include_failure_details {
            self.folder_errors
                .iter()
                .take(MAX_SCAN_ERROR_DETAILS)
                .cloned()
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let file_errors = if include_failure_details {
            self.file_errors
                .iter()
                .take(MAX_SCAN_ERROR_DETAILS)
                .cloned()
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let root_outcomes = self
            .root_outcomes
            .iter()
            .take(MAX_SCAN_ERROR_DETAILS)
            .map(|root| {
                let mut root = root.clone();
                if !include_failure_details {
                    root.error = None;
                }
                root
            })
            .collect::<Vec<_>>();
        ScanPayload {
            total_files: self.total_files,
            processed_files: self.processed_files,
            current_file: self.current_file.clone(),
            status,
            new_tracks: self.new_tracks,
            changed_tracks: self.changed_tracks,
            removed_tracks: self.removed_tracks,
            skipped_files: self.file_errors.len(),
            failed_folders: self.folder_errors.len(),
            partial_success,
            error: error.map(str::to_string),
            error_details_truncated: include_failure_details
                && (self.folder_errors.len() > MAX_SCAN_ERROR_DETAILS
                    || self.file_errors.len() > MAX_SCAN_ERROR_DETAILS),
            root_outcomes_truncated: self.root_outcomes.len() > MAX_SCAN_ERROR_DETAILS,
            root_outcomes,
            folder_errors,
            file_errors,
            message: self.message.clone(),
            total_tracks: self.message.as_ref().map(|_| 0),
        }
    }
}

#[derive(Default)]
struct ScanDiscovery {
    scanned_roots: Vec<(String, Vec<String>)>,
    audio_empty_subtrees: Vec<String>,
    files: Vec<String>,
    root_outcomes: Vec<ScanRootOutcome>,
    folder_errors: Vec<ScanIssue>,
}

fn scan_folders(folders: &[String]) -> ScanDiscovery {
    let mut discovery = ScanDiscovery::default();
    let mut seen_files = HashSet::new();
    for folder in folders {
        match scanner::scan_directory_with_subtrees(folder) {
            Ok(scan) => {
                let discovered_files = scan.audio_files.len();
                let pruning_skipped = scan.audio_files.is_empty();
                // Deduplicate exact lexical paths across overlapping walks.
                // Lexical paths are track identity; canonical targets only
                // guide alias admission in collect_scan_candidates and
                // duplicate reconciliation (see library::path_identity).
                for file_path in &scan.audio_files {
                    if seen_files.insert(file_path.clone()) {
                        discovery.files.push(file_path.clone());
                    }
                }
                discovery
                    .audio_empty_subtrees
                    .extend(scan.audio_empty_subtrees);
                discovery
                    .scanned_roots
                    .push((folder.clone(), scan.audio_files));
                discovery.root_outcomes.push(ScanRootOutcome {
                    path: folder.clone(),
                    status: ScanRootStatus::Complete,
                    discovered_files,
                    pruning_skipped,
                    ..ScanRootOutcome::default()
                });
            }
            Err(error) => {
                discovery.root_outcomes.push(ScanRootOutcome {
                    path: folder.clone(),
                    status: ScanRootStatus::Error,
                    pruning_skipped: true,
                    error: Some(error.clone()),
                    ..ScanRootOutcome::default()
                });
                discovery.folder_errors.push(ScanIssue {
                    path: folder.clone(),
                    error,
                });
            }
        }
    }
    discovery
}

struct ScanCandidate {
    path: String,
    id: String,
    date_added: String,
    is_changed: bool,
}

fn collect_scan_candidates(
    files: Vec<String>,
    existing_by_path: &HashMap<String, TrackFingerprint>,
    canonical_targets_cache: &mut path_identity::CanonicalTargetCache,
) -> (Vec<ScanCandidate>, HashSet<PathBuf>) {
    let date_added = crate::utils::current_timestamp();
    let canonical_targets: HashMap<&str, Option<PathBuf>> = files
        .iter()
        .map(|path| {
            (
                path.as_str(),
                canonical_targets_cache.target(Path::new(path)),
            )
        })
        .collect();
    // Physical files confirmed present in this scan round. Carried into
    // pruning (same round) so an existing row whose stored spelling still
    // resolves to one of these targets is not pruned as lexically unseen,
    // e.g. after a case-only rename on a case-insensitive filesystem.
    // Canonical targets are filesystem-derived, not lowercased spellings,
    // so distinct files on case-sensitive filesystems stay distinct.
    let seen_canonical_targets: HashSet<PathBuf> = canonical_targets
        .values()
        .filter_map(|target| target.clone())
        .collect();
    // Any existing track claims its physical file regardless of which lexical
    // spelling is walked now, so a new alias never duplicates an existing ID.
    let existing_targets: HashSet<PathBuf> = existing_by_path
        .values()
        .filter_map(|track| canonical_targets_cache.target(Path::new(&track.file_path)))
        .collect();
    let mut new_groups: HashMap<PathBuf, Vec<&str>> = HashMap::new();
    for file_path in &files {
        if existing_by_path.contains_key(file_path) {
            continue;
        }
        let identity = canonical_targets
            .get(file_path.as_str())
            .and_then(|target| target.clone())
            .unwrap_or_else(|| PathBuf::from(file_path));
        if existing_targets.contains(&identity) {
            continue;
        }
        new_groups
            .entry(identity)
            .or_default()
            .push(file_path.as_str());
    }
    let mut admitted_new = HashSet::new();
    for (identity, paths) in &new_groups {
        if paths.len() == 1 {
            admitted_new.insert(paths[0]);
        } else if let Some(chosen) =
            path_identity::preferred_spelling(paths.iter().copied(), identity)
        {
            admitted_new.insert(chosen);
        }
    }

    let mut candidates = Vec::new();
    for file_path in &files {
        let existing = existing_by_path.get(file_path);
        if existing.is_none() && !admitted_new.contains(file_path.as_str()) {
            continue;
        }
        let path = Path::new(file_path);
        let fingerprint = metadata::FileFingerprint::for_path(path);

        match existing {
            Some(existing)
                if fingerprint.matches_stored(existing.file_size, existing.file_modified_unix) => {}
            Some(existing) => candidates.push(ScanCandidate {
                path: file_path.clone(),
                id: existing.id.clone(),
                date_added: existing.date_added.clone(),
                is_changed: true,
            }),
            None => candidates.push(ScanCandidate {
                path: file_path.clone(),
                id: uuid::Uuid::new_v4().to_string(),
                date_added: date_added.clone(),
                is_changed: false,
            }),
        }
    }
    (candidates, seen_canonical_targets)
}

fn emit_scan_progress(app: &AppHandle, summary: &ScanSummary, status: ScanStatus) {
    let _ = ScanProgress(summary.payload(status, None, false)).emit(app);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScanEvent {
    Progress,
    Complete,
}

fn finish_scan<F>(
    summary: &ScanSummary,
    outcome: Result<(), AppError>,
    mut emit: F,
) -> Result<ScanPayload, AppError>
where
    F: FnMut(ScanEvent, &ScanPayload),
{
    match outcome {
        Ok(()) => {
            let payload = summary.payload(ScanStatus::Complete, None, true);
            emit(ScanEvent::Progress, &payload);
            emit(ScanEvent::Complete, &payload);
            Ok(payload)
        }
        Err(error) => {
            let message = error.to_string();
            let mut failed_summary = summary.clone();
            for root in &mut failed_summary.root_outcomes {
                if matches!(
                    root.status,
                    ScanRootStatus::Complete | ScanRootStatus::Partial
                ) {
                    root.status = ScanRootStatus::Aborted;
                    root.pruning_skipped = true;
                    root.error = Some(message.clone());
                }
            }
            let payload = failed_summary.payload(ScanStatus::Error, Some(&message), true);
            emit(ScanEvent::Progress, &payload);
            emit(ScanEvent::Complete, &payload);
            Err(error)
        }
    }
}

fn prune_scanned_roots(
    db: &Database,
    scanned_roots: &[(String, Vec<String>)],
    audio_empty_subtrees: &[String],
    folder_errors: &[ScanIssue],
    file_errors: &[ScanIssue],
    seen_canonical_targets: &HashSet<PathBuf>,
) -> Result<usize, AppError> {
    let roots_without_file_errors: Vec<_> = scanned_roots
        .iter()
        .filter(|(root, _)| {
            !file_errors.iter().any(|issue| {
                std::path::Path::new(&issue.path).starts_with(std::path::Path::new(root))
            })
        })
        .cloned()
        .collect();
    let failed_roots: Vec<String> = folder_errors
        .iter()
        .map(|issue| issue.path.clone())
        .collect();
    db.remove_missing_tracks_from_scanned_roots(
        &roots_without_file_errors,
        audio_empty_subtrees,
        &failed_roots,
        seen_canonical_targets,
    )
    .map_err(AppError::from)
}

/// Scan all registered library folders for audio files.
/// This is a potentially long-running operation — progress events are emitted.
///
/// Frontend: `invoke('scan_library')`
///
/// Events emitted:
///   - `scan-progress`: preserves the existing `total_files`, `processed_files`,
///     `current_file`, and `status` fields, with additive failure summaries and
///     bounded named outcomes for each configured root. Root outcomes use
///     `complete`, `partial`, `error`, or `aborted`; `pruning_skipped` and
///     `protected_empty_subtrees` explain why old tracks may be retained.
///   - `scan-complete`: terminal summary emitted for both success and failure.
///
/// The scan:
///   1. Gets all registered library folders
///   2. Walks each folder recursively for audio files
///   3. Extracts metadata from each file
///   4. Stores/updates tracks in the database
///   5. Removes missing tracks only under fully traversed roots without metadata
///      failures. Failed roots protect their unseen paths even beneath a
///      successful ancestor, while completed successful descendant roots still
///      prune their own scope. Existing subtrees with no supported audio remain
///      protected, since an empty directory can also be an offline mount.
///      Removing the last audio file from an existing directory therefore
///      retains its prior tracks until audio returns or the library folder is
///      explicitly removed.
#[tauri::command]
#[specta::specta]
pub async fn scan_library(
    app: AppHandle,
    db: State<'_, Database>,
    scan_lock: State<'_, ScanLock>,
) -> Result<ScanPayload, AppError> {
    // A busy call must not emit events for a scan it did not start. The scan
    // runs inside the command future, so caller cancellation stops events;
    // blocking workers keep guard clones until their SQLite work finishes.
    let started = std::time::Instant::now();
    let guard = OwnedScanGuard::acquire(&app, scan_lock.inner())?;
    let db = db.inner().clone();
    let result = run_guarded_library_scan(app.clone(), db, guard).await;
    if let Ok(payload) = &result {
        crate::diagnostics::record_diagnostic(
            &app,
            crate::diagnostics::DiagnosticKind::ScanCompleted,
            Some(crate::diagnostics::duration_ms_since(started)),
            Some(payload.total_files as u64),
        );
    }
    result
}

async fn run_guarded_library_scan(
    app: AppHandle,
    db: Database,
    guard: OwnedScanGuard,
) -> Result<ScanPayload, AppError> {
    let history_app = app.clone();
    let playback_app = app.clone();
    let alias_hook: AliasRemapHook = Arc::new(move |aliases, replacements| {
        if aliases.is_empty() {
            return Ok(AliasRemap::noop());
        }
        let history_app = history_app.clone();
        let playback_app = playback_app.clone();
        let alias_keys: Vec<String> = aliases.keys().cloned().collect();
        let history_installed = Arc::new(AtomicBool::new(false));
        let rollback_history_installed = Arc::clone(&history_installed);
        let rollback_history_app = history_app.clone();
        let rollback_alias_keys = alias_keys.clone();
        let rollback_action = idempotent_rollback(move || {
            if rollback_history_installed.load(Ordering::SeqCst)
                && let Some(writer) = rollback_history_app.try_state::<PlayHistoryWriter>()
                && let Err(error) = writer.remove_track_aliases(&rollback_alias_keys)
            {
                eprintln!("[LibraryScan] Failed to roll back play-history track aliases: {error}");
            }
        });
        let rollback_for_commit = Arc::clone(&rollback_action);
        let rollback_for_remap = Arc::clone(&rollback_action);
        let commit_app = playback_app.clone();
        let commit_replacements = replacements.clone();
        let install_app = history_app.clone();
        let install_aliases = aliases.clone();
        Ok(AliasRemap::new(
            Box::new(move |apply| {
                let install_app = install_app.clone();
                let install_aliases = install_aliases.clone();
                let installed = Arc::clone(&history_installed);
                metadata_refresh::rekey_playback_track_aliases_with_commit(
                    &commit_app,
                    &commit_replacements,
                    move || {
                        if let Some(writer) = install_app.try_state::<PlayHistoryWriter>() {
                            writer
                                .install_track_aliases(&install_aliases)
                                .map_err(|error| {
                                    AppError::Other(format!(
                                        "Failed to install play-history track aliases: {error}"
                                    ))
                                })?;
                            installed.store(true, Ordering::SeqCst);
                        }
                        Ok(())
                    },
                    move || rollback_for_commit(),
                    apply,
                )
            }),
            Box::new(move || rollback_for_remap()),
        ))
    });
    let result = run_guarded_library_scan_with(
        &db,
        guard,
        alias_hook,
        |summary, status| emit_scan_progress(&app, summary, status),
        |_summary| {
            // A folder cover may have changed without changing a track
            // fingerprint. Invalidate before notifying WebViews, including
            // after partial scans.
            let artwork_revision = app
                .state::<Mutex<ArtworkCache>>()
                .lock()
                .ok()
                .map(|mut cache| cache.invalidate());
            if let Some(revision) = artwork_revision {
                let _ = ArtworkCacheInvalidated(revision).emit(&app);
            }
        },
        |event, payload| {
            let result = match event {
                ScanEvent::Progress => ScanProgress(payload.clone()).emit(&app),
                ScanEvent::Complete => ScanComplete(payload.clone()).emit(&app),
            };
            if let Err(error) = result {
                eprintln!("[LibraryScan] Failed to emit terminal scan event: {error}");
            }
        },
    )
    .await;
    // Tracks added by this scan have no normalization tag yet. When Sound
    // Check is enabled, analyze them now instead of waiting for the next
    // app start or enable toggle; a scan that finishes mid-analysis queues
    // one coalesced follow-up round.
    if result.is_ok() {
        maybe_start_normalization_analysis_after_scan(&app);
    }
    result
}

async fn run_guarded_library_scan_with<F, B, G>(
    db: &Database,
    guard: OwnedScanGuard,
    alias_hook: AliasRemapHook,
    mut emit_progress: F,
    before_terminal: B,
    emit_terminal: G,
) -> Result<ScanPayload, AppError>
where
    F: FnMut(&ScanSummary, ScanStatus) + Send,
    B: FnOnce(&ScanSummary) + Send,
    G: FnMut(ScanEvent, &ScanPayload) + Send,
{
    let mut summary = ScanSummary::default();
    emit_progress(&summary, ScanStatus::Scanning);
    let inner_guard = guard.clone();
    let outcome = scan_library_inner_guarded(
        db,
        &mut summary,
        Some(inner_guard),
        Some(alias_hook),
        emit_progress,
    )
    .await;
    before_terminal(&summary);
    let result = finish_scan(&summary, outcome, emit_terminal);
    // Keep the outer guard until terminal events have been emitted so a
    // concurrent scan or root mutation cannot interleave its own events.
    drop(guard);
    result
}

async fn scan_library_inner_guarded<F>(
    db: &Database,
    summary: &mut ScanSummary,
    guard: Option<OwnedScanGuard>,
    alias_hook: Option<AliasRemapHook>,
    emit_progress: F,
) -> Result<(), AppError>
where
    F: FnMut(&ScanSummary, ScanStatus) + Send,
{
    let reader = db.clone();
    let folders = run_guarded_worker(guard.as_ref(), "Scan preparation", move || {
        reader.get_library_folders().map_err(AppError::from)
    })
    .await??;
    scan_library_inner_with_folders_guarded(db, summary, folders, guard, alias_hook, emit_progress)
        .await
}

async fn scan_library_inner_with_folders_guarded<F>(
    db: &Database,
    summary: &mut ScanSummary,
    folders: Vec<String>,
    guard: Option<OwnedScanGuard>,
    alias_hook: Option<AliasRemapHook>,
    mut emit_progress: F,
) -> Result<(), AppError>
where
    F: FnMut(&ScanSummary, ScanStatus) + Send,
{
    if folders.is_empty() {
        summary.message = Some("No library folders configured. Add a folder first.".to_string());
        return Ok(());
    }

    // The scan guard bounds blocking stages to one active job at a time.
    let discovery = run_guarded_worker(guard.as_ref(), "Scan preparation", move || {
        scan_folders(&folders)
    })
    .await?;

    // Successful folders remain usable, but failed roots are protected from
    // pruning except where a completed descendant root proved paths missing.
    let scanned_roots = discovery.scanned_roots;
    let audio_empty_subtrees = discovery.audio_empty_subtrees;
    summary.folder_errors = discovery.folder_errors;
    summary.root_outcomes = discovery.root_outcomes;
    for root in &mut summary.root_outcomes {
        root.protected_empty_subtrees = audio_empty_subtrees
            .iter()
            .filter(|subtree| {
                std::path::Path::new(subtree).starts_with(std::path::Path::new(&root.path))
            })
            .count();
    }
    summary.total_files = discovery.files.len();
    emit_progress(summary, ScanStatus::Scanning);

    if scanned_roots.is_empty() {
        return Err(AppError::Other(
            "All configured library folders failed to scan.".to_string(),
        ));
    }

    let reader = db.clone();
    let (candidates, reconciled_aliases, seen_canonical_targets) =
        run_guarded_worker(guard.as_ref(), "Scan preparation", move || {
            let mut canonical_targets = path_identity::CanonicalTargetCache::default();
            let plan = reader.plan_duplicate_alias_reconciliation(&mut canonical_targets)?;
            let replacements = plan.replacements();
            let remap = if let Some(hook) = alias_hook.as_ref() {
                hook(plan.aliases(), &replacements)?
            } else {
                AliasRemap::noop()
            };
            let commit_db = reader.clone();
            let reconciled = remap.commit(move || {
                commit_db
                    .apply_duplicate_alias_reconciliation(&plan)
                    .map_err(AppError::from)
            })?;
            let existing_by_path = reader
                .get_track_fingerprints()?
                .into_iter()
                .map(|fingerprint| (fingerprint.file_path.clone(), fingerprint))
                .collect();
            let (candidates, seen_canonical_targets) =
                collect_scan_candidates(discovery.files, &existing_by_path, &mut canonical_targets);
            Ok::<_, AppError>((candidates, reconciled, seen_canonical_targets))
        })
        .await??;
    summary.removed_tracks = reconciled_aliases;
    let candidate_count = candidates.len();

    // Account for unchanged tracks and redundant new aliases; `skipped_files`
    // is reserved for files whose metadata failed.
    summary.processed_files = summary.total_files.saturating_sub(candidate_count);
    emit_progress(
        summary,
        if candidate_count == 0 {
            ScanStatus::Scanning
        } else {
            ScanStatus::Processing
        },
    );

    let worker_count = scan_worker_count(
        std::thread::available_parallelism()
            .map(|count| count.get())
            .unwrap_or(2),
    );
    let mut upsert_tracks: Vec<Track> = Vec::with_capacity(candidate_count);
    let mut extracted_new_tracks = 0usize;
    let mut extracted_changed_tracks = 0usize;
    let mut processing_count = 0usize;
    let jobs = candidates
        .into_iter()
        .map(|candidate| (candidate.path.clone(), candidate));
    let worker_guard = guard.clone();
    run_bounded_scan_tasks(
        jobs,
        worker_count,
        move |candidate| {
            let _guard = worker_guard.clone();
            metadata::extract_metadata_no_artwork(&candidate.path).map(|meta| (candidate, meta))
        },
        |path, result| {
            summary.current_file = path.clone();
            match result {
                Ok((candidate, meta)) => {
                    if candidate.is_changed {
                        extracted_changed_tracks += 1;
                    } else {
                        extracted_new_tracks += 1;
                    }
                    upsert_tracks.push(Track::from_metadata(
                        meta,
                        candidate.id,
                        candidate.date_added,
                    ));
                }
                Err(error) => summary.file_errors.push(ScanIssue { path, error }),
            }

            processing_count += 1;
            summary.processed_files += 1;
            // Emit on the first completion and every 50 thereafter, so fast
            // out-of-order results stay visible without flooding IPC.
            if processing_count == 1
                || processing_count.is_multiple_of(50)
                || processing_count == candidate_count
            {
                emit_progress(summary, ScanStatus::Processing);
            }
        },
    )
    .await;
    summary.current_file.clear();

    for root in &mut summary.root_outcomes {
        let failures = summary
            .file_errors
            .iter()
            .filter(|issue| {
                std::path::Path::new(&issue.path).starts_with(std::path::Path::new(&root.path))
            })
            .count();
        if failures > 0 && root.status == ScanRootStatus::Complete {
            root.status = ScanRootStatus::Partial;
            root.skipped_files = failures;
            root.pruning_skipped = true;
            root.error = Some(format!(
                "{failures} file(s) failed metadata extraction; stale tracks were retained for this root"
            ));
        }
    }

    // Phase 3: Batch-insert all new/changed tracks in a single transaction
    if !upsert_tracks.is_empty() {
        let writer = db.clone();
        run_guarded_worker(guard.as_ref(), "Scan upsert", move || {
            writer.upsert_tracks_batch(&upsert_tracks)
        })
        .await??;
        // Counts represent persisted changes. If the batch transaction fails,
        // finish_scan reports zero new/changed tracks in its terminal error.
        summary.new_tracks = extracted_new_tracks;
        summary.changed_tracks = extracted_changed_tracks;
    }

    // Run pruning separately so even a prune worker failure still reports
    // the counts from the already committed upsert.
    let writer = db.clone();
    let folder_errors = summary.folder_errors.clone();
    let file_errors = summary.file_errors.clone();
    summary.removed_tracks += run_guarded_worker(guard.as_ref(), "Scan prune", move || {
        prune_scanned_roots(
            &writer,
            &scanned_roots,
            &audio_empty_subtrees,
            &folder_errors,
            &file_errors,
            &seen_canonical_targets,
        )
    })
    .await??;

    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn analyze_missing_normalization(
    app: AppHandle,
    analysis_lock: State<'_, NormalizationAnalysisLock>,
) -> Result<NormalizationAnalysisStatus, AppError> {
    Ok(
        match start_normalization_analysis(&app, analysis_lock.inner()) {
            NormalizationAnalysisStart::Started => NormalizationAnalysisStatus {
                started: true,
                message: None,
            },
            NormalizationAnalysisStart::RerunQueued => NormalizationAnalysisStatus {
                started: false,
                message: Some(
                    "Normalization analysis is already running; a follow-up pass was queued."
                        .to_string(),
                ),
            },
        },
    )
}

/// Request an analysis pass: start the worker, or queue one coalesced
/// follow-up round when a pass is already running.
fn start_normalization_analysis(
    app: &AppHandle,
    lock: &NormalizationAnalysisLock,
) -> NormalizationAnalysisStart {
    let start = lock.request_start();
    if matches!(start, NormalizationAnalysisStart::Started) {
        spawn_normalization_analysis(app.clone());
    }
    start
}

fn spawn_normalization_analysis(app: AppHandle) {
    tauri::async_runtime::spawn(
        async move { while run_normalization_analysis_round(&app).await {} },
    );
}

/// Trigger analysis after a completed scan when Sound Check is enabled in
/// the backend (the same state playback uses). Tracks added by the scan —
/// or by any scan that finishes while a round is running — are picked up
/// by the started/coalesced round; no app restart or toggle is needed.
fn maybe_start_normalization_analysis_after_scan(app: &AppHandle) {
    let sound_check_enabled = app
        .try_state::<AudioPlayer>()
        .is_some_and(|player| player.sound_check_enabled());
    if !sound_check_enabled {
        return;
    }
    if let Some(lock) = app.try_state::<NormalizationAnalysisLock>() {
        start_normalization_analysis(app, &lock);
    }
}

/// One pass over the tracks missing normalization, read once up front.
/// Returns `true` when another request arrived during the pass and the
/// caller should run a follow-up pass (which re-reads the missing list).
async fn run_normalization_analysis_round(app: &AppHandle) -> bool {
    let task_app = app.clone();
    let finish_round = || {
        app.try_state::<NormalizationAnalysisLock>()
            .map(|lock| lock.finish_round())
            .unwrap_or(false)
    };

    let tracks = {
        let load_app = task_app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            load_app
                .try_state::<Database>()
                .map(|db| db.get_tracks_missing_normalization().unwrap_or_default())
        })
        .await
        .ok()
        .flatten()
    };
    let Some(tracks) = tracks else {
        return finish_round();
    };

    let total = tracks.len();
    let mut analyzed = 0usize;
    let mut skipped = 0usize;
    let mut failed = 0usize;
    let _ = NormalizationProgress {
        analyzed,
        total,
        skipped,
        failed,
    }
    .emit(&task_app);

    for track in tracks {
        let path = track.file_path.clone();
        // Keep the row as read: the write-back below is conditional on
        // this snapshot, so a rescan that lands a newer tag gain or a
        // new fingerprint while analysis runs cannot be overwritten.
        let snapshot = track.clone();
        let result = tauri::async_runtime::spawn_blocking(move || {
            crate::audio::normalization::analyze_file(&path)
        })
        .await;

        match result {
            Ok(Ok(Some(analysis))) => {
                let update_app = task_app.clone();
                let updated = tauri::async_runtime::spawn_blocking(move || {
                    let Some(db) = update_app.try_state::<Database>() else {
                        return Err::<bool, String>("library database is unavailable".to_string());
                    };
                    db.update_track_normalization(
                        &snapshot,
                        analysis.gain_db,
                        analysis.peak,
                        "analysis",
                    )
                    .map_err(|error| error.to_string())
                })
                .await;
                match updated {
                    Ok(Ok(true)) => analyzed += 1,
                    // Stale snapshot or deleted row: nothing was written.
                    Ok(Ok(false)) => skipped += 1,
                    Ok(Err(error)) => {
                        failed += 1;
                        eprintln!("[Normalization] {error}");
                    }
                    Err(error) => {
                        failed += 1;
                        eprintln!("[Normalization] Analysis write failed: {error}");
                    }
                }
            }
            Ok(Ok(None)) => skipped += 1,
            Ok(Err(err)) => {
                failed += 1;
                eprintln!("[Normalization] {err}");
            }
            Err(err) => {
                failed += 1;
                eprintln!("[Normalization] Analysis task failed: {err}");
            }
        }

        let processed = analyzed + skipped + failed;
        if processed == total || processed.is_multiple_of(10) {
            let _ = NormalizationProgress {
                analyzed,
                total,
                skipped,
                failed,
            }
            .emit(&task_app);
        }
    }

    finish_round()
}

// =============================================================================
// Library browsing
// =============================================================================

/// Get all tracks in the library.
///
/// Frontend: `const tracks = await invoke('get_all_tracks')`
#[tauri::command]
#[specta::specta]
pub async fn get_all_tracks(db: State<'_, Database>) -> Result<Vec<Track>, AppError> {
    let db = db.inner().clone();
    super::worker::run_blocking_app("Load all tracks", move || {
        db.get_all_tracks().map_err(AppError::from)
    })
    .await?
}

/// Get all tracks for a specific album, sorted by disc then track number.
/// Avoids filtering all tracks on the frontend for large libraries.
///
/// Frontend: `const tracks = await invoke('get_album_tracks', { album, albumArtist })`
#[tauri::command]
#[specta::specta]
pub async fn get_album_tracks(
    album: String,
    album_artist: String,
    db: State<'_, Database>,
) -> Result<Vec<Track>, AppError> {
    let db = db.inner().clone();
    super::worker::run_blocking_app("Load album tracks", move || {
        db.get_tracks_by_album_and_artist(&album, &album_artist)
            .map_err(AppError::from)
    })
    .await?
}

/// Get all albums in the library.
///
/// Frontend: `const albums = await invoke('get_albums')`
#[tauri::command]
#[specta::specta]
pub async fn get_albums(db: State<'_, Database>) -> Result<Vec<Album>, AppError> {
    let db = db.inner().clone();
    super::worker::run_blocking_app("Load albums", move || {
        db.get_albums().map_err(AppError::from)
    })
    .await?
}

/// Get all artists in the library.
///
/// Frontend: `const artists = await invoke('get_artists')`
#[tauri::command]
#[specta::specta]
pub async fn get_artists(db: State<'_, Database>) -> Result<Vec<Artist>, AppError> {
    let db = db.inner().clone();
    super::worker::run_blocking_app("Load artists", move || {
        db.get_artists().map_err(AppError::from)
    })
    .await?
}

/// Get all genre names in the library.
///
/// Frontend: `const genres = await invoke('get_genres')`
#[tauri::command]
#[specta::specta]
pub async fn get_genres(db: State<'_, Database>) -> Result<Vec<String>, AppError> {
    let db = db.inner().clone();
    super::worker::run_blocking_app("Load genres", move || {
        db.get_genres().map_err(AppError::from)
    })
    .await?
}

/// Search across tracks, albums, and artists.
///
/// Frontend: `const results = await invoke('search', { query: 'beatles' })`
///
/// Returns a SearchResults object with matching tracks, albums, and artists.
#[tauri::command]
#[specta::specta]
pub async fn search(query: String, db: State<'_, Database>) -> Result<SearchResults, AppError> {
    let db = db.inner().clone();
    super::worker::run_blocking_app("Library search", move || search_library(&db, &query)).await?
}

fn search_library(db: &Database, query: &str) -> Result<SearchResults, AppError> {
    let tracks = db.search_tracks(query).map_err(AppError::from)?;

    // Derive matching albums from the found tracks, counting tracks per album
    let mut album_map: HashMap<AlbumKey, Album> = HashMap::new();
    for track in &tracks {
        let entry = album_map.entry(track.album_key()).or_insert_with(|| Album {
            name: track.album.clone(),
            artist: track.album_artist.clone(),
            year: track.year,
            track_count: 0,
            artwork_track_id: Some(track.id.clone()),
        });
        entry.track_count += 1;
    }
    let mut albums: Vec<Album> = album_map.into_values().collect();
    albums.sort_by_key(|a| a.name.to_lowercase());

    // Derive matching artists, counting tracks and unique albums per artist.
    // Albums are keyed by (album, album_artist) via AlbumKey, matching
    // Database::get_albums/get_artists: the same artist on two owners'
    // same-named albums counts as two albums.
    struct ArtistAcc {
        track_count: u32,
        albums: HashSet<AlbumKey>,
    }
    let mut artist_map: HashMap<String, ArtistAcc> = HashMap::new();
    for track in &tracks {
        let acc = artist_map
            .entry(track.artist.clone())
            .or_insert_with(|| ArtistAcc {
                track_count: 0,
                albums: HashSet::new(),
            });
        acc.track_count += 1;
        acc.albums.insert(track.album_key());
    }
    let mut artists: Vec<Artist> = artist_map
        .into_iter()
        .map(|(name, acc)| Artist {
            name,
            album_count: acc.albums.len() as u32,
            track_count: acc.track_count,
        })
        .collect();
    artists.sort_by_key(|a| a.name.to_lowercase());

    Ok(SearchResults {
        tracks,
        albums,
        artists,
    })
}

/// Artwork returned to the frontend: base64-encoded image data plus its MIME type.
#[derive(serde::Serialize, specta::Type)]
pub struct ArtworkPayload {
    pub data: String,
    pub mime_type: String,
}

/// Get validated original artwork for consumers that do not need a thumbnail.
pub fn fetch_raw_artwork(
    track_id: &str,
    db: &Database,
    artwork_cache: &Mutex<ArtworkCache>,
) -> Result<Option<(Vec<u8>, String)>, AppError> {
    fetch_artwork(track_id, None, db, artwork_cache)
}

fn has_shared_album_artwork_key(track: &Track) -> bool {
    let album = track.album.trim();
    let artist = track.album_artist.trim();
    !album.is_empty()
        && !artist.is_empty()
        && !album.eq_ignore_ascii_case("Unknown Album")
        && !artist.eq_ignore_ascii_case("Unknown Artist")
}

fn has_shared_artist_artwork_key(track: &Track) -> bool {
    let artist = track.artist.trim();
    !artist.is_empty() && !artist.eq_ignore_ascii_case("Unknown Artist")
}

fn artwork_source_key(track: &Track) -> String {
    if !has_shared_album_artwork_key(track) {
        return format!("track:{}", track.id);
    }
    // Length-prefix the first field so arbitrary tag text cannot collide.
    format!(
        "album:{}:{}{}",
        track.album.len(),
        track.album,
        track.album_artist
    )
}

/// Tracks to inspect when the representative track has no artwork. Same-album
/// tracks come first, then other tracks by the same artist so artist cards can
/// still find artwork when the representative's album has none.
fn artwork_fallback_candidates(db: &Database, track: &Track) -> Result<Vec<Track>, AppError> {
    let mut candidates = Vec::new();
    let mut seen = HashSet::from([track.id.clone()]);
    if has_shared_album_artwork_key(track) {
        let album_tracks = db
            .get_tracks_by_album_and_artist(&track.album, &track.album_artist)
            .map_err(AppError::from)?;
        for candidate in album_tracks {
            if seen.insert(candidate.id.clone()) {
                candidates.push(candidate);
            }
        }
    }
    if has_shared_artist_artwork_key(track) {
        let artist_tracks = db
            .get_tracks_by_artist(&track.artist)
            .map_err(AppError::from)?;
        for candidate in artist_tracks {
            if seen.insert(candidate.id.clone()) {
                candidates.push(candidate);
            }
        }
    }
    Ok(candidates)
}

fn resolve_artwork_source(
    track: &Track,
    candidates: &[Track],
    read_source: impl Fn(&str) -> Result<Option<Vec<u8>>, AppError>,
) -> Result<Option<Vec<u8>>, AppError> {
    if let Some(bytes) = read_source(&track.file_path)? {
        return Ok(Some(bytes));
    }
    let mut first_error = None;
    for candidate in candidates {
        if candidate.id == track.id || candidate.file_path == track.file_path {
            continue;
        }
        match read_source(&candidate.file_path) {
            Ok(Some(bytes)) => return Ok(Some(bytes)),
            Ok(None) => {}
            Err(error) => {
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(None),
    }
}

fn read_artwork_source(file_path: &str) -> Result<Option<Vec<u8>>, AppError> {
    let tags = metadata::extract_metadata(file_path)
        .map_err(|_| AppError::Other("Could not read artwork metadata".into()))?;
    if tags.artwork.is_some() {
        return Ok(tags.artwork);
    }

    let Some(parent) = Path::new(file_path).parent() else {
        return Ok(None);
    };
    let common_names = [
        "cover.jpg",
        "cover.jpeg",
        "cover.png",
        "folder.jpg",
        "folder.jpeg",
        "folder.png",
        "front.jpg",
        "front.jpeg",
        "front.png",
        "artwork.jpg",
        "artwork.jpeg",
        "artwork.png",
    ];
    let mut read_error = None;
    for entry in std::fs::read_dir(parent)? {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                read_error = Some(err);
                continue;
            }
        };
        let name = entry.file_name();
        if !name.to_str().is_some_and(|name| {
            common_names
                .iter()
                .any(|cover| name.eq_ignore_ascii_case(cover))
        }) {
            continue;
        }
        match entry.file_type() {
            Ok(kind) if kind.is_file() => match read_bounded_artwork(&entry.path()) {
                Ok(bytes) => return Ok(Some(bytes)),
                Err(err) => read_error = Some(err),
            },
            Ok(_) => {}
            Err(err) => read_error = Some(err),
        }
    }
    match read_error {
        Some(err) => Err(err.into()),
        None => Ok(None),
    }
}

pub const THUMBNAIL_ARTWORK_SIZE: u32 = 128;
pub const STANDARD_ARTWORK_SIZE: u32 = 384;
pub const FULLSCREEN_ARTWORK_SIZE: u32 = 768;

pub fn artwork_size_from_query(query: Option<&str>) -> u32 {
    query
        .and_then(|query| {
            query.split('&').find_map(|pair| {
                let (key, value) = pair.split_once('=')?;
                (key == "size").then(|| value.parse::<u32>().ok()).flatten()
            })
        })
        .filter(|size| {
            matches!(
                size,
                &THUMBNAIL_ARTWORK_SIZE | &STANDARD_ARTWORK_SIZE | &FULLSCREEN_ARTWORK_SIZE
            )
        })
        .unwrap_or(STANDARD_ARTWORK_SIZE)
}

/// A successful `None` means the original passed validation and needs no resize.
fn resize_artwork(
    bytes: &[u8],
    max_edge: Option<u32>,
) -> Result<(Option<Vec<u8>>, String), AppError> {
    if bytes.len() > metadata::MAX_ARTWORK_BYTES {
        return Err(AppError::Other("Artwork exceeds size limit".into()));
    }
    let decode_error = |err| AppError::Other(format!("Could not decode artwork: {err}"));
    let format = image::guess_format(bytes).map_err(decode_error)?;
    let mut reader = ImageReader::with_format(std::io::Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().map_err(decode_error)?;
    let mime = format.to_mime_type().to_string();
    let Some(max_edge) = max_edge.filter(|&edge| image.width().max(image.height()) > edge) else {
        return Ok((None, mime));
    };

    let resized = image.thumbnail(max_edge, max_edge);
    let mut output = std::io::Cursor::new(Vec::new());
    resized
        .write_to(&mut output, format)
        .map_err(|err| AppError::Other(format!("Could not encode resized artwork: {err}")))?;
    Ok((Some(output.into_inner()), mime))
}

fn read_bounded_artwork(path: &std::path::Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;

    let file = std::fs::File::open(path)?;
    if file.metadata()?.len() > metadata::MAX_ARTWORK_BYTES as u64 {
        return Err(std::io::Error::other("artwork exceeds size limit"));
    }
    let mut bytes = Vec::new();
    file.take(metadata::MAX_ARTWORK_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > metadata::MAX_ARTWORK_BYTES {
        return Err(std::io::Error::other("artwork exceeds size limit"));
    }
    Ok(bytes)
}

pub fn fetch_sized_artwork(
    track_id: &str,
    size: u32,
    db: &Database,
    artwork_cache: &Mutex<ArtworkCache>,
) -> Result<Option<(Vec<u8>, String)>, AppError> {
    fetch_artwork(track_id, Some(size), db, artwork_cache)
}

fn fetch_artwork(
    track_id: &str,
    size: Option<u32>,
    db: &Database,
    artwork_cache: &Mutex<ArtworkCache>,
) -> Result<Option<(Vec<u8>, String)>, AppError> {
    // Capture before looking up the track so a pre-clear DB snapshot cannot
    // populate the post-clear cache.
    let epoch = artwork_cache.lock().ok().map(|cache| cache.epoch());
    let Some(track) = db.get_track(track_id).map_err(AppError::from)? else {
        return Ok(None);
    };
    let source_key = artwork_source_key(&track);
    let raw_key = format!("raw:{source_key}");
    let sized_key = size.map(|size| format!("sized:{size}:{source_key}"));
    let cached_raw = if let Ok(cache) = artwork_cache.lock()
        && Some(cache.epoch()) == epoch
    {
        if let Some(hit) = cache.get(sized_key.as_deref().unwrap_or(&raw_key)) {
            return Ok(Some(hit));
        }
        sized_key.as_ref().and_then(|_| cache.get(&raw_key))
    } else {
        None
    };
    let (bytes, cache_raw) = match cached_raw {
        Some((bytes, _)) => (bytes, false),
        None => {
            let candidates = artwork_fallback_candidates(db, &track)?;
            let Some(bytes) = resolve_artwork_source(&track, &candidates, read_artwork_source)?
            else {
                return Ok(None);
            };
            (bytes, true)
        }
    };

    let (resized, mime) = resize_artwork(&bytes, size)?;
    if let Some(epoch) = epoch
        && let Ok(mut cache) = artwork_cache.lock()
        && epoch == cache.epoch()
    {
        if cache_raw {
            cache.insert_if_current(epoch, raw_key, (bytes.clone(), mime.clone()));
        }
        if let Some(sized_key) = sized_key {
            let payload = resized.as_ref().unwrap_or(&bytes);
            cache.insert_if_current(epoch, sized_key, (payload.clone(), mime.clone()));
        }
    }
    Ok(Some((resized.unwrap_or(bytes), mime)))
}

/// Get the embedded artwork for a track.
///
/// Frontend: `const artwork = await invoke('get_track_artwork', { trackId: '...' })`
///
/// Returns `{ data, mime_type }` or null. The frontend builds the data URL as:
/// `data:${mime_type};base64,${data}`
#[tauri::command]
#[specta::specta]
pub async fn get_track_artwork(
    app: AppHandle,
    track_id: String,
    size: Option<u32>,
) -> Result<Option<ArtworkPayload>, AppError> {
    let size = size
        .filter(|size| {
            matches!(
                size,
                &THUMBNAIL_ARTWORK_SIZE | &STANDARD_ARTWORK_SIZE | &FULLSCREEN_ARTWORK_SIZE
            )
        })
        .unwrap_or(STANDARD_ARTWORK_SIZE);
    super::worker::run_blocking_app(
        "Track artwork",
        move || -> Result<Option<ArtworkPayload>, AppError> {
            let db = app.state::<Database>();
            let artwork_cache = app.state::<Mutex<ArtworkCache>>();
            let raw = fetch_sized_artwork(&track_id, size, db.inner(), artwork_cache.inner())?;
            Ok(raw.map(|(bytes, mime_type)| ArtworkPayload {
                data: base64_encode(&bytes),
                mime_type,
            }))
        },
    )
    .await?
}

#[tauri::command]
#[specta::specta]
pub fn clear_artwork_cache(
    app: AppHandle,
    artwork_cache: State<'_, Mutex<ArtworkCache>>,
) -> Result<u64, AppError> {
    let revision = artwork_cache
        .lock()
        .map_err(|e| AppError::Other(e.to_string()))?
        .invalidate();
    let _ = ArtworkCacheInvalidated(revision).emit(&app);
    Ok(revision)
}

#[tauri::command]
#[specta::specta]
pub fn get_artwork_cache_revision(
    artwork_cache: State<'_, Mutex<ArtworkCache>>,
) -> Result<u64, AppError> {
    let cache = artwork_cache
        .lock()
        .map_err(|e| AppError::Other(e.to_string()))?;
    Ok(cache.revision())
}

/// Simple base64 encoding (to avoid adding a crate dependency).
/// Encodes a byte slice into a base64 String.
fn base64_encode(data: &[u8]) -> String {
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    let mut result = String::with_capacity(data.len().div_ceil(3) * 4);
    let chunks = data.chunks(3);

    for chunk in chunks {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };

        let triple = (b0 << 16) | (b1 << 8) | b2;

        result.push(CHARS[((triple >> 18) & 0x3F) as usize] as char);
        result.push(CHARS[((triple >> 12) & 0x3F) as usize] as char);

        if chunk.len() > 1 {
            result.push(CHARS[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            result.push('=');
        }

        if chunk.len() > 2 {
            result.push(CHARS[(triple & 0x3F) as usize] as char);
        } else {
            result.push('=');
        }
    }

    result
}

// =============================================================================
// Play history commands
// =============================================================================

#[tauri::command]
#[specta::specta]
pub async fn clear_play_history(app: AppHandle) -> Result<(), AppError> {
    run_clear_play_history_blocking(move || {
        app.state::<PlayHistoryWriter>()
            .clear_history()
            .map_err(AppError::Database)
    })
    .await
}

async fn run_clear_play_history_blocking<T>(
    task: impl FnOnce() -> Result<T, AppError> + Send + 'static,
) -> Result<T, AppError>
where
    T: Send + 'static,
{
    super::worker::run_blocking_app("Play history clear", task).await?
}

#[tauri::command]
#[specta::specta]
pub async fn get_recently_played(db: State<'_, Database>) -> Result<Vec<Track>, AppError> {
    let db = db.inner().clone();
    super::worker::run_blocking_app("Load recently played tracks", move || {
        db.get_recently_played(20).map_err(AppError::from)
    })
    .await?
}

#[tauri::command]
#[specta::specta]
pub async fn get_top_artists_played(db: State<'_, Database>) -> Result<Vec<TopArtist>, AppError> {
    let db = db.inner().clone();
    super::worker::run_blocking_app("Load top artists", move || {
        db.get_top_artists_played(8).map_err(AppError::from)
    })
    .await?
}

#[tauri::command]
#[specta::specta]
pub async fn get_recently_added_tracks(db: State<'_, Database>) -> Result<Vec<Track>, AppError> {
    let db = db.inner().clone();
    super::worker::run_blocking_app("Load recently added tracks", move || {
        db.get_recently_added_tracks(20).map_err(AppError::from)
    })
    .await?
}

#[cfg(test)]
mod tests;
