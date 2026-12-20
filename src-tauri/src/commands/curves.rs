use tauri::Manager;
use tauri_plugin_dialog::DialogExt;

fn validate_file_stem(name: &str) -> Result<&str, String> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains(['/', '\\'])
        || std::path::Path::new(name)
            .file_name()
            .and_then(|part| part.to_str())
            != Some(name)
    {
        return Err("Invalid file name".to_string());
    }
    Ok(name)
}

#[derive(serde::Serialize, specta::Type)]
pub struct TargetCurve {
    pub name: String,
    #[specta(type = Vec<(i32, i32)>)]
    pub points: Vec<(f32, f32)>,
}

fn headphone_measurements_dir(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    app.path()
        .app_data_dir()
        .map(|dir| dir.join("headphone-measurements"))
        .map_err(|error| error.to_string())
}

fn load_headphone_measurements(
    directories: impl IntoIterator<Item = std::path::PathBuf>,
) -> Vec<TargetCurve> {
    let mut curves = std::collections::BTreeMap::new();
    for directory in directories {
        let Ok(entries) = std::fs::read_dir(directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let supported = path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("txt") || ext.eq_ignore_ascii_case("csv")
                });
            if path.is_file() && supported {
                match read_curve_file(&path) {
                    Ok((name, points)) => {
                        curves.entry(name).or_insert(points);
                    }
                    Err(error) => eprintln!(
                        "[Curves] Skipping unreadable curve file {}: {error}",
                        path.display()
                    ),
                }
            }
        }
    }
    curves
        .into_iter()
        .map(|(name, points)| TargetCurve { name, points })
        .collect()
}

const MAX_CURVE_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_CURVE_POINTS: usize = 100_000;
const MAX_CURVE_NAME_CHARS: usize = 120;

fn curve_file_size_error(byte_len: u64) -> String {
    format!(
        "Curve must be a file no larger than 2 MB ({MAX_CURVE_FILE_BYTES} bytes; got {byte_len} bytes)"
    )
}

fn ensure_curve_bytes_within_limit(byte_len: u64) -> Result<(), String> {
    if byte_len > MAX_CURVE_FILE_BYTES {
        Err(curve_file_size_error(byte_len))
    } else {
        Ok(())
    }
}

fn serialize_curve_points(points: &[(f32, f32)]) -> String {
    points
        .iter()
        .map(|(frequency, gain)| format!("{frequency} {gain}"))
        .collect::<Vec<String>>()
        .join("\n")
}

#[derive(serde::Serialize, specta::Type)]
#[serde(transparent)]
pub struct BoundedCurvePoints(Vec<(f32, f32)>);

impl<'de> serde::Deserialize<'de> for BoundedCurvePoints {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = BoundedCurvePoints;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(formatter, "at most {MAX_CURVE_POINTS} curve points")
            }

            fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
            where
                A: serde::de::SeqAccess<'de>,
            {
                let mut points =
                    Vec::with_capacity(sequence.size_hint().unwrap_or(0).min(MAX_CURVE_POINTS));
                while let Some(point) = sequence.next_element()? {
                    if points.len() == MAX_CURVE_POINTS {
                        return Err(serde::de::Error::custom("too many curve points"));
                    }
                    points.push(point);
                }
                Ok(BoundedCurvePoints(points))
            }
        }
        deserializer.deserialize_seq(Visitor)
    }
}

fn validate_measurement_input(name: &str, points: &[(f32, f32)]) -> Result<(), String> {
    if name.is_empty() || name.chars().count() > MAX_CURVE_NAME_CHARS {
        return Err(format!(
            "Measurement name must contain 1 to {MAX_CURVE_NAME_CHARS} characters"
        ));
    }
    if points.is_empty()
        || points.len() > MAX_CURVE_POINTS
        || points.iter().any(|(frequency, gain)| {
            !frequency.is_finite() || *frequency <= 0.0 || !gain.is_finite()
        })
    {
        return Err(format!(
            "Points must contain at most {MAX_CURVE_POINTS} finite gains and positive finite frequencies"
        ));
    }
    Ok(())
}

