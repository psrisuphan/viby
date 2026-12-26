use super::state::{DiscordRpcQualityEnabled, FrontendVisible, PresenceState};
use crate::audio::player::AudioPlayer;
use crate::integrations::discord::{self, PublicationToken};
use crate::integrations::discord_artwork as artwork_cache;
use crate::models::PlaybackState;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::time::Duration;

#[cfg(test)]
mod test_support;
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

    /// Disables presence and returns the generation a deferred clear must
    /// still match to run. Any later enable (or disable) cycle advances the
    /// generation, superseding a clear queued by this disable.
    fn disable(&mut self) -> Generation {
        self.set_enabled(false, None);
        self.generation
    }

    fn allows_clear(&self, generation: Generation) -> bool {
        !self.enabled && self.generation == generation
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
            (Some(a), Some(b)) => {
                a.id == b.id
                    && a.artist == b.artist
                    && a.album_artist == b.album_artist
                    && a.album == b.album
            }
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
        if let Some(guard) = test_support::lock_with_hook(self) {
            return guard;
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

    /// Enables presence while holding the lifecycle lock across state capture.
    /// Concurrent playback events cannot be observed and dropped between
    /// capturing the sequence boundary and enabling observation.
    fn enable_with_state(&self, capture: impl FnOnce() -> PlaybackState) -> PlaybackState {
        let mut lifecycle = self.lock();
        let state = capture();
        lifecycle.set_enabled(true, Some(state.progress_sequence));
        state
    }

    fn disable(&self) -> Generation {
        self.lock().disable()
    }

    fn allows_clear(&self, generation: Generation) -> bool {
        self.lock().allows_clear(generation)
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
        let Some(lookup) = state
            .current_track
            .as_ref()
            .and_then(artwork_cache::AlbumLookup::for_track)
        else {
            publish(&app, &scheduled, publication, &state, None);
            return;
        };
        let cached = app
            .state::<artwork_cache::DiscordArtworkCache>()
            .get(&lookup.key);
        publish(
            &app,
            &scheduled,
            publication,
            &state,
            cached.as_ref().and_then(Option::as_ref),
        );
        if cached.is_some() || !presence_state(&app).claim_fetch(publication) {
            return;
        }
        tauri::async_runtime::spawn(async move {
            let generation = publication.generation;
            let result = artwork_cache::fetch_itunes_info(&lookup, || {
                presence_state(&app).allows(generation)
            })
            .await;

            tauri::async_runtime::spawn_blocking(move || {
                if !presence_state(&app).allows(generation) {
                    return;
                }
                let cache = app.state::<artwork_cache::DiscordArtworkCache>();
                match &result {
                    Ok(info) => cache.insert_and_save(lookup.key, info.clone()),
                    Err(artwork_cache::ArtworkFetchError::Failed) => {
                        cache.record_failure(lookup.key)
                    }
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
    player: tauri::State<AudioPlayer>,
) {
    if enabled {
        let state = rpc_enabled.enable_with_state(|| player.get_state_for_event());
        if let Err(error) = app.emit("playback-state", state) {
            eprintln!("[Viby] Failed to refresh playback state after RPC change: {error}");
        }
    } else {
        // Apply the disabled intent synchronously so presence publication
        // stops at once, but defer the Discord clear I/O (which waits on the
        // same RPC mutex as sends) to a blocking worker instead of freezing
        // the command thread. The worker rechecks the generation captured
        // here after acquiring the RPC lock, so a rapid re-enable supersedes
        // this pending clear and never has its activity wiped afterwards.
        let generation = rpc_enabled.disable();
        let worker_app = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let presence = presence_state(&worker_app);
            let rpc = worker_app.state::<discord::DiscordRpcState>();
            discord::clear_disabled_presence(&rpc, || presence.allows_clear(generation));
        });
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
mod tests;
