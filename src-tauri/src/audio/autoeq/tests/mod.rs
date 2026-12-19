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
        assert!(band.gain >= -16.0 && band.gain <= 16.0);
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
fn rejects_more_than_autoeq_c_max_filters() {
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
    assert!(err.contains("at most 32"));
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
