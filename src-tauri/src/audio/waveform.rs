//! Offline analysis only. Never attach this to the playback decoder.
use rodio::Source;
use std::f32::consts::TAU;

const MAX_WINDOWS: usize = 131_072;
pub(crate) const VERSION: i32 = 1;

#[derive(Debug, serde::Serialize, specta::Type, PartialEq)]
pub(crate) struct Waveform {
    pub peaks: Vec<u8>,
    /// Interleaved low, mid, high RMS amplitudes, scaled to 0..255.
    pub levels: Vec<u8>,
    pub window_ms: u32,
}

impl Waveform {
    pub fn thumbnail(self) -> Self {
        let stride = self.peaks.len().div_ceil(48).max(1);
        Self {
            peaks: self
                .peaks
                .chunks(stride)
                .map(|chunk| *chunk.iter().max().unwrap())
                .collect(),
            levels: Vec::new(),
            window_ms: self.window_ms * stride as u32,
        }
    }
}

#[derive(Clone, Default)]
struct Bands {
    bass: f32,
    body: f32,
}

fn byte(value: f32) -> u8 {
    (value.clamp(0., 1.) * 255.).round() as u8
}

pub(crate) fn analyze(
    mut source: impl Source,
    duration: f64,
    cancelled: impl Fn() -> bool,
) -> Result<Waveform, String> {
    let rate = source.sample_rate().get();
    let channels = usize::from(source.channels().get());
    // 20 Hz for music. Widen windows on long recordings to bound IPC and memory.
    let window_ms = ((duration * 1000. / 65536.).ceil() as u32).clamp(50, 5000);
    let mut result = Waveform {
        peaks: Vec::new(),
        levels: Vec::new(),
        window_ms,
    };
    let mut filters = vec![Bands::default(); channels];
    let coefficient = |hz: f32| 1. - (-TAU * hz / rate as f32).exp();
    let low = coefficient(250.);
    let upper = coefficient(4000.);
    let mut frames = 0u64;
    loop {
        if cancelled() {
            return Err("Waveform cancelled".into());
        }
        // Absolute frame boundaries avoid cumulative drift at fractional rates.
        let end = (result.peaks.len() as u64 + 1) * u64::from(rate) * u64::from(window_ms) / 1000;
        let mut peak = 0f32;
        let mut energy = [0f64; 3];
        let mut count = 0;
        'window: while frames < end {
            for filter in &mut filters {
                let Some(sample) = source.next() else {
                    break 'window;
                };
                if !sample.is_finite() {
                    return Err("Invalid audio sample".into());
                }
                peak = peak.max(sample.abs());
                // Filter channels independently so anti-phase stereo stays audible.
                filter.bass += low * (sample - filter.bass);
                filter.body += upper * (sample - filter.body);
                let bands = [filter.bass, filter.body - filter.bass, sample - filter.body];
                for (sum, x) in energy.iter_mut().zip(bands) {
                    *sum += f64::from(x * x);
                }
                count += 1u64;
            }
            frames += 1;
        }
        if count == 0 {
            break;
        }
        if result.peaks.len() >= MAX_WINDOWS {
            return Err("Recording too long".into());
        }
        result.peaks.push(byte(peak));
        result
            .levels
            .extend(energy.map(|sum| byte((sum / count as f64).sqrt() as f32)));
        if frames < end {
            break;
        }
    }
    if result.peaks.is_empty() {
        return Err("Empty waveform".into());
    }
    Ok(result)
}
