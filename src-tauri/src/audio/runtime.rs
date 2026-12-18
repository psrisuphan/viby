use std::fs::File;
use std::ops::ControlFlow;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rodio::{Sink, Source};
use tauri::{AppHandle, Emitter, Manager};

use crate::FrontendVisible;
use crate::audio::eq::{BAND_COUNT, EqParams, EqSource};
use crate::audio::normalization::{NormalizationParams, NormalizationSource};
use crate::audio::output::AudioOutput;
use crate::audio::session::{
    AudioSession, DecodedTrackSpec, PreloadOutcome, TRACK_START_FADE, append_decoded_track,
    normalized_seek_position, open_session_at, reopen_sink_at, stop_audio_session,
};
use crate::error::AppError;
use crate::integrations::media::mpris_cover_url;
use crate::library::database::Database;
use crate::models::{PlaybackProgressPayload, QueuePositionPayload, Track, TrackEqOverride};
use crate::playback::events::{emit_queue_position_changed, queue_position_payload};
use crate::playback::preferences::PlaybackPreferencesStore;
use crate::playback::queue::QueueState;
use crate::playback::transition::lock_playback_transition;

use super::player::{
    AudioCommand, AudioPlayer, AudioPlayerInner, LoadTrackRequest, PlaybackSignature, TrackedMutex,
    advance_progress_generation, advance_progress_sequence, advance_track_revision,
    apply_failed_load, apply_volume_transition, audio_command_timeout, audio_output_should_release,
    debug_log_event, emit_playback_state, media_progress_due, next_preload_candidate,
    playback_debug_enabled, playback_progress_due, playback_signature, playback_state_from_inner,
    publish_command_state, record_play, restore_volume_state, update_output_state,
};

mod load_queue;
use load_queue::{LoadIntent, LoadInterrupted, drain_load_commands};

const PLAYBACK_STATE_MIN_INTERVAL: Duration = Duration::from_millis(50);

enum PromotionStep {
    None,
    Promoted {
        track: Box<Track>,
        queue_position: Option<QueuePositionPayload>,
    },
    StalePreloadDiscarded,
}

/// Promote the preloaded track and advance the queue while the caller holds the
/// playback transition lock, so alias rekey/rollback and user transitions cannot
/// interleave between player and queue state updates.
fn promote_queued_track_locked(
    inner: &TrackedMutex<AudioPlayerInner>,
    queue: Option<&QueueState>,
    can_promote: bool,
    sink_pos: f64,
    stop_sink: impl FnOnce(),
) -> Result<PromotionStep, AppError> {
    let queued_track_at_handoff = if can_promote {
        inner
            .lock()
            .ok()
            .and_then(|state| state.is_playing.then(|| state.queued_track.clone()))
            .flatten()
    } else {
        None
    };
    let Some(queued_track) = queued_track_at_handoff else {
        return Ok(PromotionStep::None);
    };

    let expected_track = queue.and_then(|queue| {
        queue
            .0
            .lock()
            .ok()
            .and_then(|q| q.peek_next(false).cloned())
    });
    let queued_still_matches = expected_track
        .as_ref()
        .is_some_and(|expected| expected.id == queued_track.id);

    if queued_still_matches {
        let promoted = {
            let Ok(mut state) = inner.lock() else {
                return Ok(PromotionStep::None);
            };
            if !(state.is_playing
                && state
                    .queued_track
                    .as_ref()
                    .is_some_and(|track| track.id == queued_track.id))
            {
                return Ok(PromotionStep::None);
            }
            let Some(next_track) = state.queued_track.take() else {
                return Ok(PromotionStep::None);
            };
            advance_progress_generation(&mut state);
            advance_track_revision(&mut state);
            let next_path = state.queued_path.take();
            state.current_path = next_path;
            state.duration_secs = next_track.duration_secs;
            state.current_track = Some(next_track.clone());
            state.sample_rate = state.queued_sample_rate.take().unwrap_or(48_000);
            state.channels = state.queued_channels.take().unwrap_or(2);
            state.bits_per_sample = state.queued_bits_per_sample.take();

            // Capture exact sink position at promotion.
            // sink.get_pos() is cumulative; this baseline is subtracted
            // from future sink.get_pos() calls to get relative position.
            state.sink_baseline_secs = sink_pos;
            state.position_secs = 0.0;
            state.seek_position_offset = 0.0;
            state.seek_guard_until = None;

            if playback_debug_enabled() {
                debug_log_event(
                    "audio_thread",
                    &format!(
                        "Gapless promotion (baseline={:.3}s, sink_len={}).",
                        state.sink_baseline_secs,
                        if can_promote { 1 } else { 0 }
                    ),
                );
            }
            next_track
        };

        let queue_position = queue.and_then(|queue| {
            queue.0.lock().ok().map(|mut q| {
                let _ = q.next(false);
                queue_position_payload(&q)
            })
        });
        Ok(PromotionStep::Promoted {
            track: Box::new(promoted),
            queue_position,
        })
    } else {
        if playback_debug_enabled() {
            debug_log_event(
                "audio_thread",
                "Discarding stale preload after queue mode change.",
            );
        }
        stop_sink();
        let discarded = if let Ok(mut state) = inner.lock()
            && state.is_playing
            && state
                .queued_track
                .as_ref()
                .is_some_and(|track| track.id == queued_track.id)
        {
            state.is_playing = false;
            state.position_secs = state.duration_secs;
            state.queued_track = None;
            state.queued_path = None;
            state.queued_sample_rate = None;
            state.queued_channels = None;
            state.queued_bits_per_sample = None;
            true
        } else {
            false
        };
        if discarded {
            Ok(PromotionStep::StalePreloadDiscarded)
        } else {
            Ok(PromotionStep::None)
        }
    }
}

fn promote_queued_track_transition(
    inner: &TrackedMutex<AudioPlayerInner>,
    queue: Option<&QueueState>,
    can_promote: bool,
    sink_pos: f64,
    stop_sink: impl FnOnce(),
    mut on_promoted: impl FnMut(&Track, Option<&QueuePositionPayload>),
) -> Result<PromotionStep, AppError> {
    let _transition = lock_playback_transition()?;
    let step = promote_queued_track_locked(inner, queue, can_promote, sink_pos, stop_sink)?;
    if let PromotionStep::Promoted {
        track,
        queue_position,
    } = &step
    {
        on_promoted(track, queue_position.as_ref());
    }
    Ok(step)
}

#[cfg(test)]
pub(crate) fn promote_queued_track_for_tests(
    player: &AudioPlayer,
    queue: &QueueState,
    can_promote: bool,
    sink_pos: f64,
) -> Result<bool, AppError> {
    player.with_inner_for_tests(|inner| {
        promote_queued_track_transition(
            inner,
            Some(queue),
            can_promote,
            sink_pos,
            || {},
            |_, _| assert!(crate::playback::transition::playback_transition_is_locked()),
        )
        .map(|step| matches!(step, PromotionStep::Promoted { .. }))
    })
}

fn pending_state_emit_due(pending: bool, last_emit: Instant, now: Instant) -> bool {
    pending && now.duration_since(last_emit) >= PLAYBACK_STATE_MIN_INTERVAL
}

fn progress_publication_due(
    is_playing: bool,
    has_session: bool,
    last_progress_event: Instant,
    now: Instant,
) -> bool {
    has_session && playback_progress_due(last_progress_event, now, is_playing)
}

