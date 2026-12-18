use super::state::{DiscordRpcQualityEnabled, FrontendVisible, PresenceState};
use crate::audio::player::AudioPlayer;
use crate::integrations::discord::{self, PublicationToken};
use crate::integrations::discord_artwork as artwork_cache;
use crate::models::PlaybackState;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::time::Duration;
use tauri::{Emitter, Manager};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Generation(u64);

impl Generation {
    fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Publication {
    generation: Generation,
    revision: PublicationToken,
}

struct LatestPublication {
    publication: Publication,
    state: Arc<PlaybackState>,
}

#[derive(Default)]
pub(crate) struct PresenceLifecycle {
    enabled: bool,
    generation: Generation,
    revision: PublicationToken,
    latest: Option<Arc<PlaybackState>>,
    minimum_progress_sequence: Option<u64>,
    fetching: bool,
}

impl PresenceLifecycle {
    fn invalidate(&mut self) {
        self.generation = self.generation.next();
        self.revision = self.revision.next();
        self.fetching = false;
    }

    fn set_enabled(&mut self, enabled: bool, boundary_sequence: Option<u64>) {
        if self.enabled != enabled {
            self.invalidate();
            self.latest = None;
            self.minimum_progress_sequence = boundary_sequence;
            self.enabled = enabled;
        }
    }

    fn observe(&mut self, state: Arc<PlaybackState>) -> Option<Publication> {
        if !self.enabled {
            return None;
        }
        if self
            .minimum_progress_sequence
            .is_some_and(|boundary| state.progress_sequence < boundary)
        {
            return None;
        }
        if self
            .latest
            .as_ref()
            .is_some_and(|latest| latest.progress_sequence > state.progress_sequence)
        {
            return None;
        }
        let previous = self
            .latest
            .as_ref()
            .and_then(|state| state.current_track.as_ref());
        let next = state.current_track.as_ref();
        let same_track = match (previous, next) {
            (Some(a), Some(b)) => a.id == b.id && a.artist == b.artist && a.album == b.album,
            (None, None) => true,
            _ => false,
        };
        if !same_track {
            self.invalidate();
        }
        self.latest = Some(state);
        Some(self.next_publication())
    }

    fn next_publication(&mut self) -> Publication {
        self.revision = self.revision.next();
        Publication {
            generation: self.generation,
            revision: self.revision,
        }
    }

    fn allows(&self, generation: Generation) -> bool {
        self.enabled && self.generation == generation
    }

    fn is_current_revision(&self, revision: PublicationToken) -> bool {
        self.enabled && self.revision == revision
    }

    fn is_current(&self, publication: Publication) -> bool {
        self.allows(publication.generation) && self.is_current_revision(publication.revision)
    }

    fn claim_fetch(&mut self, publication: Publication) -> bool {
        if !self.is_current(publication) || self.fetching {
            return false;
        }
        self.fetching = true;
        true
    }

    fn finish_fetch(&mut self, generation: Generation) -> Option<LatestPublication> {
        if !self.allows(generation) {
            return None;
        }
        self.fetching = false;
        let state = self.latest.clone()?;
        Some(LatestPublication {
            publication: self.next_publication(),
            state,
        })
    }
}

impl PresenceState {
    fn lock(&self) -> MutexGuard<'_, PresenceLifecycle> {
        #[cfg(test)]
        {
            let hook = self
                .1
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            if let Some(hook) = hook {
                match self.0.try_lock() {
                    Ok(guard) => {
                        hook(false);
                        return guard;
                    }
                    Err(std::sync::TryLockError::Poisoned(poisoned)) => {
                        hook(false);
                        return poisoned.into_inner();
                    }
                    Err(std::sync::TryLockError::WouldBlock) => hook(true),
                }
            }
        }
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn observe(&self, state: Arc<PlaybackState>) -> Option<Publication> {
        self.lock().observe(state)
    }

    fn claim_fetch(&self, publication: Publication) -> bool {
        self.lock().claim_fetch(publication)
    }

    fn allows(&self, generation: Generation) -> bool {
        self.lock().allows(generation)
    }

    fn finish_fetch(&self, generation: Generation) -> Option<LatestPublication> {
        self.lock().finish_fetch(generation)
    }

    fn is_current(&self, publication: Publication) -> bool {
        self.lock().is_current(publication)
    }

