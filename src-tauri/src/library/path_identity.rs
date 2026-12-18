//! Track path identity rules for the library catalog.
//!
//! A track's lexical `file_path` is its identity: track IDs, metadata updates,
//! registered-root coverage, root removal and stale-track pruning all follow
//! the path spelling returned by the scanner, even when that spelling crosses
//! a symlink. Canonical paths are used only to recognize multiple lexical
//! spellings of one physical file when admitting new tracks and reconciling
//! duplicate legacy rows. Existing track paths and IDs are never re-keyed.

use std::path::{Path, PathBuf};

/// Return the canonical physical target of an existing filesystem path.
///
/// Canonical paths never replace stored track paths; they only identify which
/// lexical spellings reach the same physical file.
pub(crate) fn canonical_target(path: &Path) -> Option<PathBuf> {
    path.canonicalize().ok()
}

/// Whether `path` is the direct (non-alias) spelling of `canonical_target`.
pub(crate) fn is_direct_spelling(path: &Path, canonical_target: &Path) -> bool {
    path == canonical_target
}

/// Choose one lexical spelling to represent a physical file.
///
/// A directly walked spelling wins over symlink aliases. Otherwise the
/// lexicographically smallest spelling is chosen so the winner does not depend
/// on filesystem iteration order.
pub(crate) fn preferred_spelling<'a>(
    paths: impl IntoIterator<Item = &'a str>,
    canonical_target: &Path,
) -> Option<&'a str> {
    let paths: Vec<&str> = paths.into_iter().collect();
    paths
        .iter()
        .copied()
        .filter(|path| is_direct_spelling(Path::new(path), canonical_target))
        .min()
        .or_else(|| paths.into_iter().min())
}

#[cfg(test)]
mod tests {
    use super::preferred_spelling;
    use std::path::Path;

    #[test]
    fn preferred_spelling_prefers_direct_path_then_lexical_order() {
        let target = Path::new("/library/z-song.wav");
        assert_eq!(
            preferred_spelling(["/library/a-alias.wav", "/library/z-song.wav"], target),
            Some("/library/z-song.wav")
        );
        assert_eq!(
            preferred_spelling(["/library/b-alias.wav", "/library/a-alias.wav"], target),
            Some("/library/a-alias.wav")
        );
    }
}
