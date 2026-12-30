use super::*;
use crate::audio::{decoder::tests::TempWav, player::tests::test_track};
use std::time::Instant;

fn fixture(seconds: usize) -> (TempWav, Database, WaveformCache) {
    let file = TempWav::new("waveform");
    let samples: Vec<i16> = (0..48000 * seconds)
        .map(|n| {
            let freq = [50., 1000., 12000.][(n / 48000) % 3];
            let gain = if n < 24000 { 0.05 } else { 0.9 };
            (gain * 32767. * (std::f64::consts::TAU * freq * n as f64 / 48000.).sin()) as i16
        })
        .collect();
    file.write_pcm16(48000, 1, &samples);
    let db = Database::open(":memory:").unwrap();
    let mut track = test_track("song", seconds as f64);
    track.file_path = file.path.to_string_lossy().into_owned();
    db.upsert_track(&track).unwrap();
    let dir = file.path.with_extension("cache");
    std::fs::create_dir(&dir).unwrap();
    (file, db, WaveformCache::new(&dir))
}

#[test]
fn waveform_peaks_bands_cache_and_clear() {
    let (file, db, cache) = fixture(3);
    let first = cache.get(&db, "song", 0).unwrap();
    assert_eq!(first.peaks.len(), 60);
    assert!(first.peaks[0] < 20 && first.peaks[11] > 220);
    for (band, seconds) in [0, 1, 2].into_iter().enumerate() {
        let start = (seconds * 20 + 15) * 3;
        let levels = &first.levels[start..start + 3];
        assert_eq!(levels[band], *levels.iter().max().unwrap());
    }
    let reopened = WaveformCache::new(cache.path.parent().unwrap());
    assert_eq!(first, reopened.get(&db, "song", 0).unwrap());
    cache.clear().unwrap();
    assert!(cache.get(&db, "song", 0).is_err());
    assert_eq!(
        cache
            .open()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM waveforms", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(first, cache.get(&db, "song", 1).unwrap());
    assert!(first.thumbnail().peaks.len() <= 48);
    file.write_pcm16(48000, 1, &[0; 2401]);
    assert_eq!(cache.get(&db, "song", 1).unwrap().peaks, [0, 0]);
    std::fs::remove_dir_all(cache.path.parent().unwrap()).unwrap();
}

#[test]
fn waveform_stereo_does_not_cancel_or_drift() {
    let input = || {
        rodio::buffer::SamplesBuffer::new(
            rodio::ChannelCount::new(2).unwrap(),
            rodio::SampleRate::new(22050).unwrap(),
            [0.5, -0.5].repeat(22050),
        )
    };
    let wave = analyze(input(), 1., || false).unwrap();
    assert_eq!(wave.peaks, [128; 20]);
    assert!(analyze(input(), 1., || true).is_err());
}

#[test]
#[ignore = "local storage and decode benchmark"]
fn waveform_benchmark() {
    let (_file, db, cache) = fixture(240);
    let start = Instant::now();
    let full = cache.get(&db, "song", 0).unwrap();
    let cold = start.elapsed();
    let start = Instant::now();
    assert_eq!(cache.get(&db, "song", 0).unwrap(), full);
    println!(
        "240s mono 48kHz: cold {cold:?}, warm {:?}, payload {} bytes, db {} bytes",
        start.elapsed(),
        full.peaks.len() + full.levels.len(),
        cache.path.metadata().unwrap().len()
    );
    std::fs::remove_dir_all(cache.path.parent().unwrap()).unwrap();
}
