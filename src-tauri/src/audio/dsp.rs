// =============================================================================
// audio/dsp.rs — Audiophile-grade DSP engine (TDF2 biquads, SVF, oversampling)
// =============================================================================
//
// This module replaces the hand-rolled BiquadFilter in eq.rs with a proper
// DSP engine using:
//
//   - `math_audio_iir_fir::Biquad` — TDF2 biquads with f64 precision
//   - `math_audio_iir_fir::SvfFilter` — ZDF (TPT) state-variable filter
//   - `rubato` — high-quality sinc resampler for oversampling
//
// The engine supports sample-by-sample processing when oversampling is off,
// and block-based processing when oversampling is active.
// =============================================================================

use math_audio_iir_fir::{Biquad, BiquadFilterType, SvfFilter, SvfFilterType};
use rubato::{
    Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};

// ── Block size for oversampled processing (input frames per channel) ─────────
const OVERSAMPLED_BLOCK_SIZE: usize = 256;

/// Most bands an update can hold back while the preamp falls.
pub(crate) const MAX_BANDS: usize = 10;

// Apple Music stores EQ gains in centi-dB steps. Keep the runtime preamp on
// the same grid, then apply a small zero-latency safety knee at the output.
const DB_STEP: f64 = 0.01;
const LIMITER_THRESHOLD: f64 = 0.98;
const LIMITER_CEILING: f64 = 0.999;

/// Round a dB value to the centi-dB precision used by Music's EQ preset data.
pub(crate) fn quantize_db_f64(db: f64) -> f64 {
    if db.is_finite() {
        (db / DB_STEP).round() * DB_STEP
    } else {
        0.0
    }
}

/// Apply a conservative, zero-latency soft peak ceiling.
///
/// Apple does not document Music's private output stage, so this deliberately
/// simple knee only touches peaks above -0.17 dBFS and never exceeds -0.01 dBFS.
// ponytail: fixed zero-latency knee; replace with measured attack/release only
// if A/B testing proves Apple's limiter is dynamic.
#[inline]
fn limit_peak(sample: f64) -> f64 {
    let magnitude = sample.abs();
    if magnitude <= LIMITER_THRESHOLD {
        return sample;
    }

    let knee = LIMITER_CEILING - LIMITER_THRESHOLD;
    let excess = magnitude - LIMITER_THRESHOLD;
    let limited = LIMITER_THRESHOLD + knee * excess / (excess + knee);
    sample.signum() * limited.min(LIMITER_CEILING)
}

// ── Topology ─────────────────────────────────────────────────────────────────

/// Filter bank topology.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Topology {
    /// Transposed Direct Form 2 (standard biquad).
    /// Good general-purpose choice; recommended default.
    Tdf2 = 0,
    /// Zero-Delay Feedback State Variable Filter (TPT).
    /// Artifact-free parameter changes; useful for high-Q peaks (Q > 10).
    Svf = 1,
}

impl Topology {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Topology::Svf,
            _ => Topology::Tdf2,
        }
    }
}

// ── Filter type mapping ──────────────────────────────────────────────────────

/// Internal band filter type used by the DSP engine and frontend codes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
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

    pub(crate) fn to_biquad_filter_type(self) -> BiquadFilterType {
        match self {
            BandType::LowShelf => BiquadFilterType::Lowshelf,
            BandType::HighShelf => BiquadFilterType::Highshelf,
            BandType::LowPass => BiquadFilterType::Lowpass,
            BandType::HighPass => BiquadFilterType::Highpass,
            BandType::Peaking => BiquadFilterType::Peak,
        }
    }

    fn to_svf_filter_type(self) -> SvfFilterType {
        match self {
            BandType::LowShelf => SvfFilterType::Lowshelf,
            BandType::HighShelf => SvfFilterType::Highshelf,
            BandType::LowPass => SvfFilterType::Lowpass,
            BandType::HighPass => SvfFilterType::Highpass,
            BandType::Peaking => SvfFilterType::Peak,
        }
    }
}

// ── Per-band filter state ────────────────────────────────────────────────────

/// Holds one filter's runtime state per band per channel.
enum FilterState {
    /// TDF2 biquad.
    Biquad(Biquad<f64>),
    /// ZDF state-variable filter.
    Svf(SvfFilter<f64>),
}

