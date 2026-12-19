use super::*;

#[test]
fn fallback_status_reflects_enabled_flag() {
    let status = BackgroundAppStatus::fallback(true, None);

    assert!(status.enabled);
    assert!(status.supported);
    assert_eq!(status.permission, "not-required");
}

#[test]
#[cfg(target_os = "linux")]
fn linux_fallback_provider_is_window_hide() {
    assert_eq!(fallback_provider(), "linux-window-hide");
}

#[test]
#[cfg(target_os = "linux")]
fn non_sandboxed_linux_status_uses_fallback() {
    if is_sandboxed_linux_app() {
        return;
    }

    let status = request_background_status(true);

    assert_eq!(status.provider, "linux-window-hide");
    assert_eq!(status.permission, "not-required");
}
