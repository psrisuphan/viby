//! Track path identity rules for the library catalog.
//!
//! A track's lexical `file_path` is its identity: track IDs, metadata updates,
//! registered-root coverage, root removal and stale-track pruning all follow
//! the path spelling returned by the scanner, even when that spelling crosses
//! a symlink. Canonical paths are used only to recognize multiple lexical
//! spellings of one physical file when admitting new tracks and reconciling
//! duplicate legacy rows. Existing track paths and IDs are never re-keyed.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

/// Return the canonical physical target of an existing filesystem path.
///
/// Canonical paths never replace stored track paths; they only identify which
/// lexical spellings reach the same physical file.
pub(crate) fn canonical_target(path: &Path) -> Option<PathBuf> {
    path.canonicalize().ok()
}

/// Cache canonical targets during one scan so the same path spelling is not
/// canonicalized again by reconciliation, candidate admission or walks.
#[derive(Default)]
pub(crate) struct CanonicalTargetCache {
    targets: HashMap<PathBuf, Option<PathBuf>>,
}

impl CanonicalTargetCache {
    pub(crate) fn target(&mut self, path: &Path) -> Option<PathBuf> {
        if let Some(cached) = self.targets.get(path) {
            return cached.clone();
        }
        let target = canonical_target(path);
        self.targets.insert(path.to_path_buf(), target.clone());
        target
    }
}

fn strip_windows_verbatim_prefix(path: &str) -> Cow<'_, str> {
    let Some(rest) = path.strip_prefix(r"\\?\") else {
        return Cow::Borrowed(path);
    };
    if rest.len() >= 4 && rest.as_bytes()[..4].eq_ignore_ascii_case(b"UNC\\") {
        let mut normalized = String::with_capacity(rest.len());
        normalized.push_str(r"\\");
        normalized.push_str(&rest[4..]);
        Cow::Owned(normalized)
    } else {
        Cow::Borrowed(rest)
    }
}

fn is_windows_style_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        || path.starts_with(r"\\")
}

fn push_windows_component<'a>(stack: &mut Vec<&'a str>, token: &'a str, rooted: bool) {
    if token.is_empty() || token == "." {
        return;
    }
    if token == ".." {
        if stack.last().is_some_and(|last| *last != "..") {
            stack.pop();
        } else if !rooted {
            stack.push(token);
        }
    } else {
        stack.push(token);
    }
}

fn normalize_windows_style_path(path: &str) -> String {
    let mut stack = Vec::new();
    let mut prefix = String::new();
    let bytes = path.as_bytes();

    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        prefix.push_str(&path[..2]);
        prefix.push('\\');
        for token in path[2..].split(['\\', '/']) {
            push_windows_component(&mut stack, token, true);
        }
    } else if let Some(after) = path.strip_prefix(r"\\") {
        let trimmed = after.trim_start_matches(['\\', '/']);
        let mut parts = trimmed.split(['\\', '/']);
        let server = parts.next().unwrap_or("");
        let share = parts.next().unwrap_or("");
        prefix.push_str(r"\\");
        prefix.push_str(server);
        if !share.is_empty() {
            prefix.push('\\');
            prefix.push_str(share);
        }
        let rest: Vec<&str> = parts.collect();
        if !share.is_empty() || rest.iter().any(|token| !token.is_empty()) {
            prefix.push('\\');
        }
        for token in rest {
            push_windows_component(&mut stack, token, true);
        }
    } else if path.starts_with('\\') || path.starts_with('/') {
        prefix.push('\\');
        let rest = path.trim_start_matches(['\\', '/']);
        for token in rest.split(['\\', '/']) {
            push_windows_component(&mut stack, token, true);
        }
    } else {
        for token in path.split(['\\', '/']) {
            push_windows_component(&mut stack, token, false);
        }
    }

    let mut normalized = prefix;
    normalized.push_str(&stack.join("\\"));
    normalized
}

fn normalize_path_components(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(
                    normalized.components().next_back(),
                    Some(Component::Normal(_))
                ) {
                    normalized.pop();
                } else if !normalized.has_root() {
                    normalized.push(component.as_os_str());
                }
            }
            _ => normalized.push(component.as_os_str()),
        }
    }
    normalized
}

