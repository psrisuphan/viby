use super::*;

struct TestSource {
    data: std::vec::IntoIter<f32>,
    sr: u32,
}
impl Iterator for TestSource {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        self.data.next()
    }
}
impl Source for TestSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> rodio::ChannelCount {
        std::num::NonZero::new(1).expect("non-zero channels")
    }
    fn sample_rate(&self) -> rodio::SampleRate {
        std::num::NonZero::new(self.sr).expect("non-zero sample rate")
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
    fn try_seek(&mut self, _pos: Duration) -> Result<(), rodio::source::SeekError> {
        Ok(())
    }
}

fn rms_at_1k(gain_db: f32, enabled: bool) -> f32 {
    let sr = 44_100u32;
    let n = sr as usize;
    let samples: Vec<f32> = (0..n)
        .map(|i| (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / sr as f32).sin() * 0.5)
        .collect();

    let params = Arc::new(EqParams::new());
    let mut gains = [0f32; BAND_COUNT];
    gains[5] = gain_db;
    params.set(enabled, 0.0, gains);

    let src = TestSource {
        data: samples.into_iter(),
        sr,
    };
    let eq = EqSource::new(src, params);

    let out: Vec<f32> = eq.skip(4096).collect();
    let sum_sq: f32 = out.iter().map(|x| x * x).sum();
    (sum_sq / out.len() as f32).sqrt()
}

fn peq_rms_at(freq_hz: f32, oversampling: u8) -> f32 {
    let sr = 44_100u32;
    let n = sr as usize * 2;
    let samples: Vec<f32> = (0..n)
        .map(|i| (2.0 * std::f32::consts::PI * freq_hz * i as f32 / sr as f32).sin() * 0.25)
        .collect();

    let params = Arc::new(EqParams::new());
    params.set_oversampling(oversampling);
    let mut bands = std::array::from_fn(|_| (false, 0u8, 1000f32, 0f32, 1f32));
    bands[3] = (true, 0, 1000.0, 12.0, 2.0);
    params.set_peq(true, 0.0, bands);

    let eq = EqSource::new(
        TestSource {
            data: samples.into_iter(),
            sr,
        },
        params,
    );
    let out: Vec<f32> = eq.skip(8192).collect();
    let sum_sq: f32 = out.iter().map(|x| x * x).sum();
    (sum_sq / out.len() as f32).sqrt()
}

#[test]
fn oversampling_request_flat_peq_preserves_sample_count_and_transparency() {
    let sr = 44_100u32;
    let samples: Vec<f32> = (0..4096)
        .map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr as f32).sin() * 0.25)
        .collect();

    let params = Arc::new(EqParams::new());
    params.set_oversampling(4);
    let bands = std::array::from_fn(|_| (true, 0u8, 1000f32, 0f32, 1f32));
    params.set_peq(true, 0.0, bands);

    let src = TestSource {
        data: samples.clone().into_iter(),
        sr,
    };
    let out: Vec<f32> = EqSource::new(src, params).collect();

    assert_eq!(out.len(), samples.len());
    let max_err = out
        .iter()
        .zip(samples.iter())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    assert!(
        max_err < 1.0e-3,
        "flat PEQ altered audio: max_err={max_err}"
    );
}

#[test]
fn oversampled_2x_peq_peak_stays_at_1k() {
    let at_500 = peq_rms_at(500.0, 2);
    let at_1k = peq_rms_at(1000.0, 2);
    assert!(
        at_1k > at_500 * 1.35,
        "2x oversampled PEQ should peak nearer 1 kHz than 500 Hz: 500={at_500}, 1k={at_1k}"
    );
}

#[test]
fn oversampled_4x_peq_peak_stays_at_1k() {
    let at_500 = peq_rms_at(500.0, 4);
    let at_1k = peq_rms_at(1000.0, 4);
    assert!(
        at_1k > at_500 * 1.35,
        "4x oversampled PEQ should peak nearer 1 kHz than 500 Hz: 500={at_500}, 1k={at_1k}"
    );
}

#[test]
fn disabled_is_transparent() {
    let r = rms_at_1k(12.0, false);
    assert!((r - 0.3536).abs() < 0.01, "expected ~0.3536, got {r}");
}

#[test]
fn boost_increases_amplitude() {
    let flat = rms_at_1k(0.0, true);
    let boosted = rms_at_1k(12.0, true);
    let ratio_db = 20.0 * (boosted / flat).log10();
    assert!(
        ratio_db > 7.0,
        "expected a strong boost below the safety ceiling, got {ratio_db} dB"
    );
}

