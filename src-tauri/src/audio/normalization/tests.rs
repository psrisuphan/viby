use super::*;

#[test]
fn positive_gain_is_capped_by_peak() {
    assert!((effective_gain_db(10.0, Some(0.5)) - 6.0206).abs() < 0.01);
    assert_eq!(effective_gain_db(2.0, Some(0.5)), 2.0);
}

#[test]
fn negative_gain_is_not_peak_capped() {
    assert_eq!(effective_gain_db(-4.0, Some(1.2)), -4.0);
}

#[test]
fn target_offset_changes_target_loudness() {
    let params = NormalizationParams::new(true);
    assert_eq!(params.target_offset_db(), 0.0);
    params.set_target_lufs(-14.0);
    assert_eq!(params.target_offset_db(), 2.0);
}
