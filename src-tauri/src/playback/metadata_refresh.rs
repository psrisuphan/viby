//! Propagate updated library metadata into live player and queue snapshots.

use std::collections::HashMap;

use tauri::{AppHandle, Manager};

use crate::audio::player::{AudioPlayer, PlayerTrackReferenceSnapshot};
use crate::error::AppError;
use crate::library::database::{Database, DuplicateAliasMerge};
use crate::models::{QueuePayload, Track};

use super::controls::emit_current_playback_state;
use super::events::emit_queue_payload_changed;
use super::queue::{PlaybackQueue, QueueState, QueueTrackReferenceSnapshot};
use super::transition::lock_playback_transition;

/// What a metadata refresh changed, so the caller decides which events to emit.
struct MetadataRefresh {
    player_changed: bool,
    queue_payload: Option<QueuePayload>,
}

impl MetadataRefresh {
    fn unchanged() -> Self {
        Self {
            player_changed: false,
            queue_payload: None,
        }
    }

    /// Combine an earlier live-state change with a later reconciliation so the
    /// UI receives one publication describing the final state.
    fn combine(self, later: Self) -> Self {
        Self {
            player_changed: self.player_changed || later.player_changed,
            queue_payload: later.queue_payload.or(self.queue_payload),
        }
    }
}

#[derive(Default)]
struct PlaybackRekeySnapshot {
    player: PlayerTrackReferenceSnapshot,
    queue: QueueTrackReferenceSnapshot,
}

fn queue_payload_if_changed(queue: &PlaybackQueue, changed: bool) -> Option<QueuePayload> {
    changed.then(|| super::events::queue_changed_payload(queue))
}

fn publish_metadata_refresh(
    app: &AppHandle,
    player: &AudioPlayer,
    queue: &QueueState,
    refresh: MetadataRefresh,
) {
    let queue_changed = refresh.queue_payload.is_some();
    if let Some(payload) = refresh.queue_payload {
        emit_queue_payload_changed(app, &payload);
    }
    if refresh.player_changed || queue_changed {
        emit_current_playback_state(app, player, queue);
    }
}

/// Re-reads the rows for tracks held by the player or queue and applies them to both.
/// Kept free of Tauri handles so tests can drive rows written by a rescan through this path.
fn refresh_playback_metadata_from_database(
    db: &Database,
    player: &AudioPlayer,
    queue: &QueueState,
) -> Result<MetadataRefresh, AppError> {
    let mut track_ids = player.metadata_track_ids();
    {
        let q = queue
            .0
            .lock()
            .map_err(|error| AppError::Other(error.to_string()))?;
        track_ids.extend(q.get_tracks().iter().map(|track| track.id.clone()));
    }
    track_ids.sort_unstable();
    track_ids.dedup();
    if track_ids.is_empty() {
        return Ok(MetadataRefresh::unchanged());
    }

    let tracks = db
        .get_tracks_by_ids(&track_ids)
        .map_err(AppError::from)?
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();

    let queue_payload = {
        let mut q = queue
            .0
            .lock()
            .map_err(|error| AppError::Other(error.to_string()))?;
        let changed = q.refresh_track_metadata(&tracks);
        queue_payload_if_changed(&q, changed)
    };
    let player_changed = player.refresh_track_metadata(&tracks);
    Ok(MetadataRefresh {
        player_changed,
        queue_payload,
    })
}

fn refresh_playback_metadata_with_publish(
    db: &Database,
    player: &AudioPlayer,
    queue: &QueueState,
    publish: impl FnOnce(MetadataRefresh),
) -> Result<(), AppError> {
    let _transition = lock_playback_transition()?;
    let refresh = refresh_playback_metadata_from_database(db, player, queue)?;
    publish(refresh);
    Ok(())
}

pub(crate) fn refresh_playback_metadata(
    app: &AppHandle,
    player: &AudioPlayer,
    queue: &QueueState,
    db: &Database,
) -> Result<(), AppError> {
    refresh_playback_metadata_with_publish(db, player, queue, |refresh| {
        publish_metadata_refresh(app, player, queue, refresh)
    })
}

fn rekey_playback_tracks_from_replacements(
    player: &AudioPlayer,
    queue: &QueueState,
    replacements: &HashMap<String, Track>,
) -> Result<(MetadataRefresh, PlaybackRekeySnapshot), AppError> {
    if replacements.is_empty() {
        return Ok((
            MetadataRefresh::unchanged(),
            PlaybackRekeySnapshot::default(),
        ));
    }

    let (player_changed, player_snapshot) =
        player.replace_track_references_with_snapshot(replacements);
    let queue_update = {
        let q = queue
            .0
            .lock()
            .map_err(|error| AppError::Other(error.to_string()));
        q.map(|mut q| {
            let (changed, snapshot) = q.replace_track_references_with_snapshot(replacements);
            let payload = queue_payload_if_changed(&q, changed);
            (payload, snapshot)
        })
    };
    let (queue_payload, queue_snapshot) = match queue_update {
        Ok(update) => update,
        Err(error) => {
            player.restore_track_references(&player_snapshot);
            return Err(error);
        }
    };
    Ok((
        MetadataRefresh {
            player_changed,
            queue_payload,
        },
        PlaybackRekeySnapshot {
            player: player_snapshot,
            queue: queue_snapshot,
        },
    ))
}