impl FilterState {
    /// Create a new filter state based on topology.
    fn new(topology: Topology, band: &BandConfig, sample_rate: f64) -> Self {
        let kind = BandType::from_u8(band.filter_type);
        let (freq, gain_db, q) = (band.freq, band.gain_db, band.q.max(0.01));
        match topology {
            Topology::Tdf2 => {
                let mut bq =
                    Biquad::new(kind.to_biquad_filter_type(), freq, sample_rate, q, gain_db);
                bq.use_tdf2 = true;
                FilterState::Biquad(bq)
            }
            Topology::Svf => FilterState::Svf(SvfFilter::new(
                kind.to_svf_filter_type(),
                freq,
                sample_rate,
                q,
                gain_db,
            )),
        }
    }

    /// Retune a running filter to `band`, keeping its delay state so the output
    /// stays continuous. Returns false, leaving the filter untouched, when it
    /// must be replaced by a clean one instead: the topology, filter type or
    /// sample rate differs, or the change would make the old state louder than a
    /// clean start.
    fn retune(&mut self, topology: Topology, band: &BandConfig, sample_rate: f64) -> bool {
        let kind = BandType::from_u8(band.filter_type);
        let (freq, gain_db, q) = (band.freq, band.gain_db, band.q.max(0.01));
        // Stale TDF2 state overshoots by up to 20 dB on multi-octave jumps
        // (presets, GEQ/PEQ switches).
        let within_octave = |old: f64| freq >= old * 0.5 && freq <= old * 2.0;
        match (self, topology) {
            (FilterState::Biquad(b), Topology::Tdf2) => {
                let filter_type = kind.to_biquad_filter_type();
                // A narrower band rings longer on the same state, so a large Q
                // increase turns it into a thump.
                let q_jump = q > b.q * 2.0;
                if b.filter_type != filter_type
                    || b.srate != sample_rate
                    || !within_octave(b.freq)
                    || q_jump
                {
                    return false;
                }
                b.update_params(filter_type, freq, sample_rate, q, gain_db);
                true
            }
            (FilterState::Svf(s), Topology::Svf) => {
                let filter_type = kind.to_svf_filter_type();
                // Peak and low-shelf gain scales the output mix directly, so it
                // steps by the gain delta. A clean start passes the input
                // through and steps by the old gain: use it when that is
                // smaller (it is silent when leaving 0 dB). A clean high shelf
                // instead starts with the new gain on the whole signal, so it
                // clicks even when leaving 0 dB and must keep its state.
                let clean_start_passes_input =
                    matches!(kind, BandType::Peaking | BandType::LowShelf);
                let clean_start_steps_less =
                    clean_start_passes_input && (gain_db - s.gain_db).abs() > s.gain_db.abs();
                // The mix scales the stored band-pass state by 1/Q, so lowering
                // Q amplifies it by old Q / new Q. Up to 2x that still steps
                // less than a clean start.
                let q_drop = q < s.q * 0.5;
                if s.filter_type != filter_type
                    || s.sample_rate != sample_rate
                    || !within_octave(s.freq)
                    || clean_start_steps_less
                    || q_drop
                {
                    return false;
                }
                s.update_params(filter_type, freq, sample_rate, q, gain_db);
                true
            }
            _ => false,
        }
    }

    /// Process one sample (f64).
    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        match self {
            FilterState::Biquad(b) => b.process(x),
            FilterState::Svf(s) => s.process(x),
        }
    }

    /// Clear filter delay state so a seek cannot leak pre-seek ringing.
    #[inline]
    fn reset(&mut self) {
        match self {
            FilterState::Biquad(b) => b.reset(),
            FilterState::Svf(s) => s.reset(),
        }
    }
}

// ── Band configuration (snapshot of one PEQ/GEQ band) ────────────────────────

/// Snapshot of one EQ band's configuration.
#[derive(Clone)]
pub struct BandConfig {
    pub enabled: bool,
    pub filter_type: u8,
    pub freq: f64,
    pub gain_db: f64,
    pub q: f64,
}

/// Bands waiting for a falling preamp, stored inline so that holding them back
/// never allocates on the audio thread.
struct PendingBands {
    bands: [BandConfig; MAX_BANDS],
    len: usize,
}

impl PendingBands {
    /// Returns `None` when there are more than `MAX_BANDS` bands.
    fn new(bands: &[BandConfig]) -> Option<Self> {
        const UNUSED: BandConfig = BandConfig {
            enabled: false,
            filter_type: 0,
            freq: 1000.0,
            gain_db: 0.0,
            q: 1.0,
        };
        let mut pending = Self {
            bands: [UNUSED; MAX_BANDS],
            len: bands.len(),
        };
        pending
            .bands
            .get_mut(..bands.len())?
            .clone_from_slice(bands);
        Some(pending)
    }
}

