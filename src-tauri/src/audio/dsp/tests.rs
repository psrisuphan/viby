use super::*;

#[test]
fn holds_twenty_filter_updates_until_the_preamp_falls() {
    let bands = vec![
        BandConfig {
            enabled: true,
            filter_type: 0,
            freq: 1000.0,
            gain_db: -1.0,
            q: 1.0,
        };
        20
    ];
    let mut engine = DspEngine::new(1, 48_000.0, 1, Topology::Tdf2);
    engine.set_preamp_db(-6.0);
    engine.recompute(&bands);
    assert_eq!(engine.pending_bands.as_ref().unwrap().len, 20);
    for _ in 0..4800 {
        engine.process_sample(0, 0.0);
    }
    assert!(engine.pending_bands.is_none());
    assert_eq!(engine.filters[0].iter().flatten().count(), 20);
}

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

#[test]
fn oversampled_filters_are_built_for_upsampled_rate() {
    let bands = vec![BandConfig {
        enabled: true,
        filter_type: 0,
        freq: 1000.0,
        gain_db: 6.0,
        q: 1.0,
    }];
    let mut engine = DspEngine::new(1, 48_000.0, 4, Topology::Tdf2);
    engine.recompute(&bands);
    match &engine.filters[0][0] {
        Some(filter) => assert_eq!(filter.sample_rate, 192_000.0),
        None => panic!("band must stay enabled"),
    }
    assert_eq!(engine.filter_sample_rate(), 192_000.0);
}

fn run_oversampled_engine(engine: &mut DspEngine, frames: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let mut output = Vec::new();
    let mut frame = [0.0; 2];
    for input in frames {
        engine.push_frame(input);
        while engine.next_output_frame(&mut frame) {
            output.push(frame);
        }
    }
    engine.finish_input();
    loop {
        while engine.next_output_frame(&mut frame) {
            output.push(frame);
        }
        if !engine.flush_step() {
            break;
        }
    }
    output
}

#[test]
fn oversampled_pipeline_preserves_stereo_length_and_alignment() {
    let frames = 3001usize;
    let mut input = vec![[0.0f64; 2]; frames];
    input[700][0] = 0.5;
    input[1900][1] = 0.5;
    for ratio in [2u8, 4u8] {
        let mut engine = DspEngine::new(2, 48_000.0, ratio, Topology::Tdf2);
        engine.recompute(&[]);
        let output = run_oversampled_engine(&mut engine, &input);
        assert_eq!(output.len(), frames, "oversampling {ratio}x changed length");
        let left_peak = output
            .iter()
            .enumerate()
            .max_by(|a, b| a.1[0].abs().partial_cmp(&b.1[0].abs()).unwrap())
            .map(|(index, _)| index)
            .unwrap();
        let right_peak = output
            .iter()
            .enumerate()
            .max_by(|a, b| a.1[1].abs().partial_cmp(&b.1[1].abs()).unwrap())
            .map(|(index, _)| index)
            .unwrap();
        assert_eq!(left_peak, 700, "left channel misaligned at {ratio}x");
        assert_eq!(right_peak, 1900, "right channel misaligned at {ratio}x");
    }
}

#[test]
fn oversampled_short_streams_match_a_fresh_start_after_flush() {
    let block = OVERSAMPLED_BLOCK_SIZE;
    // EOF holds the final frame, so every shorter run should yield the same prefix.
    let input = vec![[0.4, -0.2]; block + 1];
    for ratio in [2, 4] {
        let mut engine = DspEngine::new(2, 48_000.0, ratio, Topology::Tdf2);
        let reference = run_oversampled_engine(&mut engine, &input);
        assert_eq!(reference.len(), input.len());
        assert!(reference[0][0] > 0.2 && reference[0][1] < -0.1);
        for frames in [1, block - 1, block, block + 1] {
            engine.flush_buffers();
            let output = run_oversampled_engine(&mut engine, &input[..frames]);
            assert_eq!(output, reference[..frames], "{ratio}x, {frames} frames");
        }
    }
}

fn band(filter_type: u8, freq: f64, gain_db: f64, q: f64) -> BandConfig {
    BandConfig {
        enabled: true,
        filter_type,
        freq,
        gain_db,
        q,
    }
}

const TOPOLOGIES: [Topology; 2] = [Topology::Tdf2, Topology::Svf];
const CHANGE_FRAME: usize = OVERSAMPLED_BLOCK_SIZE * 40;
const SINE_PEAK: f64 = 0.1;
/// Only 48 kHz uses the plain filter formulas, so clicks are checked elsewhere too.
const CLICK_RATES: [f64; 3] = [44_100.0, 48_000.0, 96_000.0];

