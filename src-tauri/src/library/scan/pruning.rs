//! Pruning: remove stale tracks only under roots with sufficient evidence.

use std::collections::HashSet;
use std::path::PathBuf;

use crate::error::AppError;
use crate::library::database::Database;
use crate::models::ScanIssue;

pub(crate) fn prune_scanned_roots(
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
