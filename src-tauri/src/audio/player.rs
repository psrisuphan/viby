// =============================================================================
// audio/player.rs — Core audio playback engine
// =============================================================================
//
// This is the heart of Viby's audio system. Because rodio's `Sink` type
// cannot be safely shared between threads (it's not Send/Sync), we run all
// audio operations on a DEDICATED THREAD and communicate with it via channels.
//
// Architecture (think of it like a message queue):
//
//   ┌─────────────┐   mpsc channel    ┌─────────────────┐
//   │ Tauri cmds   │ ──── send ────▶  │ Audio Thread     │
//   │ (any thread) │                  │ (owns the Sink)  │
//   └─────────────┘                   └─────────────────┘
//                                            │
//                                      emits events
//                                            │
//                                            ▼
//                                     ┌────────────┐
//                                     │  Frontend   │
//                                     └────────────┘
//
// Key Rust concepts:
//   - `mpsc::channel` → like a message queue (multiple senders, one receiver)
//   - `std::thread::spawn` → creates a new OS thread
//   - `Arc<Mutex<T>>` → thread-safe shared pointer with a lock
//   - `Box<dyn Error>` → like `any` for errors — can hold any error type
// =============================================================================

use std::collections::HashMap;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter, Manager};

use crate::audio::decoder::SymphoniaDecoder;
use crate::audio::eq::{BAND_COUNT, BandConfig, EqParams, PEQ_BAND_COUNT, TrackEqProfile};
use crate::audio::normalization::NormalizationParams;
use crate::audio::output::OutputSummary;
use crate::audio::runtime::run_audio_thread;
use crate::integrations::media::queue_metadata;
use crate::library::play_history::queue_play_history;
use crate::models::{
    AudioPathStatus, PlaybackProgressPayload, PlaybackState, RepeatMode, Track, TrackEqOverride,
};
use crate::playback::preferences::{PlaybackPreferences, PlaybackPreferencesStore};
use crate::playback::queue::{PlaybackQueue, PreloadToken, QueueState};
use crate::playback::track_references::{
    refresh_track_from_updates, same_track_metadata, track_updates_by_id,
};
use crate::playback::transition::PlaybackTransitionTicket;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct LoadId(u64);

impl LoadId {
    pub(crate) const INITIAL: Self = Self(0);

    #[cfg(test)]
    pub(crate) const fn new(value: u64) -> Self {
        Self(value)
    }

    pub(crate) fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }
}

pub(crate) fn playback_debug_enabled() -> bool {
    std::env::var("VIBY_PLAYBACK_DEBUG")
        .map(|value| matches!(value.as_str(), "1" | "true" | "TRUE" | "yes" | "on"))
        .unwrap_or(false)
}

pub(crate) fn media_progress_due(last: Option<Instant>, now: Instant, state_changed: bool) -> bool {
    state_changed || last.is_none_or(|last| now.duration_since(last) >= Duration::from_secs(1))
}

const PLAYBACK_PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

pub(crate) fn playback_progress_due(last: Instant, now: Instant, is_playing: bool) -> bool {
    is_playing && now.duration_since(last) >= PLAYBACK_PROGRESS_INTERVAL
}

const PAUSED_AUDIO_RELEASE_DELAY: Duration = Duration::from_secs(30);

pub(crate) fn audio_command_timeout(
    is_playing: bool,
    paused_since: Option<Instant>,
    now: Instant,
) -> Option<Duration> {
    if is_playing {
        Some(Duration::from_millis(50))
    } else {
        paused_since
            .map(|paused| PAUSED_AUDIO_RELEASE_DELAY.saturating_sub(now.duration_since(paused)))
    }
}

pub(crate) fn audio_output_should_release(has_current_track: bool, track_ended: bool) -> bool {
    !has_current_track || track_ended
}

pub(crate) fn debug_log_event(event_type: &str, message: &str) {
    if playback_debug_enabled() {
        crate::utils::log_rust_event(event_type, message);
    }
}

pub(crate) fn record_play(app: &AppHandle, track_id: &str) {
    queue_play_history(app, track_id, "gapless_promotion");
}

/// Clear the shared playback state when the requested track cannot be loaded.
pub(crate) fn clear_playback_if_owned(state: &mut AudioPlayerInner, load_id: LoadId) -> bool {
    if !state.is_load(load_id) {
        return false;
    }
    advance_progress_generation(state);
    advance_track_revision(state);
    clear_playback(state);
    true
}

fn clear_playback(state: &mut AudioPlayerInner) {
    state.is_playing = false;
    state.current_track = None;
    state.active_track_eq = None;
    state.current_path = None;
    state.pending_load = None;
    state.clear_queued();
    state.position_secs = 0.0;
    state.duration_secs = 0.0;
    state.sample_rate = 48_000;
    state.channels = 2;
    state.bits_per_sample = None;
    state.seek_position_offset = 0.0;
    state.seek_guard_until = None;
    state.sink_baseline_secs = 0.0;
    state.output_sample_rate = None;
    state.output_channels = None;
    state.output_sample_format = None;
    state.output_fallback_reason = None;
}

/// Apply a track EQ profile to whichever active/queued sources match the
/// target identity. Returns whether the active source matched.
fn apply_track_eq_profile_to_state(
    state: &AudioPlayerInner,
    track_id: &str,
    profile: Option<TrackEqProfile>,
) -> bool {
    let active_matches = state.active_track_eq.is_some()
        && state
            .current_track
            .as_ref()
            .is_some_and(|track| track.id == track_id);
    if active_matches && let Some(active_eq) = state.active_track_eq.as_deref() {
        active_eq.set_track_override(profile);
    }
    if state
        .queued_track
        .as_ref()
        .is_some_and(|track| track.id == track_id)
        && let Some(queued_eq) = state.queued_track_eq.as_deref()
    {
        queued_eq.set_track_override(profile);
    }
    active_matches
}

// =============================================================================
// AudioCommand — messages we send to the audio thread
// =============================================================================