/// Feed a quiet sine through the engine, calling `change` at `CHANGE_FRAME`.
fn run_sine(engine: &mut DspEngine, freq: f64, change: impl Fn(&mut DspEngine)) -> Vec<f64> {
    let mut output = Vec::new();
    let mut frame = [0.0];
    for i in 0..CHANGE_FRAME + OVERSAMPLED_BLOCK_SIZE * 20 {
        if i == CHANGE_FRAME {
            change(engine);
        }
        // Cosine around the change: it lands on a peak, where a dropout is worst.
        let offset = i as f64 - CHANGE_FRAME as f64;
        let input = SINE_PEAK * (std::f64::consts::TAU * freq * offset / engine.sample_rate).cos();
        if engine.is_oversampling() {
            engine.push_frame(&[input]);
            while engine.next_output_frame(&mut frame) {
                output.push(frame[0]);
            }
        } else {
            output.push(engine.process_sample(0, input));
        }
    }
    output
}

/// Largest second difference around the change: a click detector.
fn max_curvature(output: &[f64]) -> f64 {
    output[CHANGE_FRAME - 512..]
        .windows(3)
        .map(|w| (w[2] - 2.0 * w[1] + w[0]).abs())
        .fold(0.0, f64::max)
}

#[test]
fn small_gain_change_during_playback_does_not_click() {
    for rate in CLICK_RATES {
        for topology in TOPOLOGIES {
            for ratio in [1u8, 2, 4] {
                for freq in [100.0, 1000.0] {
                    let mut engine = DspEngine::new(1, rate, ratio, topology);
                    engine.recompute(&[band(0, freq, 6.0, 1.41)]);
                    let output = run_sine(&mut engine, freq, |engine| {
                        engine.recompute(&[band(0, freq, 6.1, 1.41)]);
                    });
                    // A pure sine's own curvature is peak * w^2. Allow a 3% step on
                    // top; resetting the filter steps by about 100% of the input.
                    let w = std::f64::consts::TAU * freq / rate;
                    let limit = SINE_PEAK * (2.1 * w * w + 0.03);
                    let curvature = max_curvature(&output);
                    assert!(
                        curvature < limit,
                        "{topology:?} {ratio}x {freq} Hz clicked: {curvature} >= {limit}"
                    );
                }
            }
        }
    }
}

fn peak_after_change(output: &[f64]) -> f64 {
    output[CHANGE_FRAME..]
        .iter()
        .fold(0.0, |peak, sample| peak.max(sample.abs()))
}

/// Loudest output after switching from `from` to `to` live, and after starting
/// `to` clean at the same point of the same tone.
fn live_and_clean_peaks(
    topology: Topology,
    freq: f64,
    from: &BandConfig,
    to: &BandConfig,
) -> (f64, f64) {
    let mut live = DspEngine::new(1, 48_000.0, 1, topology);
    live.recompute(std::slice::from_ref(from));
    let live = run_sine(&mut live, freq, |engine| {
        engine.recompute(std::slice::from_ref(to));
    });
    let mut clean = DspEngine::new(1, 48_000.0, 1, topology);
    let clean = run_sine(&mut clean, freq, |engine| {
        engine.recompute(std::slice::from_ref(to));
    });
    (peak_after_change(&live), peak_after_change(&clean))
}

#[test]
fn large_q_changes_ring_no_louder_than_a_clean_start() {
    // Each tone sits where the kept state is loudest against a clean start.
    let cases = [
        ("TDF2 peak", Topology::Tdf2, 0, 12.0, 0.1, 10.0, 40.0),
        ("TDF2 low-pass", Topology::Tdf2, 3, 0.0, 0.1, 10.0, 10.0),
        ("SVF peak", Topology::Svf, 0, 12.0, 10.0, 0.1, 100.0),
        ("SVF high-pass", Topology::Svf, 4, 0.0, 10.0, 0.1, 100.0),
    ];
    let mut failures = Vec::new();
    for (name, topology, filter_type, gain_db, from_q, to_q, tone) in cases {
        let from = band(filter_type, 100.0, gain_db, from_q);
        let to = band(filter_type, 100.0, gain_db, to_q);
        let (live, clean) = live_and_clean_peaks(topology, tone, &from, &to);
        if live > clean * 1.05 {
            failures.push(format!("{name}: live {live:.3}, clean start {clean:.3}"));
        }
    }
    assert!(failures.is_empty(), "overshot: {failures:?}");
}