async fn pick_curve_file(
    app: &tauri::AppHandle,
    title: &str,
    extensions: &[&str],
) -> Result<Option<std::path::PathBuf>, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .add_filter(title, extensions)
        .set_title(title)
        .pick_file(move |res| {
            let _ = tx.send(res);
        });
    let Some(path) = rx.await.unwrap_or(None) else {
        return Ok(None);
    };
    path.into_path()
        .map(Some)
        .map_err(|_| "Selected file is not a local file".to_string())
}

fn read_curve_file(path: &std::path::Path) -> Result<(String, Vec<(f32, f32)>), String> {
    use std::io::Read;

    let file = std::fs::File::open(path).map_err(|e| format!("Failed to open file: {e}"))?;
    if !file
        .metadata()
        .map_err(|e| format!("Failed to inspect file: {e}"))?
        .is_file()
    {
        return Err("Curve must be a file no larger than 2 MB".to_string());
    }
    let mut bytes = Vec::new();
    file.take(MAX_CURVE_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Failed to read file: {e}"))?;
    ensure_curve_bytes_within_limit(bytes.len() as u64)?;
    let content = String::from_utf8(bytes).map_err(|_| "Curve must be valid UTF-8".to_string())?;
    let points = parse_curve_points(&content);
    if points.is_empty() {
        return Err("Invalid file format: no valid frequency-amplitude pairs found".to_string());
    }
    let name = path
        .file_stem()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "Invalid file name".to_string())?
        .to_string();
    Ok((name, points))
}

fn parse_curve_points(content: &str) -> Vec<(f32, f32)> {
    content
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let mut fields = line
                .split(|character: char| character.is_whitespace() || character == ',')
                .filter(|field| !field.is_empty());
            let frequency = fields.next()?.parse::<f32>().ok()?;
            let gain = fields.next()?.parse::<f32>().ok()?;
            (frequency.is_finite() && frequency > 0.0 && gain.is_finite())
                .then_some((frequency, gain))
        })
        .collect()
}

fn is_curve_file(path: &std::path::Path) -> bool {
    path.is_file()
        && path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("txt") || ext.eq_ignore_ascii_case("csv"))
}

fn ensure_curve_name_available(
    dir: &std::path::Path,
    name: &str,
    kind: &str,
) -> Result<(), String> {
    if !dir.exists() {
        return Ok(());
    }
    let entries = std::fs::read_dir(dir)
        .map_err(|error| format!("Failed to inspect curve folder: {error}"))?;
    let conflicts = entries.flatten().any(|entry| {
        let path = entry.path();
        is_curve_file(&path)
            && path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .is_some_and(|stem| stem.eq_ignore_ascii_case(name))
    });
    if conflicts {
        return Err(format!("A {kind} named \"{name}\" already exists"));
    }
    Ok(())
}

fn copy_curve_file_without_overwrite(
    src_path: &std::path::Path,
    dest_dir: &std::path::Path,
    name: &str,
    kind: &str,
) -> Result<(), String> {
    use std::fs;

    let file_name = src_path
        .file_name()
        .ok_or_else(|| "Invalid file name".to_string())?;
    let source_len = fs::metadata(src_path)
        .map_err(|error| format!("Failed to copy file: {error}"))?
        .len();
    ensure_curve_bytes_within_limit(source_len)?;
    ensure_curve_name_available(dest_dir, name, kind)?;
    let dest_path = dest_dir.join(file_name);
    let source =
        fs::File::open(src_path).map_err(|error| format!("Failed to copy file: {error}"))?;
    let mut dest = match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&dest_path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(format!("A {kind} named \"{name}\" already exists"));
        }
        Err(error) => return Err(format!("Failed to copy file: {error}")),
    };
    use std::io::Read as _;

    match std::io::copy(&mut source.take(MAX_CURVE_FILE_BYTES + 1), &mut dest) {
        Ok(copied) => {
            if let Err(error) = ensure_curve_bytes_within_limit(copied) {
                let _ = fs::remove_file(&dest_path);
                return Err(error);
            }
        }
        Err(error) => {
            let _ = fs::remove_file(&dest_path);
            return Err(format!("Failed to copy file: {error}"));
        }
    }
    Ok(())
}

