//! Runtime playback controls that coordinate the player, queue and preferences.

use tauri::{AppHandle, Emitter};

use crate::audio::player::AudioPlayer;
use crate::error::AppError;
use crate::models::{PlaybackState, RepeatMode};

use super::events::{emit_queue_payload_changed, queue_changed_payload};
use super::preferences::{PlaybackPreferences, PlaybackPreferencesStore, parse_repeat_mode};
use super::queue::{PlaybackQueue, QueueState};
use super::transition::{
    PLAYBACK_TRANSITION_TICKETS, lock_playback_transition, run_stop_transition,
};

pub(crate) fn stop_playback(player: &AudioPlayer) -> Result<(), AppError> {
    let ticket = PLAYBACK_TRANSITION_TICKETS.issue_stop();
    run_stop_transition(ticket, || player.stop())
}

/// Pause the audio thread and any play that is still opening its file.
pub(crate) fn pause_playback(player: &AudioPlayer) {
    PLAYBACK_TRANSITION_TICKETS.request_paused(true, || player.pause());
}

/// Resume the audio thread and let a play that is still opening start playing.
pub(crate) fn resume_playback(player: &AudioPlayer) {
    PLAYBACK_TRANSITION_TICKETS.request_paused(false, || player.resume());
}

/// While a play is pending the player still describes the old track, so toggle
/// what the requested track will do instead: it starts playing unless paused.
pub(crate) fn toggle_playback(player: &AudioPlayer) {
    let toggled_pending = PLAYBACK_TRANSITION_TICKETS.toggle_pending_play(|paused| {
        if paused {
            player.pause();
        } else {
            player.resume();
        }
    });
    if toggled_pending {
        return;
    }
    if player.is_playing() {
        pause_playback(player);
    } else {
        resume_playback(player);
    }
}

pub(crate) fn set_volume(
    volume: f32,
    player: &AudioPlayer,
    preferences: &PlaybackPreferencesStore,
) -> Result<(), AppError> {
    let _controls = preferences.lock_controls().map_err(AppError::Other)?;
    preferences.ensure_initialized().map_err(AppError::Other)?;
    player.set_volume(volume);
    Ok(())
}

fn initialize_runtime_preferences(
    preferences: &PlaybackPreferencesStore,
    legacy: Option<PlaybackPreferences>,
    apply_runtime: impl FnOnce(&PlaybackPreferences) -> Result<(), String>,
) -> Result<(), String> {
    // Keep control admission and other initializers serialized until both
    // player volume and queue modes have received the same saved snapshot.
    let _controls = preferences.lock_controls()?;
    let (restored, should_apply) = preferences.initialize(legacy)?;
    if should_apply {
        apply_runtime(&restored)?;
        preferences.mark_runtime_ready()?;
    }
    Ok(())
}

pub(crate) fn initialize_playback_preferences(
    legacy: Option<PlaybackPreferences>,
    app: &AppHandle,
    player: &AudioPlayer,
    queue: &QueueState,
    preferences: &PlaybackPreferencesStore,
) -> Result<(), AppError> {
    initialize_runtime_preferences(preferences, legacy, |restored| {
        player.restore_volume_preferences(restored)?;
        let mut q = queue.0.lock().map_err(|error| error.to_string())?;
        q.set_shuffle(restored.shuffle);
        q.set_repeat_mode(parse_repeat_mode(&restored.repeat_mode));
        Ok(())
    })
    .map_err(AppError::Other)?;
    emit_current_playback_state(app, player, queue);
    Ok(())
}

pub(crate) fn toggle_mute(
    player: &AudioPlayer,
    preferences: &PlaybackPreferencesStore,
) -> Result<(), AppError> {
    let _controls = preferences.lock_controls().map_err(AppError::Other)?;
    preferences.ensure_initialized().map_err(AppError::Other)?;
    player.toggle_mute();
    Ok(())
}

fn update_queue_controls(
    app: &AppHandle,
    player: &AudioPlayer,
    queue: &QueueState,
    preferences: &PlaybackPreferencesStore,
    update: impl FnOnce(&mut PlaybackQueue, &PlaybackPreferencesStore),
) -> Result<(), AppError> {
    let _controls = preferences.lock_controls().map_err(AppError::Other)?;
    preferences.ensure_initialized().map_err(AppError::Other)?;
    let _transition = lock_playback_transition()?;
    let payload = {
        let mut q = queue.0.lock().map_err(|e| AppError::Other(e.to_string()))?;
        update(&mut q, preferences);
        queue_changed_payload(&q)
    };
    emit_queue_payload_changed(app, &payload);
    emit_current_playback_state(app, player, queue);
    Ok(())
}

pub(crate) fn set_shuffle(
    app: &AppHandle,
    enabled: bool,
    player: &AudioPlayer,
    queue: &QueueState,
    preferences: &PlaybackPreferencesStore,
) -> Result<(), AppError> {
    update_queue_controls(app, player, queue, preferences, |q, preferences| {
        q.set_shuffle(enabled);
        preferences.set_shuffle(enabled);
    })
}

pub(crate) fn toggle_shuffle(
    app: &AppHandle,
    player: &AudioPlayer,
    queue: &QueueState,
    preferences: &PlaybackPreferencesStore,
) -> Result<(), AppError> {
    update_queue_controls(app, player, queue, preferences, |q, preferences| {
        let enabled = !q.is_shuffle();
        q.set_shuffle(enabled);
        preferences.set_shuffle(enabled);
    })
}

pub(crate) fn set_repeat(
    app: &AppHandle,
    mode: RepeatMode,
    player: &AudioPlayer,
    queue: &QueueState,
    preferences: &PlaybackPreferencesStore,
) -> Result<(), AppError> {
    update_queue_controls(app, player, queue, preferences, |q, preferences| {
        q.set_repeat_mode(mode);
        preferences.set_repeat_mode(mode.as_str());
    })
}

pub(crate) fn cycle_repeat(
    app: &AppHandle,
    player: &AudioPlayer,
    queue: &QueueState,
    preferences: &PlaybackPreferencesStore,
) -> Result<(), AppError> {
    update_queue_controls(app, player, queue, preferences, |q, preferences| {
        let next_mode = next_repeat_mode(q.get_repeat_mode());
        q.set_repeat_mode(next_mode);
        preferences.set_repeat_mode(next_mode.as_str());
    })
}

fn next_repeat_mode(mode: RepeatMode) -> RepeatMode {
    match mode {
        RepeatMode::Off => RepeatMode::All,
        RepeatMode::All => RepeatMode::One,
        RepeatMode::One => RepeatMode::Off,
    }
}

pub(super) fn emit_current_playback_state(
    app: &AppHandle,
    player: &AudioPlayer,
    queue: &QueueState,
) {
    let mut state = player.get_state_for_event();
    if let Ok(q) = queue.0.lock() {
        state.shuffle = q.is_shuffle();
        state.repeat_mode = q.get_repeat_mode();
    }
    if let Err(error) = app.emit("playback-state", &state) {
        eprintln!("[PlaybackCommand] Failed to emit playback-state: {error}");
    }
}

pub(crate) fn get_playback_state(player: &AudioPlayer, queue: &QueueState) -> PlaybackState {
    let mut state = player.get_state_for_event();

    // Overlay queue state (shuffle & repeat) onto the playback state
    if let Ok(q) = queue.0.lock() {
        state.shuffle = q.is_shuffle();
        state.repeat_mode = q.get_repeat_mode();
    }

    state
}

#[cfg(test)]
mod playback_mode_tests;

#[cfg(test)]
mod playback_preference_startup_tests;
