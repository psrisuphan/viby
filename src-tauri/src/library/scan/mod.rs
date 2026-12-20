// =============================================================================
// library/scan/mod.rs — Library scan service
// =============================================================================
//
// Discovery, candidate admission, duplicate-alias reconciliation,
// pruning and the bounded scan runner. Tauri commands in
// `commands::library` are thin adapters over this service; all scan
// guards and protections (root containment, failed-root handling,
// canonical identity admission) live here unchanged.

pub(crate) mod admission;
pub(crate) mod discovery;
pub(crate) mod guard;
pub(crate) mod pruning;
pub(crate) mod reconciliation;
pub(crate) mod runner;
pub(crate) mod summary;

pub(crate) use guard::{OwnedScanGuard, ScanGuard};
pub(crate) use reconciliation::{AliasRemap, AliasRemapHook, idempotent_rollback};
pub(crate) use runner::run_guarded_library_scan_with;
pub(crate) use summary::{ScanEvent, ScanSummary};

#[cfg(test)]
pub(crate) use admission::collect_scan_candidates;
#[cfg(test)]
pub(crate) use discovery::scan_folders;
#[cfg(test)]
pub(crate) use guard::run_guarded_worker;
#[cfg(test)]
pub(crate) use pruning::prune_scanned_roots;
#[cfg(test)]
pub(crate) use runner::{
    run_bounded_scan_tasks, scan_library_inner_guarded, scan_library_inner_with_folders_guarded,
    scan_worker_count,
};
#[cfg(test)]
pub(crate) use summary::{MAX_SCAN_ERROR_DETAILS, finish_scan};
