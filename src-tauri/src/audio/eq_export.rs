use super::eq::EqSnapshot;

/// Render a PEQ snapshot without depending on the player or IPC.
pub(crate) fn format_peq(format: &str, snap: &EqSnapshot) -> Result<String, String> {
    if !snap.peq_mode {
        return Err("Not in PEQ mode. Switch to parametric EQ first.".to_string());
    }

    // Build a Peq vector from current bands
    let peq: math_audio_iir_fir::Peq<f64> = snap
        .peq_bands
        .iter()
        .filter(|b| b.enabled)
        .map(|b| {
            let bq = math_audio_iir_fir::Biquad::new(
                match b.filter_type {
                    1 => math_audio_iir_fir::BiquadFilterType::Lowshelf,
                    2 => math_audio_iir_fir::BiquadFilterType::Highshelf,
                    3 => math_audio_iir_fir::BiquadFilterType::Lowpass,
                    4 => math_audio_iir_fir::BiquadFilterType::Highpass,
                    _ => math_audio_iir_fir::BiquadFilterType::Peak,
                },
                b.freq as f64,
                48000.0,
                b.q.max(0.01) as f64,
                b.gain as f64,
            );
            (1.0f64, bq)
        })
        .collect();

    let result = match format {
        "apo" => math_audio_iir_fir::peq_format_apo("Viby PEQ Export", &peq),
        "camilladsp" => math_audio_iir_fir::peq_format_camilladsp("Viby PEQ Export", &peq, 48000),
        "easyeffects" => math_audio_iir_fir::peq_format_easyeffects("Viby PEQ Export", &peq),
        "pipewire" => math_audio_iir_fir::peq_format_pipewire("Viby PEQ Export", &peq),
        "roon" => math_audio_iir_fir::peq_format_roon("Viby PEQ Export", &peq),
        "wavelet" => math_audio_iir_fir::peq_format_wavelet("Viby PEQ Export", &peq, 48000.0),
        _ => {
            return Err(format!(
                "Unsupported format: '{}'. Supported: apo, camilladsp, easyeffects, pipewire, roon, wavelet",
                format
            ));
        }
    };

    Ok(result)
}

#[cfg(test)]
mod tests {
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
}
