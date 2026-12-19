use super::playback_failure_diagnostic;
use crate::error::AppError;

#[test]
fn playback_diagnostic_omits_private_media_paths() {
    let private_path = "/Users/tester/PrivateLibrary/unreleased.flac";
    let error = AppError::Other(format!("decoder failed while opening {private_path}"));

    let diagnostic = playback_failure_diagnostic(&error);

    assert_eq!(diagnostic, "[GnomeSearch] Playback failed (other)");
    assert!(!diagnostic.contains(private_path));
    assert!(!diagnostic.contains("unreleased.flac"));
}
