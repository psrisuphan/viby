use super::*;

fn band(filter_type: u8, freq: f64, gain_db: f64, q: f64) -> BandConfig {
    BandConfig {
        enabled: true,
        filter_type,
        freq,
        gain_db,
        q,
    }
}

/// Playback rates with and without 2x and 4x oversampling.
const RATES: [f64; 7] = [
    44_100.0, 88_200.0, 96_000.0, 176_400.0, 192_000.0, 384_000.0, 768_000.0,
];

fn max_difference_db(band: &BandConfig, rate: f64, top_hz: f64) -> f64 {
    let reference = FilterDesign::new(band, REFERENCE_RATE);
    let design = FilterDesign::new(band, rate);
    (0..200)
        .map(|i| 20.0 * (top_hz / 20.0).powf(i as f64 / 199.0))
        .map(|freq| {
            (design.response_db(freq, rate) - reference.response_db(freq, REFERENCE_RATE)).abs()
        })
        .fold(0.0, f64::max)
}

#[test]
fn typical_filters_sound_the_same_at_every_sample_rate() {
    for rate in RATES {
        for filter_type in 0..=2 {
            for freq in [50.0, 105.0, 1000.0, 4000.0, 8000.0, 10_000.0] {
                for gain_db in [-6.0, 6.0] {
                    for q in [0.5, 0.707, 1.41, 3.0] {
                        let band = band(filter_type, freq, gain_db, q);
                        let difference = max_difference_db(&band, rate, 16_000.0);
                        assert!(
                            difference < 0.5,
                            "type {filter_type} {freq} Hz {gain_db} dB Q {q} at {rate} Hz: {difference} dB"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn flat_filters_change_nothing() {
    for rate in RATES {
        for filter_type in 0..=2 {
            for freq in [20.0, 1000.0, 20_000.0] {
                let design = FilterDesign::new(&band(filter_type, freq, 0.0, 1.0), rate);
                for test_freq in [20.0, 1000.0, 16_000.0] {
                    let gain = design.response_db(test_freq, rate);
                    assert!(gain.abs() < 1e-6, "{freq} Hz at {rate} Hz: {gain} dB");
                }
            }
        }
    }
}

#[test]
fn extreme_settings_stay_stable() {
    for rate in [8000.0, 22_050.0, 32_000.0].into_iter().chain(RATES) {
        for filter_type in 0..=4 {
            for freq in [20.0, 1000.0, 11_025.0, 20_000.0, 30_000.0] {
                for gain_db in [-12.0, 0.0, 12.0] {
                    for q in [0.0, 0.1, 0.5, 10.0] {
                        let FilterDesign { g, k, n0, n1, n2 } =
                            FilterDesign::new(&band(filter_type, freq, gain_db, q), rate);
                        // Positive g and k put both poles in the stable region.
                        assert!(
                            g > 0.0 && k > 0.0 && [g, k, n0, n1, n2].iter().all(|v| v.is_finite()),
                            "type {filter_type} {freq} Hz {gain_db} dB Q {q} at {rate} Hz"
                        );
                    }
                }
            }
        }
    }
}

/// Dragging a slider must not make the matched filter jump between solutions.
#[test]
fn small_setting_changes_make_small_response_changes() {
    for rate in [44_100.0, 96_000.0, 192_000.0] {
        for filter_type in 0..=2 {
            for freq in [60.0, 3000.0, 12_000.0] {
                for q in [0.4, 1.0, 4.0] {
                    let step = |i: i32| band(filter_type, freq, f64::from(i) * 0.1, q);
                    for i in -120..120 {
                        let (from, to) = (step(i), step(i + 1));
                        let change = |rate: f64| {
                            let (from, to) =
                                (FilterDesign::new(&from, rate), FilterDesign::new(&to, rate));
                            (0..40)
                                .map(|i| 20.0 * 1000f64.powf(f64::from(i) / 39.0))
                                .map(|f| {
                                    (to.response_db(f, rate) - from.response_db(f, rate)).abs()
                                })
                                .fold(0.0, f64::max)
                        };
                        let (matched, reference) = (change(rate), change(REFERENCE_RATE));
                        assert!(
                            matched < reference + 0.1,
                            "type {filter_type} {freq} Hz Q {q} {i} at {rate} Hz: {matched} vs {reference}"
                        );
                    }
                }
            }
        }
    }
}