fn delete_curve_files(
    dir: &std::path::Path,
    name: &str,
    missing_message: &str,
) -> Result<(), String> {
    use std::fs;

    let name = validate_file_stem(name)?;
    let entries = fs::read_dir(dir).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            missing_message.to_string()
        } else {
            format!("Failed to inspect curve folder: {error}")
        }
    })?;
    let mut paths = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if is_curve_file(&path)
            && path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .is_some_and(|stem| stem == name)
        {
            paths.push(path);
        }
    }
    if paths.is_empty() {
        return Err(missing_message.to_string());
    }
    for path in &paths {
        fs::remove_file(path).map_err(|error| format!("Failed to delete file: {error}"))?;
    }
    Ok(())
}

fn debug_headphone_measurement_dirs(
    current_dir: Option<&std::path::Path>,
    debug_build: bool,
) -> Vec<std::path::PathBuf> {
    if !debug_build {
        return Vec::new();
    }
    let Some(current_dir) = current_dir else {
        return Vec::new();
    };
    vec![
        // CWD (dev mode)
        current_dir.join("headphone-measurements"),
        // Parent directory (dev mode)
        current_dir.join("../headphone-measurements"),
    ]
}

#[tauri::command]
#[specta::specta]
pub async fn get_target_curves(app: tauri::AppHandle) -> Result<Vec<TargetCurve>, String> {
    super::worker::run_blocking("Target curve load", move || load_target_curves(&app)).await?
}

fn load_target_curves(app: &tauri::AppHandle) -> Result<Vec<TargetCurve>, String> {
    use std::fs;

    // Start with curves compiled into the binary. User-provided curves are
    // merged below while retaining legacy Diamond Beta files from older builds.
    let embedded = crate::audio::embedded_curves::get_embedded_curves();
    let mut imported = Vec::new();

    // 2. Supplement with user-imported curves from the user's AppData target-reference folder.
    let target_dir = app
        .path()
        .app_data_dir()
        .map(|d| d.join("target-reference"))
        .map_err(|e| e.to_string())?;

    if target_dir.exists() {
        let entries = fs::read_dir(&target_dir).map_err(|e| e.to_string())?;

        for entry in entries.flatten() {
            let path = entry.path();
            if !is_curve_file(&path) {
                continue;
            }
            let name = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Unknown".to_string());

            match read_curve_file(&path) {
                Ok((_, points)) => imported.push(TargetCurve { name, points }),
                Err(error) => eprintln!(
                    "[Curves] Skipping unreadable curve file {}: {error}",
                    path.display()
                ),
            }
        }
    }

    Ok(merge_embedded_and_imported_curves(embedded, imported))
}

fn merge_embedded_and_imported_curves(
    mut embedded: Vec<TargetCurve>,
    imported: Vec<TargetCurve>,
) -> Vec<TargetCurve> {
    for user_curve in imported {
        let matching_builtin = embedded.iter().find(|curve| {
            curve.name == user_curve.name
                || (is_legacy_diamond_alias(&curve.name, &user_curve.name)
                    && curve.points == user_curve.points)
        });

        // Preserve the established embedded-first behavior for exact names,
        // and suppress byte-identical old Beta/β duplicates. If a legacy Beta
        // file contains different user data, keep it as a separate curve.
        if matching_builtin.is_none() {
            embedded.push(user_curve);
        }
    }

    embedded.sort_by(|a, b| a.name.cmp(&b.name));
    embedded
}

fn is_legacy_diamond_alias(left: &str, right: &str) -> bool {
    matches!(
        (left, right),
        ("PEQdB Diamond β", "PEQdB Diamond Beta") | ("PEQdB Diamond Beta", "PEQdB Diamond β")
    )
}

#[tauri::command]
#[specta::specta]
pub async fn import_target_curve(app: tauri::AppHandle) -> Result<Option<TargetCurve>, String> {
    let Some(src_path) = pick_curve_file(&app, "Target Curve", &["txt", "csv"]).await? else {
        return Ok(None);
    };
    let curve = super::worker::run_blocking("Target curve import", move || {
        import_target_curve_file(src_path, &app)
    })
    .await??;
    Ok(Some(curve))
}

