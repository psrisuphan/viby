use super::*;

#[test]
fn preamp_uses_centi_db_steps() {
    assert_eq!(quantize_db_f64(1.234), 1.23);
    assert_eq!(quantize_db_f64(-4.876), -4.88);
    assert_eq!(quantize_db_f64(f64::NAN), 0.0);
}

#[test]
fn limiter_preserves_safe_samples() {
    assert_eq!(limit_peak(0.5), 0.5);
    assert_eq!(limit_peak(-0.5), -0.5);
}

#[test]
fn limiter_caps_peaks_without_hard_clipping() {
    let limited = limit_peak(2.0);
    assert!(limited > LIMITER_THRESHOLD);
    assert!(limited <= LIMITER_CEILING);
    assert_eq!(limit_peak(-2.0), -limited);
}
