//! Seeking must give the same audio as playing up to that point.
//!
//! The files in `fixtures` are synthetic: one second of a quiet tone, then half
//! a second of a loud sweep, so state left over from the end of the file is easy
//! to detect in the quiet part. They were made with ffmpeg from
//! `if(lt(t,1),0.02*sin(2*PI*523*t),0.8*sin(2*PI*(200*t+900*t*t)))`.

use super::*;
use rodio::Source;

const ROUNDING: f32 = 1e-5;

fn assert_seeks_match_playback(name: &str, tolerance: f32) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/audio/decoder/fixtures")
        .join(name);
    let mut source = open_track(path.to_str().expect("UTF-8 path")).expect("open fixture");
    let channels = usize::from(source.channels().get());
    let rate = source.sample_rate().get() as usize;
    let played: Vec<f32> = source.by_ref().collect();

    // Multiples of 1/128 s are exact as floats. They fall at varying places
    // within packets, including the first ones.
    for step in [0, 1, 2, 3, 5, 13, 40, 77, 101, 125, 160] {
        // The decoder is left in its state from the loud end of the file.
        source
            .try_seek(Duration::from_secs_f64(step as f64 / 128.0))
            .expect("seek");
        let after_seek: Vec<f32> = source.by_ref().collect();

        let expected = &played[step * rate / 128 * channels..];
        assert_eq!(
            after_seek.len(),
            expected.len(),
            "{name}: length, step {step}"
        );
        let error = after_seek
            .iter()
            .zip(expected)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(
            error < tolerance,
            "{name}: off by up to {error}, step {step}"
        );
    }
}

#[test]
fn mp3_seeks_match_playback() {
    assert_seeks_match_playback("seek.mp3", ROUNDING);
}

#[test]
fn aac_in_mp4_seeks_match_playback() {
    assert_seeks_match_playback("seek.m4a", ROUNDING);
}

#[test]
fn aac_in_adts_seeks_match_playback() {
    assert_seeks_match_playback("seek.aac", ROUNDING);
}

#[test]
fn vorbis_seeks_match_playback() {
    assert_seeks_match_playback("seek.ogg", ROUNDING);
}

#[test]
fn flac_seeks_match_playback() {
    assert_seeks_match_playback("seek.flac", ROUNDING);
}

#[test]
fn opus_seeks_match_playback() {
    // Opus predicts from all earlier packets, so a new start only comes close.
    assert_seeks_match_playback("seek.opus", 5e-3);
}

#[test]
fn seek_offsets_follow_the_time_base() {
    let spec = SignalSpec::new(44_100, symphonia::core::audio::Channels::FRONT_LEFT);
    let frames = |ticks, denom| ticks_to_frames(ticks, TimeBase::new(1, denom), spec);
    assert_eq!(frames(1000, 44_100), 1000);
    assert_eq!(frames(500, 1000), 22_050);
    assert_eq!(frames(2048, 88_200), 1024);
}

/// Under 16 KB of audio, Symphonia seeks to the first frame without clearing its
/// parser. Longer files are affected if their seek table has such a section.
#[test]
fn short_flac_seeks_match_playback() {
    assert_seeks_match_playback("seek_short.flac", ROUNDING);
}