fn import_target_curve_file(
    src_path: std::path::PathBuf,
    app: &tauri::AppHandle,
) -> Result<TargetCurve, String> {
    use std::fs;

    let (name, points) = read_curve_file(&src_path)?;

    // 2. Resolve destination folder in AppData directory
    let target_dir = app
        .path()
        .app_data_dir()
        .map(|d| d.join("target-reference"))
        .map_err(|e| e.to_string())?;

    // Create directory if it does not exist
    if !target_dir.exists() {
        fs::create_dir_all(&target_dir)
            .map_err(|e| format!("Failed to create target-reference directory: {}", e))?;
    }

    // 3. Save file to destination directory without overwriting existing curves
    copy_curve_file_without_overwrite(&src_path, &target_dir, &name, "target curve")?;

    Ok(TargetCurve { name, points })
}

#[tauri::command]
#[specta::specta]
pub async fn delete_target_curve(name: String, app: tauri::AppHandle) -> Result<(), String> {
    super::worker::run_blocking("Target curve delete", move || {
        delete_target_curve_file(&name, &app)
    })
    .await?
}

fn delete_target_curve_file(name: &str, app: &tauri::AppHandle) -> Result<(), String> {
    // Resolve target-reference folder in AppData directory
    let target_dir = app
        .path()
        .app_data_dir()
        .map(|d| d.join("target-reference"))
        .map_err(|e| e.to_string())?;

    if !target_dir.exists() {
        return Err("Target reference folder not found".to_string());
    }

    delete_curve_files(&target_dir, name, "Curve file not found")
}

#[tauri::command]
#[specta::specta]
pub async fn get_headphone_measurements(app: tauri::AppHandle) -> Result<Vec<TargetCurve>, String> {
    super::worker::run_blocking("Headphone measurements load", move || {
        load_headphone_measurements_for_app(&app)
    })
    .await?
}

fn load_headphone_measurements_for_app(app: &tauri::AppHandle) -> Result<Vec<TargetCurve>, String> {
    use std::path::PathBuf;

    // User-managed files always live in application data.
    let mut candidates: Vec<PathBuf> = vec![headphone_measurements_dir(app)?];
    // CWD-relative development directories must not be scanned by packaged
    // builds, where the process working directory is arbitrary launch context.
    let current_dir = std::env::current_dir().ok();
    candidates.extend(debug_headphone_measurement_dirs(
        current_dir.as_deref(),
        cfg!(debug_assertions),
    ));
    // Tauri bundled resources
    if let Ok(resource_dir) = app.path().resolve(
        "headphone-measurements",
        tauri::path::BaseDirectory::Resource,
    ) {
        candidates.push(resource_dir);
    }
    // Linux package fallback (set by PKGBUILD package()). Bundled resources
    // and app data remain the primary cross-platform paths.
    #[cfg(target_os = "linux")]
    candidates.push(PathBuf::from("/usr/share/viby/headphone-measurements"));

    Ok(load_headphone_measurements(candidates))
}

#[tauri::command]
#[specta::specta]
pub async fn import_headphone_measurement(
    app: tauri::AppHandle,
) -> Result<Option<TargetCurve>, String> {
    let Some(src_path) = pick_curve_file(&app, "Frequency Response", &["txt", "csv"]).await? else {
        return Ok(None);
    };
    let curve = super::worker::run_blocking("Headphone measurement import", move || {
        import_headphone_measurement_file(src_path, &app)
    })
    .await??;
    Ok(Some(curve))
}

fn import_headphone_measurement_file(
    src_path: std::path::PathBuf,
    app: &tauri::AppHandle,
) -> Result<TargetCurve, String> {
    use std::fs;

    let (name, points) = read_curve_file(&src_path)?;

    // 2. Resolve destination folder
    let measurements_dir = headphone_measurements_dir(app)?;

    // Create directory if it does not exist
    if !measurements_dir.exists() {
        fs::create_dir_all(&measurements_dir)
            .map_err(|e| format!("Failed to create headphone-measurements directory: {}", e))?;
    }

    // 3. Save file to destination directory without overwriting existing curves
    copy_curve_file_without_overwrite(
        &src_path,
        &measurements_dir,
        &name,
        "headphone measurement",
    )?;

    Ok(TargetCurve { name, points })
}

