//! Audio preparation and queue handoff for playback starts.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

use tauri::{AppHandle, Manager};

use crate::audio::player::AudioPlayer;
use crate::error::AppError;
use crate::library::{
    database::Database, metadata, path_identity, play_history::PlayHistoryWriter, scanner,
};
use crate::models::{QueuePayload, Track};

use super::events::emit_queue_payload_changed;
use super::events::queue_changed_payload;
use super::queue::{PlaybackQueue, QueueState};
use super::queue_service::{resolve_queue_track, resolve_queue_tracks};
use super::support::{record_play, track_eq_override_for_play};
use super::transition::{
    PLAYBACK_TRANSITION_TICKETS, PlaybackTransitionTicket, PlaybackTransitionTickets,
    run_latest_prepare_and_apply_with_tickets,
};

struct PreparedPlaybackTrack {
    track: Track,
}

fn prepare_playback_track(
    db: &Database,
    track_id: &str,
) -> Result<PreparedPlaybackTrack, AppError> {
    let track = resolve_queue_track(db, track_id)?;
    Ok(PreparedPlaybackTrack { track })
}

struct PlayTracksPlan {
    tracks: Vec<Track>,
    start_index: usize,
    shuffle: bool,
}

fn validate_play_tracks(
    db: &Database,
    track_ids: &[String],
    start_index: usize,
    shuffle: bool,
) -> Result<PlayTracksPlan, AppError> {
    if track_ids.is_empty() {
        return Err(AppError::Other(
            "At least one track ID is required".to_string(),
        ));
    }
    if start_index >= track_ids.len() {
        return Err(AppError::Other(format!(
            "start_index {start_index} is out of bounds for {} tracks",
            track_ids.len()
        )));
    }

    let tracks = resolve_queue_tracks(db, track_ids)?;
    Ok(PlayTracksPlan {
        tracks,
        start_index,
        shuffle,
    })
}

fn validate_and_prepare_play_tracks<Prepared>(
    db: &Database,
    track_ids: &[String],
    start_index: usize,
    shuffle: bool,
    prepare: impl FnOnce(&str) -> Result<Prepared, String>,
) -> Result<(PlayTracksPlan, String, Prepared), AppError> {
    let plan = validate_play_tracks(db, track_ids, start_index, shuffle)?;
    let track_path = plan.tracks[plan.start_index].file_path.clone();
    let prepared = prepare(&track_path).map_err(AppError::Other)?;
    Ok((plan, track_path, prepared))
}

/// Resolve an album's ordered track IDs from the DB. Runs inside the album
/// play prepare step, after the ingress ticket has been issued, so a newer
/// play/stop/album command supersedes this resolution instead of racing it.
fn resolve_play_album_track_ids(
    db: &Database,
    album: &str,
    album_artist: &str,
) -> Result<Vec<String>, AppError> {
    let tracks = db
        .get_tracks_by_album_and_artist(album, album_artist)
        .map_err(AppError::from)?;
    if tracks.is_empty() {
        return Err(AppError::Other(format!(
            "Album \"{album}\" by \"{album_artist}\" has no tracks to play"
        )));
    }
    Ok(tracks.into_iter().map(|track| track.id).collect())
}

fn validate_and_prepare_play_album<Prepared>(
    db: &Database,
    album: &str,
    album_artist: &str,
    shuffle: bool,
    prepare: impl FnOnce(&str) -> Result<Prepared, String>,
) -> Result<(PlayTracksPlan, String, Prepared), AppError> {
    let track_ids = resolve_play_album_track_ids(db, album, album_artist)?;
    validate_and_prepare_play_tracks(db, &track_ids, 0, shuffle, prepare)
}

fn replace_queue_for_play_tracks(queue: &mut PlaybackQueue, plan: PlayTracksPlan) {
    // Select the requested current track in the input order before shuffle
    // changes only the order of the upcoming tracks.
    queue.set_shuffle(false);
    queue.replace(plan.tracks);
    let _ = queue.jump_to(plan.start_index);
    if plan.shuffle {
        queue.shuffle_upcoming_from_current();
    }
}