fn refresh_state_progress_for_publication(
    is_playing: bool,
    sink_position_secs: Option<f64>,
    last_progress_event: &mut Instant,
    now: Instant,
    update_position: impl FnOnce(f64),
) -> bool {
    if !is_playing {
        return false;
    }
    let Some(sink_position_secs) = sink_position_secs else {
        return false;
    };

    update_position(sink_position_secs);
    *last_progress_event = now;
    true
}

fn update_position_from_sink(state: &mut AudioPlayerInner, sink_position_secs: f64, now: Instant) {
    update_position_from_sink_fields(
        &mut state.position_secs,
        state.sink_baseline_secs,
        state.seek_position_offset,
        &mut state.seek_guard_until,
        sink_position_secs,
        now,
    );
}

fn update_position_from_sink_fields(
    position_secs: &mut f64,
    sink_baseline_secs: f64,
    seek_position_offset: f64,
    seek_guard_until: &mut Option<Instant>,
    sink_position_secs: f64,
    now: Instant,
) {
    if let Some(guard_until) = *seek_guard_until {
        if now >= guard_until {
            *seek_guard_until = None;
            *position_secs = sink_position_secs - sink_baseline_secs;
        }
    } else {
        *position_secs = seek_position_offset + (sink_position_secs - sink_baseline_secs);
    }
}

fn publish_progress_update(
    app_handle: &AppHandle,
    progress: &PlaybackProgressPayload,
    last_media_progress_update: &mut Option<Instant>,
    now: Instant,
) {
    if let Err(_error) = app_handle.emit("playback-progress", progress) {
        eprintln!("[AudioPlayer][ERROR] Failed to emit playback-progress.");
    }

    if media_progress_due(*last_media_progress_update, now, false)
        && let Some(controls_state) = app_handle.try_state::<Mutex<souvlaki::MediaControls>>()
        && let Ok(mut controls) = controls_state.lock()
    {
        let playback = souvlaki::MediaPlayback::Playing {
            progress: Some(souvlaki::MediaPosition(Duration::from_secs_f64(
                progress.position_secs.max(0.0),
            ))),
        };
        if let Err(_error) = controls.set_playback(playback) {
            eprintln!("[AudioPlayer][ERROR] Failed to update media playback state.");
        }
        *last_media_progress_update = Some(now);
    }
}

// Only the worker owns the output session and its scheduling state.
struct AudioRuntime {
    app_handle: AppHandle,
    rx: Receiver<AudioCommand>,
    inner: Arc<TrackedMutex<AudioPlayerInner>>,
    eq_params: Arc<EqParams>,
    global_eq_params: Arc<EqParams>,
    normalization_params: Arc<NormalizationParams>,
    preferences: PlaybackPreferencesStore,
    session: Option<AudioSession>,
    release_after_track_end: bool,
    paused_since: Option<Instant>,
    last_emit_sig: Option<PlaybackSignature>,
    last_progress_emit: Instant,
    last_progress_event: Instant,
    pending_state_emit: bool,
    last_media_progress_update: Option<Instant>,
    last_sink_pos: f64,
    stalled_since: Option<Instant>,
    last_recovery_attempt: Option<Instant>,
}

// Playback diagnostics use severity-tagged, fixed messages; opt-in debug details
// must exclude track metadata and file paths.
pub(crate) fn run_audio_thread(
    app_handle: AppHandle,
    rx: Receiver<AudioCommand>,
    inner_clone: Arc<TrackedMutex<AudioPlayerInner>>,
    eq_params_thread: Arc<EqParams>,
    global_eq_params_thread: Arc<EqParams>,
    normalization_params_thread: Arc<NormalizationParams>,
    preferences: PlaybackPreferencesStore,
) {
    AudioRuntime {
        app_handle,
        rx,
        inner: inner_clone,
        eq_params: eq_params_thread,
        global_eq_params: global_eq_params_thread,
        normalization_params: normalization_params_thread,
        preferences,
        session: None,
        release_after_track_end: false,
        paused_since: None,
        last_emit_sig: None,
        last_progress_emit: Instant::now(),
        last_progress_event: Instant::now(),
        pending_state_emit: false,
        last_media_progress_update: None,
        last_sink_pos: 0.0,
        stalled_since: None,
        last_recovery_attempt: None,
    }
    .run();
}

enum StopContext {
    Standalone,
    DuringLoad,
}

