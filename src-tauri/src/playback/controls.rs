//! Runtime playback controls that coordinate the player, queue and preferences.

use tauri::{AppHandle, Emitter};

use crate::audio::player::AudioPlayer;
use crate::error::AppError;
use crate::models::{PlaybackState, QueuePayload, RepeatMode};

use super::events::{emit_queue_payload_changed, queue_changed_payload};
use super::preferences::{PlaybackPreferences, PlaybackPreferencesStore};
use super::queue::QueueState;
use super::transition::{
    lock_playback_transition, request_playback_transition, run_latest_transition,
};

pub(crate) fn stop_playback(player: &AudioPlayer) -> Result<(), AppError> {
    let ticket = request_playback_transition();
    let _ = run_latest_transition(ticket, || {
        player.stop();
        Ok(())
    })?;
    Ok(())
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
        q.set_repeat_mode(RepeatMode::from_str(&restored.repeat_mode));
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

pub(crate) fn set_shuffle(
    app: &AppHandle,
    enabled: bool,
    player: &AudioPlayer,
    queue: &QueueState,
    preferences: &PlaybackPreferencesStore,
) -> Result<(), AppError> {
    let _controls = preferences.lock_controls().map_err(AppError::Other)?;
    preferences.ensure_initialized().map_err(AppError::Other)?;
    let _transition = lock_playback_transition()?;
    let payload = {
        let mut q = queue.0.lock().map_err(|e| AppError::Other(e.to_string()))?;
        q.set_shuffle(enabled);
        preferences.set_shuffle(enabled);
        queue_changed_payload(&q)
    };
    emit_queue_payload_changed(app, &payload);
    emit_current_playback_state(app, player, queue);
    Ok(())
}

pub(crate) fn toggle_shuffle(
    app: &AppHandle,
    player: &AudioPlayer,
    queue: &QueueState,
    preferences: &PlaybackPreferencesStore,
) -> Result<(), AppError> {
    let _controls = preferences.lock_controls().map_err(AppError::Other)?;
    preferences.ensure_initialized().map_err(AppError::Other)?;
    let _transition = lock_playback_transition()?;
    let payload = {
        let mut q = queue.0.lock().map_err(|e| AppError::Other(e.to_string()))?;
        let enabled = !q.is_shuffle();
        q.set_shuffle(enabled);
        preferences.set_shuffle(enabled);
        queue_changed_payload(&q)
    };
    emit_queue_payload_changed(app, &payload);
    emit_current_playback_state(app, player, queue);
    Ok(())
}

pub(crate) fn set_repeat(
    app: &AppHandle,
    mode: RepeatMode,
    player: &AudioPlayer,
    queue: &QueueState,
    preferences: &PlaybackPreferencesStore,
) -> Result<(), AppError> {
    let _controls = preferences.lock_controls().map_err(AppError::Other)?;
    preferences.ensure_initialized().map_err(AppError::Other)?;
    let _transition = lock_playback_transition()?;
    let payload = {
        let mut q = queue.0.lock().map_err(|e| AppError::Other(e.to_string()))?;
        q.set_repeat_mode(mode);
        preferences.set_repeat_mode(mode.as_str());
        queue_changed_payload(&q)
    };
    emit_queue_payload_changed(app, &payload);
    emit_current_playback_state(app, player, queue);
    Ok(())
}

pub(crate) fn cycle_repeat(
    app: &AppHandle,
    player: &AudioPlayer,
    queue: &QueueState,
    preferences: &PlaybackPreferencesStore,
) -> Result<(), AppError> {
    let _controls = preferences.lock_controls().map_err(AppError::Other)?;
    preferences.ensure_initialized().map_err(AppError::Other)?;
    let _transition = lock_playback_transition()?;
    let payload = {
        let mut q = queue.0.lock().map_err(|e| AppError::Other(e.to_string()))?;
        let next_mode = next_repeat_mode(q.get_repeat_mode());
        q.set_repeat_mode(next_mode);
        preferences.set_repeat_mode(next_mode.as_str());
        QueuePayload {
            tracks: q.get_play_order_tracks(),
            current_index: q.get_current_index(),
        }
    };
    emit_queue_payload_changed(app, &payload);
    emit_current_playback_state(app, player, queue);
    Ok(())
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
mod playback_mode_tests {
    use super::next_repeat_mode;
    use crate::models::RepeatMode;

    #[test]
    fn repeat_cycle_matches_player_control_order() {
        assert_eq!(next_repeat_mode(RepeatMode::Off), RepeatMode::All);
        assert_eq!(next_repeat_mode(RepeatMode::All), RepeatMode::One);
        assert_eq!(next_repeat_mode(RepeatMode::One), RepeatMode::Off);
    }
}

#[cfg(test)]
mod playback_preference_startup_tests {
    use super::initialize_runtime_preferences;
    use crate::playback::preferences::{PlaybackPreferences, PlaybackPreferencesStore};
    use std::fs;
    use std::sync::{Arc, Mutex, mpsc};
    use std::thread;
    use std::time::Duration;

    fn preferences_path() -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "viby-playback-startup-{}.json",
            uuid::Uuid::new_v4()
        ))
    }

    #[test]
    fn failed_restore_keeps_controls_gated_and_retry_applies_saved_preferences() {
        let path = preferences_path();
        let store = PlaybackPreferencesStore::open(&path);
        let legacy = PlaybackPreferences {
            volume: 0.4,
            is_muted: true,
            previous_volume: 0.4,
            shuffle: true,
            repeat_mode: "all".to_string(),
        };
        let (apply_started_tx, apply_started_rx) = mpsc::channel();
        let (apply_result_tx, apply_result_rx) = mpsc::channel();
        let runtime = Arc::new(Mutex::new(PlaybackPreferences::default()));
        let startup_store = store.clone();
        let startup_runtime = Arc::clone(&runtime);
        let startup = thread::spawn(move || {
            initialize_runtime_preferences(&startup_store, Some(legacy), |restored| {
                {
                    let mut runtime = startup_runtime.lock().unwrap();
                    runtime.volume = restored.volume;
                    runtime.is_muted = restored.is_muted;
                    runtime.previous_volume = restored.previous_volume;
                }
                apply_started_tx.send(restored.clone()).unwrap();
                apply_result_rx.recv().unwrap()
            })
        });

        let persisted = apply_started_rx
            .recv()
            .expect("startup should pass the saved snapshot to runtime restore");
        assert_eq!(runtime.lock().unwrap().volume, persisted.volume);
        assert_eq!(
            runtime.lock().unwrap().previous_volume,
            persisted.previous_volume
        );
        assert!(!runtime.lock().unwrap().shuffle);
        assert_eq!(runtime.lock().unwrap().repeat_mode, "off");
        assert!(store.ensure_initialized().is_err());

        let control_store = store.clone();
        let (control_started_tx, control_started_rx) = mpsc::channel();
        let (control_result_tx, control_result_rx) = mpsc::channel();
        let control = thread::spawn(move || {
            control_started_tx.send(()).unwrap();
            let _controls = control_store
                .lock_controls()
                .expect("control gate should unlock after failed restore");
            control_result_tx
                .send(control_store.ensure_initialized())
                .unwrap();
        });
        control_started_rx
            .recv()
            .expect("control request should attempt startup gate");

        apply_result_tx
            .send(Err("injected queue mode application failure".to_string()))
            .unwrap();
        assert_eq!(
            startup.join().expect("startup thread should finish"),
            Err("injected queue mode application failure".to_string())
        );
        assert!(
            control_result_rx
                .recv()
                .expect("waiting control should pass through the gate")
                .is_err()
        );
        control.join().expect("control thread should finish");

        let mut retried_snapshot = None;
        let retry_runtime = Arc::clone(&runtime);
        initialize_runtime_preferences(&store, Some(PlaybackPreferences::default()), |restored| {
            retried_snapshot = Some(restored.clone());
            *retry_runtime.lock().unwrap() = restored.clone();
            Ok(())
        })
        .expect("startup retry should apply persisted preferences");
        assert_eq!(retried_snapshot.as_ref(), Some(&persisted));
        assert_eq!(*runtime.lock().unwrap(), persisted);
        store
            .ensure_initialized()
            .expect("controls should open after runtime restore acknowledgement");
        initialize_runtime_preferences(&store, None, |_| {
            panic!("a ready runtime must not replay startup restoration")
        })
        .expect("repeated startup should keep the applied state");

        drop(store);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn concurrent_startup_and_control_apply_keep_the_newer_runtime_state() {
        let path = preferences_path();
        let store = PlaybackPreferencesStore::open(&path);
        let runtime = Arc::new(Mutex::new(None::<PlaybackPreferences>));
        let second_initializer_applies = Arc::new(Mutex::new(Vec::new()));
        let first_preferences = PlaybackPreferences {
            volume: 0.0,
            is_muted: true,
            previous_volume: 0.25,
            shuffle: true,
            repeat_mode: "all".to_string(),
        };
        let (restore_started_tx, restore_started_rx) = mpsc::channel();
        let (finish_restore_tx, finish_restore_rx) = mpsc::channel();

        let first_store = store.clone();
        let first_runtime = Arc::clone(&runtime);
        let first = thread::spawn(move || {
            initialize_runtime_preferences(&first_store, Some(first_preferences), |restored| {
                restore_started_tx.send(restored.clone()).unwrap();
                finish_restore_rx.recv().unwrap();
                *first_runtime.lock().unwrap() = Some(restored.clone());
                Ok(())
            })
        });

        let restoring = restore_started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("first initializer should reach runtime restore");
        assert!(restoring.is_muted);
        assert_eq!(restoring.previous_volume, 0.25);

        let second_store = store.clone();
        let second_runtime = Arc::clone(&runtime);
        let second_applies = Arc::clone(&second_initializer_applies);
        let (second_started_tx, second_started_rx) = mpsc::channel();
        let second = thread::spawn(move || {
            second_started_tx.send(()).unwrap();
            initialize_runtime_preferences(
                &second_store,
                Some(PlaybackPreferences::default()),
                |restored| {
                    second_applies.lock().unwrap().push(restored.clone());
                    *second_runtime.lock().unwrap() = Some(restored.clone());
                    Ok(())
                },
            )
        });

        let control_store = store.clone();
        let control_runtime = Arc::clone(&runtime);
        let (control_started_tx, control_started_rx) = mpsc::channel();
        let (control_result_tx, control_result_rx) = mpsc::channel();
        let control = thread::spawn(move || {
            control_started_tx.send(()).unwrap();
            let result = (|| {
                let _controls = control_store.lock_controls()?;
                control_store.ensure_initialized()?;
                control_store.update_volume(0.7, false, 0.7);
                control_store.set_shuffle(false);
                control_store.set_repeat_mode("one");
                let current = control_store.snapshot();
                *control_runtime.lock().unwrap() = Some(current);
                Ok::<_, String>(())
            })();
            control_result_tx.send(result.clone()).unwrap();
            result
        });

        second_started_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("second initializer should start");
        control_started_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("control update should start");
        let second_applied_while_restoring = second_initializer_applies
            .lock()
            .map(|applied| !applied.is_empty())
            .unwrap_or(true);
        let control_finished_while_restoring = control_result_rx
            .recv_timeout(Duration::from_millis(50))
            .is_ok();

        finish_restore_tx
            .send(())
            .expect("first runtime restore should resume");
        first
            .join()
            .expect("first initializer should finish")
            .expect("first runtime restore should succeed");
        second
            .join()
            .expect("second initializer should finish")
            .expect("second initializer should observe the ready runtime");
        control
            .join()
            .expect("control update should finish")
            .expect("control should run after startup restoration");

        let persisted = store.snapshot();
        let applied_runtime = runtime.lock().unwrap().clone().unwrap();
        assert!(
            !second_applied_while_restoring,
            "a second initializer must not restore while the first restore is in progress"
        );
        assert!(
            !control_finished_while_restoring,
            "control admission must remain serialized until runtime restore completes"
        );
        assert!(second_initializer_applies.lock().unwrap().is_empty());
        assert_eq!(applied_runtime, persisted);
        assert_eq!(applied_runtime.volume, 0.7);
        assert!(!applied_runtime.is_muted);
        assert_eq!(applied_runtime.previous_volume, 0.7);
        assert!(!applied_runtime.shuffle);
        assert_eq!(applied_runtime.repeat_mode, "one");
        store.flush().expect("newer control state should persist");

        drop(store);
        let _ = fs::remove_file(path);
    }
}
