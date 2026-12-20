//! Candidate admission: decide which discovered files need metadata work
//! (new alias admission via canonical identity, or changed fingerprint).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::library::database::TrackFingerprint;
use crate::library::metadata;
use crate::library::path_identity;

pub(crate) struct ScanCandidate {
    pub(crate) path: String,
    pub(crate) id: String,
    pub(crate) date_added: String,
    pub(crate) is_changed: bool,
}

pub(crate) fn collect_scan_candidates(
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
    // Keying existing rows by canonical target also pairs a discovered
    // spelling with the row that owns its physical file when the stored
    // spelling still resolves there (e.g. after a case-only rename on a
    // case-insensitive volume), so that row is fingerprinted below instead
    // of being skipped. Rows whose stored path no longer resolves are
    // absent, so genuinely new files stay admissible as new. If duplicate
    // rows somehow share a target, keep the same survivor reconciliation
    // would: direct spelling first, then earliest date, ID and path.
    let mut existing_by_target: HashMap<PathBuf, &TrackFingerprint> = HashMap::new();
    for track in existing_by_path.values() {
        let Some(target) = canonical_targets_cache.target(Path::new(&track.file_path)) else {
            continue;
        };
        match existing_by_target.get_mut(&target) {
            Some(current) if !is_preferred_existing(track, current, &target) => {}
            Some(current) => *current = track,
            None => {
                existing_by_target.insert(target, track);
            }
        }
    }
    let existing_targets: HashSet<PathBuf> = existing_by_target.keys().cloned().collect();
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
    // Fingerprint each existing track ID at most once per scan, however
    // many lexical spellings of its physical file discovery walked.
    let mut checked_existing_ids: HashSet<&str> = HashSet::new();
    let mut emitted_new_paths: HashSet<&str> = HashSet::new();
    for file_path in &files {
        // Pair by exact spelling first, then by canonical target for a
        // spelling whose stored path still resolves to the discovered file
        // (e.g. after a case-only rename on a case-insensitive volume).
        let existing = existing_by_path.get(file_path).or_else(|| {
            canonical_targets
                .get(file_path.as_str())
                .and_then(|target| target.as_ref())
                .and_then(|target| existing_by_target.get(target).copied())
        });
        match existing {
            Some(existing) => {
                if !checked_existing_ids.insert(existing.id.as_str()) {
                    continue;
                }
                // Fingerprint and update through the existing row's
                // spelling: it still resolves to this physical file, and
                // extracting/upserting by ID then leaves the stored path
                // (and the track's ID and relations) unchanged.
                let fingerprint =
                    metadata::FileFingerprint::for_path(Path::new(&existing.file_path));
                if fingerprint.matches_stored(existing.file_size, existing.file_modified_unix) {
                    continue;
                }
                candidates.push(ScanCandidate {
                    path: existing.file_path.clone(),
                    id: existing.id.clone(),
                    date_added: existing.date_added.clone(),
                    is_changed: true,
                });
            }
            None => {
                if !admitted_new.contains(file_path.as_str())
                    || !emitted_new_paths.insert(file_path.as_str())
                {
                    continue;
                }
                candidates.push(ScanCandidate {
                    path: file_path.clone(),
                    id: uuid::Uuid::new_v4().to_string(),
                    date_added: date_added.clone(),
                    is_changed: false,
                });
            }
        }
    }
    (candidates, seen_canonical_targets)
}

/// Whether `candidate` should replace `current` as the row representing a
/// canonical target shared by duplicate existing rows.
fn is_preferred_existing(
    candidate: &TrackFingerprint,
    current: &TrackFingerprint,
    target: &Path,
) -> bool {
    let candidate_direct =
        path_identity::is_direct_spelling(Path::new(&candidate.file_path), target);
    let current_direct = path_identity::is_direct_spelling(Path::new(&current.file_path), target);
    if candidate_direct != current_direct {
        return candidate_direct;
    }
    (
        candidate.date_added.as_str(),
        candidate.id.as_str(),
        candidate.file_path.as_str(),
    ) < (
        current.date_added.as_str(),
        current.id.as_str(),
        current.file_path.as_str(),
    )
}