fn apply_play_tracks_after_handoff(
    queue: &mut PlaybackQueue,
    plan: PlayTracksPlan,
    enqueue: impl FnOnce(&Track) -> Result<bool, AppError>,
) -> Result<Option<QueuePayload>, AppError> {
    let selected = &plan.tracks[plan.start_index];
    if !enqueue(selected)? {
        return Ok(None);
    }
    replace_queue_for_play_tracks(queue, plan);
    Ok(Some(queue_changed_payload(queue)))
}

fn handoff_loaded_track(
    queue: &QueueState,
    track: &Track,
    enqueue: impl FnOnce() -> Result<bool, AppError>,
) -> Result<Option<QueuePayload>, AppError> {
    let mut queue = queue
        .0
        .lock()
        .map_err(|error| AppError::Other(error.to_string()))?;
    if !enqueue()? {
        return Ok(None);
    }
    queue.play_now(track.clone());
    Ok(Some(queue_changed_payload(&queue)))
}

fn handoff_opened_tracks(
    queue: &QueueState,
    tracks: Vec<Track>,
    enqueue: impl FnOnce() -> Result<bool, AppError>,
) -> Result<Option<QueuePayload>, AppError> {
    let mut queue = queue
        .0
        .lock()
        .map_err(|error| AppError::Other(error.to_string()))?;
    if !enqueue()? {
        return Ok(None);
    }
    queue.clear();
    queue.add_many(tracks);
    Ok(Some(queue_changed_payload(&queue)))
}

