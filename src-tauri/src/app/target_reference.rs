use std::path::Path;
use tauri::Manager;

pub(super) fn install_missing(app: &tauri::App, app_data_dir: &Path) {
    // Create target-reference folder in AppData directory if it doesn't exist
    let target_ref_dir = app_data_dir.join("target-reference");
    let _ = std::fs::create_dir_all(&target_ref_dir);
    let mut source_candidates = Vec::new();
    // Packaged builds resolve the bundled resource path.
    if let Ok(resource_dir) = app
        .path()
        .resolve("target-reference", tauri::path::BaseDirectory::Resource)
    {
        source_candidates.push(resource_dir);
    }
    // During local development, fall back to the canonical source under
    // src-tauri. Release binaries must not embed this build-machine path.
    #[cfg(debug_assertions)]
    source_candidates.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("target-reference"));
    // Linux package fallback (set by PKGBUILD package()). Bundled
    // resources and app data remain the primary cross-platform paths.
    #[cfg(target_os = "linux")]
    source_candidates.push(std::path::PathBuf::from("/usr/share/viby/target-reference"));

    if let Some(source_dir) = source_candidates
        .into_iter()
        .find(|path| path.is_dir() && path.join("PEQdB Diamond Beta.txt").is_file())
        && copy_missing_target_reference_files(&source_dir, &target_ref_dir).is_err()
    {
        eprintln!("[AutoEQ][WARN] Could not copy bundled target curves.");
    }
}

fn copy_missing_target_reference_files(
    source_dir: &Path,
    target_dir: &Path,
) -> std::io::Result<usize> {
    std::fs::create_dir_all(target_dir)?;
    let entries = std::fs::read_dir(source_dir)?;
    let mut copied = 0;

    for entry in entries.flatten() {
        let source_path = entry.path();
        if !source_path.is_file()
            || source_path
                .extension()
                .and_then(|extension| extension.to_str())
                != Some("txt")
        {
            continue;
        }

        let Some(file_name) = source_path.file_name() else {
            continue;
        };
        let target_path = target_dir.join(file_name);
        let mut target_file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target_path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => continue,
        };
        let Ok(mut source_file) = std::fs::File::open(source_path) else {
            let _ = std::fs::remove_file(&target_path);
            continue;
        };

        if std::io::copy(&mut source_file, &mut target_file).is_ok() {
            copied += 1;
        } else {
            let _ = std::fs::remove_file(&target_path);
        }
    }

    Ok(copied)
}

#[cfg(test)]
mod tests;
