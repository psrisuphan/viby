// =============================================================================
// audio/eq.rs — 10-band graphic + 8-band parametric equalizer (DspEngine)
// =============================================================================
//
// The EQ is inserted into the rodio Source chain right after decoding:
//
//   Decoder → EqSource → Sink → cpal → hardware
//
// It supports two modes selected by `EqParams::peq_mode`:
//
//   Graphic (GEQ) — 10 fixed-frequency bands, gain-only, fixed Q per band type
//   Parametric (PEQ) — 8 fully configurable bands (freq, gain, Q, filter type)
//
// Parameters live in a single `EqParams` block shared via `Arc` between the
// Tauri command handlers (writers) and the audio thread (reader). Atomics let
// the audio thread read without locking. A `generation` counter is bumped on
// every change; the audio thread recomputes filter coefficients only when the
// generation advances.
//
// The actual DSP processing is delegated to `DspEngine` (see dsp.rs), which
// provides TDF2 biquads (math-audio-iir-fir), SVF topology, and optional
// oversampling.
// =============================================================================

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

use rodio::Source;

use crate::audio::dsp::quantize_db_f64;
pub use crate::audio::dsp::{BandConfig, DspEngine, Topology};

/// Number of GEQ bands (fixed 10-band layout).
pub const BAND_COUNT: usize = 10;

/// Number of PEQ bands.
pub const PEQ_BAND_COUNT: usize = 10;

/// Center frequency for each GEQ band (octave-spaced, standard 10-band layout).
const FREQS: [f32; BAND_COUNT] = [
    32.0, 64.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];

/// How often (in samples) the audio thread re-checks the parameter generation.
const RECHECK_INTERVAL: u32 = 256;

// =============================================================================
// Filter types
// =============================================================================

#[derive(Clone, Copy, PartialEq)]
pub enum BandType {
    LowShelf,
    Peaking,
    HighShelf,
    LowPass,
    HighPass,
}

impl BandType {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => BandType::LowShelf,
            2 => BandType::HighShelf,
            3 => BandType::LowPass,
            4 => BandType::HighPass,
            _ => BandType::Peaking,
        }
    }

    /// Map to the u8 filter-type codes used by DspEngine and the frontend.
    pub fn to_u8(self) -> u8 {
        match self {
            BandType::Peaking => 0,
            BandType::LowShelf => 1,
            BandType::HighShelf => 2,
            BandType::LowPass => 3,
            BandType::HighPass => 4,
        }
    }
}

/// Band type for GEQ index — lowest/highest are shelves, rest are peaking.
fn geq_band_type(index: usize) -> BandType {
    match index {
        0 => BandType::LowShelf,
        i if i == BAND_COUNT - 1 => BandType::HighShelf,
        _ => BandType::Peaking,
    }
}

// =============================================================================
// EqParams — shared, lock-free parameter block
// =============================================================================

/// Complete saved track EQ profile. Keeping this typed avoids carrying loose
/// `(enabled, preamp, gains)` tuples through IPC and runtime code.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TrackEqProfile {
    pub(crate) enabled: bool,
    pub(crate) preamp_db: f32,
    pub(crate) gains_db: [f32; BAND_COUNT],
}

impl TrackEqProfile {
    pub(crate) fn new(enabled: bool, preamp_db: f32, gains_db: [f32; BAND_COUNT]) -> Self {
        Self {
            enabled,
            preamp_db,
            gains_db,
        }
    }

    pub(crate) fn from_slice(enabled: bool, preamp_db: f32, gains: &[f32]) -> Self {
        let mut gains_db = [0.0; BAND_COUNT];
        for (slot, gain) in gains_db.iter_mut().zip(gains.iter()) {
            *slot = *gain;
        }
        Self {
            enabled,
            preamp_db,
            gains_db,
        }
    }
}

#[derive(Debug)]
pub struct EqParams {
    global: Option<Arc<EqParams>>,
    track_override: AtomicBool,
    // --- shared ---
    enabled: AtomicBool,
    preamp_db: AtomicU32,
    generation: AtomicU64,

    // --- GEQ (graphic) ---
    gains_db: [AtomicU32; BAND_COUNT],

