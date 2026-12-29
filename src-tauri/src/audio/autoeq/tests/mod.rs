mod baseline;

use super::*;

#[test]
fn test_rust_autoeq_optimization() {
    let measurement = AutoEqTargetCurve {
        name: "Flat Measurement".to_string(),
        points: vec![
            (20.0, 0.0),
            (100.0, 0.0),
            (1000.0, 0.0),
            (10000.0, 0.0),
            (20000.0, 0.0),
        ],
    };

    let target = AutoEqTargetCurve {
        name: "Custom Target Curve".to_string(),
        points: vec![
            (20.0, 4.0),
            (100.0, 4.0),
            (1000.0, 0.0),
            (10000.0, -2.0),
            (20000.0, -2.0),
        ],
    };

    let bands_to_optimize = vec![
        AutoEqBand {
            enabled: true,
            filter_type: 0,
            freq: 100.0,
            gain: 0.0,
            q: 1.0,
        },
        AutoEqBand {
            enabled: true,
            filter_type: 0,
            freq: 1000.0,
            gain: 0.0,
            q: 1.0,
        },
        AutoEqBand {
            enabled: true,
            filter_type: 0,
            freq: 5000.0,
            gain: 0.0,
            q: 1.0,
        },
    ];

    let result = run_autoeq_inner(measurement, target, bands_to_optimize, None).unwrap();

    assert_eq!(result.bands.len(), 3);
    assert!(result.preamp.is_finite());
    assert!(result.loss.is_finite());
    assert!(result.max_response_db.is_finite());

    for band in &result.bands {
        assert!(band.enabled);
        assert!(band.freq >= F_MIN && band.freq <= F_MAX);
        assert!(band.gain.abs() <= MAX_GAIN_DB);
        assert!(band.q >= 0.4 && band.q <= 4.0);
    }
}

#[test]
fn standard_specs_match_autoeq_c_layout() {
    let one = standard_specs(1);
    assert_eq!(one[0].filter_type, 1);
    assert_eq!(one[0].q, Lim { lo: 0.4, hi: 3.0 });

    let two = standard_specs(2);
    assert_eq!(
        two.iter().map(|spec| spec.filter_type).collect::<Vec<_>>(),
        vec![1, 2]
    );

    let eight = standard_specs(8);
    assert_eq!(eight[0].filter_type, 1);
    assert_eq!(eight[1].filter_type, 2);
    assert!(eight[2..].iter().all(|spec| spec.filter_type == 0));
    assert!(
        eight[2..]
            .iter()
            .all(|spec| spec.q == Lim { lo: 0.4, hi: 4.0 })
    );

    assert_eq!(standard_specs(32).len(), 32);
}

#[test]
fn rejects_more_than_twenty_filters() {
    let measurement = AutoEqTargetCurve {
        name: "Flat Measurement".to_string(),
        points: vec![(20.0, 0.0), (20000.0, 0.0)],
    };
    let target = AutoEqTargetCurve {
        name: "Target".to_string(),
        points: vec![(20.0, 0.0), (20000.0, 0.0)],
    };
    let bands_to_optimize = (0..=MAX_N)
        .map(|_| AutoEqBand {
            enabled: true,
            filter_type: 0,
            freq: 1000.0,
            gain: 0.0,
            q: 1.0,
        })
        .collect();

    let err = run_autoeq_inner(measurement, target, bands_to_optimize, None).unwrap_err();
    assert!(err.contains("at most 20"));
}

#[test]
fn rejects_non_finite_curve_points() {
    let measurement = AutoEqTargetCurve {
        name: "Invalid".to_string(),
        points: vec![(f32::NAN, 0.0)],
    };
    let target = AutoEqTargetCurve {
        name: "Target".to_string(),
        points: vec![(1000.0, 0.0)],
    };
    let bands = vec![AutoEqBand {
        enabled: true,
        filter_type: 0,
        freq: 1000.0,
        gain: 0.0,
        q: 1.0,
    }];

    let error = run_autoeq_inner(measurement, target, bands, None).unwrap_err();
    assert!(error.contains("finite"));
}