/// The latest queued load target. Alias reconciliation remaps this together
/// with the live slots so a queued load cannot install a deleted duplicate.
#[derive(Clone, Debug)]
pub(crate) struct PendingLoad {
    pub(crate) load_id: LoadId,
    pub(crate) track: Track,
    pub(crate) path: String,
}

/// Commands that can be sent to the audio thread.
pub(crate) struct LoadTrackRequest {
    pub(crate) load_id: LoadId,
    pub(crate) ticket: PlaybackTransitionTicket,
    pub(crate) path: String,
    pub(crate) track: Box<Track>,
    pub(crate) prepared_source: Option<Box<SymphoniaDecoder>>,
    pub(crate) track_eq_override: Option<TrackEqOverride>,
}

pub(crate) enum AudioCommand {
    LoadTrack(LoadTrackRequest),
    Pause,
    Resume,
    Stop(LoadId),
    Seek {
        load_id: LoadId,
        position_secs: f64,
    },
    SetVolume(f32),
    ToggleMute,
    RestoreVolumePreferences(PlaybackPreferences, Sender<Result<(), String>>),
    /// Gracefully shut down the audio thread.
    Shutdown(Sender<()>),
}

// =============================================================================
// AudioPlayerState — shared state between main thread and audio thread
// =============================================================================

/// Internal state shared between the audio thread and command handlers.
/// Protected by a Mutex so multiple threads can read/write safely.
/// (A Mutex is like a lock — only one thread can access the data at a time.)
#[derive(Debug)]
pub(crate) struct AudioPlayerInner {
    // Transport ownership is independent of progress publication and seeks.
    pub(crate) load_id: LoadId,
    /// Whether we're currently playing
    pub(crate) is_playing: bool,
    /// The currently loaded track (if any)
    pub(crate) current_track: Option<Track>,
    /// The file path of the currently loaded track (needed for seek fallback)
    pub(crate) current_path: Option<String>,
    /// Target metadata/path for the latest accepted load not installed yet.
    pub(crate) pending_load: Option<PendingLoad>,
    /// The next track already appended to the sink for gapless playback.
    pub(crate) queued_track: Option<Track>,
    pub(crate) active_track_eq: Option<Arc<EqParams>>,
    pub(crate) queued_track_eq: Option<Arc<EqParams>>,
    /// The path for the preloaded next track.
    pub(crate) queued_path: Option<String>,
    /// Current position in seconds (updated by the progress timer)
    pub(crate) position_secs: f64,
    /// Total duration of the current track
    pub(crate) duration_secs: f64,
    /// Identifies a continuous playback segment across track changes and seeks.
    pub(crate) progress_generation: u64,
    /// Identifies the currently assigned track slots across loads, stops, and
    /// track transitions. Progress-only updates such as seeks do not advance it.
    pub(crate) track_revision: u64,
    /// Orders progress snapshots within and across playback segments.
    pub(crate) progress_sequence: u64,
    /// Current volume level (0.0 to 1.0)
    pub(crate) volume: f32,
    /// Whether playback volume is muted.
    pub(crate) is_muted: bool,
    /// Last non-zero volume, restored when unmuting.
    pub(crate) previous_volume: f32,
    /// Sample rate of the currently loaded source, used for EQ/preamp calculations.
    pub(crate) sample_rate: u32,
    /// Number of audio channels in the currently loaded source.
    pub(crate) channels: u32,
    /// Bit depth (bits per sample) of the currently loaded source.
    pub(crate) bits_per_sample: Option<u32>,
    /// Native sample rate of the preloaded next track.
    pub(crate) queued_sample_rate: Option<u32>,
    /// Number of audio channels in the preloaded next track.
    pub(crate) queued_channels: Option<u32>,
    /// Bit depth of the preloaded next track.
    pub(crate) queued_bits_per_sample: Option<u32>,
    /// Actual sample rate selected for the output device.
    pub(crate) output_sample_rate: Option<u32>,
    /// Actual channel count selected for the output device.
    pub(crate) output_channels: Option<u32>,
    /// Actual sample format selected for the output device.
    pub(crate) output_sample_format: Option<String>,
    /// Why the output path fell back instead of matching the current source.
    pub(crate) output_fallback_reason: Option<String>,
    /// Added to sink.get_pos() to get the true file position.
    /// Non-zero after a fallback seek: the skipped source's get_pos() starts at 0,
    /// so we add the seek target to recover the real position.
    pub(crate) seek_position_offset: f64,
    /// The cumulative position of the sink when the current track started.
    /// Used to calculate per-track position: sink.get_pos() - sink_baseline_secs.
    pub(crate) sink_baseline_secs: f64,
    /// After a fast seek (try_seek), get_pos() may briefly return 0 before rodio
    /// updates its internal counter. We ignore get_pos() until this instant passes.
    pub(crate) seek_guard_until: Option<Instant>,
}

impl AudioPlayerInner {
    pub(crate) fn is_load(&self, load_id: LoadId) -> bool {
        self.load_id == load_id
    }

    pub(crate) fn is_owned_by(&self, owner: Option<LoadId>) -> bool {
        owner == Some(self.load_id)
    }

    /// Reset the preloaded-next-track bundle as one unit so its metadata,
    /// preload identity, and EQ params cannot drift apart.
    pub(crate) fn clear_queued(&mut self) {
        self.queued_track = None;
        self.queued_track_eq = None;
        self.queued_path = None;
        self.queued_sample_rate = None;
        self.queued_channels = None;
        self.queued_bits_per_sample = None;
    }

    /// The track source's EQ, inheriting the global profile when no track
    /// override block has been attached yet.
    pub(crate) fn active_eq_params<'a>(&'a self, global: &'a Arc<EqParams>) -> &'a EqParams {
        self.active_track_eq.as_deref().unwrap_or(global)
    }