#[test]
fn cut_decreases_amplitude() {
    let flat = rms_at_1k(0.0, true);
    let cut = rms_at_1k(-12.0, true);
    let ratio_db = 20.0 * (cut / flat).log10();
    assert!(ratio_db < -9.0, "expected ~-12 dB, got {ratio_db} dB");
}

#[test]
fn response_db_returns_preamp_for_flat_bands() {
    let bands = vec![BandConfig {
        enabled: true,
        filter_type: 0,
        freq: 1000.0,
        gain_db: 0.0,
        q: 1.0,
    }];

    let db = EqResponse::new(&bands, 48_000.0).db_at(1000.0) - 3.0;
    assert!((db + 3.0).abs() < 1.0e-6, "expected -3 dB, got {db}");
}

#[test]
fn recommended_preamp_offsets_a_peaking_boost() {
    let band = BandConfig {
        enabled: true,
        filter_type: 0,
        freq: 1000.0,
        gain_db: 6.0,
        q: 1.0,
    };

    for sample_rate in [44_100.0, 48_000.0, 96_000.0] {
        let bands = std::slice::from_ref(&band);
        let preamp = recommended_preamp_gain(bands, sample_rate);
        let peak = EqResponse::new(bands, sample_rate).db_at(band.freq) + preamp;
        assert!(
            peak.abs() < 0.1,
            "expected near-zero peak at {sample_rate} Hz, got {peak} dB"
        );
    }
}

#[test]
fn response_db_matches_peaking_center_gain() {
    let bands = vec![BandConfig {
        enabled: true,
        filter_type: 0,
        freq: 1000.0,
        gain_db: 6.0,
        q: 1.0,
    }];

    let db = EqResponse::new(&bands, 48_000.0).db_at(1000.0);
    assert!((db - 6.0).abs() < 0.05, "expected about +6 dB, got {db}");
}

#[test]
fn peq_flat_is_transparent() {
    let sr = 44_100u32;
    let n = sr as usize;
    let samples: Vec<f32> = (0..n)
        .map(|i| (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / sr as f32).sin() * 0.5)
        .collect();

    let params = Arc::new(EqParams::new());
    let bands = std::array::from_fn(|_| (true, 0u8, 1000f32, 0f32, 1f32));
    params.set_peq(true, 0.0, bands);

    let src = TestSource {
        data: samples.into_iter(),
        sr,
    };
    let eq = EqSource::new(src, params);

    let out: Vec<f32> = eq.skip(4096).collect();
    let sum_sq: f32 = out.iter().map(|x| x * x).sum();
    let rms = (sum_sq / out.len() as f32).sqrt();
    assert!(
        (rms - 0.3536).abs() < 0.01,
        "flat PEQ not transparent: rms={rms}"
    );
}

#[test]
fn peq_boost_at_1k() {
    let sr = 44_100u32;
    let n = sr as usize;
    let make_samples = || -> Vec<f32> {
        (0..n)
            .map(|i| (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / sr as f32).sin() * 0.5)
            .collect()
    };

    let params_flat = Arc::new(EqParams::new());
    let bands_flat = std::array::from_fn(|_| (true, 0u8, 1000f32, 0f32, 1f32));
    params_flat.set_peq(true, 0.0, bands_flat);
    let flat_rms = {
        let eq = EqSource::new(
            TestSource {
                data: make_samples().into_iter(),
                sr,
            },
            params_flat,
        );
        let out: Vec<f32> = eq.skip(4096).collect();
        let s: f32 = out.iter().map(|x| x * x).sum();
        (s / out.len() as f32).sqrt()
    };

    let params_boost = Arc::new(EqParams::new());
    // Band index 3: Peaking @ 1 kHz, +12 dB, Q=1
    let mut bands_boost = std::array::from_fn(|_| (true, 0u8, 1000f32, 0f32, 1f32));
    bands_boost[3] = (true, 0, 1000.0, 12.0, 1.0);
    params_boost.set_peq(true, 0.0, bands_boost);
    let boost_rms = {
        let eq = EqSource::new(
            TestSource {
                data: make_samples().into_iter(),
                sr,
            },
            params_boost,
        );
        let out: Vec<f32> = eq.skip(4096).collect();
        let s: f32 = out.iter().map(|x| x * x).sum();
        (s / out.len() as f32).sqrt()
    };

    let ratio_db = 20.0 * (boost_rms / flat_rms).log10();
    assert!(
        ratio_db > 7.0,
        "PEQ +12 dB boost at 1 kHz should remain strong below the safety ceiling, got {ratio_db} dB"
    );
}

