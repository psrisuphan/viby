use std::fs::File;
use std::sync::Arc;
use std::time::Duration;

use rodio::source::SeekError;
use rodio::{ChannelCount, Player, SampleRate, Source};

use crate::audio::decoder::SymphoniaDecoder;
use crate::audio::eq::{EqParams, EqSource};
use crate::audio::normalization::{NormalizationParams, NormalizationSource};
use crate::audio::output::{AudioOutput, OutputSummary};
use crate::library::play_history::{End, Meter};
use crate::models::Track;
use crate::playback::queue::{PreloadGateState, PreloadToken};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DecodedTrackSpec {
    pub(crate) sample_rate: u32,
    pub(crate) channels: u32,
    pub(crate) bits_per_sample: Option<u32>,
}

pub(crate) fn normalized_seek_position(position_secs: f64, duration_secs: f64) -> Option<f64> {
    if !position_secs.is_finite() || !duration_secs.is_finite() {
        return None;
    }
    let bounded = position_secs.clamp(0.0, duration_secs.max(0.0));
    Duration::try_from_secs_f64(bounded).ok()?;
    Some(bounded)
}

#[derive(Clone, Debug)]
pub(crate) struct SessionRestoreSpec {
    pub(crate) meter: Option<Arc<Meter>>,
    pub(crate) path: String,
    pub(crate) position_secs: f64,
    pub(crate) volume: f32,
    pub(crate) gain_db: Option<f32>,
    pub(crate) peak: Option<f32>,
}

pub(crate) struct AudioSession {
    pub(crate) output: AudioOutput,
    pub(crate) sink: Player,
}

/// Wrap the prepared source *inside* the preload gate. Paused players,
/// held preloads and sequential seeks therefore never advance the meter.
pub(crate) struct Metered<S> {
    inner: S,
    meter: Option<Arc<Meter>>,
    rate: u64,
}
impl<S: Source> Metered<S> {
    pub(crate) fn new(inner: S, meter: Option<Arc<Meter>>) -> Self {
        let rate = u64::from(inner.sample_rate().get()) * u64::from(inner.channels().get());
        Self { inner, meter, rate }
    }
}
impl<S: Source> Iterator for Metered<S> {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        let sample = self.inner.next();
        if let Some(meter) = &self.meter {
            if sample.is_some() {
                meter.sample(self.rate)
            } else {
                meter.finish(End::Finished)
            }
        }
        sample
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}
impl<S: Source> Source for Metered<S> {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }
    fn channels(&self) -> ChannelCount {
        self.inner.channels()
    }
    fn sample_rate(&self) -> SampleRate {
        self.inner.sample_rate()
    }
    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }
    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.inner.try_seek(pos)
    }
}

/// Stops a queued source before it produces samples once the queue occurrence
/// that was preloaded no longer matches.
struct PreloadGate<S> {
    inner: S,
    token: PreloadToken,
}

impl<S> PreloadGate<S> {
    fn new(inner: S, token: PreloadToken) -> Self {
        Self { inner, token }
    }
}

impl<S> Iterator for PreloadGate<S>
where
    S: Source,
{
    type Item = S::Item;

    fn next(&mut self) -> Option<Self::Item> {
        match self.token.gate_state() {
            PreloadGateState::Audible => self.inner.next(),
            PreloadGateState::Held => Some(0.0),
            PreloadGateState::Stale => None,
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match self.token.gate_state() {
            PreloadGateState::Audible => self.inner.size_hint(),
            PreloadGateState::Held => (1, None),
            PreloadGateState::Stale => (0, Some(0)),
        }
    }
}

impl<S> Source for PreloadGate<S>
where
    S: Source,
{
    fn current_span_len(&self) -> Option<usize> {
        match self.token.gate_state() {
            PreloadGateState::Audible => self.inner.current_span_len(),
            PreloadGateState::Held => Some(1),
            PreloadGateState::Stale => Some(0),
        }
    }

    fn channels(&self) -> ChannelCount {
        self.inner.channels()
    }

    fn sample_rate(&self) -> SampleRate {
        self.inner.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        if self.token.gate_state() == PreloadGateState::Audible {
            self.inner.try_seek(pos)
        } else {
            Ok(())
        }
    }
}

pub(crate) const TRACK_START_FADE: Duration = Duration::from_millis(8);
pub(crate) const SHUTDOWN_FADE_STEP: Duration = Duration::from_millis(5);
pub(crate) const SHUTDOWN_FADE_STEPS: u32 = 4;

pub(crate) fn stop_audio_session(session: &mut Option<AudioSession>) {
    let Some(active) = session.as_ref() else {
        return;
    };

    if !active.sink.empty() {
        let volume = active.sink.volume();
        for step in (0..=SHUTDOWN_FADE_STEPS).rev() {
            active
                .sink
                .set_volume(volume * step as f32 / SHUTDOWN_FADE_STEPS as f32);
            if step != 0 {
                std::thread::sleep(SHUTDOWN_FADE_STEP);
            }
        }
    }

    active.sink.stop();
    std::thread::sleep(SHUTDOWN_FADE_STEP);
    let _ = session.take();
}

pub(crate) struct DecodedPreloadTrack {
    spec: DecodedTrackSpec,
    source: crate::audio::decoder::SymphoniaDecoder,
}

impl DecodedPreloadTrack {
    pub(crate) fn spec(&self) -> DecodedTrackSpec {
        self.spec
    }
}

pub(crate) enum PreloadDecodeOutcome {
    Ready(DecodedPreloadTrack),
    Skipped {
        spec: DecodedTrackSpec,
        reason: String,
    },
}

/// Open and probe the next track without touching player/queue locks so file
/// I/O and decoder setup stay off the playback transition critical section.
pub(crate) fn decode_preload_track(
    track: &Track,
    output: &OutputSummary,
) -> Result<PreloadDecodeOutcome, String> {
    let path = &track.file_path;
    let file =
        File::open(path).map_err(|e| format!("[AudioPlayer] Failed to open file '{path}': {e}"))?;
    let extension = std::path::Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str());
    let source = crate::audio::decoder::SymphoniaDecoder::new(file, extension)
        .map_err(|e| format!("[AudioPlayer] Failed to decode '{path}': {e}"))?;
    let spec = DecodedTrackSpec {
        sample_rate: source.sample_rate().get(),
        channels: u32::from(source.channels().get()),
        bits_per_sample: source.bits_per_sample(),
    };

    if output.sample_rate != spec.sample_rate || output.channels != spec.channels {
        return Ok(PreloadDecodeOutcome::Skipped {
            spec,
            reason: format!(
                "preload skipped to avoid resampling/remixing: source={} Hz/{} ch, output={} Hz/{} ch",
                spec.sample_rate, spec.channels, output.sample_rate, output.channels
            ),
        });
    }
    Ok(PreloadDecodeOutcome::Ready(DecodedPreloadTrack {
        spec,
        source,
    }))
}