// ── Preamp ramp ──────────────────────────────────────────────────────────────

/// Seconds taken to glide to a new preamp gain; a hard step is a click.
const PREAMP_RAMP_SECS: f64 = 0.005;

/// Linear gain that glides to its target. Settles exactly on the target.
struct GainRamp {
    current: f64,
    target: f64,
    step: f64,
    frames_left: u32,
}

impl GainRamp {
    fn new(gain: f64) -> Self {
        Self {
            current: gain,
            target: gain,
            step: 0.0,
            frames_left: 0,
        }
    }

    fn set_target(&mut self, target: f64, frames: u32) {
        // EQ updates resend an unchanged preamp; do not restart the glide.
        if target != self.target {
            self.target = target;
            self.frames_left = frames.max(1);
            self.step = (target - self.current) / self.frames_left as f64;
        }
    }

    /// Advance by one frame. Call once per frame, not once per channel.
    #[inline]
    fn advance(&mut self) {
        if self.frames_left > 0 {
            self.frames_left -= 1;
            self.current = if self.frames_left == 0 {
                self.target
            } else {
                self.current + self.step
            };
        }
    }

    fn is_falling(&self) -> bool {
        self.target < self.current
    }

    fn finish(&mut self) {
        self.current = self.target;
        self.frames_left = 0;
    }
}

// ── DspEngine ────────────────────────────────────────────────────────────────

/// The core DSP engine for equalization.
///
/// Manages per-channel filter banks, oversampling via rubato, and topology
/// switching between TDF2 and SVF.
pub struct DspEngine {
    /// Number of audio channels.
    channels: usize,
    /// Sample rate in Hz.
    sample_rate: f64,
    /// Oversampling factor (1, 2, or 4). 1 = off.
    oversampling: u8,
    /// Filter topology.
    topology: Topology,
    /// Per-channel filter banks with one slot per band. Disabled bands hold
    /// `None` (true bypass) so toggling one never shifts its neighbours.
    filters: Vec<Vec<Option<FilterState>>>,
    /// Linear pre-amp gain applied before the filter bank.
    preamp: GainRamp,
    /// Latest bands, held back until the falling preamp has made room for them.
    pending_bands: Option<PendingBands>,

    // ── Oversampling pipeline (only used when oversampling > 1) ──
    /// Upsamplers, one per channel.
    upsamplers: Vec<SincFixedIn<f64>>,
    /// Downsamplers, one per channel.
    downsamplers: Vec<SincFixedIn<f64>>,
    /// Input accumulation block: `[channel][frame]` at the source rate.
    block_input: Vec<Vec<f64>>,
    /// Current write position in `block_input` (in frames).
    block_input_pos: usize,
    /// Most recent source frame, held while flushing the final partial block.
    last_frame: Vec<f64>,
    /// Filtered upsampled frames waiting to be consumed by the downsamplers.
    up_fifo: Vec<Vec<f64>>,
    up_fifo_len: usize,
    /// Source-rate output frames ready for `EqSource`.
    output_fifo: Vec<Vec<f64>>,
    output_fifo_head: usize,
    output_fifo_len: usize,
    /// Scratch buffers reused by every block, no per-block allocation.
    up_scratch: Vec<Vec<f64>>,
    down_scratch: Vec<Vec<f64>>,
    /// Input frames required by one downsampler call.
    down_chunk: usize,
    /// Counters used to drain the final partial block without changing length.
    input_frames_pushed: u64,
    output_frames_produced: u64,
    output_frames_emitted: u64,
    input_finished: bool,
}

impl DspEngine {
    /// Create a new DSP engine.
    pub fn new(channels: usize, sample_rate: f64, oversampling: u8, topology: Topology) -> Self {
        let mut engine = DspEngine {
            channels,
            sample_rate,
            oversampling: oversampling.clamp(1, 4),
            topology,
            filters: Vec::new(),
            preamp: GainRamp::new(1.0),
            pending_bands: None,
            upsamplers: Vec::new(),
            downsamplers: Vec::new(),
            block_input: Vec::new(),
            block_input_pos: 0,
            last_frame: Vec::new(),
            up_fifo: Vec::new(),
            up_fifo_len: 0,
            output_fifo: Vec::new(),
            output_fifo_head: 0,
            output_fifo_len: 0,
            up_scratch: Vec::new(),
            down_scratch: Vec::new(),
            down_chunk: 0,
            input_frames_pushed: 0,
            output_frames_produced: 0,
            output_frames_emitted: 0,
            input_finished: false,
        };
        engine.rebuild_resamplers_or_fallback();
        engine
    }