impl AudioRuntime {
    fn run(&mut self) {
        loop {
            self.flush_pending_state();
            // While playing, wake for progress and end-of-track checks. Paused or idle
            // playback has no time-based work, so block until the next command.
            let (is_playing, has_current_track) = self
                .inner
                .lock()
                .map(|state| (state.is_playing, state.current_track.is_some()))
                .unwrap_or((false, false));
            if audio_output_should_release(has_current_track, self.release_after_track_end) {
                self.release_output();
                self.release_after_track_end = false;
            }
            let now = Instant::now();
            self.publish_due_progress(is_playing, now);
            let normal_timeout = audio_command_timeout(is_playing, self.paused_since, now);
            let timeout = if self.pending_state_emit {
                let coalesce_delay = PLAYBACK_STATE_MIN_INTERVAL
                    .saturating_sub(now.duration_since(self.last_progress_emit));
                Some(normal_timeout.map_or(coalesce_delay, |normal| normal.min(coalesce_delay)))
            } else {
                normal_timeout
            };
            let command = match timeout {
                Some(interval) => self.rx.recv_timeout(interval),
                None => self
                    .rx
                    .recv()
                    .map_err(|_| mpsc::RecvTimeoutError::Disconnected),
            };
            if !is_playing
                && !self.pending_state_emit
                && matches!(command, Err(mpsc::RecvTimeoutError::Timeout))
            {
                self.release_output();
                continue;
            }
            match command {
                Ok(command) => {
                    if self.handle_command(command).is_break() {
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => self.handle_timeout(),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    }

    fn release_output(&mut self) {
        if self.session.take().is_some()
            && let Ok(mut state) = self.inner.lock()
        {
            state.output_sample_rate = None;
            state.output_channels = None;
            state.output_sample_format = None;
            state.output_fallback_reason = None;
        }
        self.paused_since = None;
    }

    fn flush_pending_state(&mut self) {
        let state_emit_now = Instant::now();
        if pending_state_emit_due(
            self.pending_state_emit,
            self.last_progress_emit,
            state_emit_now,
        ) {
            let sink_position = self
                .session
                .as_ref()
                .map(|active| active.sink.get_pos().as_secs_f64());
            let pending = self.inner.lock().ok().map(|mut state| {
                refresh_state_progress_for_publication(
                    state.is_playing,
                    sink_position,
                    &mut self.last_progress_event,
                    state_emit_now,
                    |sink_position| {
                        update_position_from_sink(&mut state, sink_position, state_emit_now);
                    },
                );
                advance_progress_sequence(&mut state);
                (
                    playback_state_from_inner(&state, &self.eq_params),
                    playback_signature(&state),
                )
            });
            if let Some((playback_state, signature)) = pending {
                let now = publish_command_state(&self.app_handle, &playback_state);
                self.last_emit_sig = Some(signature);
                self.last_progress_emit = now;
                self.last_media_progress_update = Some(now);
                self.pending_state_emit = false;
            }
        }
    }
    fn publish_due_progress(&mut self, is_playing: bool, now: Instant) {
        // Check deadlines before waiting for another command. A continuously
        // ready receiver must not starve the 10 Hz progress stream.
        if progress_publication_due(
            is_playing,
            self.session.is_some(),
            self.last_progress_event,
            now,
        ) && let Some(active) = self.session.as_ref()
        {
            let progress = self.inner.lock().ok().and_then(|mut state| {
                if !state.is_playing {
                    return None;
                }
                update_position_from_sink(&mut state, active.sink.get_pos().as_secs_f64(), now);
                advance_progress_sequence(&mut state);
                Some(PlaybackProgressPayload {
                    position_secs: state.position_secs,
                    duration_secs: state.duration_secs,
                    generation: state.progress_generation,
                    sequence: state.progress_sequence,
                })
            });
            if let Some(progress) = progress {
                publish_progress_update(
                    &self.app_handle,
                    &progress,
                    &mut self.last_media_progress_update,
                    now,
                );
                self.last_progress_event = now;
            }
        }
    }

    fn handle_command(&mut self, command: AudioCommand) -> ControlFlow<()> {
        match command {
            AudioCommand::LoadTrack(request) => return self.handle_load(request),
            AudioCommand::Pause => self.handle_pause(),
            AudioCommand::Resume => self.handle_resume(),
            AudioCommand::Stop => self.handle_stop(StopContext::Standalone),
            AudioCommand::Seek(position_secs) => self.handle_seek(position_secs),
            command @ (AudioCommand::SetVolume(_) | AudioCommand::ToggleMute) => {
                if let Ok(mut state) = self.inner.lock()
                    && let Some(volume) =
                        apply_volume_transition(&mut state, &command, &self.preferences)
                {
                    if let Some(active) = self.session.as_mut() {
                        active.sink.set_volume(volume);
                    }
                    self.pending_state_emit = true;
                }
            }

            AudioCommand::RestoreVolumePreferences(preferences_snapshot, done) => {
                let command_update = self.inner.lock().ok().map(|mut state| {
                    let volume = restore_volume_state(&mut state, &preferences_snapshot);
                    self.preferences.update_volume(
                        state.volume,
                        state.is_muted,
                        state.previous_volume,
                    );
                    if let Some(active) = self.session.as_mut() {
                        active.sink.set_volume(volume);
                    }
                    (
                        playback_state_from_inner(&state, &self.eq_params),
                        playback_signature(&state),
                    )
                });
                if let Some((mut playback_state, signature)) = command_update {
                    emit_playback_state(&self.app_handle, &mut playback_state);
                    self.last_emit_sig = Some(signature);
                    self.last_progress_emit = Instant::now();
                    let _ = done.send(Ok(()));
                } else {
                    let _ = done.send(Err("Could not apply playback preferences".to_string()));
                }
            }

            AudioCommand::Shutdown(done) => return self.shutdown(done),
        }
        ControlFlow::Continue(())
    }

    fn shutdown(&mut self, done: mpsc::Sender<()>) -> ControlFlow<()> {
        stop_audio_session(&mut self.session);
        let _ = done.send(());
        ControlFlow::Break(())
    }

    fn handle_load(&mut self, request: LoadTrackRequest) -> ControlFlow<()> {
        let mut request = request;
        let mut pending_volume = None;
        let intent = drain_load_commands(&self.rx, &mut request, |command| {
            // Defer volume change — will be applied to the new sink
            let restore_ack = match &command {
                AudioCommand::RestoreVolumePreferences(_, done) => Some(done.clone()),
                _ => None,
            };
            let applied = if let Ok(mut state) = self.inner.lock() {
                if let Some(volume) =
                    apply_volume_transition(&mut state, &command, &self.preferences)
                {
                    pending_volume = Some(volume);
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if let Some(done) = restore_ack {
                let result = if applied {
                    Ok(())
                } else {
                    Err("Could not apply playback preferences".to_string())
                };
                let _ = done.send(result);
            }
        });
        let LoadIntent {
            play_after_load,
            mut seek_after_load,
            skipped_loads,
        } = match intent {
            Ok(intent) => intent,
            Err(LoadInterrupted::Stop) => {
                self.handle_stop(StopContext::DuringLoad);
                return ControlFlow::Continue(());
            }
            Err(LoadInterrupted::Shutdown(done)) => return self.shutdown(done),
            Err(LoadInterrupted::Disconnected) => return ControlFlow::Break(()),
        };
        let LoadTrackRequest {
            path,
            track,
            mut prepared_source,
            track_eq_override,
        } = request;
        if skipped_loads > 0 && playback_debug_enabled() {
            debug_log_event(
                "audio_thread",
                &format!("Coalesced {skipped_loads} queued track loads."),
            );
        }

        let load_start = Instant::now();
        debug_log_event("audio_thread", "Processing queued track load.");

        let source = if let Some(source) = prepared_source.take() {
            *source
        } else {
            debug_log_event("audio_thread", "Opening file");
            let file = match File::open(&path) {
                Ok(file) => file,
                Err(_error) => {
                    debug_log_event("audio_thread", "Failed to open audio source.");
                    eprintln!("[AudioPlayer][ERROR] Failed to open audio source.");
                    stop_audio_session(&mut self.session);
                    self.paused_since = None;
                    let failed_state = self.inner.lock().ok().map(|mut state| {
                        apply_failed_load(&mut state);
                    });
                    self.pending_state_emit |= failed_state.is_some();
                    return ControlFlow::Continue(());
                }
            };

            let extension = std::path::Path::new(&path)
                .extension()
                .and_then(|ext| ext.to_str());
            debug_log_event("audio_thread", "Initializing SymphoniaDecoder");
            match crate::audio::decoder::SymphoniaDecoder::new(file, extension) {
                Ok(source) => source,
                Err(_error) => {
                    debug_log_event("audio_thread", "Failed to decode audio source.");
                    eprintln!("[AudioPlayer][ERROR] Failed to decode audio source.");
                    stop_audio_session(&mut self.session);
                    self.paused_since = None;
                    let failed_state = self.inner.lock().ok().map(|mut state| {
                        apply_failed_load(&mut state);
                    });
                    self.pending_state_emit |= failed_state.is_some();
                    return ControlFlow::Continue(());
                }
            }
        };

        let source_spec = DecodedTrackSpec {
            sample_rate: source.sample_rate(),
            channels: source.channels() as u32,
            bits_per_sample: source.bits_per_sample(),
        };
        debug_log_event(
            "audio_thread",
            &format!(
                "Track specs: sample_rate={}, channels={}, bits_per_sample={:?}",
                source_spec.sample_rate, source_spec.channels, source_spec.bits_per_sample
            ),
        );

        let reused_output = self.session.is_some();
        let mut output = match self.session.take() {
            Some(active) => {
                let AudioSession { output, sink } = active;
                sink.stop();
                drop(sink);
                output
            }
            None => {
                match AudioOutput::open_for_source(source_spec.sample_rate, source_spec.channels) {
                    Ok(new_output) => {
                        if new_output.summary().fallback_reason.is_some() {
                            debug_log_event("audio_output", "Output fallback engaged.");
                            eprintln!("[AudioPlayer][WARN] Output fallback engaged.");
                        }
                        new_output
                    }
                    Err(_err) => {
                        eprintln!("[AudioPlayer][ERROR] Failed to open audio output.");
                        return ControlFlow::Continue(());
                    }
                }
            }
        };
        if output.is_native_for(source_spec.sample_rate, source_spec.channels) {
            output.clear_fallback_if_native_for(source_spec.sample_rate, source_spec.channels);
        } else if reused_output {
            debug_log_event(
                "audio_thread",
                &format!(
                    "Recreating output for source: old={} Hz/{} ch, new={} Hz/{} ch",
                    output.summary().sample_rate,
                    output.summary().channels,
                    source_spec.sample_rate,
                    source_spec.channels
                ),
            );
            match AudioOutput::open_for_source(source_spec.sample_rate, source_spec.channels) {
                Ok(new_output) => output = new_output,
                Err(_err) => {
                    eprintln!("[AudioPlayer][ERROR] Failed to reopen audio output.");
                }
            }
        }
        let mut output_summary = output.summary().clone();

        // Create a fresh sink for the new track
        debug_log_event("audio_thread", "Creating new Sink for track");
        let mut sink = match Sink::try_new(output.handle()) {
            Ok(s) => s,
            Err(_error) => {
                debug_log_event("audio_thread", "Failed to create audio sink.");
                eprintln!("[AudioPlayer][ERROR] Failed to create audio sink.");
                return ControlFlow::Continue(());
            }
        };
        sink.pause();

        // Apply volume to the new sink (deferred from coalescing loop,
        // or restored from shared state for continuity)
        if let Some(vol) = pending_volume {
            sink.set_volume(vol);
        } else if let Ok(state) = self.inner.lock() {
            sink.set_volume(state.volume);
        }

        apply_track_eq_for_load(
            &self.eq_params,
            &self.global_eq_params,
            track_eq_override.as_ref(),
        );

        debug_log_event("audio_thread", "Creating EqSource and appending to sink");
        let normalized_source = NormalizationSource::new(
            source,
            Arc::clone(&self.normalization_params),
            track.replaygain_track_gain,
            track.replaygain_track_peak,
        );
        let eq_source = EqSource::new(normalized_source, Arc::clone(&self.eq_params));
        sink.append(eq_source.fade_in(TRACK_START_FADE));
        debug_log_event("audio_thread", "Source appended to sink");

        let mut seek_used_fallback = false;
        if let Some(position_secs) = seek_after_load {
            let duration = Duration::from_secs_f64(position_secs.max(0.0));
            debug_log_event(
                "audio_thread",
                &format!("Performing initial seek to {}s", position_secs),
            );
            if let Err(_error) = sink.try_seek(duration) {
                debug_log_event("audio_thread", "Initial seek failed; attempting fallback.");
                eprintln!("[AudioPlayer][WARN] Initial seek failed after load; using fallback");
                match open_session_at(
                    &path,
                    position_secs,
                    pending_volume.as_ref().copied().unwrap_or_else(|| {
                        self.inner.lock().map(|state| state.volume).unwrap_or(1.0)
                    }),
                    &self.eq_params,
                    &self.normalization_params,
                    track.replaygain_track_gain,
                    track.replaygain_track_peak,
                ) {
                    Ok((new_session, _, reopened_summary, used_fallback)) => {
                        sink.stop();
                        output = new_session.output;
                        sink = new_session.sink;
                        output_summary = reopened_summary;
                        seek_used_fallback = used_fallback;
                    }
                    Err(_fallback_error) => {
                        eprintln!("[AudioPlayer][ERROR] Initial fallback seek failed.");
                        seek_after_load = None;
                    }
                }
            }
        }
        if play_after_load {
            debug_log_event("audio_thread", "Playing sink");
            sink.play();
        } else {
            debug_log_event("audio_thread", "Pausing sink");
            sink.pause();
        }

        // Capture the cumulative sink position for a normally queued track.
        // A seeked source reports an absolute track position, so its baseline
        // must stay at zero.
        let current_baseline = if seek_after_load.is_some() {
            0.0
        } else {
            sink.get_pos().as_secs_f64()
        };

        // Update shared state
        if let Ok(mut state) = self.inner.lock() {
            advance_track_revision(&mut state);
            state.is_playing = play_after_load;
            state.current_track = Some(track.as_ref().clone());
            state.duration_secs = track.duration_secs;
            state.sink_baseline_secs = current_baseline;
            state.position_secs = seek_after_load.unwrap_or(0.0);
            state.current_path = Some(path.clone());
            state.queued_track = None;
            state.queued_path = None;
            state.sample_rate = source_spec.sample_rate;
            state.channels = source_spec.channels;
            state.bits_per_sample = source_spec.bits_per_sample;
            update_output_state(&mut state, &output_summary);
            state.seek_position_offset = seek_after_load
                .filter(|_| seek_used_fallback)
                .unwrap_or(0.0);
            state.seek_guard_until = seek_after_load
                .filter(|_| !seek_used_fallback)
                .map(|_| Instant::now() + Duration::from_millis(50));
        }

        if playback_debug_enabled() {
            debug_log_event(
                "audio_thread",
                &format!("Track loaded in {:?}.", load_start.elapsed()),
            );
        }

        if let Some(next_track) = next_preload_candidate(&self.app_handle) {
            let preload_start = Instant::now();
            let next_path = next_track.file_path.clone();
            match append_decoded_track(
                &sink,
                &next_track,
                &self.eq_params,
                &self.normalization_params,
                &output_summary,
            ) {
                Ok(PreloadOutcome::Appended(spec)) => {
                    if let Ok(mut state) = self.inner.lock() {
                        state.queued_path = Some(next_path);
                        state.queued_track = Some(next_track);
                        state.queued_sample_rate = Some(spec.sample_rate);
                        state.queued_channels = Some(spec.channels);
                        state.queued_bits_per_sample = spec.bits_per_sample;
                    }
                    if playback_debug_enabled() {
                        debug_log_event(
                            "audio_thread",
                            &format!("Preloaded next track in {:?}.", preload_start.elapsed()),
                        );
                    }
                }
                Ok(PreloadOutcome::Skipped { spec, reason }) => {
                    debug_log_event(
                        "audio_thread",
                        &format!(
                            "Preload skipped: {reason}; next specs={} Hz/{} ch/{:?}",
                            spec.sample_rate, spec.channels, spec.bits_per_sample
                        ),
                    );
                    if playback_debug_enabled() {
                        debug_log_event("audio_thread", "Preload skipped.");
                    }
                }
                Err(_) => {
                    eprintln!("[AudioPlayer][ERROR] Failed to preload next track.");
                }
            }
        }
        self.session = Some(AudioSession { output, sink });
        self.paused_since = (!play_after_load).then(Instant::now);
        self.pending_state_emit = true;
        ControlFlow::Continue(())
    }

    fn handle_pause(&mut self) {
        let paused_sink_position = self.session.as_mut().map(|active| {
            active.sink.pause();
            self.paused_since = Some(Instant::now());
            active.sink.get_pos().as_secs_f64()
        });
        let command_update = if let Ok(mut state) = self.inner.lock() {
            state.is_playing = false;
            if let Some(sink_position) = paused_sink_position {
                state.position_secs =
                    state.seek_position_offset + (sink_position - state.sink_baseline_secs);
            }
            Some(())
        } else {
            None
        };
        if command_update.is_some() {
            self.pending_state_emit = true;
        }
    }

    fn handle_resume(&mut self) {
        self.paused_since = None;
        let mut restored_session = false;
        if self.session.is_none() {
            let resume_request = self.inner.lock().ok().and_then(|state| {
                let track = state.current_track.as_ref()?;
                Some((
                    state.current_path.clone()?,
                    state.position_secs,
                    state.volume,
                    track.replaygain_track_gain,
                    track.replaygain_track_peak,
                ))
            });
            if let Some((path, position, volume, gain, peak)) = resume_request {
                match open_session_at(
                    &path,
                    position,
                    volume,
                    &self.eq_params,
                    &self.normalization_params,
                    gain,
                    peak,
                ) {
                    Ok((new_session, spec, output_summary, used_fallback)) => {
                        if let Ok(mut state) = self.inner.lock() {
                            state.position_secs = position;
                            state.sink_baseline_secs = 0.0;
                            state.seek_position_offset = if used_fallback { position } else { 0.0 };
                            state.seek_guard_until = (!used_fallback)
                                .then(|| Instant::now() + Duration::from_millis(50));
                            state.sample_rate = spec.sample_rate;
                            state.channels = spec.channels;
                            state.bits_per_sample = spec.bits_per_sample;
                            state.queued_track = None;
                            state.queued_path = None;
                            state.queued_sample_rate = None;
                            state.queued_channels = None;
                            state.queued_bits_per_sample = None;
                            update_output_state(&mut state, &output_summary);
                        }
                        self.session = Some(new_session);
                        restored_session = true;
                    }
                    Err(_) => {
                        eprintln!("[AudioPlayer][ERROR] Failed to restore playback session.");
                    }
                }
            }
        }
        if restored_session
            && let (Some(active), Some(next_track)) = (
                self.session.as_ref(),
                next_preload_candidate(&self.app_handle),
            )
        {
            let next_path = next_track.file_path.clone();
            if let Ok(PreloadOutcome::Appended(spec)) = append_decoded_track(
                &active.sink,
                &next_track,
                &self.eq_params,
                &self.normalization_params,
                active.output.summary(),
            ) && let Ok(mut state) = self.inner.lock()
            {
                state.queued_path = Some(next_path);
                state.queued_track = Some(next_track);
                state.queued_sample_rate = Some(spec.sample_rate);
                state.queued_channels = Some(spec.channels);
                state.queued_bits_per_sample = spec.bits_per_sample;
            }
        }
        if let Some(active) = self.session.as_mut() {
            active.sink.play();
            if let Ok(mut state) = self.inner.lock() {
                state.is_playing = true;
            }
            self.pending_state_emit = true;
        }
    }

    fn handle_stop(&mut self, context: StopContext) {
        if matches!(context, StopContext::Standalone) {
            self.paused_since = None;
        }
        if let Some(active) = self.session.as_mut() {
            active.sink.pause();
            active.sink.clear();
        }
        if let Ok(mut state) = self.inner.lock() {
            advance_progress_generation(&mut state);
            advance_track_revision(&mut state);
            state.is_playing = false;
            state.current_track = None;
            state.current_path = None;
            state.queued_track = None;
            state.queued_path = None;
            state.position_secs = 0.0;
            state.duration_secs = 0.0;
            state.sample_rate = 48_000;
            state.channels = 2;
            state.bits_per_sample = None;
            state.seek_position_offset = 0.0;
            state.seek_guard_until = None;
            if matches!(context, StopContext::Standalone) {
                state.sink_baseline_secs = 0.0;
            }
            self.pending_state_emit = true;
        } else if matches!(context, StopContext::DuringLoad) {
            self.pending_state_emit = true;
        }
    }

    fn handle_seek(&mut self, position_secs: f64) {
        let Some((duration_secs, was_playing, fallback_request)) =
            self.inner.lock().ok().map(|state| {
                (
                    state.duration_secs,
                    state.is_playing,
                    state.current_path.clone().map(|path| {
                        let track = state.current_track.as_ref();
                        (
                            path,
                            state.volume,
                            track.and_then(|track| track.replaygain_track_gain),
                            track.and_then(|track| track.replaygain_track_peak),
                        )
                    }),
                )
            })
        else {
            return;
        };

        let Some(position_secs) = normalized_seek_position(position_secs, duration_secs) else {
            return;
        };

        let had_session = self.session.is_some();
        let mut seek_applied = false;
        if let Some(active) = self.session.as_mut() {
            if let Err(_error) = active.sink.try_seek(Duration::from_secs_f64(position_secs)) {
                eprintln!("[AudioPlayer][WARN] Fast seek failed; using fallback.");
                if let Some((path, volume, gain_db, peak)) = fallback_request {
                    match reopen_sink_at(
                        &mut active.output,
                        &mut active.sink,
                        &path,
                        position_secs,
                        volume,
                        &self.eq_params,
                        &self.normalization_params,
                        gain_db,
                        peak,
                    ) {
                        Ok((spec, output_summary, used_fallback)) => {
                            if !was_playing {
                                active.sink.pause();
                            }
                            if let Ok(mut state) = self.inner.lock() {
                                state.position_secs = position_secs;
                                state.sink_baseline_secs = 0.0;
                                state.seek_position_offset =
                                    if used_fallback { position_secs } else { 0.0 };
                                state.seek_guard_until = (was_playing && !used_fallback)
                                    .then(|| Instant::now() + Duration::from_millis(50));
                                state.sample_rate = spec.sample_rate;
                                state.channels = spec.channels;
                                state.bits_per_sample = spec.bits_per_sample;
                                state.queued_track = None;
                                state.queued_path = None;
                                state.queued_sample_rate = None;
                                state.queued_channels = None;
                                state.queued_bits_per_sample = None;
                                update_output_state(&mut state, &output_summary);
                            }
                            seek_applied = true;
                        }
                        Err(_) => {
                            eprintln!("[AudioPlayer][ERROR] Fallback seek failed.");
                        }
                    }
                }
            } else {
                if let Ok(mut state) = self.inner.lock() {
                    state.position_secs = position_secs;
                    state.seek_position_offset = 0.0;
                    state.seek_guard_until =
                        was_playing.then(|| Instant::now() + Duration::from_millis(50));
                }
                seek_applied = true;
            }
        }

        // When the output was released during a long pause, keep the new
        // position in shared state. Resume will reopen the decoder there.
        if !had_session
            && let Ok(mut state) = self.inner.lock()
            && state.current_track.is_some()
        {
            state.position_secs = position_secs;
            state.seek_position_offset = 0.0;
            state.seek_guard_until = None;
            seek_applied = true;
        }

        if seek_applied {
            if let Ok(mut state) = self.inner.lock() {
                advance_progress_generation(&mut state);
            }
            self.pending_state_emit = true;
        }
    }

    fn handle_timeout(&mut self) {
        if self.pending_state_emit && self.session.is_none() {
            let command_update = self.inner.lock().ok().map(|mut state| {
                advance_progress_sequence(&mut state);
                (
                    playback_state_from_inner(&state, &self.eq_params),
                    playback_signature(&state),
                )
            });
            if let Some((playback_state, signature)) = command_update {
                let now = publish_command_state(&self.app_handle, &playback_state);
                self.last_emit_sig = Some(signature);
                self.last_progress_emit = now;
                self.last_media_progress_update = Some(now);
                self.pending_state_emit = false;
            }
        }

        let Some(active) = self.session.as_ref() else {
            return;
        };
        let sink_pos = active.sink.get_pos().as_secs_f64();
        self.recover_stalled_output(sink_pos);
        let stale_handoff = self.promote_and_preload(sink_pos);
        self.check_track_completion(stale_handoff);
        self.publish_updates();
    }

    fn recover_stalled_output(&mut self, sink_pos: f64) {
        let Some(AudioSession { output, sink }) = self.session.as_mut() else {
            return;
        };

        let mut recovery_request = None;
        let now = Instant::now();

        if let Ok(state) = self.inner.lock() {
            let stuck = state.is_playing
                && state.current_path.is_some()
                && !sink.empty()
                && sink_pos + 0.001 >= self.last_sink_pos
                && sink_pos <= self.last_sink_pos + 0.001
                && state.position_secs + 1.0 < state.duration_secs;

            if stuck {
                let since = self.stalled_since.get_or_insert(now);
                let retry_due = self
                    .last_recovery_attempt
                    .is_none_or(|attempt| now.duration_since(attempt) >= Duration::from_secs(5));
                if retry_due && now.duration_since(*since) >= Duration::from_secs(2) {
                    recovery_request = state.current_path.as_ref().map(|path| {
                        let gain = state
                            .current_track
                            .as_ref()
                            .and_then(|track| track.replaygain_track_gain);
                        let peak = state
                            .current_track
                            .as_ref()
                            .and_then(|track| track.replaygain_track_peak);
                        (path.clone(), state.position_secs, state.volume, gain, peak)
                    });
                    self.last_recovery_attempt = Some(now);
                }
            } else {
                self.stalled_since = None;
                self.last_sink_pos = sink_pos;
            }
        }

        if let Some((path, position_secs, volume, gain_db, peak)) = recovery_request {
            // ponytail: watchdog-based recovery; replace with cpal device events if rodio exposes them here.
            match reopen_sink_at(
                output,
                sink,
                &path,
                position_secs,
                volume,
                &self.eq_params,
                &self.normalization_params,
                gain_db,
                peak,
            ) {
                Ok((spec, output_summary, used_fallback)) => {
                    if playback_debug_enabled() {
                        debug_log_event("audio_thread", "Recovered stalled audio output.");
                    }
                    self.last_sink_pos = if used_fallback { 0.0 } else { position_secs };
                    self.stalled_since = None;
                    if let Ok(mut state) = self.inner.lock() {
                        state.is_playing = true;
                        state.position_secs = position_secs;
                        state.sink_baseline_secs = 0.0;
                        state.seek_position_offset =
                            if used_fallback { position_secs } else { 0.0 };
                        state.seek_guard_until =
                            (!used_fallback).then(|| Instant::now() + Duration::from_millis(50));
                        state.sample_rate = spec.sample_rate;
                        state.channels = spec.channels;
                        state.bits_per_sample = spec.bits_per_sample;
                        state.queued_track = None;
                        state.queued_path = None;
                        update_output_state(&mut state, &output_summary);
                    }
                }
                Err(_) => {
                    eprintln!("[AudioPlayer][ERROR] Failed to recover stalled audio output.");
                }
            }
        }
    }

    fn promote_and_preload(&mut self, sink_pos: f64) -> bool {
        let app_handle = self.app_handle.clone();
        let queue_state = app_handle.try_state::<QueueState>();
        let Some(AudioSession { output, sink }) = self.session.as_mut() else {
            return false;
        };
        let can_promote = sink.len() == 1;

        let step = promote_queued_track_transition(
            &self.inner,
            queue_state.as_deref(),
            can_promote,
            sink_pos,
            || sink.stop(),
            |track, queue_position| {
                record_play(&app_handle, &track.id);
                if let Some(payload) = queue_position {
                    emit_queue_position_changed(&app_handle, payload);
                }
            },
        );
        let should_preload_after_promotion = match step {
            Ok(PromotionStep::Promoted { .. }) => {
                self.pending_state_emit = true;
                true
            }
            Ok(PromotionStep::StalePreloadDiscarded) => return true,
            Ok(PromotionStep::None) => false,
            Err(error) => {
                eprintln!("[AudioPlayer][ERROR] Failed to serialize gapless promotion: {error}");
                false
            }
        };

        if should_preload_after_promotion
            && let Ok(_transition) = lock_playback_transition()
            && let Some(next_track) = next_preload_candidate(&app_handle)
        {
            let next_path = next_track.file_path.clone();
            match append_decoded_track(
                sink,
                &next_track,
                &self.eq_params,
                &self.normalization_params,
                output.summary(),
            ) {
                Ok(PreloadOutcome::Appended(spec)) => {
                    if let Ok(mut state) = self.inner.lock() {
                        state.queued_path = Some(next_path);
                        state.queued_track = Some(next_track);
                        state.queued_sample_rate = Some(spec.sample_rate);
                        state.queued_channels = Some(spec.channels);
                        state.queued_bits_per_sample = spec.bits_per_sample;
                    }
                }
                Ok(PreloadOutcome::Skipped { spec, reason }) => {
                    debug_log_event(
                        "audio_thread",
                        &format!(
                            "Preload skipped: {reason}; next specs={} Hz/{} ch/{:?}",
                            spec.sample_rate, spec.channels, spec.bits_per_sample
                        ),
                    );
                }
                Err(_) => {
                    eprintln!("[AudioPlayer][ERROR] Failed to preload after track promotion.");
                }
            }
        }
        false
    }

    fn check_track_completion(&mut self, mut should_emit_ended: bool) {
        let Some(AudioSession { sink, .. }) = self.session.as_mut() else {
            return;
        };
        // Check if the sink has finished playing its current track
        let mut track_ended = sink.empty();

        // Failsafe: if rodio doesn't report empty, but we've exceeded duration by 1s
        if let Ok(state) = self.inner.lock()
            && !track_ended
            && state.is_playing
            && state.duration_secs > 0.0
            && state.position_secs >= state.duration_secs + 1.0
        {
            track_ended = true;
        }

        if track_ended {
            if let Ok(mut state) = self.inner.lock()
                && state.is_playing
            {
                state.is_playing = false;
                state.position_secs = state.duration_secs;
                should_emit_ended = true;
            }
        } else if let Ok(mut state) = self.inner.lock()
            && state.is_playing
        {
            update_position_from_sink(&mut state, sink.get_pos().as_secs_f64(), Instant::now());
        }

        if should_emit_ended {
            self.release_after_track_end = true;
            if let (Some(player), Some(queue), Some(db)) = (
                self.app_handle.try_state::<AudioPlayer>(),
                self.app_handle.try_state::<QueueState>(),
                self.app_handle.try_state::<Database>(),
            ) && let Err(_err) = crate::playback::advance::advance_to_next(
                &self.app_handle,
                false,
                &player,
                &queue,
                &db,
                crate::playback::transition::current_playback_transition(),
            ) {
                eprintln!("[AudioPlayer][ERROR] Automatic track advance failed.");
            }
        }
    }

    fn publish_updates(&mut self) {
        let mut state_to_emit = None;
        let mut progress_to_emit = None;
        if let Ok(mut state) = self.inner.lock() {
            let sig = playback_signature(&state);
            let changed = self.pending_state_emit || self.last_emit_sig.as_ref() != Some(&sig);
            let now = Instant::now();
            let since_last = now.duration_since(self.last_progress_emit);
            let min_elapsed = since_last >= PLAYBACK_STATE_MIN_INTERVAL;
            let progress_due =
                playback_progress_due(self.last_progress_event, now, state.is_playing);
            if min_elapsed && changed {
                advance_progress_sequence(&mut state);
                state_to_emit =
                    Some((playback_state_from_inner(&state, &self.eq_params), sig, now));
            } else if progress_due {
                advance_progress_sequence(&mut state);
                progress_to_emit = Some(PlaybackProgressPayload {
                    position_secs: state.position_secs,
                    duration_secs: state.duration_secs,
                    generation: state.progress_generation,
                    sequence: state.progress_sequence,
                });
            }
        }

        if let Some((mut playback_state, sig, now)) = state_to_emit {
            let state_changed =
                self.pending_state_emit || self.last_emit_sig.as_ref() != Some(&sig);
            let frontend_visible = self
                .app_handle
                .try_state::<FrontendVisible>()
                .is_none_or(|state| state.0.load(std::sync::atomic::Ordering::Relaxed));
            if state_changed || frontend_visible {
                emit_playback_state(&self.app_handle, &mut playback_state);
                let progress = PlaybackProgressPayload {
                    position_secs: playback_state.position_secs,
                    duration_secs: playback_state.duration_secs,
                    generation: playback_state.progress_generation,
                    sequence: playback_state.progress_sequence,
                };
                self.app_handle
                    .emit("playback-progress", &progress)
                    .unwrap_or_else(|_error| {
                        eprintln!("[AudioPlayer][ERROR] Failed to emit playback-progress.");
                    });
            }

            // Update System Media Controls (MPRIS / SMTC)
            if let Some(controls_state) = self
                .app_handle
                .try_state::<Mutex<souvlaki::MediaControls>>()
                && let Ok(mut controls) = controls_state.lock()
            {
                // Update playback position/status
                if media_progress_due(self.last_media_progress_update, now, state_changed) {
                    let progress = Some(souvlaki::MediaPosition(Duration::from_secs_f64(
                        playback_state.position_secs.max(0.0),
                    )));
                    let playback = if playback_state.is_playing {
                        souvlaki::MediaPlayback::Playing { progress }
                    } else if playback_state.current_track.is_some() {
                        souvlaki::MediaPlayback::Paused { progress }
                    } else {
                        souvlaki::MediaPlayback::Stopped
                    };
                    if let Err(_error) = controls.set_playback(playback) {
                        eprintln!("[AudioPlayer][ERROR] Failed to update media playback state.");
                    }
                    self.last_media_progress_update = Some(now);
                }

                // Update Metadata if track changed
                let track_changed = self.last_emit_sig.as_ref().and_then(|sig| sig.1.as_ref())
                    != playback_state.current_track.as_ref().map(|t| &t.id);
                if track_changed || self.last_emit_sig.is_none() {
                    if let Some(ref track) = playback_state.current_track {
                        let cover_url = mpris_cover_url(&self.app_handle, track);
                        let metadata = souvlaki::MediaMetadata {
                            title: Some(&track.title),
                            artist: Some(&track.artist),
                            album: Some(&track.album),
                            cover_url: cover_url.as_deref(),
                            duration: Some(Duration::from_secs_f64(track.duration_secs.max(0.0))),
                        };
                        if let Err(_error) = controls.set_metadata(metadata) {
                            eprintln!("[AudioPlayer][ERROR] Failed to update media metadata.");
                        }
                    } else {
                        if let Err(_error) =
                            controls.set_metadata(souvlaki::MediaMetadata::default())
                        {
                            eprintln!("[AudioPlayer][ERROR] Failed to clear media metadata.");
                        }
                    }
                }
            }

            self.last_emit_sig = Some(sig);
            self.last_progress_emit = now;
            self.last_progress_event = now;
            self.pending_state_emit = false;
        }

        if let Some(progress) = progress_to_emit {
            let now = Instant::now();
            publish_progress_update(
                &self.app_handle,
                &progress,
                &mut self.last_media_progress_update,
                now,
            );
            self.last_progress_event = now;
        }
    }
}

fn apply_track_eq_for_load(
    eq_params: &EqParams,
    global_eq_params: &EqParams,
    track_eq_override: Option<&TrackEqOverride>,
) {
    if let Some(override_) = track_eq_override {
        let mut gains = [0.0; BAND_COUNT];
        for (slot, gain) in gains.iter_mut().zip(&override_.gains) {
            *slot = *gain;
        }
        eq_params.set(override_.enabled, override_.preamp_db, gains);
    } else {
        eq_params.apply_snapshot(&global_eq_params.snapshot());
    }
}

#[cfg(test)]
mod track_eq_load_tests {
    use super::apply_track_eq_for_load;
    use crate::audio::eq::{BAND_COUNT, EqParams};
    use crate::models::TrackEqOverride;

    fn track_override() -> TrackEqOverride {
        TrackEqOverride {
            track_id: "track-2".to_string(),
            enabled: true,
            preamp_db: -2.5,
            gains: vec![1.0, -1.0],
            updated_at: "test".to_string(),
        }
    }

    #[test]
    fn track_override_is_applied_to_eq_before_source_construction() {
        let global = EqParams::new();
        global.set(false, 3.0, [0.5; BAND_COUNT]);
        let effective = EqParams::new();
        effective.set(true, 8.0, [-4.0; BAND_COUNT]);

        apply_track_eq_for_load(&effective, &global, Some(&track_override()));

        let snapshot = effective.snapshot();
        assert!(snapshot.enabled);
        assert_eq!(snapshot.preamp_db, -2.5);
        assert_eq!(snapshot.gains_db[0], 1.0);
        assert_eq!(snapshot.gains_db[1], -1.0);
        assert!(snapshot.gains_db[2..].iter().all(|gain| *gain == 0.0));
    }

    #[test]
    fn a_track_without_override_uses_the_latest_global_eq_snapshot() {
        let global = EqParams::new();
        let effective = EqParams::new();
        effective.set(true, 8.0, [-4.0; BAND_COUNT]);
        global.set(true, 1.5, [2.0; BAND_COUNT]);

        apply_track_eq_for_load(&effective, &global, None);

        let snapshot = effective.snapshot();
        assert!(snapshot.enabled);
        assert_eq!(snapshot.preamp_db, 1.5);
        assert_eq!(snapshot.gains_db, [2.0; BAND_COUNT]);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        pending_state_emit_due, progress_publication_due, refresh_state_progress_for_publication,
        update_position_from_sink_fields,
    };
    use crate::audio::player::AudioPlayer;
    use crate::playback::queue::QueueState;
    use std::time::{Duration, Instant};

    #[test]
    fn queued_commands_cannot_starve_a_due_state_publication() {
        let last_emit = Instant::now();
        assert!(!pending_state_emit_due(
            true,
            last_emit,
            last_emit + Duration::from_millis(49)
        ));
        assert!(pending_state_emit_due(
            true,
            last_emit,
            last_emit + Duration::from_millis(50)
        ));
        assert!(!pending_state_emit_due(
            false,
            last_emit,
            last_emit + Duration::from_secs(1)
        ));
    }

    #[test]
    fn continuous_ready_commands_cannot_starve_progress_publication() {
        let (tx, rx) = std::sync::mpsc::channel();
        let start = Instant::now();
        let mut last_progress = start;
        let mut published_at = Vec::new();

        // Keep the receiver ready on every outer-loop iteration. This exercises
        // the production deadline predicate before a nonblocking command read.
        for elapsed_ms in (25..=300).step_by(25) {
            tx.send(()).unwrap();
            let now = start + Duration::from_millis(elapsed_ms);
            if progress_publication_due(true, true, last_progress, now) {
                published_at.push(elapsed_ms);
                last_progress = now;
            }
            assert!(rx.try_recv().is_ok());
        }

        assert_eq!(published_at, [100, 200, 300]);
        assert!(!progress_publication_due(
            true,
            false,
            last_progress,
            start + Duration::from_millis(300)
        ));
    }

    #[test]
    fn coalesced_state_publications_sample_position_during_continuous_commands() {
        let (tx, rx) = std::sync::mpsc::channel();
        let start = Instant::now();
        let mut last_state_emit = start;
        let mut last_progress_event = start;
        let mut position_secs = 0.0;
        let mut seek_guard_until = None;
        let mut published_positions = Vec::new();

        // A control command stays ready every 25 ms. Coalesced playback-state
        // events also carry playback-progress, so they must sample the sink
        // before resetting the independent progress deadline.
        for elapsed_ms in (25..=300).step_by(25) {
            tx.send(()).unwrap();
            let now = start + Duration::from_millis(elapsed_ms);
            if pending_state_emit_due(true, last_state_emit, now) {
                let sink_position_secs = elapsed_ms as f64 / 1000.0;
                let sampled = refresh_state_progress_for_publication(
                    true,
                    Some(sink_position_secs),
                    &mut last_progress_event,
                    now,
                    |sink_position| {
                        update_position_from_sink_fields(
                            &mut position_secs,
                            0.0,
                            0.0,
                            &mut seek_guard_until,
                            sink_position,
                            now,
                        );
                    },
                );
                assert!(sampled);
                last_state_emit = now;
                published_positions.push(position_secs);
            }
            assert!(rx.try_recv().is_ok());
        }

        assert_eq!(published_positions.len(), 6);
        for (actual, expected) in published_positions
            .iter()
            .zip([0.05_f64, 0.10, 0.15, 0.20, 0.25, 0.30])
        {
            assert!((actual - expected).abs() < 1e-9);
        }
        assert!(!progress_publication_due(
            true,
            true,
            last_progress_event,
            start + Duration::from_millis(300)
        ));
    }

    fn promotion_fixture() -> (
        AudioPlayer,
        QueueState,
        std::path::PathBuf,
        crate::models::Track,
        crate::models::Track,
    ) {
        use crate::models::Track;
        use crate::playback::preferences::PlaybackPreferencesStore;
        use crate::playback::queue::PlaybackQueue;
        use std::sync::Mutex;

        let track = |id: &str, title: &str| Track {
            id: id.to_string(),
            title: title.to_string(),
            artist: "Artist".to_string(),
            album: "Album".to_string(),
            album_artist: "Artist".to_string(),
            genre: "Genre".to_string(),
            year: Some(2024),
            track_number: Some(1),
            disc_number: Some(1),
            duration_secs: 180.0,
            file_path: format!("/music/{id}.mp3"),
            file_size: 1024,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            normalization_source: None,
            file_modified_unix: None,
            date_added: "2024-01-01T00:00:00Z".to_string(),
        };
        let current = track("current", "Current title");
        let duplicate = track("duplicate", "Duplicate title");
        let survivor = track("survivor", "Survivor title");
        let prefs_path =
            std::env::temp_dir().join(format!("viby-gapless-alias-{}.json", uuid::Uuid::new_v4()));
        let preferences = PlaybackPreferencesStore::open(&prefs_path);
        let (player, _commands) = AudioPlayer::new_without_audio_thread(&preferences);
        player.seed_current_track_for_tests(current.clone(), 1.0);
        player.seed_queued_track_for_tests(duplicate.clone());
        player.seed_playing_state_for_tests(true);
        let queue = QueueState(Mutex::new(PlaybackQueue::new()));
        {
            let mut q = queue.0.lock().expect("queue lock");
            q.add(current);
            q.add(duplicate.clone());
            q.jump_to(0);
        }
        (player, queue, prefs_path, duplicate, survivor)
    }

    fn assert_promotion_waits_for_alias_merge(commit_succeeds: bool) {
        use crate::error::AppError;
        use crate::playback::metadata_refresh::apply_playback_alias_merge_for_tests;
        use crate::playback::transition::{
            playback_transition_is_locked, serialize_playback_transition_test,
        };
        use std::collections::HashMap;
        use std::sync::mpsc;
        use std::thread;
        use std::time::Duration;

        let _serial = serialize_playback_transition_test();
        let (player, queue, prefs_path, duplicate, survivor) = promotion_fixture();
        let survivor_id = survivor.id.clone();
        let replacements = HashMap::from([(duplicate.id.clone(), survivor)]);
        let (commit_entered_tx, commit_entered_rx) = mpsc::channel();
        let (release_commit_tx, release_commit_rx) = mpsc::channel();
        let (promotion_started_tx, promotion_started_rx) = mpsc::channel();
        let (promotion_done_tx, promotion_done_rx) = mpsc::channel();
        thread::scope(|scope| {
            let player_ref = &player;
            let queue_ref = &queue;
            let replacements_ref = &replacements;
            let merge = scope.spawn(move || {
                let result = apply_playback_alias_merge_for_tests(
                    player_ref,
                    queue_ref,
                    replacements_ref,
                    || {
                        assert!(playback_transition_is_locked());
                        commit_entered_tx.send(()).expect("signal commit");
                        release_commit_rx
                            .recv_timeout(Duration::from_secs(5))
                            .expect("wait for commit release");
                        if commit_succeeds {
                            Ok(())
                        } else {
                            Err(AppError::Other("injected merge failure".to_string()))
                        }
                    },
                );
                assert_eq!(result.is_ok(), commit_succeeds);
            });
            commit_entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("merge reached commit");
            let promotion = scope.spawn(move || {
                promotion_started_tx
                    .send(())
                    .expect("signal promotion start");
                let result =
                    super::promote_queued_track_for_tests(player_ref, queue_ref, true, 2.0);
                promotion_done_tx
                    .send(result)
                    .expect("signal promotion done");
            });
            promotion_started_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("promotion started");
            assert!(
                promotion_done_rx
                    .recv_timeout(Duration::from_millis(100))
                    .is_err(),
                "gapless promotion must wait for alias merge and rollback"
            );
            release_commit_tx.send(()).expect("release commit");
            merge.join().expect("merge join");
            let promoted = promotion_done_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("promotion completes after merge transition")
                .expect("promotion succeeds");
            assert!(promoted);
            promotion.join().expect("promotion join");
        });

        let expected_id = if commit_succeeds {
            survivor_id.as_str()
        } else {
            duplicate.id.as_str()
        };
        let state = player.get_state();
        assert_eq!(state.current_track.expect("current track").id, expected_id);
        let q = queue.0.lock().expect("queue lock");
        assert_eq!(
            q.current().map(|track| track.id.as_str()),
            Some(expected_id)
        );
        let _ = std::fs::remove_file(prefs_path);
    }

    #[test]
    fn gapless_promotion_waits_for_failed_alias_merge_rollback() {
        assert_promotion_waits_for_alias_merge(false);
    }

    #[test]
    fn gapless_promotion_waits_for_successful_alias_merge_reconcile() {
        assert_promotion_waits_for_alias_merge(true);
    }
}