    /// Commit the decoded occurrence and matching queue cursor together.
    pub(crate) fn commit_gapless_handoff(
        &mut self,
        queue: &mut PlaybackQueue,
        token: PreloadToken,
        sink_pos: f64,
    ) -> Option<String> {
        let next = queue.commit_preloaded_next(token)?.clone();
        advance_progress_generation(self);
        advance_track_revision(self);
        self.load_id = self.load_id.next();
        let queued_path = self.queued_path.take();
        let queued_sample_rate = self.queued_sample_rate.take();
        let queued_channels = self.queued_channels.take();
        let queued_bits_per_sample = self.queued_bits_per_sample.take();
        let active_eq = self.queued_track_eq.take();
        self.clear_queued();
        self.active_track_eq = active_eq;
        self.current_path = queued_path;
        self.duration_secs = next.duration_secs;
        let track_id = next.id.clone();
        self.current_track = Some(next);
        self.sample_rate = queued_sample_rate.unwrap_or(48_000);
        self.channels = queued_channels.unwrap_or(2);
        self.bits_per_sample = queued_bits_per_sample;
        self.sink_baseline_secs = sink_pos;
        self.position_secs = 0.0;
        self.seek_position_offset = 0.0;
        self.seek_guard_until = None;
        Some(track_id)
    }
}

pub(crate) fn advance_progress_sequence(state: &mut AudioPlayerInner) {
    state.progress_sequence = state.progress_sequence.wrapping_add(1);
}

pub(crate) fn advance_progress_generation(state: &mut AudioPlayerInner) {
    state.progress_generation = state.progress_generation.wrapping_add(1);
    advance_progress_sequence(state);
}

pub(crate) fn advance_track_revision(state: &mut AudioPlayerInner) {
    state.track_revision = state.track_revision.wrapping_add(1);
}

pub(crate) fn update_output_state(state: &mut AudioPlayerInner, output: &OutputSummary) {
    state.output_sample_rate = Some(output.sample_rate);
    state.output_channels = Some(output.channels);
    state.output_sample_format = Some(output.sample_format.clone());
    state.output_fallback_reason = output.fallback_reason.clone();
}

fn audio_path_status(state: &AudioPlayerInner, eq_params: &EqParams) -> AudioPathStatus {
    let snap = eq_params.snapshot();
    let has_track = state.current_track.is_some();
    let source_sample_rate = has_track.then_some(state.sample_rate);
    let source_channels = has_track.then_some(state.channels);
    let source_bits_per_sample = has_track.then_some(state.bits_per_sample).flatten();
    let rate_mismatch = has_track
        && state
            .output_sample_rate
            .is_some_and(|output_rate| output_rate != state.sample_rate);
    let channel_mismatch = has_track
        && state
            .output_channels
            .is_some_and(|output_channels| output_channels != state.channels);
    let resampling_active = rate_mismatch || channel_mismatch;
    let fallback_reason = state.output_fallback_reason.clone();
    let status = if !has_track {
        "idle"
    } else if fallback_reason.is_some() || state.output_sample_rate.is_none() {
        "fallback_device"
    } else if resampling_active {
        "resampled_dsp"
    } else if snap.enabled {
        "native_dsp"
    } else {
        "native"
    };

    AudioPathStatus {
        source_sample_rate,
        source_channels,
        source_bits_per_sample,
        output_sample_rate: state.output_sample_rate,
        output_channels: state.output_channels,
        output_sample_format: state.output_sample_format.clone(),
        dsp_enabled: snap.enabled,
        eq_mode: if snap.peq_mode {
            "parametric".to_string()
        } else {
            "graphic".to_string()
        },
        app_gain: state.volume,
        resampling_active,
        status: status.to_string(),
        fallback_reason,
    }
}

pub(crate) fn playback_state_from_inner(
    state: &AudioPlayerInner,
    eq_params: &EqParams,
) -> PlaybackState {
    PlaybackState {
        is_playing: state.is_playing,
        current_track: state.current_track.clone(),
        position_secs: state.position_secs,
        duration_secs: state.duration_secs,
        progress_generation: state.progress_generation,
        progress_sequence: state.progress_sequence,
        volume: state.volume,
        is_muted: state.is_muted,
        previous_volume: state.previous_volume,
        shuffle: false,
        repeat_mode: RepeatMode::Off,
        sample_rate: state.current_track.as_ref().map(|_| state.sample_rate),
        channels: state.current_track.as_ref().map(|_| state.channels),
        bits_per_sample: state.current_track.as_ref().and(state.bits_per_sample),
        audio_path: audio_path_status(state, eq_params),
    }
}

pub(crate) fn emit_playback_state(app: &AppHandle, state: &mut PlaybackState) {
    if let Some(queue) = app.try_state::<QueueState>()
        && let Ok(queue) = queue.0.lock()
    {
        state.shuffle = queue.is_shuffle();
        state.repeat_mode = queue.get_repeat_mode();
    }
    safe_emit(app, "playback-state", state);
}

fn default_playback_state() -> PlaybackState {
    PlaybackState {
        is_playing: false,
        current_track: None,
        position_secs: 0.0,
        duration_secs: 0.0,
        progress_generation: 0,
        progress_sequence: 0,
        volume: 1.0,
        is_muted: false,
        previous_volume: 1.0,
        shuffle: false,
        repeat_mode: RepeatMode::Off,
        sample_rate: None,
        channels: None,
        bits_per_sample: None,
        audio_path: AudioPathStatus::idle(),
    }
}

// =============================================================================
// AudioPlayer — the public API for controlling audio
// =============================================================================

thread_local! {
    pub(crate) static HOLDING_PLAYER_LOCK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub struct TrackedMutex<T> {
    inner: Mutex<T>,
}

impl<T> TrackedMutex<T> {
    pub fn new(val: T) -> Self {
        Self {
            inner: Mutex::new(val),
        }
    }

    pub fn lock(
        &self,
    ) -> Result<TrackedMutexGuard<'_, T>, std::sync::PoisonError<std::sync::MutexGuard<'_, T>>>
    {
        let guard = self.inner.lock()?;
        HOLDING_PLAYER_LOCK.with(|flag| flag.set(true));
        Ok(TrackedMutexGuard { guard })
    }
}

pub struct TrackedMutexGuard<'a, T> {
    guard: std::sync::MutexGuard<'a, T>,
}