    // ── Configuration ────────────────────────────────────────────────────────

    /// Set or update sample rate. Rebuilds resamplers if needed.
    pub fn set_sample_rate(&mut self, sr: f64) {
        if (self.sample_rate - sr).abs() < 0.5 {
            return;
        }
        self.sample_rate = sr;
        self.rebuild_resamplers_or_fallback();
        self.flush_buffers();
    }

    /// Set the number of channels. Rebuilds filter banks and resamplers.
    pub fn set_channels(&mut self, ch: usize) {
        if self.channels == ch {
            return;
        }
        self.channels = ch;
        self.update_filters(0, &[]); // identity filters
        self.rebuild_resamplers_or_fallback();
        self.flush_buffers();
    }

    /// Set oversampling ratio (1, 2, or 4). Rebuilds resamplers and returns
    /// true when the ratio changed.
    pub fn set_oversampling(&mut self, ratio: u8) -> bool {
        let ratio = ratio.clamp(1, 4);
        if self.oversampling == ratio {
            return false;
        }
        self.oversampling = ratio;
        self.rebuild_resamplers_or_fallback();
        // Clear any buffered data when changing oversampling.
        self.flush_buffers();
        true
    }

    /// Set topology (TDF2 or SVF). The next `recompute()` call will rebuild
    /// filter banks with the new topology. No immediate change — this avoids
    /// audible artifacts from rebuilding coefficients mid-stream.
    pub fn set_topology(&mut self, topology: Topology) {
        self.topology = topology;
    }

    /// Set preamp gain in dB. Playback glides to it over a few milliseconds.
    pub fn set_preamp_db(&mut self, db: f64) {
        let frames = (self.filter_sample_rate() * PREAMP_RAMP_SECS) as u32;
        self.preamp
            .set_target(10f64.powf(quantize_db_f64(db) / 20.0), frames);
    }

    /// Recompute filter coefficients from band configurations.
    /// Call this when EQ parameters change. Running filters are retuned in
    /// place where possible, so live changes stay continuous and do not allocate.
    ///
    /// Set the preamp first: while it is falling, the bands wait for it to
    /// land, so a boost never plays before the cut that makes room for it.
    pub fn recompute(&mut self, bands: &[BandConfig]) {
        self.pending_bands = if self.preamp.is_falling() {
            PendingBands::new(bands)
        } else {
            None
        };
        if self.pending_bands.is_none() {
            self.update_filters(self.channels, bands);
        }
    }

    fn apply_pending_bands(&mut self) {
        if let Some(pending) = self.pending_bands.take() {
            self.update_filters(self.channels, &pending.bands[..pending.len]);
        }
    }

    /// Advance the preamp glide by one frame at the filter rate.
    #[inline]
    fn begin_frame(&mut self) {
        self.preamp.advance();
        if self.pending_bands.is_some() && !self.preamp.is_falling() {
            self.apply_pending_bands();
        }
    }

    // ── Processing ───────────────────────────────────────────────────────────

    /// Process a single sample for a given channel (zero-allocation hot path).
    /// Used when oversampling is 1 (direct mode).
    #[inline]
    pub fn process_sample(&mut self, channel: usize, sample: f64) -> f64 {
        if channel == 0 {
            self.begin_frame();
        }
        let mut y = sample * self.preamp.current;
        if channel < self.filters.len() {
            for filter in self.filters[channel].iter_mut().flatten() {
                y = filter.process(y);
            }
        }
        limit_peak(y)
    }

    /// Return true when the engine is configured for oversampled block processing.
    #[inline]
    pub fn is_oversampling(&self) -> bool {
        self.oversampling > 1
    }

