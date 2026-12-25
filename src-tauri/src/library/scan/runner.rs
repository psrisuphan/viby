//! Bounded scan execution: guarded orchestration over discovery,
//! admission, metadata extraction, upsert and pruning.

use std::collections::HashMap;
use std::sync::Arc;

use crate::error::AppError;
use crate::library::database::Database;
use crate::library::metadata;
use crate::library::path_identity;
use crate::models::{ScanIssue, ScanPayload, ScanRootStatus, ScanStatus, Track};

use super::admission::collect_scan_candidates;
use super::discovery::scan_folders;
use super::guard::{OwnedScanGuard, run_guarded_worker};
use super::pruning::prune_scanned_roots;
use super::reconciliation::{AliasRemap, AliasRemapHook};
use super::summary::{ScanEvent, ScanSummary, finish_scan};

pub(crate) fn scan_worker_count(available_parallelism: usize) -> usize {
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
/// A worker that panics is reported as an error naming `worker_label`.
pub(crate) async fn run_bounded_scan_tasks<J, I, O, W, C>(
    jobs: J,
    worker_count: usize,
    worker_label: &str,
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
                on_result(path, Err(format!("{worker_label} failed: {error}")));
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

pub(crate) async fn run_guarded_library_scan_with<F, B, G>(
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

pub(crate) async fn scan_library_inner_guarded<F>(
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

pub(crate) async fn scan_library_inner_with_folders_guarded<F>(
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
        "Metadata worker",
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
