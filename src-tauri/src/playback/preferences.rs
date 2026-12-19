use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::models::RepeatMode;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackPreferences {
    pub volume: f32,
    pub is_muted: bool,
    pub previous_volume: f32,
    pub shuffle: bool,
    pub repeat_mode: String,
}

impl Default for PlaybackPreferences {
    fn default() -> Self {
        Self {
            volume: 1.0,
            is_muted: false,
            previous_volume: 1.0,
            shuffle: false,
            repeat_mode: "off".to_string(),
        }
    }
}

impl PlaybackPreferences {
    fn normalized(mut self) -> Self {
        self.volume = normalized_volume(self.volume).unwrap_or(1.0);
        self.previous_volume = normalized_volume(self.previous_volume)
            .filter(|volume| *volume > 0.0)
            .unwrap_or(if self.volume > 0.0 { self.volume } else { 1.0 });
        self.is_muted |= self.volume == 0.0;
        if self.is_muted {
            self.volume = 0.0;
        }
        self.repeat_mode = parse_repeat_mode(&self.repeat_mode).as_str().to_string();
        self
    }
}

/// Parse a persisted repeat mode, defaulting unknown values to `Off`.
pub(crate) fn parse_repeat_mode(value: &str) -> RepeatMode {
    match value {
        "one" => RepeatMode::One,
        "all" => RepeatMode::All,
        _ => RepeatMode::Off,
    }
}

struct StoreState {
    preferences: PlaybackPreferences,
    durable_initialized: bool,
    runtime_ready: bool,
}

enum PersistenceMessage {
    Update(PlaybackPreferences),
    Flush(Sender<Result<(), String>>),
}

#[derive(Clone)]
pub struct PlaybackPreferencesStore {
    state: Arc<Mutex<StoreState>>,
    control_lock: Arc<Mutex<()>>,
    persistence_tx: Sender<PersistenceMessage>,
}

impl PlaybackPreferencesStore {
    pub fn open(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let (preferences, initialized) = match fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<PlaybackPreferences>(&bytes) {
                Ok(preferences) => (preferences.normalized(), true),
                Err(error) => {
                    eprintln!("[PlaybackPreferences] Ignoring invalid preferences file: {error}");
                    (PlaybackPreferences::default(), false)
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                (PlaybackPreferences::default(), false)
            }
            Err(error) => {
                eprintln!("[PlaybackPreferences] Could not read preferences file: {error}");
                (PlaybackPreferences::default(), false)
            }
        };

        // The persistence worker is the only writer of the preferences file.
        let (persistence_tx, persistence_rx) = mpsc::channel();
        std::thread::spawn(move || persistence_worker(path, persistence_rx));

        Self {
            state: Arc::new(Mutex::new(StoreState {
                preferences,
                durable_initialized: initialized,
                runtime_ready: false,
            })),
            control_lock: Arc::new(Mutex::new(())),
            persistence_tx,
        }
    }

    /// Serialize initialization with commands that change persisted playback controls.
    pub fn lock_controls(&self) -> Result<MutexGuard<'_, ()>, String> {
        self.control_lock
            .lock()
            .map_err(|error| format!("Playback control lock failed: {error}"))
    }

    /// Reject control changes until startup has acknowledged runtime restoration.
    pub fn ensure_initialized(&self) -> Result<(), String> {
        let state = self
            .state
            .lock()
            .map_err(|error| format!("Playback preferences lock failed: {error}"))?;
        if state.runtime_ready {
            Ok(())
        } else {
            Err("Playback preferences are not ready".to_string())
        }
    }

    /// Mark startup complete only after volume and queue modes were applied.
    pub fn mark_runtime_ready(&self) -> Result<(), String> {
        let mut state = self
            .state
            .lock()
            .map_err(|error| format!("Playback preferences lock failed: {error}"))?;
        if !state.durable_initialized {
            return Err("Playback preferences are not durably initialized".to_string());
        }
        state.runtime_ready = true;
        Ok(())
    }

    pub fn snapshot(&self) -> PlaybackPreferences {
        self.state
            .lock()
            .map(|state| state.preferences.clone())
            .unwrap_or_default()
    }

    /// Load or migrate preferences and report whether runtime settings still need applying.
    pub fn initialize(
        &self,
        legacy: Option<PlaybackPreferences>,
    ) -> Result<(PlaybackPreferences, bool), String> {
        let mut state = self
            .state
            .lock()
            .map_err(|error| format!("Playback preferences lock failed: {error}"))?;
        if state.runtime_ready {
            return Ok((state.preferences.clone(), false));
        }

        if !state.durable_initialized {
            let preferences = legacy.unwrap_or_default().normalized();
            // Queue the migrated snapshot behind any updates already waiting on the writer,
            // so the persistence worker stays the only thing that writes the file.
            self.persistence_tx
                .send(PersistenceMessage::Update(preferences.clone()))
                .map_err(|error| format!("Playback preferences writer stopped: {error}"))?;
            self.flush()?;
            state.preferences = preferences;
            state.durable_initialized = true;
        }
        Ok((state.preferences.clone(), true))
    }

    pub fn update_volume(&self, volume: f32, is_muted: bool, previous_volume: f32) {
        self.update(|preferences| {
            preferences.volume = normalized_volume(volume).unwrap_or(1.0);
            preferences.is_muted = is_muted || preferences.volume == 0.0;
            if preferences.is_muted {
                preferences.volume = 0.0;
            }
            let current_previous_volume = preferences.previous_volume;
            preferences.previous_volume = normalized_volume(previous_volume)
                .filter(|value| *value > 0.0)
                .unwrap_or(if current_previous_volume > 0.0 {
                    current_previous_volume
                } else {
                    1.0
                });
        });
    }

    pub fn set_shuffle(&self, shuffle: bool) {
        self.update(|preferences| preferences.shuffle = shuffle);
    }

    pub fn set_repeat_mode(&self, repeat_mode: &str) {
        let repeat_mode = parse_repeat_mode(repeat_mode).as_str();
        self.update(|preferences| preferences.repeat_mode = repeat_mode.to_string());
    }

    pub fn flush(&self) -> Result<(), String> {
        let (done_tx, done_rx) = mpsc::channel();
        self.persistence_tx
            .send(PersistenceMessage::Flush(done_tx))
            .map_err(|error| format!("Playback preferences writer stopped: {error}"))?;
        done_rx
            .recv_timeout(Duration::from_secs(2))
            .map_err(|error| format!("Playback preferences flush failed: {error}"))?
    }

    fn update(&self, update: impl FnOnce(&mut PlaybackPreferences)) {
        self.update_before_enqueue(update, || {});
    }

    fn update_before_enqueue(
        &self,
        update: impl FnOnce(&mut PlaybackPreferences),
        before_enqueue: impl FnOnce(),
    ) {
        let Ok(mut state) = self.state.lock() else {
            eprintln!("[PlaybackPreferences] Preferences lock was poisoned");
            return;
        };
        let previous = state.preferences.clone();
        update(&mut state.preferences);
        if previous == state.preferences && state.durable_initialized {
            return;
        }
        let snapshot = state.preferences.clone();
        before_enqueue();
        // Keep enqueue order aligned with the state mutation order. The channel is
        // unbounded, so send does not wait for disk I/O while holding this lock.
        if let Err(error) = self
            .persistence_tx
            .send(PersistenceMessage::Update(snapshot))
        {
            eprintln!("[PlaybackPreferences] Could not queue preferences persistence: {error}");
        }
    }
}

