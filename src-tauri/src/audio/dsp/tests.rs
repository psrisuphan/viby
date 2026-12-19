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
        FilterState::Biquad(biquad) => assert_eq!(biquad.srate, 192_000.0),
        FilterState::Svf(_) => panic!("expected TDF2 biquad filter"),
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