fn restore_playback_tracks(
    player: &AudioPlayer,
    queue: &QueueState,
    snapshot: &PlaybackRekeySnapshot,
) -> Result<MetadataRefresh, AppError> {
    let player_changed = player.restore_track_references(&snapshot.player);
    let queue_payload = {
        let mut q = queue
            .0
            .lock()
            .map_err(|error| AppError::Other(error.to_string()))?;
        let changed = q.restore_track_references(&snapshot.queue);
        queue_payload_if_changed(&q, changed)
    };
    Ok(MetadataRefresh {
        player_changed,
        queue_payload,
    })
}

fn committed_replacements(replacements: &HashMap<String, Track>) -> HashMap<String, Track> {
    let mut committed = replacements.clone();
    for track in replacements.values() {
        committed.insert(track.id.clone(), track.clone());
    }
    committed
}

fn reconcile_playback_tracks_after_commit_locked(
    player: &AudioPlayer,
    queue: &QueueState,
    replacements: &HashMap<String, Track>,
) -> Result<MetadataRefresh, AppError> {
    if replacements.is_empty() {
        return Ok(MetadataRefresh::unchanged());
    }
    let committed = committed_replacements(replacements);
    let (refresh, _snapshot) = rekey_playback_tracks_from_replacements(player, queue, &committed)?;
    Ok(refresh)
}

/// Re-reconcile live player and queue references under the playback transition
/// lock after a duplicate merge commits. Any playback action that slipped into
/// the rekey/commit window may have installed a pre-commit duplicate row or a
/// survivor row with pre-merge metadata.
#[cfg(test)]
fn reconcile_playback_tracks_after_commit(
    player: &AudioPlayer,
    queue: &QueueState,
    replacements: &HashMap<String, Track>,
) -> Result<MetadataRefresh, AppError> {
    let _transition = lock_playback_transition()?;
    reconcile_playback_tracks_after_commit_locked(player, queue, replacements)
}

#[cfg(test)]
pub(crate) fn reconcile_playback_tracks_after_commit_for_tests(
    player: &AudioPlayer,
    queue: &QueueState,
    replacements: &HashMap<String, Track>,
) -> Result<(), AppError> {
    reconcile_playback_tracks_after_commit(player, queue, replacements).map(|_| ())
}

#[cfg(test)]
fn reconcile_committed_playback_tracks_with_publish(
    player: &AudioPlayer,
    queue: &QueueState,
    replacements: &HashMap<String, Track>,
    publish: impl FnOnce(MetadataRefresh),
) -> Result<(), AppError> {
    if replacements.is_empty() {
        return Ok(());
    }
    // Keep the transition lock through publication so a concurrent playback
    // action cannot emit a newer queue payload that this reconciliation then
    // overwrites with stale track data.
    let _transition = lock_playback_transition()?;
    let refresh = reconcile_playback_tracks_after_commit_locked(player, queue, replacements)?;
    publish(refresh);
    Ok(())
}

#[cfg(test)]
pub(crate) fn reconcile_committed_playback_tracks_for_tests(
    player: &AudioPlayer,
    queue: &QueueState,
    replacements: &HashMap<String, Track>,
    publish: impl FnOnce(),
) -> Result<(), AppError> {
    reconcile_committed_playback_tracks_with_publish(player, queue, replacements, |_| publish())
}