#[test]
fn rejects_unbounded_optimization_steps() {
    let measurement = AutoEqTargetCurve {
        name: "Measurement".to_string(),
        points: vec![(20.0, 0.0), (20000.0, 0.0)],
    };
    let target = AutoEqTargetCurve {
        name: "Target".to_string(),
        points: vec![(20.0, 0.0), (20000.0, 0.0)],
    };
    let bands = vec![AutoEqBand {
        enabled: true,
        filter_type: 0,
        freq: 1000.0,
        gain: 0.0,
        q: 1.0,
    }];

    let error = run_autoeq_inner(
        measurement,
        target,
        bands,
        Some(AutoEqOptions {
            config: None,
            smooth: None,
            steps: Some(MAX_STEPS + 1),
            sample_rate: None,
        }),
    )
    .unwrap_err();
    assert!(error.contains("steps"));
}

#[test]
fn rejects_unbounded_curve_points() {
    let measurement = AutoEqTargetCurve {
        name: "Measurement".to_string(),
        points: vec![(1000.0, 0.0); MAX_CURVE_POINTS + 1],
    };
    let target = AutoEqTargetCurve {
        name: "Target".to_string(),
        points: vec![(1000.0, 0.0)],
    };
    let bands = vec![AutoEqBand {
        enabled: true,
        filter_type: 0,
        freq: 1000.0,
        gain: 0.0,
        q: 1.0,
    }];

    let error = run_autoeq_inner(measurement, target, bands, None).unwrap_err();
    assert!(error.contains("points"));
}

#[test]
fn precise_config_disables_smoothing() {
    let measurement = AutoEqTargetCurve {
        name: "Flat Measurement".to_string(),
        points: vec![(20.0, 0.0), (1000.0, 0.0), (20000.0, 0.0)],
    };
    let target = AutoEqTargetCurve {
        name: "Target".to_string(),
        points: vec![(20.0, 2.0), (1000.0, 0.0), (20000.0, -2.0)],
    };
    let bands_to_optimize = vec![
        AutoEqBand {
            enabled: true,
            filter_type: 0,
            freq: 100.0,
            gain: 0.0,
            q: 1.0,
        },
        AutoEqBand {
            enabled: true,
            filter_type: 0,
            freq: 1000.0,
            gain: 0.0,
            q: 1.0,
        },
    ];

    let result = run_autoeq_inner(
        measurement,
        target,
        bands_to_optimize,
        Some(AutoEqOptions {
            config: Some(AutoEqConfigKind::Precise),
            smooth: Some(AutoEqSmoothKind::Ie),
            steps: Some(2),
            sample_rate: Some(DEFAULT_FS),
        }),
    )
    .unwrap();

    assert_eq!(result.bands.len(), 2);
    assert!(result.loss.is_finite());
}

fn fit_curves(measurement: Vec<(f32, f32)>, target: Vec<(f32, f32)>) -> AutoEqResult {
    let curve = |points| AutoEqTargetCurve {
        name: "Curve".to_string(),
        points,
    };
    let bands = (0..10)
        .map(|_| AutoEqBand {
            enabled: true,
            filter_type: 0,
            freq: 1000.0,
            gain: 0.0,
            q: 1.0,
        })
        .collect();
    let options = AutoEqOptions {
        config: None,
        smooth: None,
        steps: Some(1000),
        sample_rate: None,
    };
    run_autoeq_inner(curve(measurement), curve(target), bands, Some(options)).unwrap()
}

#[test]
fn fits_twenty_filters_with_in_ear_smoothing() {
    let measurement = AutoEqTargetCurve {
        name: "Measurement".to_string(),
        points: extreme_measurement(6.0),
    };
    let target = AutoEqTargetCurve {
        name: "Flat".to_string(),
        points: vec![(20.0, 0.0), (20_000.0, 0.0)],
    };
    let bands = (0..20)
        .map(|_| AutoEqBand {
            enabled: true,
            filter_type: 0,
            freq: 1000.0,
            gain: 0.0,
            q: 1.0,
        })
        .collect();
    let options = AutoEqOptions {
        config: Some(AutoEqConfigKind::Standard),
        smooth: Some(AutoEqSmoothKind::Ie),
        steps: Some(1000),
        sample_rate: None,
    };
    let result = run_autoeq_inner(measurement, target, bands, Some(options)).unwrap();
    assert_eq!(result.bands.len(), 20);
    assert!(result.loss.is_finite());
    assert!(max_response_db(&result.bands, DEFAULT_FS) <= MAX_GAIN_DB);
}

