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

fn source_with_samples(
    params: Arc<NormalizationParams>,
    gain_db: Option<f32>,
    peak: Option<f32>,
    samples: Vec<f32>,
) -> NormalizationSource<rodio::buffer::SamplesBuffer> {
    let buffer = rodio::buffer::SamplesBuffer::new(
        1.try_into().unwrap(),
        48000.try_into().unwrap(),
        samples,
    );
    NormalizationSource::new(buffer, params, gain_db, peak)
}

fn assert_sample(actual: f32, expected: f32) {
    assert!(
        (actual - expected).abs() < 0.0001,
        "actual={actual}, expected={expected}"
    );
}

#[test]
fn peak_limit_applies_after_target_offset_on_live_downward_adjustment() {
    let params = Arc::new(NormalizationParams::new(true));
    let mut source = source_with_samples(params.clone(), Some(10.0), Some(0.5), vec![0.1_f32; 2]);
    // At the default target the +10 dB gain is capped to the 0.5-peak headroom.
    assert_sample(source.next().unwrap(), 0.2);
    params.set_target_lufs(-24.0);
    let expected = 0.1 * db_to_linear(effective_gain_db(10.0 - 8.0, Some(0.5)));
    assert_sample(source.next().unwrap(), expected);
    assert_sample(expected, 0.12589255);
}

#[test]
fn peak_limit_applies_after_target_offset_on_live_upward_adjustment() {
    let params = Arc::new(NormalizationParams::new(true));
    let mut source = source_with_samples(params.clone(), Some(5.0), Some(0.5), vec![0.1_f32; 3]);
    assert_sample(
        source.next().unwrap(),
        0.1 * db_to_linear(effective_gain_db(5.0, Some(0.5))),
    );
    // Target up: raw + offset = 9 dB, clamped once to the peak headroom.
    params.set_target_lufs(-12.0);
    assert_sample(
        source.next().unwrap(),
        0.1 * db_to_linear(effective_gain_db(5.0 + 4.0, Some(0.5))),
    );
    // Target down: raw + offset = -3 dB, under the headroom, no clamp.
    params.set_target_lufs(-24.0);
    assert_sample(
        source.next().unwrap(),
        0.1 * db_to_linear(effective_gain_db(5.0 - 8.0, Some(0.5))),
    );
}

#[test]
fn peak_limit_applies_once_after_offset_at_construction() {
    // Downward offset set before construction: +10 dB raw would be capped
    // alone, but raw + offset = 2 dB is under the headroom.
    let params = Arc::new(NormalizationParams::new(true));
    params.set_target_lufs(-24.0);
    let mut source = source_with_samples(params, Some(10.0), Some(0.5), vec![0.1_f32; 1]);
    assert_sample(source.next().unwrap(), 0.12589255);

    // Upward offset: clamp binds after the offset is added.
    let params = Arc::new(NormalizationParams::new(true));
    params.set_target_lufs(-14.0);
    let mut source = source_with_samples(params, Some(10.0), Some(0.5), vec![0.1_f32; 1]);
    assert_sample(source.next().unwrap(), 0.2);
}

#[test]
fn gain_under_headroom_at_default_target_is_unchanged() {
    let params = Arc::new(NormalizationParams::new(true));
    let mut source = source_with_samples(params, Some(2.0), Some(0.5), vec![0.1_f32; 1]);
    assert_sample(source.next().unwrap(), 0.1 * db_to_linear(2.0));
}

#[test]
fn unknown_peak_passes_raw_gain_plus_offset_through() {
    let params = Arc::new(NormalizationParams::new(true));
    let mut source = source_with_samples(params.clone(), Some(10.0), None, vec![0.1_f32; 2]);
    assert_sample(source.next().unwrap(), 0.1 * db_to_linear(10.0));
    params.set_target_lufs(-24.0);
    assert_sample(source.next().unwrap(), 0.1 * db_to_linear(2.0));
}

#[test]
fn disabled_normalization_is_passthrough_and_recovers_on_enable() {
    let params = Arc::new(NormalizationParams::new(false));
    let mut source = source_with_samples(params.clone(), Some(10.0), Some(0.5), vec![0.1_f32; 3]);
    assert_sample(source.next().unwrap(), 0.1);
    params.set_target_lufs(-24.0);
    assert_sample(source.next().unwrap(), 0.1);
    params.set_enabled(true);
    // Raw + offset = 2 dB, under the headroom once normalization is enabled.
    assert_sample(source.next().unwrap(), 0.12589255);
}

#[test]
fn analysis_gain_is_stored_raw_not_peak_capped() {
    let analysis = analysis_from_requested_gain(10.0, 0.5);
    assert_eq!(analysis.gain_db, 10.0);
    assert_eq!(analysis.peak, 0.5);
    // Playback with no target offset would cap this to the headroom.
    assert!((effective_gain_db(analysis.gain_db, Some(analysis.peak)) - 6.0206).abs() < 0.01);
    assert_eq!(analysis_from_requested_gain(-12.5, 0.5).gain_db, -12.5);
    assert_eq!(
        analysis_from_requested_gain(f32::INFINITY, 0.5).gain_db,
        0.0
    );
}
