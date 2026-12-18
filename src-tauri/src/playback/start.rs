//! Audio preparation and queue handoff for playback starts.

use std::{collections::HashSet, path::PathBuf};

use tauri::{AppHandle, Manager};

use crate::audio::player::AudioPlayer;
use crate::error::AppError;
use crate::library::{database::Database, metadata, play_history::PlayHistoryWriter, scanner};
use crate::models::{QueuePayload, Track};

use super::events::emit_queue_payload_changed;
use super::events::queue_changed_payload;
use super::queue::{PlaybackQueue, QueueState};
use super::queue_service::{resolve_queue_track, resolve_queue_tracks};
use super::support::{record_play, track_eq_override_for_play};
use super::transition::{
    PLAYBACK_TRANSITION_TICKETS, PlaybackTransitionTicket, PlaybackTransitionTickets,
    run_latest_prepare_and_apply_with_tickets, run_latest_transition,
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

#[cfg(test)]
fn validate_prepare_and_apply_play_tracks<T, Prepared>(
    db: &Database,
    track_ids: &[String],
    start_index: usize,
    shuffle: bool,
    prepare: impl FnOnce(&str) -> Result<Prepared, String>,
    apply: impl FnOnce(PlayTracksPlan, Prepared) -> Result<T, AppError>,
) -> Result<T, AppError> {
    let plan = validate_play_tracks(db, track_ids, start_index, shuffle)?;
    let track_path = &plan.tracks[plan.start_index].file_path;
    let prepared = prepare(track_path).map_err(AppError::Other)?;
    apply(plan, prepared)
}

fn validate_and_prepare_play_tracks<Prepared>(
    db: &Database,
    track_ids: &[String],
    start_index: usize,
    shuffle: bool,
    prepare: impl FnOnce(&str) -> Result<Prepared, String>,
) -> Result<(String, Prepared), AppError> {
    let plan = validate_play_tracks(db, track_ids, start_index, shuffle)?;
    let track_path = plan.tracks[plan.start_index].file_path.clone();
    let prepared = prepare(&track_path).map_err(AppError::Other)?;
    Ok((track_path, prepared))
}

#[cfg(test)]
fn prepare_then_apply_play_tracks<T, Prepared>(
    db: &Database,
    track_ids: &[String],
    start_index: usize,
    shuffle: bool,
    prepare: impl FnOnce(&str) -> Result<Prepared, String>,
    apply: impl FnOnce(String, Prepared) -> Result<T, AppError>,
) -> Result<T, AppError> {
    let (path, prepared) =
        validate_and_prepare_play_tracks(db, track_ids, start_index, shuffle, prepare)?;
    apply(path, prepared)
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
    Ok(Some(QueuePayload {
        tracks: queue.get_play_order_tracks(),
        current_index: queue.get_current_index(),
    }))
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

            let prepared = prepare_playback_track(&db, &track_id)?;
            let path = prepared.track.file_path.clone();
            let prepared_source =
                crate::audio::decoder::open_track(&path).map_err(AppError::Other)?;
            let _ = run_latest_transition(ticket, || {
                let track = resolve_queue_track(&db, &track_id)?;
                if track.file_path != path {
                    return Err(AppError::Other(
                        "Track location changed while audio was being prepared; retry playback"
                            .to_string(),
                    ));
                }
                let track_eq_override = track_eq_override_for_play(&db, &track_id);
                let queue_payload = handoff_loaded_track(&queue, &track, || {
                    let loaded = PLAYBACK_TRANSITION_TICKETS
                        .commit_source_with_load(ticket, || {
                            player.load_prepared_track(
                                &path,
                                track.clone(),
                                prepared_source,
                                track_eq_override,
                                ticket,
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
            })?;
            Ok(())
        })();
        if outcome.is_err() {
            PLAYBACK_TRANSITION_TICKETS.abandon_play(ticket);
        }
        outcome
    })
    .await?
}

pub(crate) async fn play_tracks_with_ticket(
    track_ids: Vec<String>,
    start_index: usize,
    shuffle: bool,
    app: tauri::AppHandle,
    ticket: PlaybackTransitionTicket,
) -> Result<(), AppError> {
    run_playback_blocking(move || {
        let player = app.state::<AudioPlayer>();
        let queue = app.state::<QueueState>();
        let db = app.state::<Database>();

        let _ = run_latest_prepare_and_apply_with_tickets(
            &PLAYBACK_TRANSITION_TICKETS,
            ticket,
            || {
                validate_and_prepare_play_tracks(
                    &db,
                    &track_ids,
                    start_index,
                    shuffle,
                    crate::audio::decoder::open_track,
                )
            },
            |(prepared_path, prepared_source)| {
                let plan = validate_play_tracks(&db, &track_ids, start_index, shuffle)?;
                let selected = &plan.tracks[plan.start_index];
                if selected.file_path != prepared_path {
                    return Err(AppError::Other(
                        "Selected track changed while audio was being prepared; retry playback"
                            .to_string(),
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
                        .commit_source_with_load(ticket, || {
                            player.load_prepared_track(
                                &path,
                                selected.clone(),
                                prepared_source,
                                track_eq_override,
                                ticket,
                            )
                        })
                        .map_err(AppError::Other)?;
                    Ok(loaded.is_some())
                })?;
                drop(queue);
                let Some(payload) = payload else {
                    return Ok(());
                };

                record_play(&app.state::<PlayHistoryWriter>(), &track_id, "play_tracks");
                emit_queue_payload_changed(&app, &payload);
                Ok(())
            },
        )?;
        Ok(())
    })
    .await?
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

fn open_audio_files_inner(
    app: &AppHandle,
    paths: Vec<PathBuf>,
    ticket: PlaybackTransitionTicket,
) -> Result<(), AppError> {
    if !PLAYBACK_TRANSITION_TICKETS.is_current(ticket) {
        return Ok(());
    }

    let db = app.state::<Database>();
    let mut seen = HashSet::new();
    let mut tracks = Vec::new();

    for path in paths {
        let Ok(path) = path.canonicalize() else {
            continue;
        };
        if !path.is_file() || !scanner::is_audio_file(&path) {
            continue;
        }
        let path = path.to_string_lossy().into_owned();
        if !seen.insert(path.clone()) {
            continue;
        }

        let existing = db.get_track_by_path(&path).map_err(AppError::from)?;
        let (track, indexed) = if let Some(track) = existing {
            (track, true)
        } else {
            let metadata = match metadata::extract_metadata_no_artwork(&path) {
                Ok(metadata) => metadata,
                Err(error) => {
                    eprintln!("[Viby] Could not open {path}: {error}");
                    continue;
                }
            };
            (
                Track::from_metadata(
                    metadata,
                    uuid::Uuid::new_v4().to_string(),
                    crate::utils::current_timestamp(),
                ),
                false,
            )
        };
        tracks.push((track, indexed));
    }

    let Some((first, _)) = tracks.first().cloned() else {
        return Err(AppError::Other("No supported audio files to open".into()));
    };

    let player = app.state::<AudioPlayer>();
    let path = first.file_path.clone();
    let prepared_source = crate::audio::decoder::open_track(&path).map_err(AppError::Other)?;
    let _ = run_latest_transition(ticket, || {
        let queue = app.state::<QueueState>();
        let Some((queue_payload, played_id)) = load_prepared_open_audio_locked(
            db.inner(),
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
    })?;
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
        .map(|(track, indexed)| {
            if indexed {
                db.get_track(&track.id)?.ok_or_else(|| {
                    AppError::Other(
                        "Track changed while audio was being prepared; retry playback".to_string(),
                    )
                })
            } else {
                Ok(track)
            }
        })
        .collect::<Result<Vec<_>, AppError>>()?;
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
            .commit_source_with_load(ticket, || {
                player.load_prepared_track(
                    prepared_path,
                    first,
                    prepared_source,
                    track_eq_override,
                    ticket,
                )
            })
            .map_err(AppError::Other)?;
        Ok(loaded.is_some())
    })?;
    Ok(queue_payload.map(|payload| (payload, played_id)))
}

#[cfg(test)]
mod play_tracks_tests {
    use super::{
        AppError, PlaybackQueue, apply_play_tracks_after_handoff, handoff_loaded_track,
        handoff_opened_tracks, load_prepared_open_audio_locked, prepare_then_apply_play_tracks,
        replace_queue_for_play_tracks,
        run_latest_prepare_and_apply_with_tickets, run_playback_blocking,
        validate_and_prepare_play_tracks, validate_play_tracks,
        validate_prepare_and_apply_play_tracks,
    };
    use crate::audio::player::{AudioCommand, AudioPlayer, AudioPlayerInner, LoadId};
    use crate::library::database::Database;
    use crate::library::play_history::PlayHistoryWriter;
    use crate::models::{Track, TrackEqOverride};
    use crate::playback::queue::QueueState;
    use crate::playback::transition::{
        PlaybackTransitionTickets, playback_ipc_ingress_ticket, run_latest_transition_with_tickets,
        serialize_playback_transition_test,
    };
    use std::sync::{Arc, Mutex, mpsc};
    use std::thread;
    use std::time::{Duration, Instant};

    fn sample_track(id: &str) -> Track {
        Track {
            id: id.to_string(),
            title: format!("Track {id}"),
            artist: "Test Artist".to_string(),
            album: "Test Album".to_string(),
            album_artist: "Test Artist".to_string(),
            genre: "Rock".to_string(),
            year: Some(2024),
            track_number: Some(1),
            disc_number: Some(1),
            duration_secs: 200.0,
            file_path: format!("/library/{id}.flac"),
            file_size: 2048,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            normalization_source: None,
            file_modified_unix: None,
            date_added: "2024-01-01T00:00:00Z".to_string(),
        }
    }

    fn database_with_tracks(ids: &[&str]) -> Database {
        let db = Database::open(":memory:").expect("in-memory database");
        for id in ids {
            db.upsert_track(&sample_track(id)).unwrap();
        }
        db
    }

    #[derive(Clone, Copy)]
    enum LatestAction {
        Play(&'static str),
        Next,
        Previous,
        QueueIndex(usize),
        Stop,
        Clear,
    }

    fn transition_test_state() -> (
        Database,
        Arc<AudioPlayer>,
        mpsc::Receiver<AudioCommand>,
        Arc<QueueState>,
        Arc<PlayHistoryWriter>,
    ) {
        let db = database_with_tracks(&[
            "previous", "old", "next", "slow-a", "fast-b", "batch-a", "batch-b",
        ]);
        let (player, commands) = AudioPlayer::new_for_test();
        player.seed_current_track_for_tests(sample_track("old"), 0.0);
        let mut queue = PlaybackQueue::new();
        for id in ["previous", "old", "next"] {
            queue.add(sample_track(id));
        }
        queue.jump_to(1);
        let queue = Arc::new(QueueState(Mutex::new(queue)));
        let history = Arc::new(PlayHistoryWriter::new(db.clone()).unwrap());
        (db, Arc::new(player), commands, queue, history)
    }

    fn apply_test_action(
        action: LatestAction,
        player: &AudioPlayer,
        queue: &QueueState,
        history: &PlayHistoryWriter,
    ) -> Result<(), AppError> {
        let mut queue = queue
            .0
            .lock()
            .map_err(|error| AppError::Other(error.to_string()))?;
        let previous_queue = queue.clone();
        let selected = match action {
            LatestAction::Play(id) => Some(sample_track(id)),
            LatestAction::Next => queue.next(true).cloned(),
            LatestAction::Previous => queue.previous(true).cloned(),
            LatestAction::QueueIndex(index) => queue.jump_to(index).cloned(),
            LatestAction::Stop => {
                player.stop();
                None
            }
            LatestAction::Clear => {
                queue.clear_keeping_current();
                None
            }
        };

        if let Some(track) = &selected {
            if let Err(error) = player.load_track(&track.file_path, track.clone()) {
                queue.restore(previous_queue);
                return Err(AppError::Other(error));
            }
            if matches!(action, LatestAction::Play(_)) {
                queue.play_now(track.clone());
            }
        }
        drop(queue);

        if let Some(track) = selected {
            history
                .try_record_play(&track.id, "transition-ticket-test")
                .map_err(|error| AppError::Other(error.to_string()))?;
        }
        Ok(())
    }

    fn assert_slow_play_is_superseded_by(action: LatestAction, expected_current: &str) {
        let _serial = serialize_playback_transition_test();
        let tickets = Arc::new(PlaybackTransitionTickets::default());
        let (_db, player, commands, queue, history) = transition_test_state();
        let slow_ticket = tickets.issue_play();
        let (preparation_started, preparation_started_rx) = mpsc::channel();
        let (finish_preparation, finish_preparation_rx) = mpsc::channel();
        let (slow_result, slow_result_rx) = mpsc::channel();

        let slow_tickets = Arc::clone(&tickets);
        let slow_player = Arc::clone(&player);
        let slow_queue = Arc::clone(&queue);
        let slow_history = Arc::clone(&history);
        let slow_play = thread::spawn(move || {
            preparation_started.send(()).unwrap();
            finish_preparation_rx
                .recv_timeout(Duration::from_secs(3))
                .expect("test should release simulated slow preparation");
            let result = run_latest_transition_with_tickets(&slow_tickets, slow_ticket, || {
                apply_test_action(
                    LatestAction::Play("slow-a"),
                    &slow_player,
                    &slow_queue,
                    &slow_history,
                )
            })
            .map(|applied| applied.is_some());
            slow_result.send(result).unwrap();
        });

        preparation_started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("slow play request should reach its preparation barrier");

        let newer_ticket = tickets.issue_play();
        let latest_result = run_latest_transition_with_tickets(&tickets, newer_ticket, || {
            apply_test_action(action, &player, &queue, &history)
        })
        .unwrap();
        assert!(latest_result.is_some(), "newer transition should commit");

        finish_preparation.send(()).unwrap();
        assert!(
            !slow_result_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("slow play request should finish")
                .expect("stale play should return successfully"),
            "stale play must be skipped before queue, player, or history mutation"
        );
        slow_play.join().unwrap();

        assert_eq!(
            queue
                .0
                .lock()
                .unwrap()
                .current()
                .map(|track| track.id.as_str()),
            Some(expected_current)
        );
        assert!(
            !queue
                .0
                .lock()
                .unwrap()
                .get_tracks()
                .iter()
                .any(|track| track.id == "slow-a"),
            "stale play should not add its track to the queue"
        );

        history.flush_for_test();
        let history_ids = _db.play_history_track_ids_for_test().unwrap();
        let expected_history = match action {
            LatestAction::Play(id) => Some(id),
            LatestAction::Next => Some("next"),
            LatestAction::Previous => Some("previous"),
            LatestAction::QueueIndex(2) => Some("next"),
            LatestAction::QueueIndex(_) | LatestAction::Stop | LatestAction::Clear => None,
        };
        assert_eq!(
            history_ids,
            expected_history
                .into_iter()
                .map(str::to_string)
                .collect::<Vec<_>>()
        );

        let player_commands = commands
            .try_iter()
            .map(|command| match command {
                AudioCommand::LoadTrack(request) => request.track.id.to_string(),
                AudioCommand::Stop(_) => "stop".to_string(),
                _ => "other".to_string(),
            })
            .collect::<Vec<_>>();
        let expected_player = match action {
            LatestAction::Play(id) => vec![id.to_string()],
            LatestAction::Next => vec!["next".to_string()],
            LatestAction::Previous => vec!["previous".to_string()],
            LatestAction::QueueIndex(2) => vec!["next".to_string()],
            LatestAction::QueueIndex(_) | LatestAction::Clear => Vec::new(),
            LatestAction::Stop => vec!["stop".to_string()],
        };
        assert_eq!(player_commands, expected_player);
        history.shutdown();
    }

    #[test]
    fn slow_track_request_is_superseded_by_faster_track_request() {
        assert_slow_play_is_superseded_by(LatestAction::Play("fast-b"), "fast-b");
    }

    #[test]
    fn slow_track_request_is_superseded_by_next() {
        assert_slow_play_is_superseded_by(LatestAction::Next, "next");
    }

    #[test]
    fn slow_track_request_is_superseded_by_previous() {
        assert_slow_play_is_superseded_by(LatestAction::Previous, "previous");
    }

    #[test]
    fn slow_track_request_is_superseded_by_play_queue_index() {
        assert_slow_play_is_superseded_by(LatestAction::QueueIndex(2), "next");
    }

    #[test]
    fn slow_track_request_is_superseded_by_stop() {
        assert_slow_play_is_superseded_by(LatestAction::Stop, "old");
    }

    #[test]
    fn slow_track_request_is_superseded_by_clear() {
        assert_slow_play_is_superseded_by(LatestAction::Clear, "old");
    }

    #[test]
    fn superseded_batch_request_does_not_commit_after_preparation() {
        let _serial = serialize_playback_transition_test();
        let tickets = Arc::new(PlaybackTransitionTickets::default());
        let (_db, player, commands, queue, history) = transition_test_state();
        let batch_ticket = tickets.issue_play();
        let (preparation_started, preparation_started_rx) = mpsc::channel();
        let (finish_preparation, finish_preparation_rx) = mpsc::channel();
        let (batch_result, batch_result_rx) = mpsc::channel();
        let (latest_started, latest_started_rx) = mpsc::channel();
        let (latest_result, latest_result_rx) = mpsc::channel();

        let batch_tickets = Arc::clone(&tickets);
        let batch_player = Arc::clone(&player);
        let batch_queue = Arc::clone(&queue);
        let batch_history = Arc::clone(&history);
        let batch = thread::spawn(move || {
            let result = run_latest_prepare_and_apply_with_tickets(
                &batch_tickets,
                batch_ticket,
                || {
                    preparation_started.send(()).unwrap();
                    finish_preparation_rx
                        .recv_timeout(Duration::from_secs(3))
                        .expect("test should release batch preparation");
                    Ok(LatestAction::Play("batch-a"))
                },
                |action| apply_test_action(action, &batch_player, &batch_queue, &batch_history),
            )
            .map(|applied| applied.is_some());
            batch_result.send(result).unwrap();
        });

        preparation_started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("batch request should enter preparation");
        let newer_ticket = tickets.issue_play();

        let latest_tickets = Arc::clone(&tickets);
        let latest_player = Arc::clone(&player);
        let latest_queue = Arc::clone(&queue);
        let latest_history = Arc::clone(&history);
        let latest = thread::spawn(move || {
            latest_started.send(()).unwrap();
            let result = run_latest_transition_with_tickets(&latest_tickets, newer_ticket, || {
                apply_test_action(
                    LatestAction::Play("batch-b"),
                    &latest_player,
                    &latest_queue,
                    &latest_history,
                )
            })
            .map(|applied| applied.is_some());
            latest_result.send(result).unwrap();
        });
        latest_started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("newer transition should begin while batch is preparing");
        let latest_completed_before_release = matches!(
            latest_result_rx.recv_timeout(Duration::from_millis(250)),
            Ok(Ok(true))
        );

        finish_preparation.send(()).unwrap();
        assert!(
            !batch_result_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("batch request should finish")
                .expect("superseded batch should return successfully"),
            "superseded batch must remain atomic and skip its commit"
        );
        batch.join().unwrap();
        assert!(
            latest_completed_before_release,
            "newer transition should commit while batch preparation is blocked"
        );
        latest.join().unwrap();
        assert_eq!(
            queue
                .0
                .lock()
                .unwrap()
                .current()
                .map(|track| track.id.as_str()),
            Some("batch-b")
        );
        history.flush_for_test();
        assert_eq!(_db.play_history_track_ids_for_test().unwrap(), ["batch-b"]);
        let player_ids = commands
            .try_iter()
            .filter_map(|command| match command {
                AudioCommand::LoadTrack(request) => Some(request.track.id.to_string()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(player_ids, ["batch-b"]);
        history.shutdown();
    }

    #[test]
    fn eof_retains_source_ownership_across_queue_edits_but_not_stop() {
        let tickets = PlaybackTransitionTickets::default();
        let play = tickets.issue_play();
        tickets.commit_source(play);
        let (player, commands) = AudioPlayer::new_for_test();
        let track = sample_track("source");
        player
            .load_track_with_eq_override(&track.file_path, track.clone(), None, play)
            .unwrap();
        let AudioCommand::LoadTrack(request) = commands.recv().unwrap() else {
            panic!("expected load");
        };
        assert_eq!(request.ticket, play);
        let queue_edit = tickets.issue_queue_edit();
        let automatic_transition = tickets.for_source(request.ticket).unwrap();
        assert_eq!(automatic_transition, queue_edit);
        assert!(
            run_latest_transition_with_tickets(&tickets, automatic_transition, || Ok(()))
                .unwrap()
                .is_some(),
            "a natural transition should still apply when no newer request exists"
        );

        let later_user_request = tickets.issue_stop();
        assert!(
            run_latest_transition_with_tickets(&tickets, automatic_transition, || Ok(()))
                .unwrap()
                .is_none(),
            "a natural transition must yield to a newer explicit request"
        );
        assert!(tickets.is_current(later_user_request));
        assert_eq!(tickets.for_source(request.ticket), None);
        tickets.issue_queue_edit();
        assert_eq!(tickets.for_source(request.ticket), None);
    }

    #[test]
    fn failed_explicit_request_preserves_live_source_ownership() {
        let tickets = PlaybackTransitionTickets::default();
        let playing = tickets.issue_play();
        tickets.commit_source(playing);
        let failed = tickets.issue_play();

        let result = run_latest_prepare_and_apply_with_tickets(
            &tickets,
            failed,
            || Err::<(), _>(AppError::Other("missing track".to_string())),
            |_| -> Result<(), AppError> { unreachable!("failed preparation must not apply") },
        );

        assert!(result.is_err());
        assert!(
            tickets.for_source(playing).is_some(),
            "a failed explicit request must not strip ownership from the playing source"
        );
    }

    #[test]
    fn cancelled_play_tracks_preserves_live_source_ownership() {
        let tickets = PlaybackTransitionTickets::default();
        let playing = tickets.issue_play();
        tickets.commit_source(playing);
        let cancelled_batch = tickets.issue_play();
        let queue_edit = tickets.issue_queue_edit();

        let result = run_latest_prepare_and_apply_with_tickets(
            &tickets,
            cancelled_batch,
            || -> Result<(), AppError> { unreachable!("cancelled batch must not prepare") },
            |_| -> Result<(), AppError> { unreachable!("cancelled batch must not apply") },
        );

        assert!(result.unwrap().is_none());
        assert_eq!(tickets.for_source(playing), Some(queue_edit));
    }

    #[test]
    fn issuing_a_new_ticket_does_not_wait_for_transition_apply() {
        let _serial = serialize_playback_transition_test();
        use std::sync::atomic::{AtomicBool, Ordering};

        let tickets = Arc::new(PlaybackTransitionTickets::default());
        let active_ticket = tickets.issue_play();
        let (apply_started_tx, apply_started_rx) = mpsc::channel();
        let (release_apply_tx, release_apply_rx) = mpsc::channel();
        let (issue_started_tx, issue_started_rx) = mpsc::channel();
        let (new_ticket_tx, new_ticket_rx) = mpsc::channel();
        let committed = Arc::new(AtomicBool::new(false));

        let apply_tickets = Arc::clone(&tickets);
        let apply_committed = Arc::clone(&committed);
        let apply = thread::spawn(move || {
            apply_tickets.apply_if_current(active_ticket, || {
                apply_started_tx
                    .send(())
                    .expect("test should observe apply starting");
                release_apply_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("test should release the controlled apply");
                if apply_tickets.is_current(active_ticket) {
                    apply_committed.store(true, Ordering::SeqCst);
                }
                Ok(())
            })
        });

        apply_started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("transition apply should reach its controlled wait");

        let issue_tickets = Arc::clone(&tickets);
        let issue = thread::spawn(move || {
            issue_started_tx
                .send(())
                .expect("test should observe ticket issuance starting");
            new_ticket_tx
                .send(issue_tickets.issue_play())
                .expect("test should observe the newer ticket");
        });
        issue_started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("ticket issuance should start");
        let ticket_before_apply_release =
            new_ticket_rx.recv_timeout(Duration::from_millis(500)).ok();

        release_apply_tx.send(()).unwrap();
        assert!(apply.join().unwrap().unwrap().is_some());
        let newer_ticket = ticket_before_apply_release.unwrap_or_else(|| {
            new_ticket_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("ticket issuer should finish after apply releases")
        });
        issue.join().unwrap();
        assert!(
            ticket_before_apply_release.is_some(),
            "issuing a newer intent must not wait for apply work"
        );
        assert_ne!(newer_ticket, active_ticket);
        assert!(
            !committed.load(Ordering::SeqCst),
            "the stale apply must check its ticket again before mutation"
        );
    }

    #[test]
    fn decoder_preparation_runs_after_database_resolution() {
        let db = database_with_tracks(&["a"]);
        let ids = ["a".to_string()];

        let (path, prepared) = validate_and_prepare_play_tracks(&db, &ids, 0, false, |path| {
            assert!(db.get_track("a").unwrap().is_some());
            Ok(path.to_string())
        })
        .expect("track should validate and prepare");

        assert_eq!(path, "/library/a.flac");
        assert_eq!(prepared, path);
        assert!(db.get_track("a").unwrap().is_some());
    }

    #[test]
    fn blocked_preparation_offload_leaves_async_executor_responsive() {
        let (prepare_started_tx, prepare_started_rx) = mpsc::channel();
        let (finish_prepare_tx, finish_prepare_rx) = mpsc::channel();

        tauri::async_runtime::block_on(async move {
            let preparation = tauri::async_runtime::spawn(async move {
                run_playback_blocking(move || {
                    prepare_started_tx
                        .send(thread::current().id())
                        .expect("test should observe off-thread preparation");
                    finish_prepare_rx
                        .recv_timeout(Duration::from_secs(2))
                        .expect("test should release the simulated blocking preparation");
                })
                .await
            });

            let preparation_thread = prepare_started_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("preparation should start on the blocking pool");
            assert_ne!(preparation_thread, thread::current().id());

            let (responsive_action_tx, responsive_action_rx) = mpsc::channel();
            let responsive_action = tauri::async_runtime::spawn(async move {
                responsive_action_tx
                    .send(())
                    .expect("test should observe another async action");
            });
            responsive_action_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("another async action should run while preparation is blocked");

            finish_prepare_tx
                .send(())
                .expect("preparation worker should still be waiting");
            responsive_action
                .await
                .expect("responsive async action should finish");
            preparation
                .await
                .expect("playback command future should finish")
                .expect("blocking preparation should complete");
        });
    }

    #[derive(Debug, PartialEq)]
    struct PlaybackMutationLedger {
        queue: &'static str,
        player: &'static str,
        history: Vec<&'static str>,
    }

    fn delayed_ipc_play_cannot_override_stop(command: &'static str) {
        let _serial = serialize_playback_transition_test();
        let tickets = Arc::new(PlaybackTransitionTickets::default());
        let mutations = Arc::new(Mutex::new(PlaybackMutationLedger {
            queue: "playing queue",
            player: "playing track",
            history: vec!["old play"],
        }));

        // This helper is called synchronously by the production invoke-handler
        // before it schedules either command future.
        let queued_play_ticket = playback_ipc_ingress_ticket(&tickets, command)
            .expect("play IPC command should receive an ingress ticket");
        let delayed_play = {
            let tickets = Arc::clone(&tickets);
            let mutations = Arc::clone(&mutations);
            async move {
                run_latest_transition_with_tickets(&tickets, queued_play_ticket, || {
                    let mut mutations = mutations.lock().unwrap();
                    mutations.queue = "stale play queue";
                    mutations.player = "stale play track";
                    mutations.history.push("stale play recorded");
                    Ok(())
                })
            }
        };

        let stop_ticket = tickets.issue_stop();
        run_latest_transition_with_tickets(&tickets, stop_ticket, || {
            let mut mutations = mutations.lock().unwrap();
            mutations.queue = "stopped queue";
            mutations.player = "stopped";
            mutations.history.push("stop applied");
            Ok(())
        })
        .unwrap();

        assert_eq!(
            tauri::async_runtime::block_on(delayed_play).unwrap(),
            None,
            "the queued play must already be stale when its first poll runs"
        );
        assert_eq!(
            *mutations.lock().unwrap(),
            PlaybackMutationLedger {
                queue: "stopped queue",
                player: "stopped",
                history: vec!["old play", "stop applied"],
            },
            "a stale play must not mutate queue, player, or history"
        );
    }

    #[test]
    fn play_track_ticket_is_captured_before_tauri_first_poll() {
        delayed_ipc_play_cannot_override_stop("play_track");
    }

    #[test]
    fn play_tracks_ticket_is_captured_before_tauri_first_poll() {
        delayed_ipc_play_cannot_override_stop("play_tracks");
    }

    #[test]
    fn next_completes_while_play_tracks_preparation_is_blocked_and_supersedes_batch() {
        let _serial = serialize_playback_transition_test();
        let (db, player, commands, queue, history) = transition_test_state();
        let ids = vec!["batch-a".to_string(), "batch-b".to_string()];
        let tickets = Arc::new(PlaybackTransitionTickets::default());
        let batch_ticket = tickets.issue_play();
        let (prepare_started_tx, prepare_started_rx) = mpsc::channel();
        let (finish_prepare_tx, finish_prepare_rx) = mpsc::channel();
        let (batch_committed_tx, batch_committed_rx) = mpsc::channel();
        let (next_result_tx, next_result_rx) = mpsc::channel();

        let batch_tickets = Arc::clone(&tickets);
        let playback_db = db.clone();
        let playback_player = Arc::clone(&player);
        let playback_queue = Arc::clone(&queue);
        let playback_history = Arc::clone(&history);
        let playback = thread::spawn(move || {
            let result = run_latest_prepare_and_apply_with_tickets(
                &batch_tickets,
                batch_ticket,
                || {
                    let (path, prepared) =
                        validate_and_prepare_play_tracks(&playback_db, &ids, 0, false, |path| {
                            assert_eq!(path, "/library/batch-a.flac");
                            assert!(playback_db.get_track("batch-a").unwrap().is_some());
                            assert_eq!(
                                playback_queue
                                    .0
                                    .lock()
                                    .unwrap()
                                    .current()
                                    .map(|track| track.id.as_str()),
                                Some("old")
                            );
                            prepare_started_tx.send(()).unwrap();
                            finish_prepare_rx
                                .recv_timeout(Duration::from_secs(2))
                                .expect("test should release decoder preparation");
                            Ok(path.to_string())
                        })?;
                    Ok((path, prepared))
                },
                |(prepared_path, _)| {
                    let plan = validate_play_tracks(&playback_db, &ids, 0, false)?;
                    let selected = &plan.tracks[plan.start_index];
                    if selected.file_path != prepared_path {
                        return Err(AppError::Other("selected path changed".into()));
                    }
                    let track_id = selected.id.clone();
                    let mut queue = playback_queue
                        .0
                        .lock()
                        .map_err(|error| AppError::Other(error.to_string()))?;
                    apply_play_tracks_after_handoff(&mut queue, plan, |selected| {
                        playback_player
                            .load_track(&selected.file_path, selected.clone())
                            .map_err(AppError::Other)?;
                        Ok(true)
                    })?;
                    drop(queue);
                    playback_history
                        .try_record_play(&track_id, "play_tracks-test")
                        .map_err(|error| AppError::Other(error.to_string()))?;
                    batch_committed_tx.send(()).unwrap();
                    Ok(())
                },
            )
            .map(|applied| applied.is_some());
            assert!(!result.expect("play_tracks preparation should finish"));
        });

        prepare_started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("play_tracks should enter decoder preparation");

        let next_ticket = tickets.issue_play();
        let next_tickets = Arc::clone(&tickets);
        let next_player = Arc::clone(&player);
        let next_queue = Arc::clone(&queue);
        let next_history = Arc::clone(&history);
        let queue_mutation = thread::spawn(move || {
            let result = run_latest_transition_with_tickets(&next_tickets, next_ticket, || {
                apply_test_action(LatestAction::Next, &next_player, &next_queue, &next_history)
            });
            next_result_tx.send(result).unwrap();
        });
        let next_before_release = matches!(
            next_result_rx.recv_timeout(Duration::from_millis(250)),
            Ok(Ok(Some(())))
        );

        finish_prepare_tx.send(()).unwrap();
        playback.join().unwrap();
        queue_mutation.join().unwrap();

        assert!(
            next_before_release,
            "sync Next must finish while batch decoder preparation is still blocked"
        );
        assert!(
            batch_committed_rx.try_recv().is_err(),
            "superseded batch must not commit after preparation"
        );
        assert_eq!(
            queue
                .0
                .lock()
                .unwrap()
                .current()
                .map(|track| track.id.as_str()),
            Some("next")
        );
        assert!(
            !queue
                .0
                .lock()
                .unwrap()
                .get_tracks()
                .iter()
                .any(|track| track.id == "batch-a"),
            "superseded batch must not replace or append to the queue"
        );
        history.flush_for_test();
        assert_eq!(db.play_history_track_ids_for_test().unwrap(), ["next"]);
        let player_ids = commands
            .try_iter()
            .filter_map(|command| match command {
                AudioCommand::LoadTrack(request) => Some(request.track.id.to_string()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(player_ids, ["next"]);
        history.shutdown();
    }

    #[test]
    fn production_preparation_failure_returns_before_queue_commit() {
        let db = database_with_tracks(&["new-a", "new-b"]);
        let ids = ["new-a".to_string(), "new-b".to_string()];
        let mut queue = PlaybackQueue::new();
        queue.add(sample_track("old-a"));
        queue.add(sample_track("old-b"));
        queue.jump_to(1);
        let original_order: Vec<_> = queue
            .get_play_order_tracks()
            .iter()
            .map(|track| track.id.clone())
            .collect();
        let original_current = queue.current().map(|track| track.id.clone());

        let result = validate_and_prepare_play_tracks(&db, &ids, 1, true, |path| {
            assert_eq!(path, "/library/new-b.flac");
            Err::<(), _>("injected decoder initialization failure".to_string())
        });

        assert!(matches!(
            result,
            Err(AppError::Other(message))
                if message == "injected decoder initialization failure"
        ));
        assert_eq!(
            queue
                .get_play_order_tracks()
                .iter()
                .map(|track| track.id.clone())
                .collect::<Vec<_>>(),
            original_order
        );
        assert_eq!(
            queue.current().map(|track| track.id.clone()),
            original_current
        );
        assert!(!queue.is_shuffle());
    }

    #[test]
    fn rejects_empty_ids_and_out_of_bounds_start_before_apply() {
        let db = database_with_tracks(&["a"]);
        let mut apply_called = false;

        let empty = validate_prepare_and_apply_play_tracks(
            &db,
            &[],
            0,
            false,
            |_| {
                apply_called = true;
                Ok(())
            },
            |_, _| Ok(()),
        );
        assert!(matches!(
            empty,
            Err(AppError::Other(message)) if message == "At least one track ID is required"
        ));

        let ids = ["a".to_string()];
        let invalid_start = validate_prepare_and_apply_play_tracks(
            &db,
            &ids,
            1,
            true,
            |_| {
                apply_called = true;
                Ok(())
            },
            |_, _| Ok(()),
        );
        assert!(matches!(
            invalid_start,
            Err(AppError::Other(message)) if message == "start_index 1 is out of bounds for 1 tracks"
        ));
        assert!(!apply_called);
    }

    #[test]
    fn mixed_valid_and_missing_ids_leave_queue_and_playback_untouched() {
        let db = database_with_tracks(&["valid"]);
        let mut queue = PlaybackQueue::new();
        queue.add(sample_track("old-a"));
        queue.add(sample_track("old-b"));
        queue.jump_to(1);
        let original_order: Vec<_> = queue
            .get_play_order_tracks()
            .iter()
            .map(|track| track.id.clone())
            .collect();
        let original_current = queue.current().map(|track| track.id.clone());
        let mut playback_track = Some("old-b".to_string());
        let mut prepare_called = false;
        let mut apply_called = false;
        let requested = ["valid".to_string(), "missing".to_string()];

        let result = validate_prepare_and_apply_play_tracks(
            &db,
            &requested,
            0,
            true,
            |_| {
                prepare_called = true;
                Ok(())
            },
            |plan, _| {
                apply_called = true;
                let selected_id = plan.tracks[plan.start_index].id.clone();
                replace_queue_for_play_tracks(&mut queue, plan);
                playback_track = Some(selected_id);
                Ok(())
            },
        );

        assert!(matches!(
            result,
            Err(AppError::NotFound(message))
                if message == "Track 'missing' not found in library"
        ));
        assert!(!prepare_called);
        assert!(!apply_called);
        assert_eq!(
            queue
                .get_play_order_tracks()
                .iter()
                .map(|track| track.id.clone())
                .collect::<Vec<_>>(),
            original_order
        );
        assert_eq!(
            queue.current().map(|track| track.id.clone()),
            original_current
        );
        assert!(!queue.is_shuffle());
        assert_eq!(playback_track.as_deref(), Some("old-b"));
    }

    #[test]
    fn failed_audio_preparation_leaves_queue_and_playback_side_effects_untouched() {
        let db = database_with_tracks(&["old-a", "old-b"]);
        let fixture_dir =
            std::env::temp_dir().join(format!("viby-corrupt-play-track-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&fixture_dir).unwrap();
        let corrupt_path = fixture_dir.join("corrupt.flac");
        std::fs::write(&corrupt_path, b"not an audio container").unwrap();
        let mut unavailable = sample_track("unavailable");
        unavailable.file_path = corrupt_path.to_string_lossy().into_owned();
        db.upsert_track(&unavailable).unwrap();
        db.record_play("old-b").unwrap();

        let mut queue = PlaybackQueue::new();
        queue.add(sample_track("old-a"));
        queue.add(sample_track("old-b"));
        queue.jump_to(1);
        let original_order: Vec<_> = queue
            .get_play_order_tracks()
            .iter()
            .map(|track| track.id.clone())
            .collect();
        let original_current = queue.current().map(|track| track.id.clone());
        let old_track = sample_track("old-b");
        let mut player_state = AudioPlayerInner {
            load_id: LoadId::INITIAL,
            is_playing: true,
            current_track: Some(old_track.clone()),
            current_path: Some(old_track.file_path.clone()),
            queued_track: Some(sample_track("old-a")),
            queued_path: Some(sample_track("old-a").file_path),
            position_secs: 14.0,
            duration_secs: old_track.duration_secs,
            progress_generation: 7,
            track_revision: 0,
            progress_sequence: 11,
            volume: 0.55,
            is_muted: false,
            previous_volume: 0.55,
            sample_rate: 48_000,
            channels: 2,
            bits_per_sample: Some(16),
            queued_sample_rate: Some(48_000),
            queued_channels: Some(2),
            queued_bits_per_sample: Some(16),
            output_sample_rate: Some(48_000),
            output_channels: Some(2),
            output_sample_format: Some("f32".to_string()),
            output_fallback_reason: None,
            seek_position_offset: 0.0,
            sink_baseline_secs: 0.0,
            seek_guard_until: Some(Instant::now()),
        };
        let mut current_eq = Some(TrackEqOverride {
            track_id: "old-b".to_string(),
            enabled: true,
            preamp_db: -2.0,
            gains: vec![0.5; 10],
            updated_at: "2024-01-01T00:00:00Z".to_string(),
        });
        let original_eq = current_eq.clone();
        let history_before = db
            .get_recently_played(10)
            .unwrap()
            .iter()
            .map(|track| track.id.clone())
            .collect::<Vec<_>>();
        let original_player_track = player_state.current_track.as_ref().unwrap().id.clone();
        let original_player_path = player_state.current_path.clone();
        let original_queued_track = player_state.queued_track.as_ref().unwrap().id.clone();
        let original_queued_path = player_state.queued_path.clone();
        let original_playing = player_state.is_playing;
        let original_position = player_state.position_secs;
        let original_duration = player_state.duration_secs;
        let original_volume = player_state.volume;
        let mut commit_called = false;
        let requested = ["unavailable".to_string()];

        let result = prepare_then_apply_play_tracks(
            &db,
            &requested,
            0,
            false,
            crate::audio::decoder::open_track,
            |prepared_path, _prepared_source| {
                let plan = validate_play_tracks(&db, &requested, 0, false).unwrap();
                assert_eq!(plan.tracks[plan.start_index].file_path, prepared_path);
                commit_called = true;
                player_state.current_track = Some(unavailable.clone());
                player_state.current_path = Some(unavailable.file_path.clone());
                player_state.is_playing = true;
                player_state.position_secs = 0.0;
                current_eq = None;
                replace_queue_for_play_tracks(&mut queue, plan);
                db.record_play("unavailable").unwrap();
                Ok(())
            },
        );

        assert!(matches!(
            result,
            Err(AppError::Other(message)) if message.contains("Failed to decode")
        ));
        assert!(!commit_called);
        assert_eq!(
            queue
                .get_play_order_tracks()
                .iter()
                .map(|track| track.id.clone())
                .collect::<Vec<_>>(),
            original_order
        );
        assert_eq!(
            queue.current().map(|track| track.id.clone()),
            original_current
        );
        assert_eq!(
            player_state.current_track.as_ref().unwrap().id,
            original_player_track
        );
        assert_eq!(player_state.current_path, original_player_path);
        assert_eq!(
            player_state.queued_track.as_ref().unwrap().id,
            original_queued_track
        );
        assert_eq!(player_state.queued_path, original_queued_path);
        assert_eq!(player_state.is_playing, original_playing);
        assert_eq!(player_state.position_secs, original_position);
        assert_eq!(player_state.duration_secs, original_duration);
        assert_eq!(player_state.volume, original_volume);
        assert_eq!(
            serde_json::to_value(&current_eq).unwrap(),
            serde_json::to_value(&original_eq).unwrap()
        );
        assert_eq!(
            db.get_recently_played(10)
                .unwrap()
                .iter()
                .map(|track| track.id.clone())
                .collect::<Vec<_>>(),
            history_before
        );
        std::fs::remove_dir_all(fixture_dir).unwrap();
    }

    #[test]
    fn injected_audio_preparation_failure_keeps_the_previous_playback_transaction() {
        let db = database_with_tracks(&["new-a", "new-b"]);
        let ids = ["new-a".to_string(), "new-b".to_string()];
        let mut queue = PlaybackQueue::new();
        queue.add(sample_track("old-a"));
        queue.add(sample_track("old-b"));
        queue.jump_to(1);
        let original_order: Vec<_> = queue
            .get_play_order_tracks()
            .iter()
            .map(|track| track.id.clone())
            .collect();
        let original_current = queue.current().map(|track| track.id.clone());
        let mut playback_track = original_current.clone();
        let mut history_writes = 0;
        let mut eq_updates = 0;
        let mut queue_events = 0;

        let result = validate_prepare_and_apply_play_tracks(
            &db,
            &ids,
            1,
            true,
            |path| {
                assert_eq!(path, "/library/new-b.flac");
                Err::<(), _>("injected decoder initialization failure".to_string())
            },
            |plan, _prepared_source| {
                history_writes += 1;
                eq_updates += 1;
                replace_queue_for_play_tracks(&mut queue, plan);
                playback_track = queue.current().map(|track| track.id.clone());
                queue_events += 1;
                Ok(())
            },
        );

        assert!(matches!(
            result,
            Err(AppError::Other(message))
                if message == "injected decoder initialization failure"
        ));
        assert_eq!(
            queue
                .get_play_order_tracks()
                .iter()
                .map(|track| track.id.clone())
                .collect::<Vec<_>>(),
            original_order
        );
        assert_eq!(
            queue.current().map(|track| track.id.clone()),
            original_current
        );
        assert_eq!(playback_track, original_current);
        assert!(!queue.is_shuffle());
        assert_eq!(history_writes, 0);
        assert_eq!(eq_updates, 0);
        assert_eq!(queue_events, 0);
    }

    #[test]
    fn failed_audio_handoff_leaves_queue_untouched() {
        let db = database_with_tracks(&["new-a", "new-b"]);
        let ids = ["new-a".to_string(), "new-b".to_string()];
        let plan = validate_play_tracks(&db, &ids, 1, true).unwrap();
        let mut queue = PlaybackQueue::new();
        queue.add(sample_track("old-a"));
        queue.add(sample_track("old-b"));
        queue.jump_to(1);
        let original_order: Vec<_> = queue
            .get_play_order_tracks()
            .iter()
            .map(|track| track.id.clone())
            .collect();
        let original_current = queue.current().map(|track| track.id.clone());
        let result = apply_play_tracks_after_handoff(&mut queue, plan, |_| {
            Err(AppError::Other("audio thread is closed".into()))
        });

        assert!(
            matches!(result, Err(AppError::Other(message)) if message == "audio thread is closed")
        );
        assert_eq!(
            queue
                .get_play_order_tracks()
                .iter()
                .map(|track| track.id.clone())
                .collect::<Vec<_>>(),
            original_order
        );
        assert_eq!(
            queue.current().map(|track| track.id.clone()),
            original_current
        );
        assert!(!queue.is_shuffle());
    }

    #[test]
    fn play_track_handoff_holds_queue_lock_across_load_enqueue_and_mutation() {
        let queue = Arc::new(QueueState(Mutex::new(PlaybackQueue::new())));
        queue.0.lock().unwrap().add(sample_track("old"));
        let track = sample_track("new");
        let (load_started_tx, load_started_rx) = mpsc::channel();
        let (release_load_tx, release_load_rx) = mpsc::channel();
        let (worker_attempt_tx, worker_attempt_rx) = mpsc::channel();
        let (worker_acquired_tx, worker_acquired_rx) = mpsc::channel();

        let handoff_queue = Arc::clone(&queue);
        let handoff_track = track.clone();
        let handoff = thread::spawn(move || {
            handoff_loaded_track(&handoff_queue, &handoff_track, || {
                load_started_tx.send(()).unwrap();
                release_load_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("test should release the simulated load enqueue");
                Ok(true)
            })
            .map(|payload| payload.expect("handoff should update the queue"))
            .unwrap()
        });

        load_started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("load enqueue should start under the queue lock");
        let worker_queue = Arc::clone(&queue);
        let worker = thread::spawn(move || {
            worker_attempt_tx.send(()).unwrap();
            let q = worker_queue.0.lock().unwrap();
            let observed = q.current().map(|track| track.id.clone());
            worker_acquired_tx.send(observed).unwrap();
        });
        worker_attempt_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("audio worker should attempt the queue lock");
        assert!(
            worker_acquired_rx
                .recv_timeout(Duration::from_millis(50))
                .is_err(),
            "audio worker must not observe the old queue cursor before handoff completes"
        );

        release_load_tx.send(()).unwrap();
        let payload = handoff.join().unwrap();
        assert_eq!(
            payload
                .current_index
                .and_then(|index| payload.tracks.get(index))
                .map(|track| track.id.as_str()),
            Some("new")
        );
        assert_eq!(
            worker_acquired_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("audio worker should observe the committed queue"),
            Some("new".to_string())
        );
        worker.join().unwrap();
    }

    #[test]
    fn open_files_handoff_holds_queue_lock_across_load_enqueue_and_replacement() {
        let queue = Arc::new(QueueState(Mutex::new(PlaybackQueue::new())));
        queue.0.lock().unwrap().add(sample_track("old"));
        let tracks = vec![sample_track("new-a"), sample_track("new-b")];
        let (load_started_tx, load_started_rx) = mpsc::channel();
        let (release_load_tx, release_load_rx) = mpsc::channel();
        let (worker_attempt_tx, worker_attempt_rx) = mpsc::channel();
        let (worker_acquired_tx, worker_acquired_rx) = mpsc::channel();

        let handoff_queue = Arc::clone(&queue);
        let handoff = thread::spawn(move || {
            handoff_opened_tracks(&handoff_queue, tracks, || {
                load_started_tx.send(()).unwrap();
                release_load_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("test should release the simulated load enqueue");
                Ok(true)
            })
            .map(|payload| payload.expect("handoff should replace the queue"))
            .unwrap()
        });

        load_started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("load enqueue should start under the queue lock");
        let worker_queue = Arc::clone(&queue);
        let worker = thread::spawn(move || {
            worker_attempt_tx.send(()).unwrap();
            let q = worker_queue.0.lock().unwrap();
            let observed = q.current().map(|track| track.id.clone());
            worker_acquired_tx.send(observed).unwrap();
        });
        worker_attempt_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("audio worker should attempt the queue lock");
        assert!(
            worker_acquired_rx
                .recv_timeout(Duration::from_millis(50))
                .is_err(),
            "audio worker must not observe the old queue before opened tracks are installed"
        );

        release_load_tx.send(()).unwrap();
        let payload = handoff.join().unwrap();
        assert_eq!(
            payload
                .tracks
                .iter()
                .map(|track| track.id.as_str())
                .collect::<Vec<_>>(),
            ["new-a", "new-b"]
        );
        assert_eq!(
            worker_acquired_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("audio worker should observe the replaced queue"),
            Some("new-a".to_string())
        );
        worker.join().unwrap();
    }

    #[test]
    fn shuffle_keeps_the_selected_track_current_and_order_mode_is_restorable() {
        let db = database_with_tracks(&["a", "b", "c", "d"]);
        let ids = ["a", "b", "c", "d"].map(String::from);
        let plan = validate_play_tracks(&db, &ids, 2, true).unwrap();
        let mut queue = PlaybackQueue::new();

        replace_queue_for_play_tracks(&mut queue, plan);

        assert!(queue.is_shuffle());
        assert_eq!(queue.get_current_index(), Some(0));
        assert_eq!(queue.current().map(|track| track.id.as_str()), Some("c"));
        let shuffled_order = queue.get_play_order_tracks();
        assert_eq!(shuffled_order[0].id, "c");
        let mut upcoming: Vec<_> = shuffled_order[1..]
            .iter()
            .map(|track| track.id.clone())
            .collect();
        upcoming.sort_unstable();
        assert_eq!(
            upcoming,
            vec!["a".to_string(), "b".to_string(), "d".to_string()]
        );

        queue.set_shuffle(false);
        assert!(!queue.is_shuffle());
        assert_eq!(queue.get_current_index(), Some(2));
        assert_eq!(queue.current().map(|track| track.id.as_str()), Some("c"));
    }

    fn write_valid_wav(path: &std::path::Path) {
        let sample_rate = 8_000u32;
        let data = vec![128u8; 800];
        let mut wav = Vec::with_capacity(44 + data.len());
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36u32 + data.len() as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&8u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
        wav.extend_from_slice(&data);
        std::fs::write(path, wav).unwrap();
    }

    #[test]
    fn open_audio_files_rejects_stale_merged_duplicate_without_overwriting_reconciled_state() {
        use crate::audio::player::AudioPlayer;
        use crate::library::database::Database;
        use crate::library::path_identity::CanonicalTargetCache;
        use crate::playback::metadata_refresh::reconcile_playback_tracks_after_commit_for_tests;
        use crate::playback::queue::{PlaybackQueue, QueueState};
        use crate::playback::transition::{
            lock_playback_transition, serialize_playback_transition_test,
        };
        use std::sync::Mutex;

        let _serial = serialize_playback_transition_test();
        let directory =
            std::env::temp_dir().join(format!("viby-open-stale-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(directory.join("nested")).expect("create temp directory");
        let directory = directory.canonicalize().expect("canonical temp directory");
        let target = directory.join("song.wav");
        write_valid_wav(&target);
        let alias_path = directory.join("nested").join("..").join("song.wav");

        let db = Database::open(":memory:").expect("open library database");
        let mut survivor = sample_track("survivor");
        survivor.title = "Survivor title".to_string();
        survivor.file_path = target.to_string_lossy().into_owned();
        survivor.date_added = "2024-01-01T00:00:00Z".to_string();
        let mut duplicate = sample_track("duplicate");
        duplicate.title = "Duplicate title".to_string();
        duplicate.file_path = alias_path.to_string_lossy().into_owned();
        duplicate.date_added = "2024-02-01T00:00:00Z".to_string();
        duplicate.replaygain_track_gain = Some(-5.0);
        duplicate.replaygain_track_peak = Some(0.8);
        duplicate.normalization_source = Some("replaygain".to_string());
        duplicate.file_modified_unix = Some(20);
        db.upsert_track(&survivor).expect("seed survivor");
        db.upsert_track(&duplicate).expect("seed duplicate");
        let mut cache = CanonicalTargetCache::default();
        let plan = db
            .plan_duplicate_alias_reconciliation(&mut cache)
            .expect("plan reconciliation");
        let replacements = plan.replacements();
        assert_eq!(replacements[&duplicate.id].id, survivor.id);

        let (player, _commands) = AudioPlayer::new_for_test();
        player.seed_current_track_for_tests(duplicate.clone(), 4.0);
        let queue = QueueState(Mutex::new(PlaybackQueue::new()));
        queue.0.lock().expect("queue lock").add(duplicate.clone());

        db.apply_duplicate_alias_reconciliation(&plan)
            .expect("commit merge");
        reconcile_playback_tracks_after_commit_for_tests(&player, &queue, &replacements)
            .expect("reconcile live playback");
        assert_eq!(
            player.get_state().current_track.expect("current").id,
            survivor.id
        );

        let prepared_source =
            crate::audio::decoder::open_track(&target.to_string_lossy()).expect("open wav");
        let transition = lock_playback_transition().expect("transition lock");
        let tickets = PlaybackTransitionTickets::default();
        let ticket = tickets.issue_play();
        let result = load_prepared_open_audio_locked(
            &db,
            &player,
            &queue,
            &duplicate.file_path,
            prepared_source,
            vec![(duplicate.clone(), true)],
            &tickets,
            ticket,
        );
        drop(transition);

        assert!(matches!(
            result,
            Err(AppError::Other(message)) if message.contains("retry playback")
        ));
        let current = player.get_state().current_track.expect("current track");
        assert_eq!(current.id, survivor.id);
        assert_eq!(current.normalization_source.as_deref(), Some("replaygain"));
        let tracks = queue.0.lock().expect("queue lock").get_tracks().to_vec();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].id, survivor.id);
        assert_eq!(
            tracks[0].normalization_source.as_deref(),
            Some("replaygain")
        );
        std::fs::remove_dir_all(directory).expect("remove temp directory");
    }

    #[test]
    fn open_audio_files_revalidates_selected_tracks_under_transition_lock() {
        use crate::audio::player::AudioPlayer;
        use crate::library::database::Database;
        use crate::playback::queue::{PlaybackQueue, QueueState};
        use crate::playback::transition::{
            lock_playback_transition, serialize_playback_transition_test,
        };
        use std::sync::Mutex;

        let _serial = serialize_playback_transition_test();
        let directory =
            std::env::temp_dir().join(format!("viby-open-revalidate-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&directory).expect("create temp directory");
        let directory = directory.canonicalize().expect("canonical temp directory");
        let target = directory.join("song.wav");
        write_valid_wav(&target);

        let db = Database::open(":memory:").expect("open library database");
        let mut prepared = sample_track("track");
        prepared.title = "Old title".to_string();
        prepared.file_path = target.to_string_lossy().into_owned();
        db.upsert_track(&prepared).expect("seed old row");
        let mut fresh = prepared.clone();
        fresh.title = "Fresh title".to_string();
        fresh.normalization_source = Some("replaygain".to_string());
        fresh.replaygain_track_gain = Some(-3.0);
        db.upsert_track(&fresh)
            .expect("update row during preparation");

        let (player, _commands) = AudioPlayer::new_for_test();
        let queue = QueueState(Mutex::new(PlaybackQueue::new()));
        {
            let mut q = queue.0.lock().expect("queue lock");
            q.add(prepared.clone());
        }
        let prepared_path = target.to_string_lossy().into_owned();
        let prepared_source = crate::audio::decoder::open_track(&prepared_path).expect("open wav");
        let transition = lock_playback_transition().expect("transition lock");
        let tickets = PlaybackTransitionTickets::default();
        let ticket = tickets.issue_play();
        let (payload, played_id) = load_prepared_open_audio_locked(
            &db,
            &player,
            &queue,
            &prepared_path,
            prepared_source,
            vec![(prepared, true)],
            &tickets,
            ticket,
        )
        .expect("fresh row is loaded")
        .expect("current ticket commits");
        drop(transition);

        assert_eq!(played_id.as_deref(), Some("track"));
        assert_eq!(payload.tracks.len(), 1);
        assert_eq!(payload.tracks[0].title, "Fresh title");
        assert_eq!(
            payload.tracks[0].normalization_source.as_deref(),
            Some("replaygain")
        );
        let current = player.get_state().current_track.expect("current track");
        assert_eq!(current.title, "Fresh title");
        assert_eq!(current.replaygain_track_gain, Some(-3.0));
        assert_eq!(
            queue
                .0
                .lock()
                .expect("queue lock")
                .current()
                .map(|t| t.title.as_str()),
            Some("Fresh title")
        );
        std::fs::remove_dir_all(directory).expect("remove temp directory");
    }
}

#[cfg(test)]
mod playback_start_contention_tests {
    use super::prepare_playback_track;
    use crate::audio::player::{AudioCommand, AudioPlayer};
    use crate::library::database::Database;
    use crate::library::play_history::PlayHistoryWriter;
    use crate::models::{Track, TrackEqOverride};
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    fn sample_track() -> Track {
        Track {
            id: "queued".to_string(),
            title: "Track queued".to_string(),
            artist: "Test Artist".to_string(),
            album: "Test Album".to_string(),
            album_artist: "Test Artist".to_string(),
            genre: "Rock".to_string(),
            year: Some(2024),
            track_number: Some(1),
            disc_number: Some(1),
            duration_secs: 200.0,
            file_path: "/music/queued.flac".to_string(),
            file_size: 2048,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            normalization_source: None,
            file_modified_unix: None,
            date_added: "2024-01-01T00:00:00Z".to_string(),
        }
    }

    #[test]
    fn playback_start_and_seek_progress_while_scan_writer_is_held_then_flush_history() {
        let base =
            std::env::temp_dir().join(format!("viby-playback-contention-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        let database = Database::open(base.join("library.sqlite")).unwrap();
        let track = sample_track();
        database.upsert_track(&track).unwrap();
        database
            .save_track_eq_override(&TrackEqOverride {
                track_id: track.id.clone(),
                enabled: true,
                preamp_db: -1.0,
                gains: vec![0.0; 10],
                updated_at: "2024-01-01T00:00:00Z".to_string(),
            })
            .unwrap();

        let history = Arc::new(PlayHistoryWriter::new(database.clone()).unwrap());
        let (player, audio_commands) = AudioPlayer::new_for_test();
        let player = Arc::new(player);

        let (writer_locked_tx, writer_locked_rx) = mpsc::channel();
        let (release_writer_tx, release_writer_rx) = mpsc::channel();
        let writer_database = database.clone();
        let scan_writer = std::thread::spawn(move || {
            writer_database.with_writer_lock_for_test(|| {
                writer_locked_tx.send(()).unwrap();
                release_writer_rx
                    .recv_timeout(Duration::from_secs(5))
                    .expect("test should release the scan writer");
            });
        });
        writer_locked_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("scan writer did not acquire the lock");

        let (playback_done_tx, playback_done_rx) = mpsc::channel();
        let playback_database = database.clone();
        let playback_history = Arc::clone(&history);
        let playback_player = Arc::clone(&player);
        let playback_track = track.clone();
        let playback = std::thread::spawn(move || {
            let result = prepare_playback_track(&playback_database, &playback_track.id)
                .and_then(|prepared| {
                    assert_eq!(prepared.track.file_path, playback_track.file_path);
                    let eq_override = playback_database
                        .get_track_eq_override(&playback_track.id)
                        .map_err(crate::error::AppError::from)?;
                    playback_player
                        .load_track_with_eq_override(
                            &prepared.track.file_path,
                            prepared.track.clone(),
                            eq_override,
                            crate::playback::transition::PlaybackTransitionTicket::INITIAL,
                        )
                        .map_err(crate::error::AppError::Other)?;
                    playback_player.seek(37.0);
                    playback_history
                        .try_record_play(&playback_track.id, "play_track")
                        .map_err(|error| crate::error::AppError::Other(error.to_string()))?;
                    Ok::<_, crate::error::AppError>(playback_track.id)
                })
                .map_err(|error| error.to_string());
            let _ = playback_done_tx.send(result);
        });

        let started_before_writer_release = playback_done_rx
            .recv_timeout(Duration::from_millis(500))
            .ok()
            .and_then(Result::ok)
            .is_some_and(|id| id == track.id);
        let commands: Vec<_> = audio_commands.try_iter().collect();
        let load_was_sent = commands.iter().any(|command| {
            matches!(command, AudioCommand::LoadTrack(request)
                if request.path == track.file_path && request.track.id == track.id)
        });
        let seek_was_sent = commands
            .iter()
            .any(|command| matches!(command, AudioCommand::Seek { position_secs, .. } if *position_secs == 37.0));

        release_writer_tx.send(()).unwrap();
        scan_writer.join().unwrap();
        playback.join().unwrap();
        history.flush_for_test();
        let recorded = database
            .get_recently_played(10)
            .unwrap()
            .into_iter()
            .map(|track| track.id)
            .collect::<Vec<_>>();
        let history = Arc::try_unwrap(history).ok().unwrap();
        history.shutdown();
        drop(player);
        drop(database);
        std::fs::remove_dir_all(base).unwrap();

        assert!(
            started_before_writer_release,
            "playback preparation waited for the scan DB writer"
        );
        assert!(
            load_was_sent,
            "audio start command was not sent before release"
        );
        assert!(seek_was_sent, "seek command was not sent before release");
        assert_eq!(recorded, ["queued"]);
    }

}