fn normalized_spelling(path: &Path) -> PathBuf {
    if let Some(text) = path.to_str() {
        let stripped = strip_windows_verbatim_prefix(text);
        if is_windows_style_path(&stripped) {
            return PathBuf::from(normalize_windows_style_path(&stripped));
        }
        if matches!(stripped, Cow::Owned(_)) {
            return normalize_path_components(Path::new(stripped.as_ref()));
        }
    }
    normalize_path_components(path)
}

fn is_absolute_spelling(path: &Path) -> bool {
    if path.is_absolute() {
        return true;
    }
    let Some(text) = path.to_str() else {
        return false;
    };
    let stripped = strip_windows_verbatim_prefix(text);
    is_windows_style_path(&stripped)
}

/// Whether `path` is the direct (non-alias) spelling of `canonical_target`.
pub(crate) fn is_direct_spelling(path: &Path, canonical_target: &Path) -> bool {
    let target = normalized_spelling(canonical_target);
    let normalized = normalized_spelling(path);
    if normalized == target {
        return true;
    }
    if is_absolute_spelling(path) {
        return false;
    }
    let Ok(current_dir) = std::env::current_dir() else {
        return false;
    };
    let base = current_dir.canonicalize().unwrap_or(current_dir);
    normalized_spelling(&base.join(path)) == target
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
    use super::{is_direct_spelling, preferred_spelling};
    use std::path::Path;

    #[test]
    fn preferred_spelling_prefers_direct_path_then_lexical_order() {
        let target = Path::new("/library/z-song.wav");
        assert_eq!(
            preferred_spelling(["/library/a-alias.wav", "/library/z-song.wav"], target),
            Some("/library/z-song.wav")
        );
        assert_eq!(
            preferred_spelling(
                ["/library/a-alias.wav", "/library/./album/../z-song.wav"],
                target
            ),
            Some("/library/./album/../z-song.wav")
        );
        assert_eq!(
            preferred_spelling(["/library/b-alias.wav", "/library/a-alias.wav"], target),
            Some("/library/a-alias.wav")
        );
    }

    #[test]
    fn direct_spelling_normalizes_lexical_components_and_relative_paths() {
        let target = Path::new("/library/z-song.wav");
        assert!(is_direct_spelling(
            Path::new("/library/./album/../z-song.wav"),
            target
        ));
        assert!(is_direct_spelling(
            Path::new("/../../library/z-song.wav"),
            target
        ));
        assert!(!is_direct_spelling(
            Path::new("/library/a-alias.wav"),
            target
        ));

        let cwd = std::env::current_dir()
            .expect("test working directory")
            .canonicalize()
            .expect("canonical test working directory");
        let relative_target = cwd.join("library").join("z-song.wav");
        assert!(is_direct_spelling(
            Path::new("./library/./album/../z-song.wav"),
            &relative_target
        ));
        assert!(!is_direct_spelling(
            Path::new("./library/a-alias.wav"),
            &relative_target
        ));
    }

    #[test]
    fn direct_spelling_normalizes_windows_verbatim_and_lexical_paths() {
        let target = Path::new(r"C:\Music Library\Artist\song.wav");
        assert!(is_direct_spelling(
            Path::new(r"\\?\C:\Music Library\Artist\song.wav"),
            target
        ));
        assert!(is_direct_spelling(
            Path::new(r"C:\Music Library\Artist\.\Album\..\song.wav"),
            target
        ));
        assert!(!is_direct_spelling(
            Path::new(r"\\?\C:\Music Library\alias.wav"),
            target
        ));

        let unc = Path::new(r"\\server\share\Music\song.wav");
        assert!(is_direct_spelling(
            Path::new(r"\\?\UNC\server\share\Music\song.wav"),
            unc
        ));
        assert!(is_direct_spelling(
            Path::new(r"\\server\share\Music\.\song.wav"),
            unc
        ));
        assert!(!is_direct_spelling(
            Path::new(r"\\?\UNC\server\share\Alias\song.wav"),
            unc
        ));
    }
}
