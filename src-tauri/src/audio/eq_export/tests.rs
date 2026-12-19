use super::*;
use crate::audio::eq::{EqParams, PEQ_BAND_COUNT};

fn peq_snapshot() -> EqSnapshot {
    let params = EqParams::new();
    let mut bands = [(false, 0, 3000.0, 0.0, 1.0); PEQ_BAND_COUNT];
    bands[0] = (true, 0, 1000.0, 6.0, 1.0);
    params.set_peq(true, 0.0, bands);
    params.snapshot()
}

#[test]
fn exports_all_supported_formats() {
    let snap = peq_snapshot();
    for format in [
        "apo",
        "camilladsp",
        "easyeffects",
        "pipewire",
        "roon",
        "wavelet",
    ] {
        assert!(
            !format_peq(format, &snap).unwrap().trim().is_empty(),
            "{format}"
        );
    }
}

#[test]
fn apo_exports_only_enabled_bands() {
    let output = format_peq("apo", &peq_snapshot()).unwrap();
    assert!(output.starts_with("Viby PEQ Export\nPreamp: -6.0 dB"));
    let filters: Vec<_> = output
        .lines()
        .filter(|line| line.starts_with("Filter"))
        .collect();
    assert_eq!(filters.len(), 1);
    assert!(filters[0].contains("Fc  1000 Hz Gain +6.00 dB Q 1.00"));
}

#[test]
fn preserves_export_errors() {
    assert_eq!(
        format_peq("apo", &EqParams::new().snapshot()).unwrap_err(),
        "Not in PEQ mode. Switch to parametric EQ first."
    );
    assert_eq!(
        format_peq("unknown", &peq_snapshot()).unwrap_err(),
        "Unsupported format: 'unknown'. Supported: apo, camilladsp, easyeffects, pipewire, roon, wavelet"
    );
}