/// Dips and peaks far beyond what the EQ can correct.
fn extreme_measurement(depth: f32) -> Vec<(f32, f32)> {
    (0..200)
        .map(|i| {
            let x = i as f32 / 199.0;
            let bump = |center: f32, width: f32| (-((x - center) / width).powi(2)).exp();
            let gain = -depth * bump(0.1, 0.12) + depth * bump(0.6, 0.05) - depth * bump(0.8, 0.07);
            (20.0 * 1000.0f32.powf(x), gain)
        })
        .collect()
}

#[test]
fn results_are_always_accepted_and_never_clip() {
    let flat = vec![(20.0, 0.0), (20_000.0, 0.0)];
    for depth in [6.0, 14.0, 25.0, -14.0, -25.0] {
        for offset in [0.0, 30.0, -30.0] {
            let target = flat.iter().map(|(f, _)| (*f, offset)).collect();
            let result = fit_curves(extreme_measurement(depth), target);
            let bands: Vec<_> = result
                .bands
                .iter()
                .map(|band| crate::commands::playback::PeqBandParam {
                    enabled: band.enabled,
                    filter_type: band.filter_type,
                    freq: band.freq,
                    gain: band.gain,
                    q: band.q,
                })
                .collect();
            crate::commands::playback::validate_peq(result.preamp, &bands)
                .unwrap_or_else(|error| panic!("depth {depth}, offset {offset}: {error}"));
            let filter_peak = max_response_db(&result.bands, DEFAULT_FS);
            assert!(
                filter_peak <= 6.0,
                "depth {depth}, offset {offset}: combined boost is {filter_peak} dB"
            );
            let peak = filter_peak + result.preamp;
            assert!(
                peak <= 0.001,
                "depth {depth}, offset {offset}: clips by {peak} dB"
            );
        }
    }
}

#[test]
fn autoeq_gets_closer_to_the_target() {
    let result = fit_curves(
        extreme_measurement(6.0),
        vec![(20.0, 3.0), (200.0, 0.0), (20_000.0, -3.0)],
    );
    let wanted: Vec<(f32, f32)> = extreme_measurement(6.0)
        .into_iter()
        .map(|(f, gain)| {
            let target = if f < 200.0 {
                3.0 * (200.0 / f).ln() / 10.0f32.ln()
            } else {
                -3.0 * (f / 200.0).ln() / 100.0f32.ln()
            };
            (f, target - gain)
        })
        .collect();
    let response = EqResponse::new(&band_configs(&result.bands), 48_000.0);
    // Overall level is the preamp's job, so compare the shapes.
    let spread = |errors: Vec<f64>| {
        let mean = errors.iter().sum::<f64>() / errors.len() as f64;
        (errors.iter().map(|e| (e - mean).powi(2)).sum::<f64>() / errors.len() as f64).sqrt()
    };
    let before = spread(wanted.iter().map(|(_, w)| *w as f64).collect());
    let after = spread(
        wanted
            .iter()
            .map(|(f, w)| *w as f64 - response.db_at(*f as f64))
            .collect(),
    );
    assert!(
        after < before * 0.2,
        "error went from {before} to {after} dB"
    );
}

/// Agreed limit (#370): the largest difference from the 48 kHz curve that a
/// complete result may have at another sample rate, including 2x and 4x
/// oversampling. The top octave is hardest: a 48 kHz filter bends most there.
fn max_rate_difference_db(freq: f64) -> f64 {
    if freq <= 16_000.0 { 1.5 } else { 2.0 }
}

#[test]
fn results_sound_the_same_at_every_sample_rate() {
    for depth in [4.0, 8.0, -4.0, -8.0] {
        let result = fit_curves(
            extreme_measurement(depth),
            vec![(20.0, 4.0), (200.0, 0.0), (3000.0, 6.0), (20_000.0, -8.0)],
        );
        let configs = band_configs(&result.bands);
        let reference = EqResponse::new(&configs, 48_000.0);
        for rate in [44_100.0, 96_000.0, 192_000.0, 384_000.0, 768_000.0] {
            let response = EqResponse::new(&configs, rate);
            for i in 0..300 {
                let freq = 20.0 * 1000f64.powf(f64::from(i) / 299.0);
                let difference = (response.db_at(freq) - reference.db_at(freq)).abs();
                assert!(
                    difference < max_rate_difference_db(freq),
                    "depth {depth}: {difference} dB at {freq} Hz, {rate} Hz playback"
                );
            }
        }
    }
}