async fn run_playback_blocking<T>(task: impl FnOnce() -> T + Send + 'static) -> Result<T, AppError>
where
    T: Send + 'static,
{
    tauri::async_runtime::spawn_blocking(task)
        .await
        .map_err(|error| AppError::Other(format!("Playback worker failed: {error}")))
}

pub(crate) async fn play_track_with_ticket(
    track_id: String,
    app: tauri::AppHandle,
    ticket: PlaybackTransitionTicket,
) -> Result<(), AppError> {
    run_playback_blocking(move || {
        let outcome = (|| -> Result<(), AppError> {
            if !PLAYBACK_TRANSITION_TICKETS.is_current(ticket) {
                return Ok(());
            }

            let player = app.state::<AudioPlayer>();
            let queue = app.state::<QueueState>();
            let db = app.state::<Database>();

            let _ = run_latest_prepare_and_apply_with_tickets(
                &PLAYBACK_TRANSITION_TICKETS,
                ticket,
                || {
                    db.wait_for_track_rows_idle();
                    let epoch = db.track_rows_epoch();
                    let prepared = prepare_playback_track(&db, &track_id)?;
                    let path = prepared.track.file_path.clone();
                    let prepared_source =
                        crate::audio::decoder::open_track(&path).map_err(AppError::Other)?;
                    Ok((epoch, prepared.track, path, prepared_source))
                },
                |(epoch, _, _, _)| db.track_rows_epoch_is_stable(*epoch),
                |(_, track, path, prepared_source)| {
                    let track_eq_override = track_eq_override_for_play(&db, &track.id);
                    let track_id = track.id.clone();
                    let queue_payload = handoff_loaded_track(&queue, &track, || {
                        let loaded = PLAYBACK_TRANSITION_TICKETS
                            .commit_source_with_load(ticket, |start_paused| {
                                player.load_prepared_track(
                                    &path,
                                    track.clone(),
                                    prepared_source,
                                    track_eq_override,
                                    ticket,
                                    start_paused,
                                )
                            })
                            .map_err(AppError::Other)?;
                        Ok(loaded.is_some())
                    })?;
                    let Some(queue_payload) = queue_payload else {
                        return Ok(());
                    };
                    emit_queue_payload_changed(&app, &queue_payload);
                    record_play(&app.state::<PlayHistoryWriter>(), &track_id, "play_track");
                    Ok(())
                },
            )?;
            Ok(())
        })();
        if outcome.is_err() {
            PLAYBACK_TRANSITION_TICKETS.abandon_play(ticket);
        }
        outcome
    })
    .await?
}

fn commit_prepared_play_tracks(
    app: &AppHandle,
    ticket: PlaybackTransitionTicket,
    plan: PlayTracksPlan,
    prepared_path: String,
    prepared_source: crate::audio::decoder::SymphoniaDecoder,
    history_source: &str,
) -> Result<(), AppError> {
    let player = app.state::<AudioPlayer>();
    let queue = app.state::<QueueState>();
    let db = app.state::<Database>();
    let selected = &plan.tracks[plan.start_index];
    if selected.file_path != prepared_path {
        return Err(AppError::Other(
            "Selected track changed while audio was being prepared; retry playback".to_string(),
        ));
    }
    let track_eq_override = track_eq_override_for_play(&db, &selected.id);
    let track = plan.tracks[plan.start_index].clone();
    let track_id = track.id.clone();
    let path = track.file_path.clone();
    let mut queue = queue
        .0
        .lock()
        .map_err(|error| AppError::Other(error.to_string()))?;
    let payload = apply_play_tracks_after_handoff(&mut queue, plan, |selected| {
        let loaded = PLAYBACK_TRANSITION_TICKETS
            .commit_source_with_load(ticket, |start_paused| {
                player.load_prepared_track(
                    &path,
                    selected.clone(),
                    prepared_source,
                    track_eq_override,
                    ticket,
                    start_paused,
                )
            })
            .map_err(AppError::Other)?;
        Ok(loaded.is_some())
    })?;
    drop(queue);
    let Some(payload) = payload else {
        return Ok(());
    };

    record_play(&app.state::<PlayHistoryWriter>(), &track_id, history_source);
    emit_queue_payload_changed(app, &payload);
    Ok(())
}

pub(crate) async fn play_tracks_with_ticket(
    track_ids: Vec<String>,
    start_index: usize,
    shuffle: bool,
    app: tauri::AppHandle,
    ticket: PlaybackTransitionTicket,
) -> Result<(), AppError> {
    run_playback_blocking(move || {
        let db = app.state::<Database>();

        let _ = run_latest_prepare_and_apply_with_tickets(
            &PLAYBACK_TRANSITION_TICKETS,
            ticket,
            || {
                db.wait_for_track_rows_idle();
                let epoch = db.track_rows_epoch();
                let (plan, prepared_path, prepared_source) = validate_and_prepare_play_tracks(
                    &db,
                    &track_ids,
                    start_index,
                    shuffle,
                    crate::audio::decoder::open_track,
                )?;
                Ok((epoch, plan, prepared_path, prepared_source))
            },
            |(epoch, _, _, _)| db.track_rows_epoch_is_stable(*epoch),
            |(_, plan, prepared_path, prepared_source)| {
                commit_prepared_play_tracks(
                    &app,
                    ticket,
                    plan,
                    prepared_path,
                    prepared_source,
                    "play_tracks",
                )
            },
        )?;
        Ok(())
    })
    .await?
}

/// Play an album by name + album artist as one use case. The caller issues
/// the transition ticket at IPC ingress before this resolves any tracks, so
/// a newer play/stop/album command always supersedes this request even if
/// it finishes resolving and preparing first.
pub(crate) async fn play_album_with_ticket(
    album: String,
    album_artist: String,
    shuffle: bool,
    app: tauri::AppHandle,
    ticket: PlaybackTransitionTicket,
) -> Result<(), AppError> {
    run_playback_blocking(move || {
        let db = app.state::<Database>();

        let _ = run_latest_prepare_and_apply_with_tickets(
            &PLAYBACK_TRANSITION_TICKETS,
            ticket,
            || {
                db.wait_for_track_rows_idle();
                let epoch = db.track_rows_epoch();
                let (plan, prepared_path, prepared_source) = validate_and_prepare_play_album(
                    &db,
                    &album,
                    &album_artist,
                    shuffle,
                    crate::audio::decoder::open_track,
                )?;
                Ok((epoch, plan, prepared_path, prepared_source))
            },
            |(epoch, _, _, _)| db.track_rows_epoch_is_stable(*epoch),
            |(_, plan, prepared_path, prepared_source)| {
                commit_prepared_play_tracks(
                    &app,
                    ticket,
                    plan,
                    prepared_path,
                    prepared_source,
                    "play_album",
                )
            },
        )?;
        Ok(())
    })
    .await?
}

/// Resolve opened files to indexed tracks by lexical identity, falling back
/// to canonical-alias matching for opens that arrive under a different
/// spelling than the scanned one (for example the real target of a symlinked
/// library folder opened from a file manager).
///
/// The caller-provided lexical path is tried first, then the canonical path
/// (the fast path when the input is already canonical and indexed), then —
/// only on a miss — a lazily built index of stored track paths grouped by
/// canonical target, built once per opened batch. Duplicate aliases for one
/// physical file resolve through the same direct-spelling preference as scan
/// admission (see [`path_identity::preferred_spelling`]).
struct OpenedFileLookup<'a> {
    db: &'a Database,
    canonical_targets: path_identity::CanonicalTargetCache,
    aliases_by_target: Option<HashMap<PathBuf, Vec<Track>>>,
}