#[test]
fn preamp_snapshot_uses_centi_db_steps() {
    let params = EqParams::new();
    params.set(false, 1.234, [0.0; BAND_COUNT]);
    assert_eq!(params.snapshot().preamp_db, 1.23);
}

#[test]
fn track_eq_source_inherits_global_profile_until_overridden() {
    let global = Arc::new(EqParams::new());
    global.set(true, 1.5, [2.0; BAND_COUNT]);
    global.set_oversampling(4);
    global.set_topology(1);
    let track = EqParams::for_track(Arc::clone(&global));

    let inherited = track.snapshot();
    assert!(inherited.enabled);
    assert_eq!(inherited.preamp_db, 1.5);
    assert_eq!(inherited.gains_db, [2.0; BAND_COUNT]);
    assert_eq!(track.get_oversampling(), 4);
    assert_eq!(track.get_topology(), 1);

    track.set_track_override(Some(crate::audio::eq::TrackEqProfile::new(
        false,
        8.0,
        [-4.0; BAND_COUNT],
    )));
    let overridden = track.snapshot();
    assert!(!overridden.enabled);
    assert_eq!(overridden.preamp_db, 8.0);
    assert_eq!(overridden.gains_db, [-4.0; BAND_COUNT]);

    let before = track.generation();
    global.set(true, 3.0, [1.0; BAND_COUNT]);
    assert_ne!(track.generation(), before);
    assert_eq!(track.snapshot().preamp_db, 8.0);

    track.set_track_override(None);
    let restored = track.snapshot();
    assert!(restored.enabled);
    assert_eq!(restored.preamp_db, 3.0);
    assert_eq!(restored.gains_db, [1.0; BAND_COUNT]);
}

#[test]
fn track_override_publishes_profile_before_single_generation_bump() {
    let global = Arc::new(EqParams::new());
    global.set(true, 1.0, [2.0; BAND_COUNT]);
    let track = EqParams::for_track(Arc::clone(&global));

    let before = track.generation();
    track.set_track_override(Some(crate::audio::eq::TrackEqProfile::new(
        false,
        4.0,
        [-3.0; BAND_COUNT],
    )));
    let after_override = track.generation();
    assert_eq!(after_override.0, before.0 + 1);
    assert_eq!(after_override.1, before.1);
    let snapshot = track.snapshot();
    assert!(!snapshot.enabled);
    assert_eq!(snapshot.preamp_db, 4.0);
    assert_eq!(snapshot.gains_db, [-3.0; BAND_COUNT]);

    track.set_track_override(None);
    let after_clear = track.generation();
    assert_eq!(after_clear.0, after_override.0 + 1);
    assert_eq!(after_clear.1, before.1);
    let inherited = track.snapshot();
    assert!(inherited.enabled);
    assert_eq!(inherited.preamp_db, 1.0);
    assert_eq!(inherited.gains_db, [2.0; BAND_COUNT]);
}

#[test]
fn oversampling_does_not_change_the_eq_curve() {
    let sr = 44_100u32;
    let n = sr as usize * 2;
    let samples: Vec<f32> = (0..n)
        .map(|i| (2.0 * std::f32::consts::PI * 10_000.0 * i as f32 / sr as f32).sin() * 0.25)
        .collect();
    let rms_with_oversampling = |oversampling: u8| -> f32 {
        let params = Arc::new(EqParams::new());
        params.set_oversampling(oversampling);
        let mut bands = std::array::from_fn(|_| (false, 0u8, 1000f32, 0f32, 1f32));
        bands[3] = (true, 0, 16_000.0, 12.0, 1.0);
        params.set_peq(true, 0.0, bands);
        let eq = EqSource::new(
            TestSource {
                data: samples.clone().into_iter(),
                sr,
            },
            params,
        );
        let out: Vec<f32> = eq.skip(16_384).collect();
        (out.iter().map(|x| x * x).sum::<f32>() / out.len() as f32).sqrt()
    };

    let rms_1x = rms_with_oversampling(1);
    let rms_4x = rms_with_oversampling(4);
    assert!(
        (20.0 * (rms_4x / rms_1x).log10()).abs() < 0.3,
        "4x oversampling must keep the 16 kHz band's response: 1x={rms_1x}, 4x={rms_4x}"
    );
}

