use super::*;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

pub(crate) struct TempWav {
    pub(crate) path: PathBuf,
}

impl TempWav {
    pub(crate) fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        let id = NEXT_TEMP_ID.fetch_add(1, AtomicOrdering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "viby-decoder-{label}-{}-{nanos}-{id}.wav",
            std::process::id()
        ));
        Self { path }
    }

    pub(crate) fn write_pcm16(&self, sample_rate: u32, channels: u16, samples: &[i16]) {
        let data_len = (samples.len() * 2) as u32;
        let byte_rate = sample_rate * u32::from(channels) * 2;
        let block_align = channels * 2;
        let mut wav = Vec::with_capacity(44 + data_len as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&channels.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&byte_rate.to_le_bytes());
        wav.extend_from_slice(&block_align.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        for sample in samples {
            wav.extend_from_slice(&sample.to_le_bytes());
        }
        std::fs::write(&self.path, wav).expect("write test wav");
    }

    fn open_wav(&self) -> Result<SymphoniaDecoder, Box<dyn std::error::Error + Send + Sync>> {
        let file = File::open(&self.path).expect("open test wav");
        SymphoniaDecoder::new(file, Some("wav"))
    }
}

impl Drop for TempWav {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn ramp_samples(count: usize) -> Vec<i16> {
    (0..count)
        .map(|index| ((index % 20_000) as i16) + 1)
        .collect()
}

fn expected_sample(raw: i16) -> f32 {
    f32::from(raw) / 32768.0_f32
}

#[test]
fn opus_decoder_initialization() {
    let params = symphonia::core::codecs::CodecParameters::default();
    let decoder = SymphoniaOpusDecoder::try_new(&params);
    assert!(decoder.is_ok());
}

#[test]
fn worker_buffered_decode_preserves_spec_order_and_eof() {
    let temp = TempWav::new("order");
    let raw = ramp_samples(10_000);
    temp.write_pcm16(8_000, 1, &raw);
    let mut source = temp.open_wav().expect("decode wav");

    assert_eq!(source.sample_rate().get(), 8_000);
    assert_eq!(source.channels().get(), 1);
    assert_eq!(source.bits_per_sample(), Some(16));
    assert!(
        source.total_duration().is_some(),
        "wav duration should stay reported"
    );

    let mut decoded = Vec::with_capacity(raw.len());
    while let Some(sample) = source.next() {
        decoded.push(sample);
    }
    assert_eq!(decoded.len(), raw.len());
    for (actual, expected) in decoded.iter().zip(raw.iter()) {
        assert!(
            (actual - expected_sample(*expected)).abs() < 1e-6,
            "decoded sample mismatch: {actual} vs {}",
            expected_sample(*expected)
        );
    }
    assert_eq!(source.next(), None);
    assert_eq!(source.next(), None);
}

#[test]
fn try_seek_is_sample_exact_and_can_restart_after_eof() {
    use rodio::Source;

    let temp = TempWav::new("seek");
    let raw = ramp_samples(16_000);
    temp.write_pcm16(8_000, 1, &raw);
    let mut source = temp.open_wav().expect("decode wav");

    // Consume part of the first chunk before seeking.
    for index in 0..64 {
        let sample = source.next().expect("initial sample");
        assert!((sample - expected_sample(raw[index])).abs() < 1e-6);
    }

    source
        .try_seek(Duration::from_secs(1))
        .expect("seek to 1.0s");
    let target = 8_000;
    for index in target..target + 256 {
        let sample = source.next().expect("post-seek sample");
        assert!(
            (sample - expected_sample(raw[index])).abs() < 1e-6,
            "post-seek sample {index} mismatch: {sample}"
        );
    }

    while source.next().is_some() {}
    assert_eq!(source.next(), None);

    source
        .try_seek(Duration::ZERO)
        .expect("restart seek after EOF");
    for (index, expected) in raw.iter().enumerate().take(256) {
        let sample = source.next().expect("restarted sample");
        assert!(
            (sample - expected_sample(*expected)).abs() < 1e-6,
            "restarted sample {index} mismatch: {sample}"
        );
    }
}

#[test]
fn open_errors_from_worker_are_reported_to_caller() {
    let temp = TempWav::new("invalid");
    std::fs::write(&temp.path, b"not an audio file").expect("write invalid file");
    let file = File::open(&temp.path).expect("open invalid file");
    let result = SymphoniaDecoder::new(file, Some("wav"));
    assert!(
        result.is_err(),
        "invalid audio must surface an open error, not hang or panic"
    );
}

#[test]
fn dropping_source_stops_decode_worker_without_deadlock() {
    let temp = TempWav::new("shutdown");
    // More than the bounded buffer holds, so the worker blocks on backpressure.
    let raw = ramp_samples(300_000);
    temp.write_pcm16(8_000, 1, &raw);

    let mut immediate = temp.open_wav().expect("open immediate drop source");
    let immediate_shared = Arc::downgrade(&immediate.shared);
    immediate.next().expect("first sample");
    drop(immediate);

    let mut saturated = temp.open_wav().expect("open saturated source");
    let saturated_shared = Arc::downgrade(&saturated.shared);
    saturated.next().expect("first sample");
    std::thread::sleep(Duration::from_millis(50));
    drop(saturated);

    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if immediate_shared.upgrade().is_none() && saturated_shared.upgrade().is_none() {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("decode worker thread did not exit after source drop");
}

#[test]
fn truncated_stream_terminates_instead_of_hanging() {
    let temp = TempWav::new("truncated");
    let raw = ramp_samples(4_000);
    temp.write_pcm16(8_000, 1, &raw);
    let mut truncated = std::fs::read(&temp.path).expect("read wav");
    truncated.truncate(44 + 64);
    std::fs::write(&temp.path, truncated).expect("write truncated wav");

    let file = File::open(Path::new(&temp.path)).expect("open truncated wav");
    let mut decoded = 0usize;
    match SymphoniaDecoder::new(file, Some("wav")) {
        Ok(mut source) => {
            while decoded < 10_000 {
                match source.next() {
                    Some(_) => decoded += 1,
                    None => break,
                }
            }
            assert!(decoded < 10_000, "truncated stream must reach EOF");
        }
        Err(_) => {
            // Failing during open is also a clean, bounded outcome.
        }
    }
}

#[test]
fn source_span_is_unknown_until_a_chunk_is_loaded() {
    use rodio::Source;

    let temp = TempWav::new("span");
    let raw = ramp_samples(4_000);
    temp.write_pcm16(8_000, 1, &raw);
    let mut source = temp.open_wav().expect("decode wav");

    assert_eq!(
        source.current_span_len(),
        None,
        "a lazy decoder must not report an empty span before its first chunk loads"
    );
    assert!(source.next().is_some());
    let span = source
        .current_span_len()
        .expect("loaded chunk should report a span");
    assert!(span > 0 && span <= raw.len());
}

/// A 20 ms hybrid packet that claims more redundancy bytes than it holds.
/// The decoder used to panic on it, which played as a gap.
#[test]
fn opus_hybrid_redundancy_longer_than_the_frame_is_dropped() {
    const PACKET: [u8; 68] = [
        0x68, 0x01, 0x22, 0xcb, 0xd3, 0x6d, 0xe2, 0x31, 0x41, 0xfe, 0xce, 0xf5, 0x89, 0xe8, 0x49,
        0xb5, 0xe7, 0x4c, 0x72, 0x40, 0x37, 0x1d, 0xfe, 0x4e, 0x18, 0x4c, 0xd2, 0x4d, 0x73, 0xff,
        0x63, 0x40, 0x71, 0x15, 0xd1, 0xc8, 0x8b, 0x2e, 0xd5, 0x30, 0x95, 0x51, 0x54, 0x8d, 0x94,
        0x47, 0x71, 0x76, 0x98, 0x11, 0x0e, 0x61, 0x5f, 0xca, 0x32, 0x9f, 0xe2, 0x44, 0xcb, 0x6c,
        0xb7, 0x4c, 0xbc, 0x0d, 0x26, 0xc7, 0x80, 0xe0,
    ];
    let mut decoder =
        SymphoniaOpusDecoder::try_new(&symphonia::core::codecs::CodecParameters::default())
            .expect("initialize Opus decoder");
    let packet = symphonia::core::formats::Packet::new_from_slice(0, 0, 960, &PACKET);

    let decoded = decoder.decode(&packet).expect("decode Opus packet");

    assert_eq!(decoded.frames(), 960);
}