fn persistence_worker(path: PathBuf, receiver: Receiver<PersistenceMessage>) {
    let mut latest: Option<PlaybackPreferences> = None;
    let mut dirty = false;
    let mut last_error: Option<String> = None;
    loop {
        match receiver.recv() {
            Ok(PersistenceMessage::Update(preferences)) => {
                latest = Some(preferences);
                dirty = true;
            }
            Ok(PersistenceMessage::Flush(done)) => {
                let result =
                    persist_latest_if_dirty(&path, latest.as_ref(), &mut dirty, &mut last_error);
                let _ = done.send(result);
                continue;
            }
            Err(_) => {
                // Best effort only: the app's exit hook uses a separate bounded
                // Flush acknowledgement and logs timeout or write failure.
                let _ =
                    persist_latest_if_dirty(&path, latest.as_ref(), &mut dirty, &mut last_error);
                return;
            }
        }

        loop {
            match receiver.try_recv() {
                Ok(PersistenceMessage::Update(preferences)) => {
                    latest = Some(preferences);
                    dirty = true;
                }
                Ok(PersistenceMessage::Flush(done)) => {
                    let result = persist_latest_if_dirty(
                        &path,
                        latest.as_ref(),
                        &mut dirty,
                        &mut last_error,
                    );
                    let _ = done.send(result);
                    break;
                }
                Err(TryRecvError::Empty) => {
                    let _ = persist_latest_if_dirty(
                        &path,
                        latest.as_ref(),
                        &mut dirty,
                        &mut last_error,
                    );
                    break;
                }
                Err(TryRecvError::Disconnected) => {
                    let _ = persist_latest_if_dirty(
                        &path,
                        latest.as_ref(),
                        &mut dirty,
                        &mut last_error,
                    );
                    return;
                }
            }
        }
    }
}

fn persist_latest_if_dirty(
    path: &Path,
    latest: Option<&PlaybackPreferences>,
    dirty: &mut bool,
    last_error: &mut Option<String>,
) -> Result<(), String> {
    if !*dirty {
        return last_error.clone().map_or(Ok(()), Err);
    }
    let Some(latest) = latest else {
        return Err("Playback preferences are marked dirty without a snapshot".to_string());
    };

    match persist_and_record(path, latest, last_error) {
        Ok(()) => {
            *dirty = false;
            Ok(())
        }
        Err(error) => Err(error),
    }
}

fn persist_and_record(
    path: &Path,
    preferences: &PlaybackPreferences,
    last_error: &mut Option<String>,
) -> Result<(), String> {
    match persist(path, preferences) {
        Ok(()) => {
            *last_error = None;
            Ok(())
        }
        Err(error) => {
            eprintln!("[PlaybackPreferences] Could not persist preferences: {error}");
            *last_error = Some(error.clone());
            Err(error)
        }
    }
}

fn normalized_volume(value: f32) -> Option<f32> {
    value.is_finite().then(|| value.clamp(0.0, 1.0))
}

fn persist(path: &Path, preferences: &PlaybackPreferences) -> Result<(), String> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|error| format!("Could not create preferences directory: {error}"))?;
    let temporary = path.with_extension("json.tmp");
    let mut file = File::create(&temporary)
        .map_err(|error| format!("Could not create preferences temp file: {error}"))?;
    serde_json::to_writer(&mut file, preferences)
        .map_err(|error| format!("Could not encode playback preferences: {error}"))?;
    file.write_all(b"\n")
        .map_err(|error| format!("Could not finish preferences temp file: {error}"))?;
    file.sync_all()
        .map_err(|error| format!("Could not flush preferences temp file: {error}"))?;
    fs::rename(&temporary, path)
        .map_err(|error| format!("Could not replace playback preferences file: {error}"))
}

#[cfg(test)]
mod tests;