impl<'a> OpenedFileLookup<'a> {
    fn new(db: &'a Database) -> Self {
        Self {
            db,
            canonical_targets: path_identity::CanonicalTargetCache::default(),
            aliases_by_target: None,
        }
    }

    fn find_indexed(
        &mut self,
        lexical_path: &Path,
        canonical_path: &Path,
    ) -> Result<Option<Track>, AppError> {
        let lexical = lexical_path.to_string_lossy();
        if let Some(track) = self
            .db
            .get_track_by_path(&lexical)
            .map_err(AppError::from)?
        {
            return Ok(Some(track));
        }
        let canonical = canonical_path.to_string_lossy().into_owned();
        if canonical.as_str() != lexical.as_ref()
            && let Some(track) = self
                .db
                .get_track_by_path(&canonical)
                .map_err(AppError::from)?
        {
            return Ok(Some(track));
        }
        if self.aliases_by_target.is_none() {
            self.aliases_by_target = Some(Self::build_alias_index(
                self.db,
                &mut self.canonical_targets,
            )?);
        }
        Ok(self
            .aliases_by_target
            .as_ref()
            .and_then(|by_target| by_target.get(canonical_path))
            .and_then(|candidates| preferred_alias_track(candidates, canonical_path))
            .cloned())
    }

    fn build_alias_index(
        db: &Database,
        canonical_targets: &mut path_identity::CanonicalTargetCache,
    ) -> Result<HashMap<PathBuf, Vec<Track>>, AppError> {
        let mut by_target: HashMap<PathBuf, Vec<Track>> = HashMap::new();
        for track in db.get_all_tracks().map_err(AppError::from)? {
            if let Some(target) = canonical_targets.target(Path::new(&track.file_path)) {
                by_target.entry(target).or_default().push(track);
            }
        }
        Ok(by_target)
    }
}

fn preferred_alias_track<'a>(
    candidates: &'a [Track],
    canonical_target: &Path,
) -> Option<&'a Track> {
    let preferred = path_identity::preferred_spelling(
        candidates.iter().map(|track| track.file_path.as_str()),
        canonical_target,
    )?;
    candidates.iter().find(|track| track.file_path == preferred)
}

// Called by the dedicated OpenFilesWorker in app/bootstrap.rs; keep file association and
// startup-open metadata extraction and decoder probing off the IPC thread.
pub(crate) fn open_audio_files(
    app: &AppHandle,
    paths: Vec<PathBuf>,
    ticket: PlaybackTransitionTicket,
) -> Result<(), AppError> {
    let outcome = open_audio_files_inner(app, paths, ticket);
    if outcome.is_err() {
        PLAYBACK_TRANSITION_TICKETS.abandon_play(ticket);
    }
    outcome
}

/// Resolve opened paths to tracks, marking library-indexed tracks.
///
/// The indexed-track lookup runs for every existing file before the
/// canonical destination's extension is considered: the scanner admits a
/// walked link by its link name, so a `*.wav` symlink whose destination has
/// no audio extension (for example `storage/object`) is indexed under the
/// link path and must still open. Only unindexed files fall through to the
/// canonical audio-extension gate and metadata extraction.
fn resolve_opened_files(db: &Database, paths: &[PathBuf]) -> Result<Vec<(Track, bool)>, AppError> {
    let mut seen = HashSet::new();
    let mut tracks = Vec::new();
    let mut opened_lookup = OpenedFileLookup::new(db);

    for path in paths {
        let Ok(canonical_path) = path.canonicalize() else {
            continue;
        };
        if !canonical_path.is_file() {
            continue;
        }
        let canonical = canonical_path.to_string_lossy().into_owned();
        if !seen.insert(canonical.clone()) {
            continue;
        }

        // Lexical identity first, then canonical, then alias; the indexed
        // track keeps its stored file_path for decoding below, so symlink
        // spellings never re-key the track.
        if let Some(track) = opened_lookup.find_indexed(path, &canonical_path)? {
            tracks.push((track, true));
            continue;
        }

        if !scanner::is_audio_file(&canonical_path) {
            continue;
        }
        let metadata = match metadata::extract_metadata_no_artwork(&canonical) {
            Ok(metadata) => metadata,
            Err(error) => {
                eprintln!("[Viby] Could not open {canonical}: {error}");
                continue;
            }
        };
        tracks.push((
            Track::from_metadata(
                metadata,
                uuid::Uuid::new_v4().to_string(),
                crate::utils::current_timestamp(),
            ),
            false,
        ));
    }

    Ok(tracks)
}