    fn is_current_revision(&self, revision: PublicationToken) -> bool {
        self.lock().is_current_revision(revision)
    }

    fn set_enabled(&self, enabled: bool, boundary_sequence: Option<u64>) {
        self.lock().set_enabled(enabled, boundary_sequence);
    }

    /// Enables presence while holding the lifecycle lock across state capture.
    /// Concurrent playback events cannot be observed and dropped between
    /// capturing the sequence boundary and enabling observation.
    fn enable_with_state(&self, capture: impl FnOnce() -> PlaybackState) -> PlaybackState {
        let mut lifecycle = self.lock();
        let state = capture();
        lifecycle.set_enabled(true, Some(state.progress_sequence));
        state
    }

    fn is_disabled(&self) -> bool {
        !self.lock().enabled
    }
}

fn presence_state(app: &tauri::AppHandle) -> tauri::State<'_, PresenceState> {
    app.state::<PresenceState>()
}

pub(super) fn initialize(app: &tauri::App, app_data_dir: &Path) {
    app.manage(discord::DiscordRpcState(Mutex::new(
        discord::DiscordRpcInner::new(),
    )));
    app.manage(PresenceState::default());
    app.manage(DiscordRpcQualityEnabled(AtomicBool::new(false)));
    app.manage(FrontendVisible(AtomicBool::new(true)));
    app.manage(artwork_cache::DiscordArtworkCache::load(
        app_data_dir.join("discord_artwork_cache.json"),
    ));
}

pub(super) fn playback_listener(app: &tauri::App) -> impl Fn(PlaybackState) + Send + 'static {
    let app = app.handle().clone();
    let scheduled = Arc::new(AtomicBool::new(false));
    spawn_presence_worker(move |state| {
        observe_playback(&app, &scheduled, Arc::new(state));
    })
}

/// Hands playback events to a dedicated thread with a non-blocking send so
/// slow Discord IPC or lifecycle contention cannot stall playback emission.
fn spawn_presence_worker(
    mut handle: impl FnMut(PlaybackState) + Send + 'static,
) -> impl Fn(PlaybackState) + Send + 'static {
    let (tx, rx) = mpsc::channel::<PlaybackState>();
    std::thread::Builder::new()
        .name("viby-presence".to_string())
        .spawn(move || {
            for state in rx {
                handle(state);
            }
        })
        .expect("failed to spawn presence worker thread");
    move |state| {
        let _ = tx.send(state);
    }
}

fn observe_playback(
    app: &tauri::AppHandle,
    scheduled: &Arc<AtomicBool>,
    state: Arc<PlaybackState>,
) {
    let Some(publication) = presence_state(app).observe(state.clone()) else {
        return;
    };
    let app = app.clone();
    let scheduled = scheduled.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let Some(track) = state.current_track.as_ref() else {
            publish(&app, &scheduled, publication, &state, None);
            return;
        };
        let key = artwork_cache::cache_key(&track.artist, &track.album);
        let cached = app.state::<artwork_cache::DiscordArtworkCache>().get(&key);
        publish(
            &app,
            &scheduled,
            publication,
            &state,
            cached.as_ref().and_then(Option::as_ref),
        );
        if cached.is_some()
            || (track.artist.trim().is_empty() && track.album.trim().is_empty())
            || !presence_state(&app).claim_fetch(publication)
        {
            return;
        }
        let (artist, album) = (track.artist.clone(), track.album.clone());
        tauri::async_runtime::spawn(async move {
            let generation = publication.generation;
            let result = artwork_cache::fetch_itunes_info(&artist, &album, || {
                presence_state(&app).allows(generation)
            })
            .await;

            tauri::async_runtime::spawn_blocking(move || {
                if !presence_state(&app).allows(generation) {
                    return;
                }
                let cache = app.state::<artwork_cache::DiscordArtworkCache>();
                match &result {
                    Ok(info) => cache.insert_and_save(key, info.clone()),
                    Err(artwork_cache::ArtworkFetchError::Failed) => cache.record_failure(key),
                    Err(artwork_cache::ArtworkFetchError::Cancelled) => return,
                }
                let Some(latest) = presence_state(&app).finish_fetch(generation) else {
                    return;
                };
                publish(
                    &app,
                    &scheduled,
                    latest.publication,
                    &latest.state,
                    result.ok().flatten().as_ref(),
                );
            });
        });
    });
}