#[test]
fn svf_high_shelf_leaving_zero_gain_does_not_click() {
    for rate in CLICK_RATES {
        for gain_db in [12.0, -12.0] {
            let mut engine = DspEngine::new(1, rate, 1, Topology::Svf);
            engine.recompute(&[band(2, 4000.0, 0.0, 0.7)]);
            let output = run_sine(&mut engine, 100.0, |engine| {
                engine.recompute(&[band(2, 4000.0, gain_db, 0.7)]);
            });
            // The shelf leaves a 100 Hz tone alone, so nothing may step.
            let curvature = max_curvature(&output);
            assert!(
                curvature < SINE_PEAK * 0.03,
                "{gain_db} dB shelf clicked: {curvature}"
            );
        }
    }
}

#[test]
fn small_q_decrease_during_playback_does_not_click() {
    for rate in CLICK_RATES {
        for topology in TOPOLOGIES {
            for filter_type in [0, 1, 2, 4] {
                let mut engine = DspEngine::new(1, rate, 1, topology);
                engine.recompute(&[band(filter_type, 1000.0, 6.0, 1.41)]);
                let output = run_sine(&mut engine, 1000.0, |engine| {
                    engine.recompute(&[band(filter_type, 1000.0, 6.0, 1.35)]);
                });
                // Restarting the filter instead measures about 0.1.
                let curvature = max_curvature(&output);
                assert!(
                    curvature < 0.02,
                    "{topology:?} type {filter_type} clicked: {curvature}"
                );
            }
        }
    }
}

#[test]
fn retuned_filters_match_new_filters() {
    let types = 0u8..=4;
    for (topology, rate) in TOPOLOGIES
        .into_iter()
        .flat_map(|topology| [(topology, 48_000.0), (topology, 96_000.0)])
    {
        // Only TDF2 may lower Q in place, so SVF starts at the q clamp.
        let high_q = match topology {
            Topology::Tdf2 => 1.0,
            Topology::Svf => 0.0,
        };
        for filter_type in types.clone() {
            // (from, to) pairs that qualify for an in-place update, including
            // the q clamp and a frequency above Nyquist.
            for (from, to) in [
                (
                    band(filter_type, 1000.0, 6.0, 1.0),
                    band(filter_type, 1300.0, 3.5, 2.0),
                ),
                (
                    band(filter_type, 20_000.0, -6.0, high_q),
                    band(filter_type, 30_000.0, -7.0, 0.0),
                ),
            ] {
                let design = |band| FilterDesign::new(band, rate);
                let mut retuned = FilterState::new(topology, &from, &design(&from), rate);
                for i in 0..64 {
                    retuned.process((i as f64).sin());
                }
                assert!(retuned.retune(topology, &to, &design(&to), rate));
                retuned.reset();
                let mut fresh = FilterState::new(topology, &to, &design(&to), rate);
                // Identical impulse responses imply identical coefficients.
                for i in 0..256 {
                    let input = if i == 0 { 1.0 } else { 0.0 };
                    assert_eq!(
                        retuned.process(input),
                        fresh.process(input),
                        "{topology:?} type {filter_type} sample {i}"
                    );
                }
            }
        }
    }
}

/// Excite the engine, apply `change`, and return the zero-input ringing left.
fn ringing_after(engine: &mut DspEngine, change: impl Fn(&mut DspEngine)) -> f64 {
    for i in 0..256 {
        engine.process_sample(0, 0.1 * (i as f64 * 0.13).sin());
    }
    change(engine);
    (0..32)
        .map(|_| engine.process_sample(0, 0.0).abs())
        .fold(0.0, f64::max)
}

#[test]
fn toggling_one_band_keeps_other_bands_state() {
    let ringing_band = band(0, 1000.0, 6.0, 1.0);
    for topology in TOPOLOGIES {
        for enabled_after in [false, true] {
            let mut toggled = band(0, 200.0, 0.0, 1.0);
            toggled.enabled = !enabled_after;
            let before = [toggled.clone(), ringing_band.clone()];
            toggled.enabled = enabled_after;
            let after = [toggled, ringing_band.clone()];

            // The toggled band is flat, so only the other band can ring.
            let mut engine = DspEngine::new(1, 48_000.0, 1, topology);
            engine.recompute(&before);
            let undisturbed = ringing_after(&mut engine, |_| {});
            let mut engine = DspEngine::new(1, 48_000.0, 1, topology);
            engine.recompute(&before);
            let toggled = ringing_after(&mut engine, |engine| engine.recompute(&after));
            assert!(undisturbed > 1.0e-3);
            assert!(
                (toggled - undisturbed).abs() < 1.0e-9,
                "{topology:?}: {toggled} != {undisturbed}"
            );
        }
    }
}

