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
use crate::audio::normalization::{NormalizationAnalysis, analyze_file};
use crate::audio::player::AudioPlayer;
use crate::error::AppError;
use crate::library::artwork::{fetch_sized_artwork, normalize_artwork_size};
use crate::library::database::Database;
use crate::library::play_history::PlayHistoryWriter;
use crate::library::scan::{
    AliasRemap, AliasRemapHook, OwnedScanGuard, ScanEvent, ScanGuard, ScanSummary,
    idempotent_rollback, run_bounded_scan_tasks, run_guarded_library_scan_with,
};
use crate::models::{
    Album, AlbumKey, Artist, ArtworkCacheInvalidated, NormalizationAnalysisStatus,
    NormalizationProgress, ScanComplete, ScanPayload, ScanProgress, ScanStatus, SearchResults,
    TopArtist, Track,
};
use crate::playback::metadata_refresh;
use tauri_specta::Event as _;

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

fn emit_scan_progress(app: &AppHandle, summary: &ScanSummary, status: ScanStatus) {
    let _ = ScanProgress(summary.payload(status, None, false)).emit(app);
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
            refresh_artwork_after_scan(
                &app.state::<Mutex<ArtworkCache>>(),
                |revision| {
                    let _ = ArtworkCacheInvalidated(revision).emit(&app);
                },
                || crate::integrations::media::refresh_current_metadata(&app),
            );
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

/// A folder cover may have changed without changing a track fingerprint, so
/// this runs after every scan, including partial ones. The cache is invalidated
/// first so that WebViews and the system media controls read the new cover.
fn refresh_artwork_after_scan(
    artwork_cache: &Mutex<ArtworkCache>,
    notify_webviews: impl FnOnce(u64),
    refresh_media_controls: impl FnOnce(),
) {
    let revision = artwork_cache
        .lock()
        .ok()
        .map(|mut cache| cache.invalidate());
    if let Some(revision) = revision {
        notify_webviews(revision);
    }
    refresh_media_controls();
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

/// Songs analyzed at once. Every song also runs its own decoder thread and
/// playback must keep its share of the CPU, so the cap stays low.
fn normalization_worker_count(available_parallelism: usize) -> usize {
    (available_parallelism / 2).clamp(1, 3)
}

#[derive(Debug, PartialEq, Eq)]
enum NormalizationOutcome {
    Analyzed,
    Skipped,
}

/// Analyze one track and store the result.
///
/// `snapshot` is the row as read: the write-back is conditional on it, so a
/// rescan that lands a newer tag gain or a new fingerprint while analysis
/// runs cannot be overwritten.
fn analyze_and_store_normalization(
    db: &Database,
    snapshot: &Track,
    analyze: impl FnOnce(&str) -> Result<Option<NormalizationAnalysis>, String>,
) -> Result<NormalizationOutcome, String> {
    let Some(analysis) = analyze(&snapshot.file_path)? else {
        return Ok(NormalizationOutcome::Skipped);
    };
    let updated = db
        .update_track_normalization(snapshot, analysis.gain_db, analysis.peak, "analysis")
        .map_err(|error| error.to_string())?;
    Ok(if updated {
        NormalizationOutcome::Analyzed
    } else {
        // Stale snapshot or deleted row: nothing was written.
        NormalizationOutcome::Skipped
    })
}

/// Run `worker` over `tracks`, at most `worker_count` at a time, reporting
/// progress up front, after every 10 tracks and at the end. A track whose
/// worker fails or panics counts as failed without stopping the others.
async fn analyze_tracks<W, P>(
    tracks: Vec<Track>,
    worker_count: usize,
    worker: W,
    mut on_progress: P,
) where
    W: Fn(Track) -> Result<NormalizationOutcome, String> + Send + Sync + 'static,
    P: FnMut(&NormalizationProgress),
{
    let mut progress = NormalizationProgress {
        analyzed: 0,
        total: tracks.len(),
        skipped: 0,
        failed: 0,
    };
    on_progress(&progress);

    let jobs = tracks
        .into_iter()
        .map(|track| (track.file_path.clone(), track));
    run_bounded_scan_tasks(jobs, worker_count, "Analysis task", worker, |_, result| {
        match result {
            Ok(NormalizationOutcome::Analyzed) => progress.analyzed += 1,
            Ok(NormalizationOutcome::Skipped) => progress.skipped += 1,
            Err(error) => {
                progress.failed += 1;
                eprintln!("[Normalization] {error}");
            }
        }
        let processed = progress.analyzed + progress.skipped + progress.failed;
        if processed == progress.total || processed.is_multiple_of(10) {
            on_progress(&progress);
        }
    })
    .await;
}

/// One pass over the tracks missing normalization, read once up front.
/// Returns `true` when another request arrived during the pass and the
/// caller should run a follow-up pass (which re-reads the missing list).
async fn run_normalization_analysis_round(app: &AppHandle) -> bool {
    let load_app = app.clone();
    let loaded = tauri::async_runtime::spawn_blocking(move || {
        load_app.try_state::<Database>().map(|db| {
            let tracks = db.get_tracks_missing_normalization().unwrap_or_default();
            (db.inner().clone(), tracks)
        })
    })
    .await
    .ok()
    .flatten();

    if let Some((db, tracks)) = loaded {
        let worker_count = normalization_worker_count(
            std::thread::available_parallelism()
                .map(|count| count.get())
                .unwrap_or(2),
        );
        analyze_tracks(
            tracks,
            worker_count,
            move |track| analyze_and_store_normalization(&db, &track, analyze_file),
            |progress| {
                let _ = progress.emit(app);
            },
        )
        .await;
    }

    app.try_state::<NormalizationAnalysisLock>()
        .map(|lock| lock.finish_round())
        .unwrap_or(false)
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
    let size = normalize_artwork_size(size);
    // Bound concurrent decodes (shared with the artwork protocol) before
    // committing a blocking worker; held until the fetch completes.
    let _permit = crate::library::artwork::acquire_artwork_permit().await;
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
pub fn history_preferences(app: AppHandle) -> (bool, bool, bool) {
    app.state::<PlayHistoryWriter>().preferences()
}

#[tauri::command]
#[specta::specta]
pub async fn configure_history(
    app: AppHandle,
    recording: bool,
    private_session: bool,
) -> Result<(), AppError> {
    super::worker::run_blocking_app("History preferences", move || {
        app.state::<PlayHistoryWriter>()
            .configure(recording, private_session)
            .map_err(AppError::Database)
    })
    .await?
}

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