    // --- PEQ (parametric) ---
    peq_mode: AtomicBool,
    peq_enabled: [AtomicBool; PEQ_BAND_COUNT],
    peq_types: [AtomicU8; PEQ_BAND_COUNT],
    peq_freqs: [AtomicU32; PEQ_BAND_COUNT],
    peq_gains: [AtomicU32; PEQ_BAND_COUNT],
    peq_qs: [AtomicU32; PEQ_BAND_COUNT],

    // --- Oversampling & topology (new) ---
    oversampling: AtomicU8,
    topology: AtomicU8,
}

impl EqParams {
    pub fn new() -> Self {
        EqParams {
            global: None,
            track_override: AtomicBool::new(false),
            enabled: AtomicBool::new(false),
            preamp_db: AtomicU32::new(0f32.to_bits()),
            generation: AtomicU64::new(0),

            gains_db: std::array::from_fn(|_| AtomicU32::new(0f32.to_bits())),

            peq_mode: AtomicBool::new(false),
            peq_enabled: std::array::from_fn(|_| AtomicBool::new(true)),
            peq_types: std::array::from_fn(|_| AtomicU8::new(0)),
            peq_freqs: std::array::from_fn(|_| AtomicU32::new(1000f32.to_bits())),
            peq_gains: std::array::from_fn(|_| AtomicU32::new(0f32.to_bits())),
            peq_qs: std::array::from_fn(|_| AtomicU32::new(1f32.to_bits())),

            oversampling: AtomicU8::new(1), // 1x (off) by default
            topology: AtomicU8::new(0),     // TDF2 by default
        }
    }

    pub(crate) fn for_track(global: Arc<Self>) -> Self {
        Self {
            global: Some(global),
            ..Self::new()
        }
    }

    pub(crate) fn set_track_override(&self, profile: Option<TrackEqProfile>) {
        if let Some(profile) = profile {
            self.write_graphic_fields(profile.enabled, profile.preamp_db, profile.gains_db);
        }
        // Publish the flag before the single generation bump so the audio
        // thread can never observe the new generation with a stale flag (and
        // fall back to the global profile for a block). The release bump
        // orders the field writes and flag store before the reader's acquire.
        self.track_override
            .store(profile.is_some(), Ordering::Release);
        self.generation.fetch_add(1, Ordering::Release);
    }

    fn write_graphic_fields(&self, enabled: bool, preamp_db: f32, gains_db: [f32; BAND_COUNT]) {
        self.enabled.store(enabled, Ordering::Relaxed);
        self.preamp_db.store(
            (quantize_db_f64(preamp_db as f64) as f32).to_bits(),
            Ordering::Relaxed,
        );
        self.peq_mode.store(false, Ordering::Relaxed);
        for (atom, g) in self.gains_db.iter().zip(gains_db.iter()) {
            atom.store(g.to_bits(), Ordering::Relaxed);
        }
    }

    /// Update GEQ parameters and switch to graphic mode.
    pub fn set(&self, enabled: bool, preamp_db: f32, gains_db: [f32; BAND_COUNT]) {
        self.write_graphic_fields(enabled, preamp_db, gains_db);
        self.generation.fetch_add(1, Ordering::Release);
    }

    /// Update PEQ parameters and switch to parametric mode.
    /// `bands`: array of (band_enabled, filter_type_u8, freq_hz, gain_db, q)
    pub fn set_peq(
        &self,
        enabled: bool,
        preamp_db: f32,
        bands: [(bool, u8, f32, f32, f32); PEQ_BAND_COUNT],
    ) {
        self.enabled.store(enabled, Ordering::Relaxed);
        self.preamp_db.store(
            (quantize_db_f64(preamp_db as f64) as f32).to_bits(),
            Ordering::Relaxed,
        );
        self.peq_mode.store(true, Ordering::Relaxed);
        for (i, (ben, ty, freq, gain, q)) in bands.iter().enumerate() {
            self.peq_enabled[i].store(*ben, Ordering::Relaxed);
            self.peq_types[i].store(*ty, Ordering::Relaxed);
            self.peq_freqs[i].store(freq.to_bits(), Ordering::Relaxed);
            self.peq_gains[i].store(gain.to_bits(), Ordering::Relaxed);
            self.peq_qs[i].store(q.to_bits(), Ordering::Relaxed);
        }
        self.generation.fetch_add(1, Ordering::Release);
    }

