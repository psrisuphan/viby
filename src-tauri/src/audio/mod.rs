// =============================================================================
// audio/mod.rs — Module declarations for the audio subsystem
// =============================================================================
//
// In Rust, mod.rs acts like an "index.ts" barrel file — it declares which
// sub-modules exist and re-exports their public items for convenience.
// =============================================================================

/// Core audio playback engine — manages rodio Sink in a dedicated thread
pub mod player;

/// Audio-session open, seek, preload, and shutdown helpers used by the player.
pub(crate) mod session;

/// Dedicated audio-thread command loop.
pub(crate) mod runtime;

/// 10-band graphic equalizer (biquad IIR filter cascade)
pub mod eq;

/// Parametric EQ configuration export.
pub(crate) mod eq_export;

/// Audiophile-grade DSP engine (TDF2 biquads, SVF, oversampling)
pub mod dsp;

/// EQ filter coefficients shared by playback and the graph
pub(crate) mod filter_design;

/// Custom Symphonia decoder that supports seeking FLAC and MP3 files
pub mod decoder;

/// Output stream selection and status reporting
pub mod output;

/// ReplayGain/Sound Check source wrapper and analyzer
pub mod normalization;

/// AutoEQ optimizer and target curves.
pub mod autoeq;
pub(crate) mod embedded_curves;
pub(crate) mod waveform;
