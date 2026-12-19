use super::*;

#[test]
fn config_score_prefers_source_channels_before_default_format() {
    let stereo_default = config_score(2, cpal::SampleFormat::F32, 6, 2, cpal::SampleFormat::F32);
    let six_channel = config_score(6, cpal::SampleFormat::I16, 6, 2, cpal::SampleFormat::F32);

    assert!(six_channel > stereo_default);
}

#[test]
fn config_score_prefers_default_format_when_channels_match() {
    let default_format = config_score(2, cpal::SampleFormat::F32, 2, 2, cpal::SampleFormat::F32);
    let non_default_format =
        config_score(2, cpal::SampleFormat::I16, 2, 2, cpal::SampleFormat::F32);

    assert!(default_format > non_default_format);
}