    /// Set oversampling ratio (1, 2, or 4).
    pub fn set_oversampling(&self, ratio: u8) {
        let ratio = ratio.clamp(1, 4);
        self.oversampling.store(ratio, Ordering::Relaxed);
        self.generation.fetch_add(1, Ordering::Release);
    }

    /// Set topology (0=TDF2, 1=SVF).
    pub fn set_topology(&self, mode: u8) {
        let mode = if mode == 1 { 1 } else { 0 };
        self.topology.store(mode, Ordering::Relaxed);
        self.generation.fetch_add(1, Ordering::Release);
    }

    /// Get current oversampling ratio, inheriting the global setting when unset.
    pub fn get_oversampling(&self) -> u8 {
        match &self.global {
            Some(global) => global.get_oversampling(),
            None => self.oversampling.load(Ordering::Relaxed),
        }
    }

    /// Get current topology mode, inheriting the global setting when unset.
    pub fn get_topology(&self) -> u8 {
        match &self.global {
            Some(global) => global.get_topology(),
            None => self.topology.load(Ordering::Relaxed),
        }
    }

    fn generation(&self) -> (u64, u64) {
        (
            self.generation.load(Ordering::Acquire),
            self.global
                .as_ref()
                .map_or(0, |global| global.generation.load(Ordering::Acquire)),
        )
    }

    pub fn snapshot(&self) -> EqSnapshot {
        if let Some(global) = &self.global
            && !self.track_override.load(Ordering::Acquire)
        {
            return global.snapshot();
        }
        EqSnapshot {
            enabled: self.enabled.load(Ordering::Relaxed),
            preamp_db: f32::from_bits(self.preamp_db.load(Ordering::Relaxed)),
            peq_mode: self.peq_mode.load(Ordering::Relaxed),
            gains_db: std::array::from_fn(|i| {
                f32::from_bits(self.gains_db[i].load(Ordering::Relaxed))
            }),
            peq_bands: std::array::from_fn(|i| PeqBandSnapshot {
                enabled: self.peq_enabled[i].load(Ordering::Relaxed),
                filter_type: self.peq_types[i].load(Ordering::Relaxed),
                freq: f32::from_bits(self.peq_freqs[i].load(Ordering::Relaxed)),
                gain: f32::from_bits(self.peq_gains[i].load(Ordering::Relaxed)),
                q: f32::from_bits(self.peq_qs[i].load(Ordering::Relaxed)),
            }),
            oversampling: self.get_oversampling(),
            topology: self.get_topology(),
        }
    }
}

impl Default for EqParams {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy)]
pub struct PeqBandSnapshot {
    pub enabled: bool,
    pub filter_type: u8,
    pub freq: f32,
    pub gain: f32,
    pub q: f32,
}

#[derive(Clone, Copy)]
pub struct EqSnapshot {
    pub enabled: bool,
    pub preamp_db: f32,
    pub peq_mode: bool,
    pub gains_db: [f32; BAND_COUNT],
    pub peq_bands: [PeqBandSnapshot; PEQ_BAND_COUNT],
    pub oversampling: u8,
    pub topology: u8,
}