#[tauri::command]
#[specta::specta]
pub async fn delete_headphone_measurement(
    name: String,
    app: tauri::AppHandle,
) -> Result<(), String> {
    super::worker::run_blocking("Headphone measurement delete", move || {
        delete_headphone_measurement_file(&name, &app)
    })
    .await?
}

fn delete_headphone_measurement_file(name: &str, app: &tauri::AppHandle) -> Result<(), String> {
    let measurements_dir = headphone_measurements_dir(app)?;

    if !measurements_dir.exists() {
        return Err("Headphone measurements folder not found".to_string());
    }

    delete_curve_files(&measurements_dir, name, "Measurement file not found")
}

#[tauri::command]
#[specta::specta]
pub async fn add_headphone_measurement(
    name: String,
    points: BoundedCurvePoints,
    app: tauri::AppHandle,
) -> Result<TargetCurve, String> {
    super::worker::run_blocking("Headphone measurement save", move || {
        add_headphone_measurement_file(name, points, &app)
    })
    .await?
}

fn add_headphone_measurement_file(
    name: String,
    points: BoundedCurvePoints,
    app: &tauri::AppHandle,
) -> Result<TargetCurve, String> {
    let measurements_dir = headphone_measurements_dir(app)?;
    save_headphone_measurement(&measurements_dir, &name, points.0)
}

fn save_headphone_measurement(
    measurements_dir: &std::path::Path,
    name: &str,
    points: Vec<(f32, f32)>,
) -> Result<TargetCurve, String> {
    use std::fs;

    let name = name.trim();
    validate_measurement_input(name, &points)?;
    let content = serialize_curve_points(&points);
    ensure_curve_bytes_within_limit(content.len() as u64)?;

    if !measurements_dir.exists() {
        fs::create_dir_all(measurements_dir)
            .map_err(|e| format!("Failed to create headphone-measurements directory: {}", e))?;
    }

    let safe_name = name.replace(
        |c: char| !c.is_alphanumeric() && c != '-' && c != '_' && c != ' ',
        "_",
    );
    ensure_curve_name_available(measurements_dir, &safe_name, "headphone measurement")?;
    let file_name = format!("{}.txt", safe_name);
    let dest_path = measurements_dir.join(file_name);

    let mut file = match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&dest_path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(format!(
                "A headphone measurement named \"{safe_name}\" already exists"
            ));
        }
        Err(error) => return Err(format!("Failed to write measurement file: {error}")),
    };
    if let Err(error) = std::io::Write::write_all(&mut file, content.as_bytes()) {
        drop(file);
        let _ = fs::remove_file(&dest_path);
        return Err(format!("Failed to write measurement file: {error}"));
    }

    Ok(TargetCurve {
        name: safe_name,
        points,
    })
}

#[derive(serde::Serialize, specta::Type)]
pub struct ImportedTextFile {
    pub name: String,
    pub content: String,
}

const MAX_EQ_FILTER_FILE_BYTES: u64 = 2 * 1024 * 1024;

fn read_eq_filter_file(path: &std::path::Path) -> Result<String, String> {
    let metadata =
        std::fs::metadata(path).map_err(|e| format!("Failed to inspect selected file: {e}"))?;
    if !metadata.is_file() || metadata.len() > MAX_EQ_FILTER_FILE_BYTES {
        return Err("EQ filter file must be no larger than 2 MB".to_string());
    }
    std::fs::read_to_string(path).map_err(|e| format!("Failed to read selected file: {e}"))
}

#[tauri::command]
#[specta::specta]
pub async fn pick_eq_filter_file(
    app: tauri::AppHandle,
) -> Result<Option<ImportedTextFile>, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .add_filter("AutoEQ Filters", &["txt"])
        .pick_file(move |res| {
            let _ = tx.send(res);
        });
    let Some(path) = rx.await.unwrap_or(None) else {
        return Ok(None);
    };
    let path = path
        .into_path()
        .map_err(|_| "Selected file is not a local file".to_string())?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "Invalid file name".to_string())?
        .to_string();
    let content =
        super::worker::run_blocking("EQ filter file read", move || read_eq_filter_file(&path))
            .await??;
    Ok(Some(ImportedTextFile { name, content }))
}

#[cfg(test)]
mod security_tests;

#[cfg(test)]
mod curve_tests;