#[test]
fn disabled_band_is_bypassed_and_reenabled_clean() {
    let enabled = band(0, 1000.0, 12.0, 1.0);
    let mut disabled = enabled.clone();
    disabled.enabled = false;
    for topology in TOPOLOGIES {
        let mut engine = DspEngine::new(1, 48_000.0, 1, topology);
        engine.recompute(std::slice::from_ref(&enabled));
        let ringing = ringing_after(&mut engine, |engine| {
            engine.recompute(std::slice::from_ref(&disabled));
        });
        assert_eq!(ringing, 0.0);
        assert_eq!(engine.process_sample(0, 0.25), 0.25);
        engine.recompute(std::slice::from_ref(&enabled));
        assert_eq!(engine.process_sample(0, 0.0), 0.0);
    }
}

#[test]
fn incompatible_changes_start_from_clean_filters() {
    type Change = fn(&mut DspEngine);
    let changes: [(&str, Change); 6] = [
        ("filter type", |e| e.recompute(&[band(1, 1000.0, 6.0, 1.0)])),
        ("frequency jump", |e| {
            e.recompute(&[band(0, 100.0, 6.0, 1.0)])
        }),
        ("topology", |e| {
            let other = match e.topology {
                Topology::Tdf2 => Topology::Svf,
                Topology::Svf => Topology::Tdf2,
            };
            e.set_topology(other);
            e.recompute(&[band(0, 1000.0, 6.0, 1.0)]);
            assert_eq!(
                e.filters[0][0].as_ref().map(|f| f.core.topology()),
                Some(other)
            );
        }),
        ("sample rate", |e| {
            e.set_sample_rate(96_000.0);
            e.recompute(&[band(0, 1000.0, 6.0, 1.0)]);
        }),
        ("oversampling", |e| {
            e.set_oversampling(2);
            e.recompute(&[band(0, 1000.0, 6.0, 1.0)]);
            let rate = match &e.filters[0][0] {
                Some(filter) => filter.sample_rate,
                None => panic!("band must stay enabled"),
            };
            assert_eq!(rate, 96_000.0);
        }),
        ("channels", |e| {
            e.set_channels(2);
            e.recompute(&[band(0, 1000.0, 6.0, 1.0)]);
            assert_eq!(e.filters.len(), 2);
        }),
    ];
    for topology in TOPOLOGIES {
        for (name, change) in changes {
            let mut engine = DspEngine::new(1, 48_000.0, 1, topology);
            engine.recompute(&[band(0, 1000.0, 6.0, 1.0)]);
            let ringing = ringing_after(&mut engine, change);
            assert_eq!(ringing, 0.0, "{topology:?} kept state across {name} change");
        }
    }
}

#[test]
fn preamp_change_during_playback_does_not_click() {
    let target = 10f64.powf(-6.0 / 20.0);
    for ratio in [1u8, 2, 4] {
        let mut engine = DspEngine::new(1, 48_000.0, ratio, Topology::Tdf2);
        let output = run_sine(&mut engine, 100.0, |engine| engine.set_preamp_db(-6.0));
        // A hard 6 dB step at the sine's peak would measure about 0.05.
        let curvature = max_curvature(&output);
        assert!(curvature < 1.0e-3, "{ratio}x preamp clicked: {curvature}");
        assert_eq!(engine.preamp.current, target, "ramp must land exactly");
    }
}

#[test]
fn preamp_ramp_advances_per_frame_and_finishes_on_flush() {
    let mut engine = DspEngine::new(2, 48_000.0, 1, Topology::Tdf2);
    engine.set_preamp_db(-6.0);
    // Both channels of a frame share one gain, so the stereo image holds.
    let left = engine.process_sample(0, 0.5);
    let right = engine.process_sample(1, 0.5);
    assert_eq!(left, right);
    assert!(left > 0.49);

    engine.flush_buffers();
    let target = 10f64.powf(-6.0 / 20.0);
    assert_eq!(engine.process_sample(0, 0.5), 0.5 * target);
}