/// Install an already decoded preload source. Callers must have revalidated
/// the queue occurrence, token, and track identity under the transition lock.
pub(crate) fn append_preloaded_source(
    sink: &Player,
    track: &Track,
    decoded: DecodedPreloadTrack,
    eq_params: &Arc<EqParams>,
    normalization_params: &Arc<NormalizationParams>,
    preload_token: PreloadToken,
    meter: Option<Arc<Meter>>,
) -> DecodedTrackSpec {
    let normalized_source = NormalizationSource::new(
        decoded.source,
        Arc::clone(normalization_params),
        track.replaygain_track_gain,
        track.replaygain_track_peak,
    );
    let eq_source = EqSource::new(normalized_source, Arc::clone(eq_params));
    sink.append(PreloadGate::new(
        Metered::new(eq_source, meter),
        preload_token,
    ));
    decoded.spec
}

struct ReopenedSession {
    session: AudioSession,
    spec: DecodedTrackSpec,
    output_summary: OutputSummary,
    position: Duration,
}

fn open_reopened_session<S>(
    request: &SessionRestoreSpec,
    eq_params: &Arc<EqParams>,
    normalization_params: &Arc<NormalizationParams>,
    decode_stage: &str,
    prepare_source: impl FnOnce(SymphoniaDecoder, Duration) -> S,
) -> Result<ReopenedSession, String>
where
    S: Source<Item = f32> + Send + 'static,
{
    let path = request.path.as_str();
    let file =
        File::open(path).map_err(|e| format!("[AudioPlayer] Failed to reopen '{path}': {e}"))?;
    let extension = std::path::Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str());
    let source = SymphoniaDecoder::new(file, extension).map_err(|e| {
        format!("[AudioPlayer] Failed to decode '{path}' during {decode_stage}: {e}")
    })?;
    let spec = DecodedTrackSpec {
        sample_rate: source.sample_rate().get(),
        channels: u32::from(source.channels().get()),
        bits_per_sample: source.bits_per_sample(),
    };

    let output = AudioOutput::open_for_source(spec.sample_rate, spec.channels)
        .map_err(|e| format!("[AudioPlayer] Failed to reopen audio output: {e}"))?;
    let output_summary = output.summary().clone();
    let sink = Player::connect_new(output.mixer());

    let position = Duration::try_from_secs_f64(request.position_secs.max(0.0))
        .map_err(|error| error.to_string())?;
    sink.pause();
    sink.set_volume(request.volume);
    let source = prepare_source(source, position);
    let normalized_source = NormalizationSource::new(
        source,
        Arc::clone(normalization_params),
        request.gain_db,
        request.peak,
    );
    sink.append(Metered::new(
        EqSource::new(normalized_source, Arc::clone(eq_params)),
        request.meter.clone(),
    ));
    Ok(ReopenedSession {
        session: AudioSession { output, sink },
        spec,
        output_summary,
        position,
    })
}

pub(crate) fn open_session_at(
    request: &SessionRestoreSpec,
    eq_params: &Arc<EqParams>,
    normalization_params: &Arc<NormalizationParams>,
) -> Result<(AudioSession, DecodedTrackSpec, OutputSummary, bool), String> {
    let ReopenedSession {
        session,
        spec,
        output_summary,
        position,
    } = open_reopened_session(
        request,
        eq_params,
        normalization_params,
        "recovery",
        |source, _| source,
    )?;
    if let Err(err) = session.sink.try_seek(position) {
        eprintln!(
            "[AudioPlayer] Native seek to {:.3}s failed: {err:?}; using sequential fallback",
            request.position_secs.max(0.0)
        );
        // Release the first output/sink before opening the fallback stream so
        // exclusive-mode devices do not see two active output streams.
        session.sink.stop();
        let AudioSession { output, sink } = session;
        drop(sink);
        drop(output);
        return open_session_at_by_skip(request, eq_params, normalization_params);
    }
    Ok((session, spec, output_summary, false))
}

pub(crate) fn open_session_at_by_skip(
    request: &SessionRestoreSpec,
    eq_params: &Arc<EqParams>,
    normalization_params: &Arc<NormalizationParams>,
) -> Result<(AudioSession, DecodedTrackSpec, OutputSummary, bool), String> {
    let ReopenedSession {
        session,
        spec,
        output_summary,
        ..
    } = open_reopened_session(
        request,
        eq_params,
        normalization_params,
        "fallback seek",
        |source, position| source.skip_duration(position),
    )?;
    Ok((session, spec, output_summary, true))
}

#[cfg(test)]
mod preload_gate_tests;