/// Runs the whole alias merge transition under one playback transition lock:
/// history alias publication, provisional rekey, database merge commit,
/// post-commit reconciliation and publication. Playback actions therefore
/// either finish before history aliases are published or observe the committed
/// merged state or rolled-back aliases, never the half-merged window.
fn apply_playback_alias_merge_with_install<T>(
    playback: Option<(&AudioPlayer, &QueueState)>,
    replacements: &HashMap<String, Track>,
    install_aliases: impl FnOnce() -> Result<(), AppError>,
    publish: impl Fn(MetadataRefresh),
    on_failure: impl FnOnce(),
    commit: impl FnOnce() -> Result<(T, HashMap<String, Track>), AppError>,
) -> Result<T, AppError> {
    let _transition = match lock_playback_transition() {
        Ok(transition) => transition,
        Err(error) => {
            on_failure();
            return Err(error);
        }
    };
    if let Err(error) = install_aliases() {
        on_failure();
        return Err(error);
    }
    let Some((player, queue)) = playback.filter(|_| !replacements.is_empty()) else {
        return match commit() {
            Ok((value, _)) => Ok(value),
            Err(error) => {
                on_failure();
                Err(error)
            }
        };
    };
    let (rekey_refresh, snapshot) =
        match rekey_playback_tracks_from_replacements(player, queue, replacements) {
            Ok(rekey) => rekey,
            Err(error) => {
                on_failure();
                return Err(error);
            }
        };
    match commit() {
        Ok((value, committed_replacements)) => {
            let refresh = match reconcile_playback_tracks_after_commit_locked(
                player,
                queue,
                &committed_replacements,
            ) {
                Ok(reconcile) => rekey_refresh.combine(reconcile),
                Err(error) => {
                    eprintln!(
                        "[LibraryScan] Failed to reconcile playback references after alias commit: {error}"
                    );
                    rekey_refresh
                }
            };
            publish(refresh);
            Ok(value)
        }
        Err(error) => {
            // Roll back downstream aliases before dropping the transition lock
            // so no play can observe a failed merge as still redirected.
            on_failure();
            let refresh = match restore_playback_tracks(player, queue, &snapshot) {
                Ok(restored) => rekey_refresh.combine(restored),
                Err(restore_error) => {
                    eprintln!("[Playback] Failed to roll back track alias rekey: {restore_error}");
                    rekey_refresh
                }
            };
            publish(refresh);
            Err(error)
        }
    }
}

#[cfg(test)]
fn apply_playback_alias_merge<T>(
    player: &AudioPlayer,
    queue: &QueueState,
    replacements: &HashMap<String, Track>,
    publish: impl Fn(MetadataRefresh),
    on_failure: impl FnOnce(),
    commit: impl FnOnce() -> Result<(T, HashMap<String, Track>), AppError>,
) -> Result<T, AppError> {
    apply_playback_alias_merge_with_install(
        Some((player, queue)),
        replacements,
        || Ok(()),
        publish,
        on_failure,
        commit,
    )
}

#[cfg(test)]
pub(crate) fn apply_playback_alias_merge_for_tests<T>(
    player: &AudioPlayer,
    queue: &QueueState,
    replacements: &HashMap<String, Track>,
    commit: impl FnOnce() -> Result<T, AppError>,
) -> Result<T, AppError> {
    apply_playback_alias_merge(
        player,
        queue,
        replacements,
        |_| {},
        || {},
        || commit().map(|value| (value, HashMap::new())),
    )
}

#[cfg(test)]
pub(crate) fn apply_playback_alias_merge_with_install_for_tests<T>(
    player: &AudioPlayer,
    queue: &QueueState,
    replacements: &HashMap<String, Track>,
    install_aliases: impl FnOnce() -> Result<(), AppError>,
    on_failure: impl FnOnce(),
    commit: impl FnOnce() -> Result<(T, HashMap<String, Track>), AppError>,
) -> Result<T, AppError> {
    apply_playback_alias_merge_with_install(
        Some((player, queue)),
        replacements,
        install_aliases,
        |_| {},
        on_failure,
        commit,
    )
}

/// Publish history track aliases, re-key live player and queue references to
/// the survivor's merged records, run the database merge commit, reconcile the
/// live references with the committed rows, and publish all changes while
/// holding the transition lock. Alias installation itself happens under the
/// same lock so a failed merge can roll it back before playback observes it.
pub(crate) fn rekey_playback_track_aliases_with_commit(
    app: &AppHandle,
    replacements: &HashMap<String, Track>,
    install_aliases: impl FnOnce() -> Result<(), AppError>,
    on_failure: impl FnOnce(),
    commit: impl FnOnce() -> Result<DuplicateAliasMerge, AppError>,
) -> Result<usize, AppError> {
    let player = app.try_state::<AudioPlayer>();
    let queue = app.try_state::<QueueState>();
    let playback = match (player.as_ref(), queue.as_ref()) {
        (Some(player), Some(queue)) => Some((player.inner(), queue.inner())),
        _ => None,
    };
    apply_playback_alias_merge_with_install(
        playback,
        replacements,
        install_aliases,
        |refresh| {
            if let Some((player, queue)) = playback {
                publish_metadata_refresh(app, player, queue, refresh);
            }
        },
        on_failure,
        || {
            let DuplicateAliasMerge {
                removed_tracks,
                replacements,
            } = commit()?;
            Ok((removed_tracks, replacements))
        },
    )
}

#[cfg(test)]
mod metadata_refresh_tests;
