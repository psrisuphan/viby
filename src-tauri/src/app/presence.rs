use super::state::{DiscordRpcEnabled, DiscordRpcQualityEnabled, FrontendVisible};
use crate::audio::player::AudioPlayer;
use crate::integrations::{discord, discord_artwork as artwork_cache};
use crate::models::PlaybackState;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tauri::{Emitter, Manager};

#[derive(Clone, Copy)]
struct Publication {
    generation: u64,
    revision: u64,
}

#[derive(Default)]
pub(crate) struct PresenceLifecycle {
    enabled: bool,
    generation: u64,
    revision: u64,
    latest: Option<Arc<PlaybackState>>,
    fetching: bool,
}

impl PresenceLifecycle {
    fn invalidate(&mut self) {
        self.generation += 1;
        self.revision += 1;
        self.fetching = false;
    }

    fn set_enabled(&mut self, enabled: bool) {
        if self.enabled != enabled {
            self.invalidate();
            self.latest = None;
            self.enabled = enabled;
        }
    }

    fn observe(&mut self, state: Arc<PlaybackState>) -> Option<Publication> {
        if !self.enabled {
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
        self.revision += 1;
        Publication {
            generation: self.generation,
            revision: self.revision,
        }
    }

    fn allows(&self, generation: u64) -> bool {
        self.enabled && self.generation == generation
    }

    fn is_current(&self, publication: Publication) -> bool {
        self.allows(publication.generation) && self.revision == publication.revision
    }

    fn claim_fetch(&mut self, publication: Publication) -> bool {
        if !self.is_current(publication) || self.fetching {
            return false;
        }
        self.fetching = true;
        true
    }

    fn finish_fetch(&mut self, generation: u64) -> Option<(Publication, Arc<PlaybackState>)> {
        if !self.allows(generation) {
            return None;
        }
        self.fetching = false;
        let latest = self.latest.clone()?;
        Some((self.next_publication(), latest))
    }
}

impl DiscordRpcEnabled {
    fn lifecycle(&self) -> MutexGuard<'_, PresenceLifecycle> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

pub(super) fn initialize(app: &tauri::App, app_data_dir: &Path) {
    app.manage(discord::DiscordRpcState(Mutex::new(
        discord::DiscordRpcInner::new(),
    )));
    app.manage(DiscordRpcEnabled::default());
    app.manage(DiscordRpcQualityEnabled(AtomicBool::new(false)));
    app.manage(FrontendVisible(AtomicBool::new(true)));
    app.manage(artwork_cache::DiscordArtworkCache::load(
        app_data_dir.join("discord_artwork_cache.json"),
    ));
}

pub(super) fn playback_listener(app: &tauri::App) -> impl Fn(PlaybackState) + Send + 'static {
    let app = app.handle().clone();
    let scheduled = Arc::new(AtomicBool::new(false));
    move |state| {
        let state = Arc::new(state);
        let Some(publication) = app
            .state::<DiscordRpcEnabled>()
            .lifecycle()
            .observe(state.clone())
        else {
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
                || !app
                    .state::<DiscordRpcEnabled>()
                    .lifecycle()
                    .claim_fetch(publication)
            {
                return;
            }
            let (artist, album) = (track.artist.clone(), track.album.clone());
            tauri::async_runtime::spawn(async move {
                let generation = publication.generation;
                let result = artwork_cache::fetch_itunes_info(&artist, &album, || {
                    app.state::<DiscordRpcEnabled>()
                        .lifecycle()
                        .allows(generation)
                })
                .await;

                tauri::async_runtime::spawn_blocking(move || {
                    let enabled = app.state::<DiscordRpcEnabled>();
                    if !enabled.lifecycle().allows(generation) {
                        return;
                    }
                    let cache = app.state::<artwork_cache::DiscordArtworkCache>();
                    match &result {
                        Ok(info) => cache.insert_and_save(key, info.clone()),
                        Err(artwork_cache::ArtworkFetchError::Failed) => cache.record_failure(key),
                        Err(artwork_cache::ArtworkFetchError::Cancelled) => return,
                    }
                    let latest = enabled.lifecycle().finish_fetch(generation);
                    if let Some((publication, state)) = latest {
                        publish(
                            &app,
                            &scheduled,
                            publication,
                            &state,
                            result.ok().flatten().as_ref(),
                        );
                    }
                });
            });
        });
    }
}

fn publish(
    app: &tauri::AppHandle,
    scheduled: &Arc<AtomicBool>,
    publication: Publication,
    state: &PlaybackState,
    artwork: Option<&artwork_cache::ArtworkInfo>,
) {
    let enabled = app.state::<DiscordRpcEnabled>();
    if let Some(delay) = discord::update_presence(
        &app.state::<discord::DiscordRpcState>(),
        publication.revision,
        || {
            let lifecycle = enabled.lifecycle();
            lifecycle.is_current(publication).then_some(lifecycle)
        },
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
            let enabled = app.state::<DiscordRpcEnabled>();
            if let Some(delay) = discord::flush_pending_presence(
                &app.state::<discord::DiscordRpcState>(),
                |revision| {
                    let lifecycle = enabled.lifecycle();
                    (lifecycle.enabled && lifecycle.revision == revision).then_some(lifecycle)
                },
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
    rpc_enabled: tauri::State<DiscordRpcEnabled>,
    rpc: tauri::State<discord::DiscordRpcState>,
    player: tauri::State<AudioPlayer>,
) {
    rpc_enabled.lifecycle().set_enabled(enabled);
    if !enabled {
        discord::clear_disabled_presence(&rpc, || !rpc_enabled.lifecycle().enabled);
    }
    if enabled && let Err(error) = app.emit("playback-state", player.get_state_for_event()) {
        eprintln!("[Viby] Failed to refresh playback state after RPC change: {error}");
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

    #[test]
    fn disable_and_reenable_never_revives_a_request_or_publication() {
        let mut lifecycle = PresenceLifecycle::default();
        lifecycle.set_enabled(true);
        let old = lifecycle.next_publication();
        assert!(lifecycle.claim_fetch(old));
        assert!(!lifecycle.claim_fetch(old));
        lifecycle.set_enabled(false);
        assert!(!lifecycle.allows(old.generation));
        lifecycle.set_enabled(true);
        let new = lifecycle.next_publication();
        assert!(lifecycle.claim_fetch(new));
        assert!(lifecycle.finish_fetch(old.generation).is_none());
        assert!(lifecycle.fetching);
        assert!(!lifecycle.is_current(old));
    }

    #[test]
    fn newer_playback_rejects_an_already_queued_publication() {
        let mut lifecycle = PresenceLifecycle::default();
        lifecycle.set_enabled(true);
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
        lifecycle.set_enabled(true);
        let publication = lifecycle.next_publication();
        lifecycle.invalidate();
        assert!(!lifecycle.is_current(publication));
        assert_ne!(lifecycle.revision, publication.revision);
    }
}
