use std::fs::File;
use std::sync::Arc;
use std::time::Duration;

use rodio::source::SeekError;
use rodio::{Sample, Sink, Source};

use crate::audio::eq::{EqParams, EqSource};
use crate::audio::normalization::{NormalizationParams, NormalizationSource};
use crate::audio::output::{AudioOutput, OutputSummary};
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
    pub(crate) path: String,
    pub(crate) position_secs: f64,
    pub(crate) volume: f32,
    pub(crate) gain_db: Option<f32>,
    pub(crate) peak: Option<f32>,
}

pub(crate) struct AudioSession {
    pub(crate) output: AudioOutput,
    pub(crate) sink: Sink,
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
    S::Item: rodio::Sample,
{
    type Item = S::Item;

    fn next(&mut self) -> Option<Self::Item> {
        match self.token.gate_state() {
            PreloadGateState::Audible => self.inner.next(),
            PreloadGateState::Held => Some(<S::Item as Sample>::zero_value()),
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
    S::Item: rodio::Sample,
{
    fn current_frame_len(&self) -> Option<usize> {
        match self.token.gate_state() {
            PreloadGateState::Audible => self.inner.current_frame_len(),
            PreloadGateState::Held => Some(1),
            PreloadGateState::Stale => Some(0),
        }
    }

    fn channels(&self) -> u16 {
        self.inner.channels()
    }

    fn sample_rate(&self) -> u32 {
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
        sample_rate: source.sample_rate(),
        channels: source.channels() as u32,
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
    sink: &Sink,
    track: &Track,
    decoded: DecodedPreloadTrack,
    eq_params: &Arc<EqParams>,
    normalization_params: &Arc<NormalizationParams>,
    preload_token: PreloadToken,
) -> DecodedTrackSpec {
    let normalized_source = NormalizationSource::new(
        decoded.source,
        Arc::clone(normalization_params),
        track.replaygain_track_gain,
        track.replaygain_track_peak,
    );
    let eq_source = EqSource::new(normalized_source, Arc::clone(eq_params));
    sink.append(PreloadGate::new(eq_source, preload_token));
    decoded.spec
}

pub(crate) fn open_session_at(
    request: &SessionRestoreSpec,
    eq_params: &Arc<EqParams>,
    normalization_params: &Arc<NormalizationParams>,
) -> Result<(AudioSession, DecodedTrackSpec, OutputSummary, bool), String> {
    let path = request.path.as_str();
    let file =
        File::open(path).map_err(|e| format!("[AudioPlayer] Failed to reopen '{path}': {e}"))?;
    let extension = std::path::Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str());
    let source = crate::audio::decoder::SymphoniaDecoder::new(file, extension)
        .map_err(|e| format!("[AudioPlayer] Failed to decode '{path}' during recovery: {e}"))?;
    let spec = DecodedTrackSpec {
        sample_rate: source.sample_rate(),
        channels: source.channels() as u32,
        bits_per_sample: source.bits_per_sample(),
    };

    let output = AudioOutput::open_for_source(spec.sample_rate, spec.channels)
        .map_err(|e| format!("[AudioPlayer] Failed to reopen audio output: {e}"))?;
    let output_summary = output.summary().clone();
    let sink = Sink::try_new(output.handle())
        .map_err(|e| format!("[AudioPlayer] Failed to recreate audio sink: {e}"))?;

    let position_secs = request.position_secs.max(0.0);
    let position = Duration::try_from_secs_f64(position_secs).map_err(|error| error.to_string())?;
    sink.pause();
    sink.set_volume(request.volume);
    let normalized_source = NormalizationSource::new(
        source,
        Arc::clone(normalization_params),
        request.gain_db,
        request.peak,
    );
    sink.append(EqSource::new(normalized_source, Arc::clone(eq_params)));
    if let Err(err) = sink.try_seek(position) {
        eprintln!(
            "[AudioPlayer] Native seek to {position_secs:.3}s failed: {err:?}; using sequential fallback"
        );
        return open_session_at_by_skip(request, eq_params, normalization_params);
    }
    Ok((AudioSession { output, sink }, spec, output_summary, false))
}

pub(crate) fn open_session_at_by_skip(
    request: &SessionRestoreSpec,
    eq_params: &Arc<EqParams>,
    normalization_params: &Arc<NormalizationParams>,
) -> Result<(AudioSession, DecodedTrackSpec, OutputSummary, bool), String> {
    let path = request.path.as_str();
    let file =
        File::open(path).map_err(|e| format!("[AudioPlayer] Failed to reopen '{path}': {e}"))?;
    let extension = std::path::Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str());
    let source = crate::audio::decoder::SymphoniaDecoder::new(file, extension).map_err(|e| {
        format!("[AudioPlayer] Failed to decode '{path}' during fallback seek: {e}")
    })?;
    let spec = DecodedTrackSpec {
        sample_rate: source.sample_rate(),
        channels: source.channels() as u32,
        bits_per_sample: source.bits_per_sample(),
    };
    let output = AudioOutput::open_for_source(spec.sample_rate, spec.channels)
        .map_err(|e| format!("[AudioPlayer] Failed to reopen audio output: {e}"))?;
    let output_summary = output.summary().clone();
    let sink = Sink::try_new(output.handle())
        .map_err(|e| format!("[AudioPlayer] Failed to recreate audio sink: {e}"))?;

    let position = Duration::try_from_secs_f64(request.position_secs.max(0.0))
        .map_err(|error| error.to_string())?;
    sink.pause();
    sink.set_volume(request.volume);
    let source = source.skip_duration(position);
    let normalized_source = NormalizationSource::new(
        source,
        Arc::clone(normalization_params),
        request.gain_db,
        request.peak,
    );
    sink.append(EqSource::new(normalized_source, Arc::clone(eq_params)));
    Ok((AudioSession { output, sink }, spec, output_summary, true))
}

#[cfg(test)]
mod preload_gate_tests {
    use super::*;
    use crate::audio::player::test_track;
    use crate::playback::queue::PlaybackQueue;

    struct TestSource {
        samples: std::vec::IntoIter<f32>,
    }

    impl Iterator for TestSource {
        type Item = f32;

        fn next(&mut self) -> Option<f32> {
            self.samples.next()
        }
    }

    impl Source for TestSource {
        fn current_frame_len(&self) -> Option<usize> {
            None
        }

        fn channels(&self) -> u16 {
            1
        }

        fn sample_rate(&self) -> u32 {
            48_000
        }

        fn total_duration(&self) -> Option<Duration> {
            None
        }
    }

    fn gated_source(queue: &PlaybackQueue, samples: Vec<f32>) -> PreloadGate<TestSource> {
        let (token, _) = queue.preload_candidate().expect("next preload candidate");
        PreloadGate::new(
            TestSource {
                samples: samples.into_iter(),
            },
            token,
        )
    }

    #[test]
    fn stale_preloaded_source_produces_no_audible_samples_after_queue_edit() {
        let mut queue = PlaybackQueue::new();
        queue.replace(vec![
            test_track("A", 10.0),
            test_track("B", 20.0),
            test_track("C", 30.0),
        ]);
        let mut source = gated_source(&queue, vec![0.5, 0.5, 0.5]);

        assert_eq!(source.next(), Some(0.5));
        queue.remove(1); // remove B while its source is already appended
        assert_eq!(source.next(), None);
        assert_eq!(source.next(), None);
    }

    #[test]
    fn promoted_preloaded_source_stays_audible_after_queue_cursor_commit() {
        let mut queue = PlaybackQueue::new();
        queue.replace(vec![test_track("A", 10.0), test_track("B", 20.0)]);
        let (token, _) = queue.preload_candidate().unwrap();
        let mut source = PreloadGate::new(
            TestSource {
                samples: vec![0.25, 0.25].into_iter(),
            },
            token.clone(),
        );

        assert_eq!(
            queue
                .commit_preloaded_next(token)
                .map(|track| track.id.as_str()),
            Some("B")
        );
        assert_eq!(source.next(), Some(0.25));
        assert_eq!(source.next(), Some(0.25));
    }

    #[test]
    fn stale_preload_replacement_stays_silent_until_promotion_commits() {
        let mut queue = PlaybackQueue::new();
        queue.replace(vec![test_track("A", 10.0), test_track("B", 20.0)]);
        let (token, _) = queue.preload_candidate().unwrap();
        token.hold_until_promotion();
        let mut source = PreloadGate::new(
            TestSource {
                samples: vec![0.5, 0.5].into_iter(),
            },
            token.clone(),
        );

        assert_eq!(token.gate_state(), PreloadGateState::Held);
        assert_eq!(source.next(), Some(0.0));
        assert_eq!(source.next(), Some(0.0));

        assert_eq!(
            queue
                .commit_preloaded_next(token)
                .map(|track| track.id.as_str()),
            Some("B")
        );
        assert_eq!(source.next(), Some(0.5));
        assert_eq!(source.next(), Some(0.5));
    }

    #[test]
    fn holding_runtime_token_clone_silences_attached_preload_until_promotion() {
        let mut queue = PlaybackQueue::new();
        queue.replace(vec![test_track("A", 10.0), test_track("B", 20.0)]);
        let (token, _) = queue.preload_candidate().unwrap();
        let mut source = PreloadGate::new(
            TestSource {
                samples: vec![0.5, 0.5].into_iter(),
            },
            token.clone(),
        );

        assert_eq!(source.next(), Some(0.5));
        token.hold_until_promotion();
        assert_eq!(token.gate_state(), PreloadGateState::Held);
        assert_eq!(source.next(), Some(0.0));
        assert_eq!(source.next(), Some(0.0));

        assert_eq!(
            queue
                .commit_preloaded_next(token)
                .map(|track| track.id.as_str()),
            Some("B")
        );
        assert_eq!(source.next(), Some(0.5));
    }

    #[test]
    fn invalidated_held_replacement_terminates_without_sound_before_promotion() {
        let mut queue = PlaybackQueue::new();
        queue.replace(vec![
            test_track("A", 10.0),
            test_track("B", 20.0),
            test_track("C", 30.0),
        ]);
        let (token, _) = queue.preload_candidate().unwrap();
        token.hold_until_promotion();
        let mut source = PreloadGate::new(
            TestSource {
                samples: vec![0.5, 0.5].into_iter(),
            },
            token,
        );

        queue.remove(1);
        assert_eq!(source.next(), None);
    }

    #[test]
    fn valid_preloaded_source_keeps_gapless_samples_after_metadata_refresh() {
        let mut queue = PlaybackQueue::new();
        queue.replace(vec![test_track("A", 10.0), test_track("B", 20.0)]);
        let mut source = gated_source(&queue, vec![0.25, 0.25]);

        let mut updated = test_track("B", 20.0);
        updated.title = "Edited title".to_string();
        updated.replaygain_track_gain = Some(-3.0);
        assert!(queue.refresh_track_metadata(&[updated]));
        assert_eq!(source.next(), Some(0.25));
        assert_eq!(source.next(), Some(0.25));
    }
}