impl<'a, T> Drop for TrackedMutexGuard<'a, T> {
    fn drop(&mut self) {
        HOLDING_PLAYER_LOCK.with(|flag| flag.set(false));
    }
}

impl<'a, T> std::ops::Deref for TrackedMutexGuard<'a, T> {
    type Target = T;
    fn deref(&self) -> &Self::Target {
        &self.guard
    }
}

impl<'a, T> std::ops::DerefMut for TrackedMutexGuard<'a, T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.guard
    }
}

pub(crate) fn safe_emit<S: serde::Serialize>(app: &AppHandle, event: &str, payload: &S) {
    HOLDING_PLAYER_LOCK.with(|flag| {
        assert!(
            !flag.get(),
            "DEADLOCK RISK: Attempted to emit event '{}' while holding AudioPlayerInner lock on the current thread!",
            event
        );
    });
    if let Err(error) = app.emit(event, payload) {
        eprintln!("[AudioPlayer] Failed to emit {event}: {error}");
    }
}

pub(crate) type PlaybackSignature = (bool, Option<String>, f64, f32);

pub(crate) fn playback_signature(state: &AudioPlayerInner) -> PlaybackSignature {
    (
        state.is_playing,
        state.current_track.as_ref().map(|track| track.id.clone()),
        state.duration_secs,
        state.volume,
    )
}

fn update_command_media_controls(
    playback_state: &PlaybackState,
    apply_playback: impl FnOnce(souvlaki::MediaPlayback),
    queue_metadata_change: impl FnOnce(Option<Track>),
) {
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
    apply_playback(playback);
    if playback_state.current_track.is_none() {
        // Submit the clear through the metadata worker while holding the
        // controls lock so a stale in-flight track cannot publish after it.
        queue_metadata_change(None);
    }
}

pub(crate) fn publish_command_state(app: &AppHandle, playback_state: &PlaybackState) -> Instant {
    let mut playback_state = playback_state.clone();
    emit_playback_state(app, &mut playback_state);
    let progress = PlaybackProgressPayload {
        position_secs: playback_state.position_secs,
        duration_secs: playback_state.duration_secs,
        generation: playback_state.progress_generation,
        sequence: playback_state.progress_sequence,
    };
    safe_emit(app, "playback-progress", &progress);
    if let Some(controls_state) = app.try_state::<Mutex<souvlaki::MediaControls>>()
        && let Ok(mut controls) = controls_state.lock()
    {
        update_command_media_controls(
            &playback_state,
            |playback| {
                if let Err(error) = controls.set_playback(playback) {
                    eprintln!("[AudioPlayer] Failed to update media playback state: {error}");
                }
            },
            |track| queue_metadata(app, track),
        );
    }
    Instant::now()
}

/// The main audio player. This struct is stored in Tauri's managed state
/// so all commands can access it. It communicates with the audio thread
/// via a channel (like postMessage in a Web Worker).
pub struct AudioPlayer {
    /// Channel sender to send commands to the audio thread.
    /// Wrapped in a Mutex because Tauri commands might call from different threads.
    command_tx: Mutex<Sender<AudioCommand>>,
    /// Shared state that both the audio thread and command handlers can read.
    /// Arc = "Atomically Reference Counted" — like a shared pointer.
    /// Mutex = lock for safe concurrent access.
    inner: Arc<TrackedMutex<AudioPlayerInner>>,
    /// Global settings inherited by each source's independent EQ block.
    global_eq_params: Arc<EqParams>,
    eq_mode_lock: Mutex<()>,
    /// Sound Check enabled flag, shared lock-free with each NormalizationSource.
    normalization_params: Arc<NormalizationParams>,
}

impl AudioPlayer {
    /// Create a new AudioPlayer and start the background audio thread.
    ///
    /// # Arguments
    /// * `app_handle` — Tauri's app handle, used to emit events to the frontend
    ///
    /// # How it works
    /// 1. Creates a channel for sending commands
    /// 2. Creates shared state (Arc<Mutex<>>)
    /// 3. Spawns a dedicated thread that:
    ///    - Owns the rodio OutputStream and Sink
    ///    - Listens for commands on the channel
    ///    - Emits progress events to the frontend
    pub fn new(app_handle: AppHandle, preferences: PlaybackPreferencesStore) -> Self {
        let (tx, rx) = mpsc::channel::<AudioCommand>();
        let initial_preferences = preferences.snapshot();
        let player = Self::with_command_sender(tx, &initial_preferences);
        let inner_clone = Arc::clone(&player.inner);
        let eq_params_thread = Arc::clone(&player.global_eq_params);
        let global_eq_params_thread = Arc::clone(&player.global_eq_params);
        let normalization_params_thread = Arc::clone(&player.normalization_params);
        let preferences_thread = preferences.clone();

        std::thread::spawn(move || {
            run_audio_thread(
                app_handle,
                rx,
                inner_clone,
                eq_params_thread,
                global_eq_params_thread,
                normalization_params_thread,
                preferences_thread,
            );
        });

        player
    }

    fn with_command_sender(tx: Sender<AudioCommand>, preferences: &PlaybackPreferences) -> Self {
        Self {
            command_tx: Mutex::new(tx),
            inner: Arc::new(TrackedMutex::new(initial_inner_state(preferences))),
            global_eq_params: Arc::new(EqParams::new()),
            eq_mode_lock: Mutex::new(()),
            normalization_params: Arc::new(NormalizationParams::new(false)),
        }
    }

    /// Build a player whose command queue is drained by the test rather than an audio thread.
    #[cfg(test)]
    pub(crate) fn new_without_audio_thread(
        preferences: &PlaybackPreferencesStore,
    ) -> (Self, mpsc::Receiver<AudioCommand>) {
        let (tx, rx) = mpsc::channel::<AudioCommand>();
        (Self::with_command_sender(tx, &preferences.snapshot()), rx)
    }