fn open_audio_files_inner(
    app: &AppHandle,
    paths: Vec<PathBuf>,
    ticket: PlaybackTransitionTicket,
) -> Result<(), AppError> {
    let db = app.state::<Database>();
    let player = app.state::<AudioPlayer>();
    let queue = app.state::<QueueState>();
    let _ = run_latest_prepare_and_apply_with_tickets(
        &PLAYBACK_TRANSITION_TICKETS,
        ticket,
        || {
            db.wait_for_track_rows_idle();
            let epoch = db.track_rows_epoch();
            let tracks = resolve_opened_files(&db, &paths)?;

            let Some((first, _)) = tracks.first().cloned() else {
                return Err(AppError::Other("No supported audio files to open".into()));
            };

            let path = first.file_path.clone();
            let prepared_source =
                crate::audio::decoder::open_track(&path).map_err(AppError::Other)?;
            Ok((epoch, path, prepared_source, tracks))
        },
        |(epoch, _, _, _)| db.track_rows_epoch_is_stable(*epoch),
        |(_, path, prepared_source, tracks)| {
            let Some((queue_payload, played_id)) = load_prepared_open_audio_locked(
                &db,
                &player,
                &queue,
                &path,
                prepared_source,
                tracks,
                &PLAYBACK_TRANSITION_TICKETS,
                ticket,
            )?
            else {
                return Ok(());
            };
            emit_queue_payload_changed(app, &queue_payload);

            if let Some(played_id) = played_id {
                record_play(
                    &app.state::<PlayHistoryWriter>(),
                    &played_id,
                    "open_audio_files",
                );
            }
            Ok(())
        },
    )?;
    Ok(())
}

// Caller must hold the playback transition lock so the selected rows cannot
// change via an alias merge between revalidation and installation.
fn load_prepared_open_audio_locked(
    db: &Database,
    player: &AudioPlayer,
    queue: &QueueState,
    prepared_path: &str,
    prepared_source: crate::audio::decoder::SymphoniaDecoder,
    prepared_tracks: Vec<(Track, bool)>,
    tickets: &PlaybackTransitionTickets,
    ticket: PlaybackTransitionTicket,
) -> Result<Option<(QueuePayload, Option<String>)>, AppError> {
    let first_is_indexed = prepared_tracks.first().is_some_and(|(_, indexed)| *indexed);
    let tracks = prepared_tracks
        .into_iter()
        .map(|(track, _)| track)
        .collect::<Vec<_>>();
    let Some(first) = tracks.first().cloned() else {
        return Err(AppError::Other("No supported audio files to open".into()));
    };
    if first_is_indexed && first.file_path != prepared_path {
        return Err(AppError::Other(
            "Track location changed while audio was being prepared; retry playback".to_string(),
        ));
    }
    let track_eq_override = if first_is_indexed {
        track_eq_override_for_play(db, &first.id)
    } else {
        None
    };
    let played_id = first_is_indexed.then(|| first.id.clone());
    let queue_payload = handoff_opened_tracks(queue, tracks, || {
        let loaded = tickets
            .commit_source_with_load(ticket, |start_paused| {
                player.load_prepared_track(
                    prepared_path,
                    first,
                    prepared_source,
                    track_eq_override,
                    ticket,
                    start_paused,
                )
            })
            .map_err(AppError::Other)?;
        Ok(loaded.is_some())
    })?;
    Ok(queue_payload.map(|payload| (payload, played_id)))
}

#[cfg(test)]
mod play_tracks_tests;

#[cfg(test)]
mod playback_start_contention_tests;