fn publish(
    app: &tauri::AppHandle,
    scheduled: &Arc<AtomicBool>,
    publication: Publication,
    state: &PlaybackState,
    artwork: Option<&artwork_cache::ArtworkInfo>,
) {
    let presence = presence_state(app);
    if let Some(delay) = discord::update_presence(
        &app.state::<discord::DiscordRpcState>(),
        publication.revision,
        || presence.is_current(publication),
        &app.state::<DiscordRpcQualityEnabled>().0,
        state,
        artwork,
    ) {
        schedule_discord_presence_flush(app.clone(), scheduled.clone(), delay);
    }
}

fn schedule_discord_presence_flush(
    app: tauri::AppHandle,
    scheduled: Arc<AtomicBool>,
    delay: Duration,
) {
    if scheduled.swap(true, Ordering::SeqCst) {
        return;
    }
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(delay).await;
        tauri::async_runtime::spawn_blocking(move || {
            scheduled.store(false, Ordering::SeqCst);
            let presence = presence_state(&app);
            if let Some(delay) = discord::flush_pending_presence(
                &app.state::<discord::DiscordRpcState>(),
                |revision| presence.is_current_revision(revision),
                &app.state::<DiscordRpcQualityEnabled>().0,
            ) {
                schedule_discord_presence_flush(app, scheduled, delay);
            }
        });
    });
}

pub(crate) fn set_discord_rpc_enabled(
    app: tauri::AppHandle,
    enabled: bool,
    rpc_enabled: tauri::State<PresenceState>,
    rpc: tauri::State<discord::DiscordRpcState>,
    player: tauri::State<AudioPlayer>,
) {
    if enabled {
        let state = rpc_enabled.enable_with_state(|| player.get_state_for_event());
        if let Err(error) = app.emit("playback-state", state) {
            eprintln!("[Viby] Failed to refresh playback state after RPC change: {error}");
        }
    } else {
        rpc_enabled.set_enabled(false, None);
        discord::clear_disabled_presence(&rpc, || rpc_enabled.is_disabled());
    }
}