    #[cfg(test)]
    pub(crate) fn new_for_test() -> (Self, mpsc::Receiver<AudioCommand>) {
        let (tx, rx) = mpsc::channel::<AudioCommand>();
        (
            Self::with_command_sender(tx, &PlaybackPreferences::default()),
            rx,
        )
    }

    /// Place a track in the current slot as if it had been loaded and paused at `position_secs`.
    #[cfg(test)]
    pub(crate) fn seed_current_track_for_tests(&self, track: Track, position_secs: f64) {
        let mut state = self.inner.lock().expect("state lock");
        state.current_path = Some(track.file_path.clone());
        state.current_track = Some(track);
        state.position_secs = position_secs;
    }

    /// Place a track in the preloaded next slot.
    #[cfg(test)]
    pub(crate) fn seed_queued_track_for_tests(&self, track: Track) {
        let mut state = self.inner.lock().expect("state lock");
        state.queued_path = Some(track.file_path.clone());
        state.queued_track = Some(track);
    }

    #[cfg(test)]
    pub(crate) fn seed_playing_state_for_tests(&self, is_playing: bool) {
        let mut state = self.inner.lock().expect("state lock");
        state.is_playing = is_playing;
    }

    #[cfg(test)]
    pub(crate) fn with_inner_for_tests<R>(
        &self,
        f: impl FnOnce(&TrackedMutex<AudioPlayerInner>) -> R,
    ) -> R {
        f(&self.inner)
    }

    /// Advance progress state as a seek does without changing track slots.
    #[cfg(test)]
    pub(crate) fn record_seek_progress_for_tests(&self, position_secs: f64) {
        let mut state = self.inner.lock().expect("state lock");
        state.position_secs = position_secs;
        advance_progress_generation(&mut state);
    }

    #[cfg(test)]
    pub(crate) fn track_paths_for_tests(&self) -> (Option<String>, Option<String>) {
        self.inner
            .lock()
            .map(|state| (state.current_path.clone(), state.queued_path.clone()))
            .unwrap_or((None, None))
    }

    #[cfg(test)]
    pub(crate) fn seed_active_track_eq_for_tests(&self, track: Track, eq: Arc<EqParams>) {
        let mut state = self.inner.lock().expect("state lock");
        state.current_track = Some(track);
        state.active_track_eq = Some(eq);
    }

    // =========================================================================
    // Public API — these methods are called from Tauri command handlers
    // =========================================================================

    /// Load and play a track.
    ///
    /// # Arguments
    /// * `path` — absolute path to the audio file
    /// * `track` — the Track metadata (so we can track what's playing)
    #[cfg(test)]
    pub fn load_track(&self, path: &str, track: Track) -> Result<(), String> {
        self.enqueue_track(path, track, None, None, PlaybackTransitionTicket::INITIAL)
    }

    pub(crate) fn load_track_with_eq_override(
        &self,
        path: &str,
        track: Track,
        track_eq_override: Option<TrackEqOverride>,
        ticket: PlaybackTransitionTicket,
    ) -> Result<(), String> {
        self.enqueue_track(path, track, None, track_eq_override, ticket)
    }

    pub(crate) fn load_prepared_track(
        &self,
        path: &str,
        track: Track,
        prepared_source: SymphoniaDecoder,
        track_eq_override: Option<TrackEqOverride>,
        ticket: PlaybackTransitionTicket,
    ) -> Result<(), String> {
        self.enqueue_track(
            path,
            track,
            Some(Box::new(prepared_source)),
            track_eq_override,
            ticket,
        )
    }

    fn enqueue_track(
        &self,
        path: &str,
        track: Track,
        prepared_source: Option<Box<SymphoniaDecoder>>,
        track_eq_override: Option<TrackEqOverride>,
        ticket: PlaybackTransitionTicket,
    ) -> Result<(), String> {
        debug_log_event(
            "player_api",
            &format!("load_track: path={}, title={}", path, track.title),
        );
        let mut state = self
            .inner
            .lock()
            .map_err(|error| format!("Could not update playback state: {error}"))?;
        let tx = self
            .command_tx
            .lock()
            .map_err(|error| format!("Could not access audio thread: {error}"))?;
        let request_path = path.to_string();
        let request = LoadTrackRequest {
            load_id: state.load_id.next(),
            ticket,
            path: request_path,
            track: Box::new(track),
            prepared_source,
            track_eq_override,
        };
        enqueue_track_request(&mut state, &tx, request)?;
        debug_log_event("player_api", "load_track: AudioCommand::LoadTrack sent");
        Ok(())
    }

    pub fn pause(&self) {
        self.send(AudioCommand::Pause);
    }

    pub fn resume(&self) {
        self.send(AudioCommand::Resume);
    }

    pub fn stop(&self) {
        if let Ok(mut state) = self.inner.lock() {
            let load_id = state.load_id.next();
            match self.try_send(AudioCommand::Stop(load_id)) {
                Ok(()) => state.load_id = load_id,
                Err(error) => eprintln!("[AudioPlayer] {error}"),
            }
        }
    }

    pub fn seek(&self, position_secs: f64) {
        if let Ok(state) = self.inner.lock() {
            self.send(AudioCommand::Seek {
                load_id: state.load_id,
                position_secs,
            });
        }
    }

    pub fn set_volume(&self, volume: f32) {
        let volume = if volume.is_finite() {
            volume.clamp(0.0, 1.0)
        } else {
            1.0
        };
        self.send(AudioCommand::SetVolume(volume));
    }

    /// Toggle mute from the current backend state and restore the last non-zero volume.
    pub fn toggle_mute(&self) {
        self.send(AudioCommand::ToggleMute);
    }

