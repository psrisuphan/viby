use super::*;

#[test]
fn reveal_lookup_resolves_only_a_known_track_id() {
    let db = Database::open(":memory:").unwrap();
    let path = std::env::temp_dir().join(format!("viby-reveal-{}.flac", uuid::Uuid::new_v4()));
    std::fs::write(&path, b"audio").unwrap();
    db.upsert_track(&test_track(&path)).unwrap();

    let resolved = resolve_track_path_to_reveal(&db, "track-id").unwrap();
    assert_eq!(resolved, std::fs::canonicalize(&path).unwrap());
    assert!(resolve_track_path_to_reveal(&db, "untrusted-path").is_err());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn reveal_lookup_reports_missing_track_files() {
    let db = Database::open(":memory:").unwrap();
    let path = std::env::temp_dir().join(format!("viby-missing-{}.flac", uuid::Uuid::new_v4()));
    db.upsert_track(&test_track(&path)).unwrap();

    assert!(resolve_track_path_to_reveal(&db, "track-id").is_err());
}

#[test]
fn reveal_command_keeps_paths_as_arguments() {
    let path = Path::new("/music/Artist & Album/01 - Track.flac");
    let command = build_reveal_command(path).unwrap();
    let program = command.get_program().to_string_lossy();
    let args: Vec<_> = command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();

    #[cfg(target_os = "macos")]
    assert_eq!(
        (program.as_ref(), args),
        ("open", vec!["-R".to_string(), path.display().to_string()])
    );
    #[cfg(target_os = "windows")]
    assert_eq!(program.as_ref(), "explorer.exe");
    #[cfg(target_os = "linux")]
    assert_eq!(
        (program.as_ref(), args),
        (
            "xdg-open",
            vec![path.parent().unwrap().display().to_string()]
        )
    );
}

#[test]
fn windows_reveal_argument_quotes_the_path_as_one_raw_argument() {
    let path = Path::new(r"C:\Music Library\Artist & Album\01 - Track.flac");
    let argument = windows_explorer_raw_arg(path.as_os_str()).unwrap();
    assert_eq!(
        argument.to_string_lossy(),
        r#"/select,"C:\Music Library\Artist & Album\01 - Track.flac""#
    );
}

#[test]
fn windows_explorer_path_normalization_handles_verbatim_drive_and_unc_paths() {
    let drive = r"\\?\C:\Music Library\Track.flac";
    let normalized_drive =
        normalize_windows_explorer_path(&drive.encode_utf16().collect::<Vec<_>>());
    assert_eq!(
        String::from_utf16(&normalized_drive).unwrap(),
        r"C:\Music Library\Track.flac"
    );

    let unc = r"\\?\UNC\server\share\Music Library\Track.flac";
    let normalized_unc = normalize_windows_explorer_path(&unc.encode_utf16().collect::<Vec<_>>());
    assert_eq!(
        String::from_utf16(&normalized_unc).unwrap(),
        r"\\server\share\Music Library\Track.flac"
    );
}

#[test]
fn windows_explorer_path_normalization_preserves_regular_paths() {
    let path = r"C:\Music Library\Track.flac";
    let normalized = normalize_windows_explorer_path(&path.encode_utf16().collect::<Vec<_>>());
    assert_eq!(String::from_utf16(&normalized).unwrap(), path);
}

#[test]
fn windows_explorer_rejects_paths_that_exceed_the_safe_length() {
    let at_limit = format!(r"C:\{}", "a".repeat(256));
    assert_eq!(at_limit.encode_utf16().count(), 259);
    assert!(windows_explorer_raw_arg(OsStr::new(&at_limit)).is_ok());

    let over_limit = format!(r"C:\{}", "a".repeat(257));
    assert_eq!(over_limit.encode_utf16().count(), 260);
    let error = windows_explorer_raw_arg(OsStr::new(&over_limit)).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("too long for reliable Windows Explorer selection")
    );
    assert!(error.to_string().contains("Open a shorter parent folder"));

    let verbatim_unc = format!(r"\\?\UNC\server\share\{}", "a".repeat(250));
    assert!(windows_explorer_raw_arg(OsStr::new(&verbatim_unc)).is_err());
}
