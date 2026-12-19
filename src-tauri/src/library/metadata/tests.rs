use super::*;

#[test]
fn parses_replaygain_gain_with_db_suffix() {
    assert_eq!(parse_replaygain_gain_db(" -5.23 dB "), Some(-5.23));
    assert_eq!(parse_replaygain_gain_db("+3.0DB"), Some(3.0));
    assert_eq!(parse_replaygain_gain_db("nope"), None);
}

#[test]
fn parses_replaygain_peak_as_positive_linear_value() {
    assert_eq!(parse_replaygain_peak("0.987"), Some(0.987));
    assert_eq!(parse_replaygain_peak("0"), None);
    assert_eq!(parse_replaygain_peak("nan"), None);
}

#[test]
fn fingerprint_distinguishes_mtimes_within_the_same_second() {
    let before =
        FileFingerprint::from_parts(4096, Some(UNIX_EPOCH + Duration::new(1_704_067_200, 100)));
    let edited =
        FileFingerprint::from_parts(4096, Some(UNIX_EPOCH + Duration::new(1_704_067_200, 200)));

    // Same size, same whole second — only the nanosecond part differs.
    assert_eq!(
        before.file_modified_unix_ns,
        Some(1_704_067_200 * FILE_MODIFIED_NANOS_PER_SEC + 100)
    );
    assert_eq!(
        edited.file_modified_unix_ns,
        Some(1_704_067_200 * FILE_MODIFIED_NANOS_PER_SEC + 200)
    );
    assert!(!edited.matches_stored(before.file_size, before.file_modified_unix_ns));
    assert!(before.matches_stored(before.file_size, before.file_modified_unix_ns));
}