    pub fn restore_volume_preferences(
        &self,
        preferences: &PlaybackPreferences,
    ) -> Result<(), String> {
        let (done_tx, done_rx) = mpsc::channel();
        self.try_send(AudioCommand::RestoreVolumePreferences(
            preferences.clone(),
            done_tx,
        ))?;
        done_rx
            .recv_timeout(Duration::from_secs(2))
            .map_err(|error| {
                format!("Audio thread did not restore playback preferences: {error}")
            })?
    }

    pub fn set_sound_check_enabled(&self, enabled: bool) {
        self.normalization_params.set_enabled(enabled);
    }

    pub fn set_sound_check_target_lufs(&self, target_lufs: f32) {
        self.normalization_params.set_target_lufs(target_lufs);
    }

    /// Update equalizer parameters. Writes the shared `EqParams` block directly;
    /// the audio thread's `EqSource` picks up the change on its next recheck
    /// (no command round-trip needed). Also works while nothing is playing —
    /// the next loaded track will use the new settings.
    pub fn set_eq(&self, enabled: bool, preamp_db: f32, gains_db: [f32; BAND_COUNT]) {
        let _eq_mode = self
            .eq_mode_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.global_eq_params.set(enabled, preamp_db, gains_db);
    }

    pub fn set_peq(
        &self,
        enabled: bool,
        preamp_db: f32,
        bands: [(bool, u8, f32, f32, f32); PEQ_BAND_COUNT],
    ) {
        let _eq_mode = self
            .eq_mode_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.global_eq_params.set_peq(enabled, preamp_db, bands);
    }

    /// Apply a track EQ profile to the active source and an identical queued
    /// occurrence. Returns whether the target is still active; DB-backed
    /// save/delete use this no-op path so an inactive (stale UI) target still
    /// persists its override without touching a different playing track.
    pub(crate) fn apply_track_eq_profile(
        &self,
        track_id: &str,
        profile: Option<TrackEqProfile>,
    ) -> Result<bool, crate::error::AppError> {
        use crate::error::AppError;
        let state = self
            .inner
            .lock()
            .map_err(|err| AppError::Other(err.to_string()))?;
        // Persistence-style updates must also refresh a preloaded next track
        // even while another track is active, or gapless promotion would keep
        // the stale EqParams captured at preload time.
        Ok(apply_track_eq_profile_to_state(&state, track_id, profile))
    }

    /// Preview/cancel paths must target the currently loaded track identity.
    pub(crate) fn apply_current_track_eq_profile(
        &self,
        track_id: &str,
        profile: Option<TrackEqProfile>,
    ) -> Result<(), crate::error::AppError> {
        use crate::error::AppError;
        let state = self
            .inner
            .lock()
            .map_err(|err| AppError::Other(err.to_string()))?;
        let active_matches = state.active_track_eq.is_some()
            && state
                .current_track
                .as_ref()
                .is_some_and(|track| track.id == track_id);
        if !active_matches {
            return Err(AppError::Other(
                "Track EQ target is no longer active.".into(),
            ));
        }
        apply_track_eq_profile_to_state(&state, track_id, profile);
        Ok(())
    }

    /// Set oversampling ratio (1, 2, or 4). Default is 2.
    pub fn set_eq_oversampling(&self, ratio: u8) {
        self.global_eq_params.set_oversampling(ratio);
    }

    /// Set EQ topology (0 = TDF2, 1 = SVF). Default is 0.
    pub fn set_eq_topology(&self, mode: u8) {
        self.global_eq_params.set_topology(mode);
    }

    /// The global profile being edited/exported in settings.
    pub fn eq_params(&self) -> &Arc<EqParams> {
        &self.global_eq_params
    }

    /// Compute recommended preamp gain from current PEQ bands.
    pub fn recommended_preamp_db(&self) -> f32 {
        let snap = self.global_eq_params.snapshot();
        if snap.peq_mode {
            let bands: Vec<BandConfig> = snap
                .peq_bands
                .iter()
                .map(|b| BandConfig {
                    enabled: b.enabled,
                    filter_type: if b.enabled { b.filter_type } else { 0 },
                    freq: b.freq as f64,
                    gain_db: b.gain as f64,
                    q: b.q.max(0.01) as f64,
                })
                .collect();
            let sample_rate = self
                .inner
                .lock()
                .map(|state| state.sample_rate as f64)
                .unwrap_or(48_000.0);
            crate::audio::eq::recommended_preamp_gain(&bands, sample_rate) as f32
        } else {
            // For GEQ, just use the most negative gain as a heuristic
            let max_boost = snap.gains_db.iter().cloned().fold(0f32, |a, b| a.max(b));
            if max_boost > 0.0 { -max_boost } else { 0.0 }
        }
    }

    /// Get a snapshot of the current playback state.
    /// This reads from the shared state (no need to ask the audio thread).
    pub fn get_state(&self) -> PlaybackState {
        if let Ok(state) = self.inner.lock() {
            playback_state_from_inner(&state, state.active_eq_params(&self.global_eq_params))
        } else {
            default_playback_state()
        }
    }