#[test]
fn live_param_change_is_picked_up_with_oversampling() {
    let sr = 44_100u32;
    let params = Arc::new(EqParams::new());
    params.set_oversampling(4);
    params.set(true, 0.0, [0f32; BAND_COUNT]);

    let samples: Vec<f32> = (0..sr as usize * 2)
        .map(|i| (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / sr as f32).sin() * 0.5)
        .collect();
    let mut eq = EqSource::new(
        TestSource {
            data: samples.into_iter(),
            sr,
        },
        Arc::clone(&params),
    );

    for _ in 0..sr as usize / 2 {
        eq.next();
    }

    let mut gains = [0f32; BAND_COUNT];
    gains[5] = 12.0;
    params.set(true, 0.0, gains);

    for _ in 0..sr as usize / 2 {
        eq.next();
    }
    let out: Vec<f32> = (0..sr as usize / 2).filter_map(|_| eq.next()).collect();
    let rms = (out.iter().map(|x| x * x).sum::<f32>() / out.len() as f32).sqrt();
    assert!(rms > 0.8, "live oversampled change not applied, rms={rms}");
}

#[test]
fn new_source_starts_at_the_configured_preamp() {
    let params = Arc::new(EqParams::new());
    params.set(true, -6.0, [0.0; BAND_COUNT]);
    let mut eq = EqSource::new(
        TestSource {
            data: vec![0.5; 8].into_iter(),
            sr: 48_000,
        },
        params,
    );
    let expected = 0.5 * 10f32.powf(-6.0 / 20.0);
    assert!((eq.next().unwrap() - expected).abs() < 1.0e-6);
}

/// A constant input makes the preamp directly readable from the output.
const LEVEL: f32 = 0.1;

fn constant_source(params: &Arc<EqParams>, sr: u32) -> EqSource<TestSource> {
    let source = TestSource {
        data: vec![LEVEL; 20_000].into_iter(),
        sr,
    };
    EqSource::new(source, Arc::clone(params))
}

fn boosted_1k() -> [f32; BAND_COUNT] {
    let mut gains = [0.0; BAND_COUNT];
    gains[5] = 12.0;
    gains
}

fn take(eq: &mut EqSource<TestSource>, count: usize) -> Vec<f32> {
    (0..count).filter_map(|_| eq.next()).collect()
}

/// Output of a source that has had the current settings from the start.
fn fresh_output(params: &Arc<EqParams>, sr: u32) -> Vec<f32> {
    take(&mut constant_source(params, sr), 2000)
}

#[test]
fn enabling_glides_from_the_bypassed_level() {
    // The EQ is either switched off during playback or off from the start.
    for starts_enabled in [true, false] {
        for preamp_db in [-6.0f32, 6.0] {
            let params = Arc::new(EqParams::new());
            params.set(starts_enabled, -12.0, [0.0; BAND_COUNT]);
            let mut eq = constant_source(&params, 48_000);
            take(&mut eq, RECHECK_INTERVAL as usize);
            params.set(false, -12.0, [0.0; BAND_COUNT]);
            take(&mut eq, RECHECK_INTERVAL as usize);
            params.set(false, preamp_db, [0.0; BAND_COUNT]);
            assert_eq!(take(&mut eq, RECHECK_INTERVAL as usize)[255], LEVEL);

            params.set(true, preamp_db, [0.0; BAND_COUNT]);
            let out = take(&mut eq, RECHECK_INTERVAL as usize);
            assert!(
                (out[0] - LEVEL).abs() < LEVEL * 0.01,
                "enabling at {preamp_db} dB jumped from {LEVEL} to {}",
                out[0]
            );
            let target = LEVEL * 10f32.powf(preamp_db / 20.0);
            assert!((out[255] - target).abs() < 1.0e-6);
        }
    }
}

#[test]
fn settings_changed_before_the_first_sample_apply_in_full() {
    for oversampling in [1u8, 2] {
        for enabled_at_load in [false, true] {
            let params = Arc::new(EqParams::new());
            params.set_oversampling(oversampling);
            params.set(enabled_at_load, 0.0, [0.0; BAND_COUNT]);
            let mut eq = constant_source(&params, 48_000);
            params.set(true, -12.0, boosted_1k());
            assert_eq!(take(&mut eq, 2000), fresh_output(&params, 48_000));
        }
    }
}

#[test]
fn seek_applies_the_latest_settings_in_full() {
    for oversampling in [1u8, 2] {
        // The update is either still waiting for the preamp or not yet seen.
        for samples_before_seek in [20, 0] {
            let params = Arc::new(EqParams::new());
            params.set_oversampling(oversampling);
            params.set(true, 0.0, [0.0; BAND_COUNT]);
            // At 192 kHz the 5 ms glide outlasts several rechecks.
            let mut eq = constant_source(&params, 192_000);
            take(&mut eq, RECHECK_INTERVAL as usize);
            params.set(true, -12.0, boosted_1k());
            take(&mut eq, samples_before_seek);
            eq.try_seek(Duration::ZERO).unwrap();
            assert_eq!(take(&mut eq, 2000), fresh_output(&params, 192_000));
        }
    }
}