pub(crate) fn set_discord_rpc_quality_enabled(
    app: tauri::AppHandle,
    enabled: bool,
    quality_enabled: tauri::State<DiscordRpcQualityEnabled>,
    player: tauri::State<AudioPlayer>,
) {
    quality_enabled.0.store(enabled, Ordering::SeqCst);
    if let Err(error) = app.emit("playback-state", player.get_state_for_event()) {
        eprintln!("[Viby] Failed to refresh playback state after RPC quality change: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{AudioPathStatus, RepeatMode, Track};

    fn playback_state(progress_sequence: u64) -> PlaybackState {
        PlaybackState {
            is_playing: false,
            current_track: Some(Track {
                id: "track-1".to_string(),
                title: "Test Title".to_string(),
                artist: "Test Artist".to_string(),
                album: "Test Album".to_string(),
                album_artist: "Test Album Artist".to_string(),
                genre: "Test Genre".to_string(),
                year: Some(2026),
                track_number: Some(1),
                disc_number: Some(1),
                duration_secs: 240.0,
                file_path: "/tmp/test.flac".to_string(),
                file_size: 1024,
                replaygain_track_gain: None,
                replaygain_track_peak: None,
                normalization_source: None,
                file_modified_unix: None,
                date_added: "2026-06-10T00:00:00Z".to_string(),
            }),
            position_secs: 0.0,
            duration_secs: 240.0,
            progress_generation: 0,
            progress_sequence,
            volume: 1.0,
            is_muted: false,
            previous_volume: 1.0,
            shuffle: false,
            repeat_mode: RepeatMode::Off,
            sample_rate: Some(44_100),
            channels: Some(2),
            bits_per_sample: Some(16),
            audio_path: AudioPathStatus::idle(),
        }
    }

    #[test]
    fn disable_and_reenable_never_revives_a_request_or_publication() {
        let mut lifecycle = PresenceLifecycle::default();
        lifecycle.set_enabled(true, None);
        let old = lifecycle.next_publication();
        assert!(lifecycle.claim_fetch(old));
        assert!(!lifecycle.claim_fetch(old));
        lifecycle.set_enabled(false, None);
        assert!(!lifecycle.allows(old.generation));
        lifecycle.set_enabled(true, None);
        let new = lifecycle.next_publication();
        assert!(lifecycle.claim_fetch(new));
        assert!(lifecycle.finish_fetch(old.generation).is_none());
        assert!(lifecycle.fetching);
        assert!(!lifecycle.is_current(old));
    }

    #[test]
    fn reenabling_rejects_queued_pre_enable_playback_events() {
        let mut lifecycle = PresenceLifecycle::default();
        lifecycle.set_enabled(true, Some(1));
        lifecycle.set_enabled(false, None);
        let fresh = playback_state(5);
        lifecycle.set_enabled(true, Some(fresh.progress_sequence));

        assert!(
            lifecycle.observe(Arc::new(playback_state(4))).is_none(),
            "an older event queued before enabling must not publish"
        );
        let publication = lifecycle
            .observe(Arc::new(fresh))
            .expect("fresh enable event");
        assert!(lifecycle.is_current(publication));
        assert!(lifecycle.is_current_revision(publication.revision));
    }

    #[test]
    fn playback_during_enable_capture_is_not_dropped() {
        let presence = Arc::new(PresenceState::default());
        let (capture_started_tx, capture_started_rx) = mpsc::channel();
        let (release_capture_tx, release_capture_rx) = mpsc::channel();
        let (contention_tx, contention_rx) = mpsc::channel();

        let enabler = {
            let presence = Arc::clone(&presence);
            std::thread::spawn(move || {
                presence.enable_with_state(|| {
                    capture_started_tx.send(()).unwrap();
                    release_capture_rx.recv().unwrap();
                    playback_state(1)
                })
            })
        };
        capture_started_rx.recv().unwrap();
        *presence.1.lock().unwrap() = Some(Arc::new(move |contended| {
            let _ = contention_tx.send(contended);
        }));

        let observer = {
            let presence = Arc::clone(&presence);
            std::thread::spawn(move || presence.observe(Arc::new(playback_state(2))))
        };
        let contended = contention_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("observer must reach the lifecycle lock");
        presence.1.lock().unwrap().take();
        release_capture_tx.send(()).unwrap();
        let fresh = enabler.join().expect("enabler thread");
        let observed = observer.join().expect("observer thread");
        assert!(
            contended,
            "observer must contend for the lifecycle lock while capture is in progress"
        );
        let newer_publication =
            observed.expect("a playback event observed while enabling must not be dropped");

        assert_eq!(fresh.progress_sequence, 1);
        // The fresh enable snapshot is emitted after enabling, but the newer
        // concurrent event must win as the final published state.
        assert!(presence.observe(Arc::new(fresh)).is_none());
        let lifecycle = presence.lock();
        assert_eq!(
            lifecycle
                .latest
                .as_ref()
                .map(|state| state.progress_sequence),
            Some(2)
        );
        assert!(lifecycle.is_current(newer_publication));
    }

    #[test]
    fn newer_playback_rejects_an_already_queued_publication() {
        let mut lifecycle = PresenceLifecycle::default();
        lifecycle.set_enabled(true, None);
        let older = lifecycle.next_publication();
        let newer = lifecycle.next_publication();
        assert!(!lifecycle.is_current(older));
        assert!(lifecycle.is_current(newer));
        lifecycle.invalidate();
        assert!(!lifecycle.allows(newer.generation));
    }

    #[test]
    fn invalidation_advances_revision_for_pending_flush_guard() {
        let mut lifecycle = PresenceLifecycle::default();
        lifecycle.set_enabled(true, None);
        let publication = lifecycle.next_publication();
        lifecycle.invalidate();
        assert!(!lifecycle.is_current(publication));
        assert!(!lifecycle.is_current_revision(publication.revision));
        assert_ne!(lifecycle.revision, publication.revision);
    }

    #[test]
    fn playback_events_do_not_block_on_a_slow_presence_worker() {
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (processed_tx, processed_rx) = mpsc::channel();
        let listener = spawn_presence_worker(move |state| {
            if state.progress_sequence == 0 {
                started_tx.send(()).unwrap();
                release_rx.recv().unwrap();
            }
            processed_tx.send(state.progress_sequence).unwrap();
        });

        listener(playback_state(0));
        started_rx.recv().unwrap();
        // The worker is blocked, but emitting the newer state still returns.
        listener(playback_state(1));
        release_tx.send(()).unwrap();
        assert_eq!(processed_rx.recv().unwrap(), 0);
        assert_eq!(processed_rx.recv().unwrap(), 1);
    }
}
