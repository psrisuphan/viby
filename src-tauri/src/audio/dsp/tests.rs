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

#[test]
fn flush_buffers_clears_filter_ringing() {
    let bands = vec![BandConfig {
        enabled: true,
        filter_type: 0,
        freq: 1000.0,
        gain_db: 12.0,
        q: 0.8,
    }];
    for topology in [Topology::Tdf2, Topology::Svf] {
        let mut engine = DspEngine::new(1, 48_000.0, 1, topology);
        engine.recompute(&bands);
        let mut tail = 0.0;
        for sample_index in 0..32 {
            let input = if sample_index == 0 { 1.0 } else { 0.0 };
            tail = engine.process_sample(0, input);
        }
        assert!(
            tail.abs() > 1.0e-8,
            "expected filter ringing before flush for {topology:?}, got {tail}"
        );

        engine.flush_buffers();
        let after_flush = engine.process_sample(0, 0.0);
        assert!(
            after_flush.abs() < 1.0e-12,
            "flush must clear filter state for {topology:?}, got {after_flush}"
        );
    }
}
