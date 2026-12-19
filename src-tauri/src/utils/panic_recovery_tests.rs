use super::{AppDataPlatform, catch_recoverable_panic, crash_log_path_for, resolve_app_data_dir};
use std::ffi::OsString;
use std::path::PathBuf;

#[test]
fn catches_optional_operation_panics_and_continues() {
    let result = catch_recoverable_panic(|| panic!("simulated optional integration panic"));

    assert!(result.is_err());
    assert!(matches!(catch_recoverable_panic(|| 42), Ok(42)));
}

fn resolve_with(platform: AppDataPlatform, vars: &[(&str, &str)]) -> PathBuf {
    resolve_app_data_dir(platform, |key| {
        vars.iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| OsString::from(value))
    })
}

#[test]
fn unix_prefers_xdg_data_home_over_home() {
    assert_eq!(
        resolve_with(
            AppDataPlatform::Unix,
            &[
                ("XDG_DATA_HOME", "/xdg/data"),
                ("HOME", "/home/alice"),
                ("APPDATA", "/unused"),
            ],
        ),
        PathBuf::from("/xdg/data").join("com.viby.app")
    );
}

#[test]
fn unix_falls_back_to_home_local_share() {
    assert_eq!(
        resolve_with(AppDataPlatform::Unix, &[("HOME", "/home/alice")]),
        PathBuf::from("/home/alice")
            .join(".local")
            .join("share")
            .join("com.viby.app")
    );
}

#[test]
fn macos_uses_application_support() {
    assert_eq!(
        resolve_with(
            AppDataPlatform::MacOs,
            &[("HOME", "/Users/alice"), ("XDG_DATA_HOME", "/unused")],
        ),
        PathBuf::from("/Users/alice")
            .join("Library")
            .join("Application Support")
            .join("com.viby.app")
    );
}

#[test]
fn windows_prefers_appdata_and_falls_back_when_missing() {
    assert_eq!(
        resolve_with(
            AppDataPlatform::Windows,
            &[
                ("APPDATA", r"C:\Users\Alice\AppData\Roaming"),
                ("HOME", r"C:\unused")
            ],
        ),
        PathBuf::from(r"C:\Users\Alice\AppData\Roaming").join("com.viby.app")
    );
    assert_eq!(
        resolve_with(AppDataPlatform::Windows, &[("HOME", "/home/alice")],),
        PathBuf::from("/home/alice")
            .join(".local")
            .join("share")
            .join("com.viby.app")
    );
}

#[test]
fn missing_environment_falls_back_to_current_directory() {
    assert_eq!(resolve_with(AppDataPlatform::Unix, &[]), PathBuf::from("."));
    assert_eq!(
        resolve_with(AppDataPlatform::Windows, &[]),
        PathBuf::from(".")
    );
    assert_eq!(
        resolve_with(AppDataPlatform::MacOs, &[]),
        PathBuf::from(".")
    );
}

#[test]
fn crash_log_path_matches_app_data_dir_with_platform_env() {
    assert_eq!(
        crash_log_path_for(AppDataPlatform::Unix, |key| {
            (key == "XDG_DATA_HOME").then(|| OsString::from("/xdg/data"))
        }),
        PathBuf::from("/xdg/data")
            .join("com.viby.app")
            .join("viby_profiler.log")
    );
    assert_eq!(
        crash_log_path_for(AppDataPlatform::Windows, |key| {
            (key == "APPDATA").then(|| OsString::from(r"C:\Users\Alice\AppData\Roaming"))
        }),
        PathBuf::from(r"C:\Users\Alice\AppData\Roaming")
            .join("com.viby.app")
            .join("viby_profiler.log")
    );
}
