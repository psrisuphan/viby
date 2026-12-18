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
use std::time::UNIX_EPOCH;

use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;

use crate::ArtworkCache;
use crate::NormalizationAnalysisLock;
use crate::ScanLock;
use crate::error::AppError;
use crate::library::database::{Database, DuplicateAliasMerge, TrackFingerprint};
use crate::library::metadata;
use crate::library::path_identity;
use crate::library::play_history::PlayHistoryWriter;
use crate::library::scanner;
use crate::models::{
    Album, Artist, ArtworkCacheInvalidated, NormalizationAnalysisStatus, NormalizationProgress,
    ScanComplete, ScanIssue, ScanPayload, ScanProgress, ScanRootOutcome, ScanRootStatus,
    ScanStatus, SearchResults, TopArtist, Track,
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

async fn run_blocking_worker<T: Send + 'static>(
    label: &'static str,
    task: impl FnOnce() -> T + Send + 'static,
) -> Result<T, AppError> {
    tauri::async_runtime::spawn_blocking(task)
        .await
        .map_err(|error| AppError::Other(format!("{label} worker failed: {error}")))
}

async fn run_guarded_worker<T: Send + 'static>(
    guard: Option<&OwnedScanGuard>,
    label: &'static str,
    task: impl FnOnce() -> T + Send + 'static,
) -> Result<T, AppError> {
    let guard = guard.cloned();
    run_blocking_worker(label, move || {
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
pub async fn pick_library_folders(
    app: AppHandle,
    db: State<'_, Database>,
    scan_lock: State<'_, ScanLock>,
) -> Result<Vec<String>, AppError> {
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

    register_library_folders(db.inner(), scan_lock.inner(), &canonical_paths)?;
    Ok(canonical_paths)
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
pub fn remove_library_folder(
    path: String,
    db: State<'_, Database>,
    scan_lock: State<'_, ScanLock>,
) -> Result<(), AppError> {
    unregister_library_folder(db.inner(), scan_lock.inner(), &path)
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
pub fn get_library_folders(db: State<'_, Database>) -> Result<Vec<String>, AppError> {
    db.get_library_folders().map_err(AppError::from)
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
pub fn reveal_track_in_folder(
    track_id: String,
    db: State<'_, Mutex<Database>>,
) -> Result<(), AppError> {
    let path = {
        let db = db
            .lock()
            .map_err(|error| AppError::Other(error.to_string()))?;
        resolve_track_path_to_reveal(&db, &track_id)?
    };
    reveal_path_in_file_manager(&path)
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
) -> Vec<ScanCandidate> {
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
        let file_meta = std::fs::metadata(path).ok();
        let file_size = file_meta.as_ref().map(|m| m.len() as i64).unwrap_or(0);
        let file_modified_unix = file_meta
            .and_then(|m| m.modified().ok())
            .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs() as i64);

        match existing {
            Some(existing)
                if existing.file_size == file_size
                    && existing.file_modified_unix == file_modified_unix => {}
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
    candidates
}

fn emit_scan_progress(app: &AppHandle, summary: &ScanSummary, status: ScanStatus) {
    let _ = ScanProgress(summary.payload(status, None, false)).emit(app);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScanEvent {
    Progress,
    Complete,
}

#[cfg(test)]
impl ScanEvent {
    fn as_str(self) -> &'static str {
        match self {
            Self::Progress => "scan-progress",
            Self::Complete => "scan-complete",
        }
    }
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
    let guard = OwnedScanGuard::acquire(&app, scan_lock.inner())?;
    let db = db.inner().clone();
    run_guarded_library_scan(app, db, guard).await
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
    run_guarded_library_scan_with(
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
    .await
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

#[cfg(test)]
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

#[cfg(test)]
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
    let (candidates, reconciled_aliases) =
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
            Ok::<_, AppError>((
                collect_scan_candidates(discovery.files, &existing_by_path, &mut canonical_targets),
                reconciled,
            ))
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
    if !analysis_lock.try_acquire() {
        return Ok(NormalizationAnalysisStatus {
            started: false,
            message: Some("Normalization analysis is already running.".to_string()),
        });
    }

    let task_app = app.clone();
    tauri::async_runtime::spawn(async move {
        let release_lock = || {
            if let Some(lock) = task_app.try_state::<NormalizationAnalysisLock>() {
                lock.release();
            }
        };

        let tracks = match task_app.try_state::<Database>() {
            Some(db) => db.get_tracks_missing_normalization().unwrap_or_default(),
            None => {
                release_lock();
                return;
            }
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
            let track_id = track.id.clone();
            let result = tauri::async_runtime::spawn_blocking(move || {
                crate::audio::normalization::analyze_file(&path)
            })
            .await;

            match result {
                Ok(Ok(Some(analysis))) => {
                    if let Some(db) = task_app.try_state::<Database>() {
                        if db
                            .update_track_normalization(
                                &track_id,
                                analysis.gain_db,
                                analysis.peak,
                                "analysis",
                            )
                            .is_ok()
                        {
                            analyzed += 1;
                        } else {
                            failed += 1;
                        }
                    } else {
                        failed += 1;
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

        release_lock();
    });

    Ok(NormalizationAnalysisStatus {
        started: true,
        message: None,
    })
}

// =============================================================================
// Library browsing
// =============================================================================

/// Get all tracks in the library.
///
/// Frontend: `const tracks = await invoke('get_all_tracks')`
#[tauri::command]
#[specta::specta]
pub fn get_all_tracks(db: State<'_, Database>) -> Result<Vec<Track>, AppError> {
    db.get_all_tracks().map_err(AppError::from)
}

/// Get all tracks for a specific album, sorted by disc then track number.
/// Avoids filtering all tracks on the frontend for large libraries.
///
/// Frontend: `const tracks = await invoke('get_album_tracks', { album, albumArtist })`
#[tauri::command]
#[specta::specta]
pub fn get_album_tracks(
    album: String,
    album_artist: String,
    db: State<'_, Database>,
) -> Result<Vec<Track>, AppError> {
    db.get_tracks_by_album_and_artist(&album, &album_artist)
        .map_err(AppError::from)
}

/// Get all albums in the library.
///
/// Frontend: `const albums = await invoke('get_albums')`
#[tauri::command]
#[specta::specta]
pub fn get_albums(db: State<'_, Database>) -> Result<Vec<Album>, AppError> {
    db.get_albums().map_err(AppError::from)
}

/// Get all artists in the library.
///
/// Frontend: `const artists = await invoke('get_artists')`
#[tauri::command]
#[specta::specta]
pub fn get_artists(db: State<'_, Database>) -> Result<Vec<Artist>, AppError> {
    db.get_artists().map_err(AppError::from)
}

/// Get all genre names in the library.
///
/// Frontend: `const genres = await invoke('get_genres')`
#[tauri::command]
#[specta::specta]
pub fn get_genres(db: State<'_, Database>) -> Result<Vec<String>, AppError> {
    db.get_genres().map_err(AppError::from)
}

/// Search across tracks, albums, and artists.
///
/// Frontend: `const results = await invoke('search', { query: 'beatles' })`
///
/// Returns a SearchResults object with matching tracks, albums, and artists.
#[tauri::command]
#[specta::specta]
pub fn search(query: String, db: State<'_, Database>) -> Result<SearchResults, AppError> {
    // Search tracks
    let tracks = db.search_tracks(&query).map_err(AppError::from)?;

    // Derive matching albums from the found tracks, counting tracks per album
    let mut album_map: std::collections::HashMap<String, Album> = std::collections::HashMap::new();
    for track in &tracks {
        let key = format!("{}|{}", track.album, track.album_artist);
        let entry = album_map.entry(key).or_insert_with(|| Album {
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

    // Derive matching artists, counting tracks and unique albums per artist
    struct ArtistAcc {
        track_count: u32,
        albums: std::collections::HashSet<String>,
    }
    let mut artist_map: std::collections::HashMap<String, ArtistAcc> =
        std::collections::HashMap::new();
    for track in &tracks {
        let acc = artist_map
            .entry(track.artist.clone())
            .or_insert_with(|| ArtistAcc {
                track_count: 0,
                albums: std::collections::HashSet::new(),
            });
        acc.track_count += 1;
        acc.albums.insert(track.album.clone());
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

fn artwork_source_key(track: &Track) -> String {
    let album = track.album.trim();
    let artist = track.album_artist.trim();
    if album.is_empty()
        || artist.is_empty()
        || album.eq_ignore_ascii_case("Unknown Album")
        || artist.eq_ignore_ascii_case("Unknown Artist")
    {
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
            let Some(bytes) = read_artwork_source(&track.file_path)? else {
                // A sibling track can still have embedded artwork.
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
pub fn get_track_artwork(
    track_id: String,
    size: Option<u32>,
    db: State<'_, Database>,
    artwork_cache: State<'_, Mutex<ArtworkCache>>,
) -> Result<Option<ArtworkPayload>, AppError> {
    let size = size
        .filter(|size| {
            matches!(
                size,
                &THUMBNAIL_ARTWORK_SIZE | &STANDARD_ARTWORK_SIZE | &FULLSCREEN_ARTWORK_SIZE
            )
        })
        .unwrap_or(STANDARD_ARTWORK_SIZE);
    let raw = fetch_sized_artwork(&track_id, size, &db, &artwork_cache)?;
    Ok(raw.map(|(bytes, mime_type)| ArtworkPayload {
        data: base64_encode(&bytes),
        mime_type,
    }))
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
    run_blocking_worker("Play history clear", task).await?
}

#[tauri::command]
#[specta::specta]
pub fn get_recently_played(db: State<'_, Database>) -> Result<Vec<Track>, AppError> {
    db.get_recently_played(20).map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub fn get_top_artists_played(db: State<'_, Database>) -> Result<Vec<TopArtist>, AppError> {
    db.get_top_artists_played(8).map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub fn get_recently_added_tracks(db: State<'_, Database>) -> Result<Vec<Track>, AppError> {
    db.get_recently_added_tracks(20).map_err(AppError::from)
}

#[cfg(test)]
mod tests {
    use super::{
        AliasRemap, AliasRemapHook, FULLSCREEN_ARTWORK_SIZE, MAX_SCAN_ERROR_DETAILS,
        OwnedScanGuard, STANDARD_ARTWORK_SIZE, ScanGuard, ScanIssue, ScanSummary,
        THUMBNAIL_ARTWORK_SIZE, artwork_size_from_query, artwork_source_key, build_reveal_command,
        fetch_raw_artwork, fetch_sized_artwork, finish_scan, normalize_windows_explorer_path,
        prune_scanned_roots, read_bounded_artwork, register_library_folders, resize_artwork,
        resolve_track_path_to_reveal, run_bounded_scan_tasks, run_clear_play_history_blocking,
        run_guarded_library_scan_with, run_guarded_worker, scan_folders, scan_library_inner,
        scan_library_inner_with_folders, scan_library_inner_with_folders_guarded,
        scan_worker_count, unregister_library_folder, windows_explorer_raw_arg,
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
        let outcome =
            tauri::async_runtime::block_on(scan_library_inner(db, &mut summary, |_, _| {}));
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
                        register_library_folders(
                            &terminal_db,
                            &terminal_lock,
                            &["/blocked".into()]
                        ),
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
        let base =
            std::env::temp_dir().join(format!("viby-scan-mutation-{}", uuid::Uuid::new_v4()));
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
        let normalized_unc =
            normalize_windows_explorer_path(&unc.encode_utf16().collect::<Vec<_>>());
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
        let base =
            std::env::temp_dir().join(format!("viby-scan-lifecycle-{}", uuid::Uuid::new_v4()));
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
        let unchanged_empty_track =
            track_for_path("unchanged-empty-root", &unchanged_empty_child_root);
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
        let outcome =
            tauri::async_runtime::block_on(scan_library_inner(&db, &mut summary, |_, _| {}));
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
        let stale_nested =
            track_for_path("stale-failed-sub", Path::new("/music/bad/sub/removed.mp3"));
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
}