    /// Buffer one source-rate frame for the oversampled pipeline.
    pub fn push_frame(&mut self, frame: &[f64]) {
        if self.oversampling <= 1
            || self.channels == 0
            || self.block_input.len() < self.channels
            || self.block_input_pos >= OVERSAMPLED_BLOCK_SIZE
        {
            return;
        }
        for ch in 0..self.channels {
            let sample = frame.get(ch).copied().unwrap_or(0.0);
            self.block_input[ch][self.block_input_pos] = sample;
            if ch < self.last_frame.len() {
                self.last_frame[ch] = sample;
            }
        }
        self.block_input_pos += 1;
        self.input_frames_pushed += 1;
        if self.block_input_pos == OVERSAMPLED_BLOCK_SIZE {
            self.block_input_pos = 0;
            let _ = self.process_input_block();
        }
    }

    /// Mark the end of the source stream and process any partial block.
    pub fn finish_input(&mut self) {
        if self.oversampling <= 1 || self.input_finished {
            return;
        }
        if self.block_input_pos > 0 {
            let filled = self.block_input_pos;
            // Hold the last real frame instead of jumping to silence so the
            // sinc resampler does not smear an artificial EOF discontinuity
            // into the final output samples.
            for (ch, buf) in self.block_input.iter_mut().enumerate() {
                let held = self.last_frame.get(ch).copied().unwrap_or(0.0);
                buf[filled..OVERSAMPLED_BLOCK_SIZE].fill(held);
            }
            self.block_input_pos = 0;
            let _ = self.process_input_block();
        }
        self.input_finished = true;
    }

    /// Feed one held-sample block to flush tail frames after `finish_input()`.
    /// Returns false once enough source-rate frames have been produced.
    pub fn flush_step(&mut self) -> bool {
        if self.oversampling <= 1
            || !self.input_finished
            || self.output_frames_produced >= self.input_frames_pushed
        {
            return false;
        }
        for (ch, buf) in self.block_input.iter_mut().enumerate() {
            let held = self.last_frame.get(ch).copied().unwrap_or(0.0);
            buf.fill(held);
        }
        self.block_input_pos = 0;
        self.process_input_block()
    }

    /// Pop one source-rate output frame from the FIFO.
    pub fn next_output_frame(&mut self, output: &mut [f64]) -> bool {
        if self.output_fifo_len == 0 || self.output_frames_emitted >= self.input_frames_pushed {
            return false;
        }
        let head = self.output_fifo_head;
        for (ch, out) in output.iter_mut().enumerate() {
            *out = self
                .output_fifo
                .get(ch)
                .and_then(|buf| buf.get(head))
                .copied()
                .unwrap_or(0.0);
        }
        self.output_fifo_head += 1;
        self.output_fifo_len -= 1;
        if self.output_fifo_len == 0 {
            self.output_fifo_head = 0;
        }
        self.output_frames_emitted += 1;
        true
    }