#[derive(Clone, Copy)]
struct ResponseCoeffs {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

fn normalize_coeffs(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> ResponseCoeffs {
    ResponseCoeffs {
        b0: b0 / a0,
        b1: b1 / a0,
        b2: b2 / a0,
        a1: a1 / a0,
        a2: a2 / a0,
    }
}

fn peaking_response_coeffs(
    freq: f64,
    gain_db: f64,
    q: f64,
    sample_rate: f64,
) -> Option<ResponseCoeffs> {
    if gain_db.abs() < 0.005 {
        return None;
    }
    let a = 10f64.powf(gain_db / 40.0);
    let w = 2.0 * std::f64::consts::PI * freq / sample_rate;
    let c = w.cos();
    let s = w.sin();
    let alpha = s / (2.0 * q);
    Some(normalize_coeffs(
        1.0 + alpha * a,
        -2.0 * c,
        1.0 - alpha * a,
        1.0 + alpha / a,
        -2.0 * c,
        1.0 - alpha / a,
    ))
}

fn low_shelf_response_coeffs(
    freq: f64,
    gain_db: f64,
    q: f64,
    sample_rate: f64,
) -> Option<ResponseCoeffs> {
    if gain_db.abs() < 0.005 {
        return None;
    }
    let a = 10f64.powf(gain_db / 40.0);
    let w = 2.0 * std::f64::consts::PI * freq / sample_rate;
    let c = w.cos();
    let s = w.sin();
    let alpha = s / (2.0 * q);
    let t = 2.0 * a.sqrt() * alpha;
    Some(normalize_coeffs(
        a * ((a + 1.0) - (a - 1.0) * c + t),
        2.0 * a * ((a - 1.0) - (a + 1.0) * c),
        a * ((a + 1.0) - (a - 1.0) * c - t),
        (a + 1.0) + (a - 1.0) * c + t,
        -2.0 * ((a - 1.0) + (a + 1.0) * c),
        (a + 1.0) + (a - 1.0) * c - t,
    ))
}

fn high_shelf_response_coeffs(
    freq: f64,
    gain_db: f64,
    q: f64,
    sample_rate: f64,
) -> Option<ResponseCoeffs> {
    if gain_db.abs() < 0.005 {
        return None;
    }
    let a = 10f64.powf(gain_db / 40.0);
    let w = 2.0 * std::f64::consts::PI * freq / sample_rate;
    let c = w.cos();
    let s = w.sin();
    let alpha = s / (2.0 * q);
    let t = 2.0 * a.sqrt() * alpha;
    Some(normalize_coeffs(
        a * ((a + 1.0) + (a - 1.0) * c + t),
        -2.0 * a * ((a - 1.0) + (a + 1.0) * c),
        a * ((a + 1.0) + (a - 1.0) * c - t),
        (a + 1.0) - (a - 1.0) * c + t,
        2.0 * ((a - 1.0) - (a + 1.0) * c),
        (a + 1.0) - (a - 1.0) * c - t,
    ))
}

fn low_pass_response_coeffs(freq: f64, q: f64, sample_rate: f64) -> ResponseCoeffs {
    let w = 2.0 * std::f64::consts::PI * freq / sample_rate;
    let c = w.cos();
    let s = w.sin();
    let alpha = s / (2.0 * q);
    let a0 = 1.0 + alpha;
    ResponseCoeffs {
        b0: (1.0 - c) / 2.0 / a0,
        b1: (1.0 - c) / a0,
        b2: (1.0 - c) / 2.0 / a0,
        a1: -2.0 * c / a0,
        a2: (1.0 - alpha) / a0,
    }
}

fn high_pass_response_coeffs(freq: f64, q: f64, sample_rate: f64) -> ResponseCoeffs {
    let w = 2.0 * std::f64::consts::PI * freq / sample_rate;
    let c = w.cos();
    let s = w.sin();
    let alpha = s / (2.0 * q);
    let a0 = 1.0 + alpha;
    ResponseCoeffs {
        b0: (1.0 + c) / 2.0 / a0,
        b1: -(1.0 + c) / a0,
        b2: (1.0 + c) / 2.0 / a0,
        a1: -2.0 * c / a0,
        a2: (1.0 - alpha) / a0,
    }
}

fn response_coeffs_for_band(band: &BandConfig, sample_rate: f64) -> Option<ResponseCoeffs> {
    if !band.enabled {
        return None;
    }
    let nyquist = sample_rate * 0.5;
    let freq = band.freq.clamp(1.0, nyquist - 1.0);
    let q = band.q.max(0.01);
    match BandType::from_u8(band.filter_type) {
        BandType::LowShelf => low_shelf_response_coeffs(freq, band.gain_db, q, sample_rate),
        BandType::HighShelf => high_shelf_response_coeffs(freq, band.gain_db, q, sample_rate),
        BandType::LowPass => Some(low_pass_response_coeffs(freq, q, sample_rate)),
        BandType::HighPass => Some(high_pass_response_coeffs(freq, q, sample_rate)),
        BandType::Peaking => peaking_response_coeffs(freq, band.gain_db, q, sample_rate),
    }
}

pub fn graphic_band_configs(gains_db: &[f32; BAND_COUNT]) -> Vec<BandConfig> {
    (0..BAND_COUNT)
        .map(|i| {
            let kind = geq_band_type(i);
            let q = match kind {
                BandType::Peaking => std::f64::consts::SQRT_2,
                _ => std::f64::consts::FRAC_1_SQRT_2,
            };
            BandConfig {
                enabled: true,
                filter_type: kind.to_u8(),
                freq: FREQS[i] as f64,
                gain_db: gains_db[i] as f64,
                q,
            }
        })
        .collect()
}

pub fn response_db_at(bands: &[BandConfig], freq_hz: f64, preamp_db: f64, sample_rate: f64) -> f64 {
    let sample_rate = sample_rate.max(1.0);
    let freq_hz = freq_hz.clamp(1.0, sample_rate * 0.5 - 1.0);
    let wf = 2.0 * std::f64::consts::PI * freq_hz / sample_rate;
    let cos1 = wf.cos();
    let cos2 = (2.0 * wf).cos();
    let sin1 = wf.sin();
    let sin2 = (2.0 * wf).sin();
    let mut db = preamp_db;

    for band in bands {
        let Some(coeffs) = response_coeffs_for_band(band, sample_rate) else {
            continue;
        };
        let nr = coeffs.b0 + coeffs.b1 * cos1 + coeffs.b2 * cos2;
        let ni = -(coeffs.b1 * sin1 + coeffs.b2 * sin2);
        let dr = 1.0 + coeffs.a1 * cos1 + coeffs.a2 * cos2;
        let di = -(coeffs.a1 * sin1 + coeffs.a2 * sin2);
        let mag2 = (nr * nr + ni * ni) / (dr * dr + di * di).max(1e-30);
        db += 10.0 * mag2.max(1e-30).log10();
    }

    db
}

// =============================================================================
// EqSource — rodio Source adapter that applies the EQ via DspEngine
// =============================================================================

pub struct EqSource<S> {
    inner: S,
    params: Arc<EqParams>,
    channels: usize,
    dsp: DspEngine,
    current_channel: usize,
    enabled: bool,
    last_generation: (u64, u64),
    counter: u32,

    // Frame buffers for the oversampled block pipeline: one interleaved input
    // frame at a time enters the DSP engine, one processed frame is drained.
    frame_in: Vec<f64>,
    frame_out: Vec<f64>,
    frame_out_pos: usize,
    input_finished: bool,
}

impl<S> EqSource<S>
where
    S: Source<Item = f32>,
{
    pub fn new(inner: S, params: Arc<EqParams>) -> Self {
        let channels = inner.channels().get().max(1) as usize;
        let sample_rate = inner.sample_rate().get() as f64;

        let oversampling = params.get_oversampling();
        let topology = Topology::from_u8(params.get_topology());

        let mut src = EqSource {
            inner,
            params,
            channels,
            dsp: DspEngine::new(channels, sample_rate, oversampling, topology),
            current_channel: 0,
            enabled: false,
            last_generation: (0, 0),
            counter: RECHECK_INTERVAL,
            frame_in: vec![0.0; channels],
            frame_out: vec![0.0; channels],
            frame_out_pos: channels,
            input_finished: false,
        };
        src.recompute();
        src
    }

    fn recompute(&mut self) {
        let observed_generation = self.params.generation();
        let snap = self.params.snapshot();
        self.enabled = snap.enabled;

        // Sync oversampling & topology from EqParams before rebuilding filters
        // so they are created for the active internal sample rate.
        self.dsp.set_oversampling(snap.oversampling);
        self.dsp.set_topology(Topology::from_u8(snap.topology));
        if snap.enabled {
            self.dsp.set_preamp_db(snap.preamp_db as f64);
            let bands: Vec<BandConfig> = if snap.peq_mode {
                // PEQ path
                snap.peq_bands
                    .iter()
                    .map(|b| BandConfig {
                        enabled: b.enabled,
                        filter_type: if b.enabled { b.filter_type } else { 0 },
                        freq: b.freq as f64,
                        gain_db: b.gain as f64,
                        q: b.q.max(0.01) as f64,
                    })
                    .collect()
            } else {
                // GEQ path
                (0..BAND_COUNT)
                    .map(|i| {
                        let kind = geq_band_type(i);
                        let q = match kind {
                            BandType::Peaking => std::f64::consts::SQRT_2,
                            _ => std::f64::consts::FRAC_1_SQRT_2,
                        };
                        BandConfig {
                            enabled: true,
                            filter_type: kind.to_u8(),
                            freq: FREQS[i] as f64,
                            gain_db: snap.gains_db[i] as f64,
                            q,
                        }
                    })
                    .collect()
            };
            self.dsp.recompute(&bands);
        } else {
            // Keep the oversampled pipeline continuous with unity processing
            // when the EQ is bypassed, and avoid retaining old filter state.
            self.dsp.set_preamp_db(0.0);
            self.dsp.recompute(&[]);
        }

        self.last_generation = observed_generation;
    }
}

impl<S> Iterator for EqSource<S>
where
    S: Source<Item = f32>,
{
    type Item = f32;

    #[inline]
    fn next(&mut self) -> Option<f32> {
        // Drain a prepared output frame sample-by-sample.
        if self.frame_out_pos < self.channels {
            let sample = self.frame_out[self.frame_out_pos] as f32;
            self.frame_out_pos += 1;
            return Some(sample);
        }

        if self.counter >= RECHECK_INTERVAL && self.current_channel == 0 {
            self.counter = 0;
            if self.params.generation() != self.last_generation {
                self.recompute();
            }
        }

        if !self.dsp.is_oversampling() {
            let sample = self.inner.next()?;
            self.counter += 1;

            // Keep channel accounting aligned even while EQ is disabled.
            let ch = self.current_channel;
            self.current_channel += 1;
            if self.current_channel >= self.channels {
                self.current_channel = 0;
            }

            if !self.enabled {
                return Some(sample);
            }

            // Per-sample processing via DspEngine (zero-allocation hot path)
            let processed = self.dsp.process_sample(ch, sample as f64);
            return Some(processed as f32);
        }

        // Oversampled block pipeline. This also runs when EQ is bypassed with
        // unity processing so toggling enabled cannot orphan buffered samples.
        loop {
            if self.dsp.next_output_frame(&mut self.frame_out) {
                self.counter += 1;
                self.frame_out_pos = 1;
                return Some(self.frame_out[0] as f32);
            }
            if !self.input_finished {
                let mut full_frame = true;
                for ch in 0..self.channels {
                    match self.inner.next() {
                        Some(sample) => self.frame_in[ch] = sample as f64,
                        None => {
                            full_frame = false;
                            break;
                        }
                    }
                }
                if full_frame {
                    self.dsp.push_frame(&self.frame_in);
                } else {
                    self.input_finished = true;
                    self.dsp.finish_input();
                }
            } else if !self.dsp.flush_step() {
                return None;
            }
        }
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl<S> Source for EqSource<S>
where
    S: Source<Item = f32>,
{
    #[inline]
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }

    #[inline]
    fn channels(&self) -> rodio::ChannelCount {
        self.inner.channels()
    }

    #[inline]
    fn sample_rate(&self) -> rodio::SampleRate {
        self.inner.sample_rate()
    }

    #[inline]
    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }

    #[inline]
    fn try_seek(&mut self, pos: Duration) -> Result<(), rodio::source::SeekError> {
        let res = self.inner.try_seek(pos);
        if res.is_ok() {
            self.current_channel = 0;
            self.frame_in.fill(0.0);
            self.frame_out.fill(0.0);
            self.frame_out_pos = self.channels;
            self.input_finished = false;
            self.dsp.flush_buffers();
        }
        res
    }
}

// =============================================================================
// Helper: pre-compute `recommended_preamp_db` from current bands
// =============================================================================

/// Compute the recommended preamp gain (in dB) to avoid post-EQ clipping.
/// Delegates to math-iir-fir's `peq_preamp_gain` if available, otherwise
/// falls back to a simple heuristic.
pub fn recommended_preamp_gain(bands: &[BandConfig], sample_rate: f64) -> f64 {
    // Use the crate's built-in preamp gain computation.
    // It analyzes the combined frequency response and suggests a safe
    // negative gain to prevent clipping.
    let peq: math_audio_iir_fir::Peq<f64> = bands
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
                b.freq,
                sample_rate.max(1.0),
                b.q.max(0.01),
                b.gain_db,
            );
            (1.0f64, bq)
        })
        .collect();
    math_audio_iir_fir::peq_preamp_gain(&peq)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod live_tests;
