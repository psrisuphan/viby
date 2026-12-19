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