    /// Process one buffered source-rate input block through the full pipeline.
    fn process_input_block(&mut self) -> bool {
        if self.oversampling <= 1
            || self.upsamplers.len() < self.channels
            || self.downsamplers.len() < self.channels
            || self.block_input.len() < self.channels
        {
            return false;
        }
        let n = OVERSAMPLED_BLOCK_SIZE;
        let channels = self.channels;

        // 1. Upsample each channel into the scratch buffer.
        let mut up_n = 0;
        {
            let Self {
                upsamplers,
                block_input,
                up_scratch,
                ..
            } = self;
            for ch in 0..channels {
                let Some(upsampler) = upsamplers.get_mut(ch) else {
                    return false;
                };
                let Some(input) = block_input.get(ch) else {
                    return false;
                };
                let Some(output) = up_scratch.get_mut(ch) else {
                    return false;
                };
                match upsampler.process_into_buffer(
                    &[&input[..n]],
                    &mut [output.as_mut_slice()],
                    None,
                ) {
                    Ok((_, written)) => {
                        if ch == 0 {
                            up_n = written;
                        }
                    }
                    Err(_) => return false,
                }
            }
        }
        up_n = up_n.min(self.up_scratch.first().map_or(0, Vec::len));

        // 2. Apply preamp + filters at the oversampled rate.
        for sample_idx in 0..up_n {
            self.begin_frame();
            let gain = self.preamp.current;
            for ch in 0..channels {
                let Some(samples) = self.up_scratch.get_mut(ch) else {
                    continue;
                };
                let Some(sample) = samples.get_mut(sample_idx) else {
                    continue;
                };
                let mut y = *sample * gain;
                if let Some(bank) = self.filters.get_mut(ch) {
                    for filter in bank.iter_mut().flatten() {
                        y = filter.process(y);
                    }
                }
                *sample = limit_peak(y);
            }
        }

        // 3. Queue filtered upsampled frames for downsampling.
        self.append_up_fifo(up_n);

        // 4. Downsample in fixed-size chunks and enqueue latency-compensated output.
        let down_chunk = self.down_chunk;
        while self.up_fifo_len >= down_chunk && down_chunk > 0 {
            let mut down_n = 0;
            {
                let Self {
                    downsamplers,
                    up_fifo,
                    down_scratch,
                    ..
                } = self;
                for ch in 0..channels {
                    let Some(downsampler) = downsamplers.get_mut(ch) else {
                        return false;
                    };
                    let Some(input) = up_fifo.get(ch) else {
                        return false;
                    };
                    let Some(output) = down_scratch.get_mut(ch) else {
                        return false;
                    };
                    let max_out = downsampler.output_frames_next().min(output.len());
                    match downsampler.process_into_buffer(
                        &[&input[..down_chunk]],
                        &mut [&mut output[..max_out]],
                        None,
                    ) {
                        Ok((_, written)) => {
                            if ch == 0 {
                                down_n = written;
                            }
                        }
                        Err(_) => return false,
                    }
                }
            }
            down_n = down_n.min(self.down_scratch.first().map_or(0, Vec::len));

            let up_len = self.up_fifo_len;
            for buf in &mut self.up_fifo {
                buf.copy_within(down_chunk..up_len, 0);
            }
            self.up_fifo_len -= down_chunk;

            let frames_to_push = down_n;
            if frames_to_push == 0 {
                continue;
            }
            self.ensure_output_space(frames_to_push);
            let start = self.output_fifo_head + self.output_fifo_len;
            for ch in 0..channels {
                let Some(source) = self.down_scratch.get(ch) else {
                    continue;
                };
                let Some(destination) = self.output_fifo.get_mut(ch) else {
                    continue;
                };
                for frame_idx in 0..frames_to_push {
                    destination[start + frame_idx] = limit_peak(source[frame_idx]);
                }
            }
            self.output_fifo_len += frames_to_push;
            self.output_frames_produced += frames_to_push as u64;
        }
        true
    }

    fn append_up_fifo(&mut self, frames: usize) {
        if frames == 0 || self.up_fifo.len() < self.channels {
            return;
        }
        let up_len = self.up_fifo_len;
        let needed = up_len + frames;
        let capacity = self.up_fifo.first().map_or(0, Vec::len);
        if needed > capacity {
            for buf in &mut self.up_fifo {
                buf.resize(needed, 0.0);
            }
        }
        for ch in 0..self.channels {
            let Some(source) = self.up_scratch.get(ch) else {
                continue;
            };
            let Some(destination) = self.up_fifo.get_mut(ch) else {
                continue;
            };
            destination[up_len..needed].copy_from_slice(&source[..frames]);
        }
        self.up_fifo_len = needed;
    }

    fn ensure_output_space(&mut self, extra: usize) {
        if self.output_fifo.len() < self.channels {
            return;
        }
        let capacity = self.output_fifo.first().map_or(0, Vec::len);
        let needed = self.output_fifo_head + self.output_fifo_len + extra;
        if needed <= capacity {
            return;
        }
        if self.output_fifo_head > 0 {
            let start = self.output_fifo_head;
            let end = start + self.output_fifo_len;
            for buf in &mut self.output_fifo {
                buf.copy_within(start..end, 0);
            }
            self.output_fifo_head = 0;
            if self.output_fifo_len + extra <= capacity {
                return;
            }
        }
        let new_capacity = (self.output_fifo_len + extra)
            .max(capacity.saturating_mul(2))
            .max(OVERSAMPLED_BLOCK_SIZE);
        for buf in &mut self.output_fifo {
            buf.resize(new_capacity, 0.0);
        }
    }

    fn reset_pipeline_state(&mut self) {
        self.block_input_pos = 0;
        for buf in &mut self.block_input {
            buf.fill(0.0);
        }
        self.last_frame.fill(0.0);
        self.up_fifo_len = 0;
        self.output_fifo_head = 0;
        self.output_fifo_len = 0;
        self.input_frames_pushed = 0;
        self.output_frames_produced = 0;
        self.output_frames_emitted = 0;
        self.input_finished = false;
    }

