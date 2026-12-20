//! Root discovery: walk configured roots and record per-root outcomes.

use std::collections::HashSet;

use crate::library::scanner;
use crate::models::{ScanIssue, ScanRootOutcome, ScanRootStatus};

#[derive(Default)]
pub(crate) struct ScanDiscovery {
    pub(crate) scanned_roots: Vec<(String, Vec<String>)>,
    pub(crate) audio_empty_subtrees: Vec<String>,
    pub(crate) files: Vec<String>,
    pub(crate) root_outcomes: Vec<ScanRootOutcome>,
    pub(crate) folder_errors: Vec<ScanIssue>,
}

pub(crate) fn scan_folders(folders: &[String]) -> ScanDiscovery {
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
