//! EQ filter coefficients, shared by playback, the graph and the preamp helper
//! so that they cannot disagree.
//!
//! A filter's response is defined at 48 kHz, the rate AutoEQ and published
//! presets are made for. The usual formulas bend that response towards the top
//! of each sample rate's range, so the same settings sound different at 96 kHz.
//! Other rates instead get the filter that best reproduces the 48 kHz response.

use super::dsp::{BandConfig, BandType};
use std::f64::consts::PI;

pub(crate) const REFERENCE_RATE: f64 = 48_000.0;
const REFERENCE_NYQUIST: f64 = REFERENCE_RATE / 2.0;
/// Highest frequency the match aims for.
const MATCH_TOP_HZ: f64 = 20_000.0;
const MATCH_POINTS: usize = 24;

/// Second-order section in state-variable form, for `x = j tan(pi f / rate) / g`:
/// `H = (n2 x^2 + n1 x + n0) / (x^2 + k x + 1)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FilterDesign {
    pub(crate) g: f64,
    pub(crate) k: f64,
    pub(crate) n0: f64,
    pub(crate) n1: f64,
    pub(crate) n2: f64,
}

impl FilterDesign {
    /// Design `band` for a filter running at `rate`. Does not allocate, so the
    /// audio thread may call it.
    pub(crate) fn new(band: &BandConfig, rate: f64) -> Self {
        let kind = BandType::from_u8(band.filter_type);
        let reference = Self::reference(kind, band);
        if (rate - REFERENCE_RATE).abs() < 0.5 {
            reference
        } else {
            reference.matched_to(rate, kind)
        }
    }

    /// Audio EQ Cookbook filter at the reference rate.
    fn reference(kind: BandType, band: &BandConfig) -> Self {
        let freq = band.freq.clamp(1.0, REFERENCE_NYQUIST - 1.0);
        let q = band.q.max(0.01);
        let a = 10f64.powf(band.gain_db / 40.0);
        let g = (PI * freq / REFERENCE_RATE).tan();
        let (g, k, n0, n1, n2) = match kind {
            BandType::Peaking => (g, 1.0 / (a * q), 1.0, a / q, 1.0),
            BandType::LowShelf => (g / a.sqrt(), 1.0 / q, a * a, a / q, 1.0),
            BandType::HighShelf => (g * a.sqrt(), 1.0 / q, 1.0, a / q, a * a),
            BandType::LowPass => (g, 1.0 / q, 1.0, 0.0, 0.0),
            BandType::HighPass => (g, 1.0 / q, 0.0, 0.0, 1.0),
        };
        Self { g, k, n0, n1, n2 }
    }

    /// The filter at `rate` closest to this 48 kHz one: keep the
    /// resonance, then fit the zeros to the 48 kHz response.
    fn matched_to(&self, rate: f64, kind: BandType) -> Self {
        let (g, k) = move_poles(self.g, self.k, REFERENCE_RATE / rate);
        let is_pass = matches!(kind, BandType::LowPass | BandType::HighPass);

        // |numerator|^2 = n0^2 + c1 x + c2 x^2 for the real x = |x|^2. The gain
        // at 0 Hz, n0, is already right; fit c1 and c2 by relative error.
        let top = MATCH_TOP_HZ.min(rate * 0.49);
        let (mut s11, mut s12, mut s22, mut r1, mut r2) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for i in 0..MATCH_POINTS {
            let position = i as f64 / (MATCH_POINTS - 1) as f64;
            // Alternate even and logarithmic spacing to cover treble and bass.
            let freq = if i % 2 == 0 {
                top * (position + 0.001) / 1.001
            } else {
                20.0 * (top / 20.0).powf(position)
            };
            let x = ((PI * freq / rate).tan() / g).powi(2);
            let denominator = (1.0 - x).powi(2) + k * k * x;
            let wanted = self.power_at(freq, REFERENCE_RATE) * denominator;
            // A pass filter fades to silence, where relative error is moot.
            let floor = if is_pass { 1e-4 * denominator } else { 0.0 };
            let weight = 1.0 / (wanted + floor);
            let (a1, a2) = (x * weight, x * x * weight);
            let residual = (wanted - self.n0 * self.n0) * weight;
            s11 += a1 * a1;
            s12 += a1 * a2;
            s22 += a2 * a2;
            r1 += a1 * residual;
            r2 += a2 * residual;
        }
        let (c1, c2) = if kind == BandType::HighPass {
            // Keep both zeros at 0 Hz.
            (0.0, r2 / s22)
        } else {
            let determinant = s11 * s22 - s12 * s12;
            let c2 = (s11 * r2 - s12 * r1) / determinant;
            if determinant > 0.0 && c2 > 0.0 {
                ((s22 * r1 - s12 * r2) / determinant, c2)
            } else {
                (r1 / s11, 0.0)
            }
        };
        let n2 = c2.max(0.0).sqrt();
        let n1 = (c1 + 2.0 * self.n0 * n2).max(0.0).sqrt();
        Self {
            g,
            k,
            n0: self.n0,
            n1,
            n2,
        }
    }

    /// Squared gain at `freq` for a filter running at `rate`.
    fn power_at(&self, freq: f64, rate: f64) -> f64 {
        let x = ((PI * freq / rate).tan() / self.g).powi(2);
        let numerator = (self.n0 - self.n2 * x).powi(2) + self.n1 * self.n1 * x;
        numerator / ((1.0 - x).powi(2) + self.k * self.k * x)
    }

    /// Gain in dB at `freq` for a filter running at `rate`.
    pub(crate) fn response_db(&self, freq: f64, rate: f64) -> f64 {
        10.0 * self.power_at(freq, rate).max(1e-30).log10()
    }
}

/// Keep the resonance at the same frequency in Hz with the same bandwidth at a
/// new sample rate. This varies smoothly with every setting, unlike mapping the
/// z-plane poles, so dragging a wide band through the treble cannot jump.
fn move_poles(g: f64, k: f64, ratio: f64) -> (f64, f64) {
    // How much the tangent stretches frequencies around this one.
    let stretch = |angle: f64| 2.0 * angle / (2.0 * angle).sin();
    let from = g.atan();
    // At low sample rates the resonance can lie above the audible range.
    let to = (from * ratio).min(0.499 * PI);
    (to.tan(), k * stretch(to) / stretch(from))
}

#[cfg(test)]
mod tests;