    /// Flush internal buffers and filter state (e.g., after seeking). The latest
    /// preamp and bands are in force afterwards, with nothing left to glide.
    pub fn flush_buffers(&mut self) {
        self.preamp.finish();
        self.apply_pending_bands();
        self.reset_pipeline_state();
        for resampler in self.upsamplers.iter_mut() {
            resampler.reset();
        }
        for resampler in self.downsamplers.iter_mut() {
            resampler.reset();
        }
        for channel in &mut self.filters {
            for filter in channel.iter_mut().flatten() {
                filter.reset();
            }
        }
    }

    // ── Internal helpers ─────────────────────────────────────────────────────

    /// The sample rate at which filters are actually applied.
    fn filter_sample_rate(&self) -> f64 {
        self.sample_rate * self.oversampling.max(1) as f64
    }

    fn update_filters(&mut self, channels: usize, bands: &[BandConfig]) {
        let fs = self.filter_sample_rate();
        let topology = self.topology;
        self.filters
            .resize_with(channels, || Vec::with_capacity(MAX_BANDS));
        for bank in &mut self.filters {
            bank.resize_with(bands.len(), || None);
            for (slot, band) in bank.iter_mut().zip(bands) {
                if !band.enabled {
                    *slot = None;
                } else if !slot
                    .as_mut()
                    .is_some_and(|filter| filter.retune(topology, band, fs))
                {
                    *slot = Some(FilterState::new(topology, band, fs));
                }
            }
        }
    }

    fn rebuild_resamplers_or_fallback(&mut self) {
        if !self.rebuild_resamplers() {
            eprintln!(
                "[DspEngine] Oversampling {}x unavailable; falling back to 1x.",
                self.oversampling
            );
            self.oversampling = 1;
            let _ = self.rebuild_resamplers();
        }
    }

    fn rebuild_resamplers(&mut self) -> bool {
        self.upsamplers.clear();
        self.downsamplers.clear();
        self.block_input.clear();
        self.up_fifo.clear();
        self.output_fifo.clear();
        self.up_scratch.clear();
        self.down_scratch.clear();
        self.down_chunk = 0;

        if self.oversampling <= 1 {
            self.last_frame.clear();
            self.reset_pipeline_state();
            return true;
        }

        let ratio = self.oversampling as f64;
        let mk_params = || SincInterpolationParameters {
            sinc_len: 128,
            f_cutoff: 0.95,
            interpolation: SincInterpolationType::Cubic,
            oversampling_factor: 256,
            window: WindowFunction::BlackmanHarris2,
        };
        let down_chunk = (OVERSAMPLED_BLOCK_SIZE as f64 * ratio).ceil() as usize;
        let mut built = true;

        for _ in 0..self.channels {
            match SincFixedIn::<f64>::new(ratio, 1.0, mk_params(), OVERSAMPLED_BLOCK_SIZE, 1) {
                Ok(resampler) => self.upsamplers.push(resampler),
                Err(error) => {
                    eprintln!("[DspEngine] Failed to create upsampler: {error:?}");
                    built = false;
                    break;
                }
            }
        }
        if built {
            for _ in 0..self.channels {
                match SincFixedIn::<f64>::new(1.0 / ratio, 1.0, mk_params(), down_chunk, 1) {
                    Ok(resampler) => self.downsamplers.push(resampler),
                    Err(error) => {
                        eprintln!("[DspEngine] Failed to create downsampler: {error:?}");
                        built = false;
                        break;
                    }
                }
            }
        }
        if !built {
            self.upsamplers.clear();
            self.downsamplers.clear();
            self.reset_pipeline_state();
            return false;
        }

        let ch = self.channels;
        let n = OVERSAMPLED_BLOCK_SIZE;
        let up_capacity = down_chunk * 2 + 64;
        let output_capacity = n * 3 + 64;
        let up_scratch_capacity = (n as f64 * ratio).ceil() as usize + 32;
        self.down_chunk = down_chunk;
        self.block_input = (0..ch).map(|_| vec![0.0; n]).collect();
        self.last_frame = vec![0.0; ch];
        self.up_fifo = (0..ch).map(|_| vec![0.0; up_capacity]).collect();
        self.output_fifo = (0..ch).map(|_| vec![0.0; output_capacity]).collect();
        self.up_scratch = (0..ch).map(|_| vec![0.0; up_scratch_capacity]).collect();
        self.down_scratch = (0..ch).map(|_| vec![0.0; n + 64]).collect();
        self.reset_pipeline_state();
        true
    }
}

#[cfg(test)]
mod tests;