/// Boost by 12 dB with a matching preamp cut, preamp first as `EqSource` does.
fn boost_and_cut(engine: &mut DspEngine) {
    engine.set_preamp_db(-12.0);
    engine.recompute(&[band(0, 2000.0, 12.0, 1.0)]);
}

fn assert_final_bands(engine: &DspEngine, freq: f64) {
    assert!(engine.pending_bands.is_none());
    for bank in &engine.filters {
        let actual = match bank.first() {
            Some(Some(filter)) => filter.band.freq,
            _ => panic!("band must be active"),
        };
        assert_eq!(actual, freq);
    }
}

#[test]
fn boost_waits_for_the_preamp_cut() {
    for topology in TOPOLOGIES {
        for ratio in [1u8, 2, 4] {
            let mut engine = DspEngine::new(1, 48_000.0, ratio, topology);
            engine.recompute(&[band(0, 2000.0, 0.0, 1.0)]);
            let peak = peak_after_change(&run_sine(&mut engine, 2000.0, boost_and_cut));
            // The tone ends where it started, so any excess is the boost
            // arriving before the cut.
            assert!(
                peak < SINE_PEAK * 1.02,
                "{topology:?} {ratio}x boosted before cutting: {peak}"
            );
            assert_final_bands(&engine, 2000.0);
        }
    }
}

#[test]
fn bands_apply_at_once_unless_the_preamp_falls() {
    for preamp_db in [0.0, 6.0] {
        let mut engine = DspEngine::new(1, 48_000.0, 1, Topology::Tdf2);
        engine.set_preamp_db(preamp_db);
        engine.recompute(&[band(0, 2000.0, -6.0, 1.0)]);
        assert_final_bands(&engine, 2000.0);
    }
}

#[test]
fn newer_update_replaces_pending_bands() {
    // (preamp of the second update, whether it still has to wait)
    for (preamp_db, waits) in [(-12.0, true), (-18.0, true), (0.0, false)] {
        for bands in [vec![band(0, 5000.0, 6.0, 1.0)], Vec::new()] {
            let mut engine = DspEngine::new(1, 48_000.0, 1, Topology::Tdf2);
            engine.recompute(&[band(0, 500.0, 0.0, 1.0)]);
            boost_and_cut(&mut engine);
            for _ in 0..50 {
                engine.process_sample(0, 0.1);
            }
            engine.set_preamp_db(preamp_db);
            engine.recompute(&bands);
            assert_eq!(engine.pending_bands.is_some(), waits);
            for _ in 0..240 {
                engine.process_sample(0, 0.1);
            }
            assert!(engine.pending_bands.is_none());
            if bands.is_empty() {
                assert!(engine.filters[0].is_empty());
            } else {
                assert_final_bands(&engine, 5000.0);
            }
        }
    }
}

#[test]
fn resets_put_pending_bands_in_force() {
    type Reset = fn(&mut DspEngine);
    let resets: [(&str, Reset); 4] = [
        ("flush", DspEngine::flush_buffers),
        ("sample rate", |e| e.set_sample_rate(96_000.0)),
        ("oversampling", |e| {
            e.set_oversampling(2);
        }),
        ("channels", |e| e.set_channels(2)),
    ];
    for (name, reset) in resets {
        let mut engine = DspEngine::new(1, 48_000.0, 1, Topology::Tdf2);
        engine.recompute(&[band(0, 500.0, 0.0, 1.0)]);
        boost_and_cut(&mut engine);
        engine.process_sample(0, 0.1);
        reset(&mut engine);
        assert_final_bands(&engine, 2000.0);
        assert_eq!(engine.filters.len(), engine.channels, "{name}");
        assert_eq!(engine.preamp.current, engine.preamp.target, "{name}");
        match &engine.filters[0][0] {
            Some(filter) => {
                assert_eq!(filter.sample_rate, engine.filter_sample_rate(), "{name}")
            }
            None => panic!("band must stay enabled"),
        }
    }
}

#[test]
fn pending_bands_use_the_latest_topology() {
    let mut engine = DspEngine::new(1, 48_000.0, 1, Topology::Tdf2);
    engine.recompute(&[band(0, 500.0, 0.0, 1.0)]);
    engine.set_topology(Topology::Svf);
    boost_and_cut(&mut engine);
    let topology = |e: &DspEngine| e.filters[0][0].as_ref().map(|f| f.core.topology());
    assert_eq!(topology(&engine), Some(Topology::Tdf2));
    engine.flush_buffers();
    assert_eq!(topology(&engine), Some(Topology::Svf));
    assert_final_bands(&engine, 2000.0);
}
