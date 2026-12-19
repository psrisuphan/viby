use std::ffi::OsStr;
use std::path::{Path, PathBuf};

pub(super) fn resolve_launch_paths<T: AsRef<OsStr>>(args: &[T], cwd: &Path) -> Vec<PathBuf> {
    args.iter()
        .skip(1)
        .map(|argument| PathBuf::from(argument.as_ref()))
        .map(|path| {
            if path.is_absolute() {
                path
            } else {
                cwd.join(path)
            }
        })
        .collect()
}

#[cfg(test)]
mod tests;