    pub(crate) fn metadata_track_ids(&self) -> Vec<String> {
        self.inner
            .lock()
            .map(|state| {
                state
                    .current_track
                    .iter()
                    .chain(state.queued_track.iter())
                    .chain(state.pending_load.iter().map(|pending| &pending.track))
                    .map(|track| track.id.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(crate) fn refresh_track_metadata(&self, tracks: &[Track]) -> bool {
        let Ok(mut state) = self.inner.lock() else {
            return false;
        };
        refresh_track_metadata_in_state(&mut state, tracks)
    }

    pub(crate) fn replace_track_references_with_snapshot(
        &self,
        replacements: &HashMap<String, Track>,
    ) -> (bool, PlayerTrackReferenceSnapshot) {
        let Ok(mut state) = self.inner.lock() else {
            return (false, PlayerTrackReferenceSnapshot::default());
        };
        let snapshot = replace_track_references_snapshot_in_state(&mut state, replacements);
        let changed = !snapshot.is_empty();
        (changed, snapshot)
    }

    pub(crate) fn restore_track_references(&self, snapshot: &PlayerTrackReferenceSnapshot) -> bool {
        let Ok(mut state) = self.inner.lock() else {
            return false;
        };
        restore_track_references_in_state(&mut state, snapshot)
    }

    /// Snapshot state for an event publication and advance its ordering cursor.
    pub fn get_state_for_event(&self) -> PlaybackState {
        if let Ok(mut state) = self.inner.lock() {
            advance_progress_sequence(&mut state);
            playback_state_from_inner(&state, state.active_eq_params(&self.global_eq_params))
        } else {
            default_playback_state()
        }
    }

    /// Check if a track is currently loaded and playing.
    pub fn is_playing(&self) -> bool {
        self.inner.lock().map(|s| s.is_playing).unwrap_or(false)
    }

    pub fn shutdown(&self) {
        let (done_tx, done_rx) = mpsc::channel();
        let sent = self
            .command_tx
            .lock()
            .ok()
            .is_some_and(|tx| tx.send(AudioCommand::Shutdown(done_tx)).is_ok());
        if sent {
            let _ = done_rx.recv_timeout(Duration::from_millis(250));
        }
    }

    fn send(&self, cmd: AudioCommand) {
        if let Err(error) = self.try_send(cmd) {
            eprintln!("[AudioPlayer] {error}");
        }
    }

    fn try_send(&self, cmd: AudioCommand) -> Result<(), String> {
        let tx = self
            .command_tx
            .lock()
            .map_err(|error| format!("Audio command lock failed: {error}"))?;
        tx.send(cmd)
            .map_err(|error| format!("Audio thread is no longer running: {error}"))
    }
}

fn enqueue_track_request(
    state: &mut AudioPlayerInner,
    tx: &Sender<AudioCommand>,
    request: LoadTrackRequest,
) -> Result<(), String> {
    let load_id = request.load_id;
    let current_track = (*request.track).clone();
    let pending_path = request.path.clone();
    tx.send(AudioCommand::LoadTrack(request)).map_err(|_| {
        "Audio thread is no longer running; track load was not accepted".to_string()
    })?;

    state.load_id = load_id;
    advance_progress_generation(state);
    advance_track_revision(state);
    clear_playback(state);
    state.duration_secs = current_track.duration_secs;
    state.current_track = Some(current_track.clone());
    state.pending_load = Some(PendingLoad {
        load_id,
        track: current_track,
        path: pending_path,
    });
    Ok(())
}

pub(crate) fn update_volume_state(state: &mut AudioPlayerInner, volume: f32) {
    state.volume = volume;
    state.is_muted = volume == 0.0;
    if volume > 0.0 {
        state.previous_volume = volume;
    }
}

pub(crate) fn restore_volume_state(
    state: &mut AudioPlayerInner,
    preferences: &PlaybackPreferences,
) -> f32 {
    state.volume = preferences.volume;
    state.is_muted = preferences.is_muted;
    state.previous_volume = preferences.previous_volume;
    state.volume
}

fn toggle_mute_state(state: &mut AudioPlayerInner) -> f32 {
    let volume = if state.is_muted || state.volume == 0.0 {
        if state.previous_volume > 0.0 {
            state.previous_volume
        } else {
            1.0
        }
    } else {
        0.0
    };
    update_volume_state(state, volume);
    volume
}

pub(crate) fn apply_volume_command(
    state: &mut AudioPlayerInner,
    command: &AudioCommand,
) -> Option<f32> {
    match command {
        AudioCommand::SetVolume(volume) => {
            let volume = if volume.is_finite() {
                volume.clamp(0.0, 1.0)
            } else {
                1.0
            };
            update_volume_state(state, volume);
            Some(volume)
        }
        AudioCommand::ToggleMute => Some(toggle_mute_state(state)),
        AudioCommand::RestoreVolumePreferences(preferences, _) => {
            Some(restore_volume_state(state, preferences))
        }
        _ => None,
    }
}

/// The only path that commits a queued volume or mute command. The audio thread calls it in
/// channel order, both while a load is coalesced and in the main loop, so every queued
/// transition sees the state left by the transitions before it.
pub(crate) fn apply_volume_transition(
    state: &mut AudioPlayerInner,
    command: &AudioCommand,
    preferences: &PlaybackPreferencesStore,
) -> Option<f32> {
    let volume = apply_volume_command(state, command)?;
    preferences.update_volume(state.volume, state.is_muted, state.previous_volume);
    Some(volume)
}

pub(super) fn initial_inner_state(preferences: &PlaybackPreferences) -> AudioPlayerInner {
    AudioPlayerInner {
        load_id: LoadId::INITIAL,
        is_playing: false,
        current_track: None,
        current_path: None,
        pending_load: None,
        queued_track: None,
        active_track_eq: None,
        queued_track_eq: None,
        queued_path: None,
        position_secs: 0.0,
        duration_secs: 0.0,
        progress_generation: 0,
        track_revision: 0,
        progress_sequence: 0,
        volume: preferences.volume,
        is_muted: preferences.is_muted,
        previous_volume: preferences.previous_volume,
        sample_rate: 48_000,
        channels: 2,
        bits_per_sample: None,
        queued_sample_rate: None,
        queued_channels: None,
        queued_bits_per_sample: None,
        output_sample_rate: None,
        output_channels: None,
        output_sample_format: None,
        output_fallback_reason: None,
        seek_position_offset: 0.0,
        sink_baseline_secs: 0.0,
        seek_guard_until: None,
    }
}

#[derive(Clone)]
struct ReplacedTrackSlot {
    original_track: Option<Track>,
    original_path: Option<String>,
    replacement: Track,
}

struct ReplacedPendingLoadSlot {
    load_id: LoadId,
    original_track: Track,
    original_path: String,
    replacement: Track,
}

#[derive(Default)]
pub(crate) struct PlayerTrackReferenceSnapshot {
    track_revision: u64,
    current: Option<ReplacedTrackSlot>,
    queued: Option<ReplacedTrackSlot>,
    pending_load: Option<ReplacedPendingLoadSlot>,
}

impl PlayerTrackReferenceSnapshot {
    fn is_empty(&self) -> bool {
        self.current.is_none() && self.queued.is_none() && self.pending_load.is_none()
    }
}

fn replace_track_reference_in_slot(
    track: &mut Option<Track>,
    path: &mut Option<String>,
    replacements: &HashMap<String, Track>,
) -> Option<ReplacedTrackSlot> {
    let current = track.as_ref()?;
    let updated = replacements.get(&current.id)?;
    let track_changed = current.id != updated.id || !same_track_metadata(current, updated);
    let path_changed = path.as_deref() != Some(updated.file_path.as_str());
    if !track_changed && !path_changed {
        return None;
    }
    let replacement = updated.clone();
    let original = ReplacedTrackSlot {
        original_track: track.clone(),
        original_path: path.clone(),
        replacement: replacement.clone(),
    };
    if track_changed {
        *track = Some(replacement.clone());
    }
    if path_changed {
        *path = Some(replacement.file_path.clone());
    }
    Some(original)
}

fn replace_pending_load_reference(
    pending_load: &mut Option<PendingLoad>,
    replacements: &HashMap<String, Track>,
) -> Option<ReplacedPendingLoadSlot> {
    let pending = pending_load.as_mut()?;
    let updated = replacements.get(&pending.track.id)?;
    let track_changed =
        pending.track.id != updated.id || !same_track_metadata(&pending.track, updated);
    let path_changed = pending.path != updated.file_path;
    if !track_changed && !path_changed {
        return None;
    }
    let replacement = updated.clone();
    let change = ReplacedPendingLoadSlot {
        load_id: pending.load_id,
        original_track: pending.track.clone(),
        original_path: pending.path.clone(),
        replacement: replacement.clone(),
    };
    if track_changed {
        pending.track = replacement.clone();
    }
    if path_changed {
        pending.path = replacement.file_path;
    }
    Some(change)
}

fn replace_track_references_snapshot_in_state(
    state: &mut AudioPlayerInner,
    replacements: &HashMap<String, Track>,
) -> PlayerTrackReferenceSnapshot {
    PlayerTrackReferenceSnapshot {
        track_revision: state.track_revision,
        current: replace_track_reference_in_slot(
            &mut state.current_track,
            &mut state.current_path,
            replacements,
        ),
        queued: replace_track_reference_in_slot(
            &mut state.queued_track,
            &mut state.queued_path,
            replacements,
        ),
        pending_load: replace_pending_load_reference(&mut state.pending_load, replacements),
    }
}

fn restore_track_reference_in_slot(
    track: &mut Option<Track>,
    path: &mut Option<String>,
    change: &ReplacedTrackSlot,
) -> bool {
    let matches_replacement = track.as_ref().is_some_and(|current| {
        current.id == change.replacement.id && same_track_metadata(current, &change.replacement)
    }) && path.as_deref() == Some(change.replacement.file_path.as_str());
    if !matches_replacement {
        return false;
    }
    *track = change.original_track.clone();
    *path = change.original_path.clone();
    true
}

fn restore_track_references_in_state(
    state: &mut AudioPlayerInner,
    snapshot: &PlayerTrackReferenceSnapshot,
) -> bool {
    // Any load, stop, or track transition after the provisional rekey means the
    // live slot now reflects a newer user/runtime action and must not be rolled
    // back to the pre-merge duplicate row. Progress-only updates such as seeks
    // leave the track revision unchanged.
    if state.track_revision != snapshot.track_revision {
        return false;
    }
    let mut changed = false;
    if let Some(change) = snapshot.current.as_ref() {
        changed |= restore_track_reference_in_slot(
            &mut state.current_track,
            &mut state.current_path,
            change,
        );
    }
    if let Some(change) = snapshot.queued.as_ref() {
        changed |= restore_track_reference_in_slot(
            &mut state.queued_track,
            &mut state.queued_path,
            change,
        );
    }
    if let Some(change) = snapshot.pending_load.as_ref()
        && let Some(pending) = state.pending_load.as_mut()
        && pending.load_id == change.load_id
        && pending.track.id == change.replacement.id
        && same_track_metadata(&pending.track, &change.replacement)
        && pending.path == change.replacement.file_path
    {
        pending.track = change.original_track.clone();
        pending.path = change.original_path.clone();
        changed = true;
    }
    changed
}

fn refresh_track_metadata_in_state(state: &mut AudioPlayerInner, tracks: &[Track]) -> bool {
    if tracks.is_empty() {
        return false;
    }
    let updates = track_updates_by_id(tracks);
    let mut changed = false;
    for current in [
        state.current_track.as_mut(),
        state.queued_track.as_mut(),
        state
            .pending_load
            .as_mut()
            .map(|pending| &mut pending.track),
    ]
    .into_iter()
    .flatten()
    {
        changed |= refresh_track_from_updates(current, &updates);
    }
    changed
}

/// Send a Shutdown command to the audio thread when AudioPlayer is dropped
/// so the thread exits cleanly and the OS audio device is released promptly.
impl Drop for AudioPlayer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
pub(super) fn test_track(id: &str, duration_secs: f64) -> Track {
    Track {
        id: id.into(),
        title: id.into(),
        artist: "Artist".into(),
        album: "Album".into(),
        album_artist: "Artist".into(),
        genre: String::new(),
        year: None,
        track_number: None,
        disc_number: None,
        duration_secs,
        file_path: format!("/music/{id}.flac"),
        file_size: 0,
        replaygain_track_gain: None,
        replaygain_track_peak: None,
        normalization_source: None,
        file_modified_unix: None,
        date_added: "2024-01-01T00:00:00Z".into(),
    }
}

#[cfg(test)]
mod shutdown_tests;
#[cfg(test)]
mod transport_tests;

#[cfg(test)]
mod tests;