#[test]
fn oversampling_change_applies_pending_settings_in_full() {
    let params = Arc::new(EqParams::new());
    params.set(true, 0.0, [0.0; BAND_COUNT]);
    let mut eq = constant_source(&params, 48_000);
    take(&mut eq, RECHECK_INTERVAL as usize);
    params.set_oversampling(2);
    params.set(true, -12.0, boosted_1k());
    assert_eq!(take(&mut eq, 2000), fresh_output(&params, 48_000));
}

#[test]
fn quick_updates_end_on_the_last_one() {
    let params = Arc::new(EqParams::new());
    params.set(true, 0.0, [0.0; BAND_COUNT]);
    let mut eq = constant_source(&params, 192_000);
    take(&mut eq, RECHECK_INTERVAL as usize);
    params.set(true, -12.0, boosted_1k());
    take(&mut eq, RECHECK_INTERVAL as usize);
    // Lands while the first update still waits for its preamp.
    let mut gains = [0.0; BAND_COUNT];
    gains[0] = 6.0;
    params.set(true, -12.0, gains);
    let out = take(&mut eq, 15_000);
    let settled = take(&mut constant_source(&params, 192_000), 15_000);
    let (last, expected) = (out[14_999], settled[14_999]);
    assert!(
        (last - expected).abs() < 1.0e-4,
        "settled at {last}, expected {expected}"
    );
}

#[test]
fn boost_and_cut_never_exceeds_the_input() {
    for oversampling in [1u8, 2] {
        let sr = 48_000;
        let params = Arc::new(EqParams::new());
        params.set_oversampling(oversampling);
        params.set(true, 0.0, [0.0; BAND_COUNT]);
        let tone = (0..6000)
            .map(|i| LEVEL * (std::f32::consts::TAU * 1000.0 * i as f32 / sr as f32).sin())
            .collect::<Vec<_>>();
        let source = TestSource {
            data: tone.into_iter(),
            sr,
        };
        let mut eq = EqSource::new(source, Arc::clone(&params));
        take(&mut eq, 2048);
        params.set(true, -12.0, boosted_1k());
        let peak = take(&mut eq, 3000)
            .iter()
            .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
        assert!(
            peak < LEVEL * 1.02,
            "{oversampling}x boosted before cutting: {peak}"
        );
    }
}

/// Measure the played gain with a tone through the real engine.
fn played_gain_db(bands: &[BandConfig], topology: Topology, rate: f64, freq: f64) -> f64 {
    let mut engine = DspEngine::new(1, rate, 1, topology);
    engine.recompute(bands);
    let settle = (rate * 0.25) as usize;
    let (mut sine, mut cosine) = (0.0, 0.0);
    let window = rate as usize; // One second holds whole cycles of any whole Hz.
    for i in 0..settle + window {
        let phase = std::f64::consts::TAU * freq * i as f64 / rate;
        let output = engine.process_sample(0, 0.05 * phase.sin());
        if i >= settle {
            sine += output * phase.sin();
            cosine += output * phase.cos();
        }
    }
    20.0 * (2.0 * sine.hypot(cosine) / window as f64 / 0.05).log10()
}

#[test]
fn shelves_play_what_the_graph_shows_at_every_q() {
    for topology in [Topology::Tdf2, Topology::Svf] {
        for (filter_type, freq, tones) in [
            (1, 200.0, [50.0, 200.0, 400.0]),
            (2, 4000.0, [2000.0, 4000.0, 12_000.0]),
        ] {
            for rate in [44_100.0, 48_000.0, 96_000.0] {
                let mut corner_gains = Vec::new();
                for q in [0.4, 0.707, 1.5, 3.0] {
                    let bands = [BandConfig {
                        enabled: true,
                        filter_type,
                        freq,
                        gain_db: 8.0,
                        q,
                    }];
                    let graph = EqResponse::new(&bands, rate);
                    for tone in tones {
                        let played = played_gain_db(&bands, topology, rate, tone);
                        let shown = graph.db_at(tone);
                        assert!(
                            (played - shown).abs() < 0.1,
                            "{topology:?} type {filter_type} Q {q} {tone} Hz at {rate} Hz: played {played}, graph {shown}"
                        );
                        if tone == tones[2 * usize::from(filter_type == 1)] && tone != freq {
                            corner_gains.push(played);
                        }
                    }
                }
                assert!(
                    corner_gains.windows(2).all(|w| (w[0] - w[1]).abs() > 0.3),
                    "shelf Q must change the sound: {corner_gains:?}"
                );
            }
        }
    }
}
