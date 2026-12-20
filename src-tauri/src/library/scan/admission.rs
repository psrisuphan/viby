//! Candidate admission: decide which discovered files need metadata work
//! (new alias admission via canonical identity, or changed fingerprint).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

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
    (candidates, seen_canonical_targets)
}
