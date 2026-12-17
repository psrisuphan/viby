use std::time::Instant;
use tauri::{AppHandle, Manager};

use crate::audio::player::AudioPlayer;
use crate::error::AppError;
use crate::library::{database::Database, play_history::PlayHistoryWriter};

use super::events::{emit_queue_position_changed, queue_position_payload};
use super::queue::QueueState;
use super::support::{playback_debug_enabled, record_play, track_eq_override_for_play};
use super::transition::{
    PLAYBACK_TRANSITION_TICKETS, PlaybackTransitionTicket, PlaybackTransitionTickets,
    lock_playback_transition, request_playback_transition, run_latest_transition,
};

#[derive(Clone, Copy)]
enum NextTransition {
    Explicit(PlaybackTransitionTicket),
    Source(PlaybackTransitionTicket),
}

impl NextTransition {
    fn ticket(self) -> PlaybackTransitionTicket {
        match self {
            Self::Explicit(ticket) | Self::Source(ticket) => ticket,
        }
    }

    fn is_current(self, tickets: &PlaybackTransitionTickets) -> bool {
        match self {
            Self::Explicit(ticket) => tickets.is_current(ticket),
            Self::Source(owner) => tickets.for_source(owner).is_some(),
        }
    }
}

/// Skip to the next track in the queue.
pub(crate) fn advance_to_next(
    app: &AppHandle,
    user_initiated: bool,
    player: &AudioPlayer,
    queue: &QueueState,
    db: &Database,
    ticket: PlaybackTransitionTicket,
) -> Result<(), AppError> {
    advance_to_next_impl(
        app,
        user_initiated,
        player,
        queue,
        db,
        NextTransition::Explicit(ticket),
    )
}

pub(crate) fn advance_to_next_from_source(
    app: &AppHandle,
    player: &AudioPlayer,
    queue: &QueueState,
    db: &Database,
    owner: PlaybackTransitionTicket,
) -> Result<(), AppError> {
    advance_to_next_impl(app, false, player, queue, db, NextTransition::Source(owner))
}

fn advance_to_next_impl(
    app: &AppHandle,
    user_initiated: bool,
    player: &AudioPlayer,
    queue: &QueueState,
    db: &Database,
    next_transition: NextTransition,
) -> Result<(), AppError> {
    let _transition = lock_playback_transition()?;
    // Queue-only edits may issue a ticket while EOF waits for this lock or
    // during source lookup. They cannot revoke an active source's ownership.
    let current = || next_transition.is_current(&PLAYBACK_TRANSITION_TICKETS);
    if !current() {
        return Ok(());
    }
    let started = Instant::now();
    let (next, payload) = {
        let mut q = queue.0.lock().map_err(|e| AppError::Other(e.to_string()))?;
        let previous_queue = q.clone();
        let next = q.next(user_initiated).cloned();
        if let Some(track) = &next {
            let path = track.file_path.clone();
            let track_eq_override = track_eq_override_for_play(db, &track.id);
            if !current() {
                *q = previous_queue;
                return Ok(());
            }
            if let Err(error) = player.load_track_with_eq_override(
                &path,
                track.clone(),
                track_eq_override,
                next_transition.ticket(),
            ) {
                *q = previous_queue;
                return Err(AppError::Other(error));
            }
        } else if !current() {
            *q = previous_queue;
            return Ok(());
        }
        (next, queue_position_payload(&q))
    };
    emit_queue_position_changed(app, &payload);

    if let Some(track) = next {
        record_play(&app.state::<PlayHistoryWriter>(), &track.id, "next_track");
    } else {
        player.stop();
    }

    if playback_debug_enabled() {
        eprintln!(
            "[PlaybackCommand] next_track user_initiated={user_initiated} took={:?}",
            started.elapsed()
        );
    }

    Ok(())
}

#[cfg(test)]
#[test]
fn eof_survives_a_queue_edit_between_validation_and_commit() {
    let tickets = PlaybackTransitionTickets::default();
    let source = tickets.issue();
    let eof = NextTransition::Source(source);
    let explicit = NextTransition::Explicit(source);
    assert!(eof.is_current(&tickets));
    tickets.issue_queue_edit();
    assert!(eof.is_current(&tickets));
    assert!(!explicit.is_current(&tickets));
    tickets.issue(); // Stop (or a replacement play) revokes the source.
    assert!(!eof.is_current(&tickets));
}

fn debug_log_event(event_type: &str, message: &str) {
    if playback_debug_enabled() {
        crate::utils::log_rust_event(event_type, message);
    }
}

pub(crate) fn previous_track(
    app: &AppHandle,
    user_initiated: Option<bool>,
    player: &AudioPlayer,
    queue: &QueueState,
    db: &Database,
    ticket: PlaybackTransitionTicket,
) -> Result<(), AppError> {
    let _ = run_latest_transition(ticket, || {
        let started = Instant::now();
        let is_user = user_initiated.unwrap_or(true);
        let (previous, payload) = {
            let mut q = queue.0.lock().map_err(|e| AppError::Other(e.to_string()))?;
            let previous_queue = q.clone();
            let before = q.get_current_index();
            let previous = q.previous(is_user).cloned();
            if let Some(track) = &previous {
                let path = track.file_path.clone();
                let track_eq_override = track_eq_override_for_play(db, &track.id);
                if !PLAYBACK_TRANSITION_TICKETS.is_current(ticket) {
                    *q = previous_queue;
                    return Ok(());
                }
                if let Err(error) = player.load_track_with_eq_override(
                    &path,
                    track.clone(),
                    track_eq_override,
                    ticket,
                ) {
                    *q = previous_queue;
                    return Err(AppError::Other(error));
                }
            } else if !PLAYBACK_TRANSITION_TICKETS.is_current(ticket) {
                *q = previous_queue;
                return Ok(());
            }
            let payload = (previous.is_some() || q.get_current_index() != before)
                .then(|| queue_position_payload(&q));
            (previous, payload)
        };
        if let Some(payload) = payload {
            emit_queue_position_changed(app, &payload);
        }

        if let Some(track) = previous {
            record_play(
                &app.state::<PlayHistoryWriter>(),
                &track.id,
                "previous_track",
            );
        }

        if playback_debug_enabled() {
            eprintln!(
                "[PlaybackCommand] previous_track user_initiated={is_user} took={:?}",
                started.elapsed()
            );
        }

        Ok(())
    })?;
    Ok(())
}

pub(crate) fn skip_tracks(
    app: &AppHandle,
    delta: i32,
    user_initiated: Option<bool>,
    player: &AudioPlayer,
    queue: &QueueState,
    db: &Database,
) -> Result<(), AppError> {
    let started = Instant::now();
    let is_user = user_initiated.unwrap_or(true);
    debug_log_event(
        "skip_tracks",
        &format!("Entered: delta={delta}, user={is_user}"),
    );

    if delta == 0 {
        return Ok(());
    }

    let ticket = request_playback_transition();
    let _ = run_latest_transition(ticket, || {
        let (selected, payload) = {
            debug_log_event("skip_tracks", "Locking queue");
            let mut q = queue.0.lock().map_err(|e| AppError::Other(e.to_string()))?;
            let previous_queue = q.clone();
            debug_log_event("skip_tracks", "Queue locked");
            let mut selected = None;

            if delta > 0 {
                for _ in 0..delta {
                    selected = q.next(is_user).cloned();
                    if selected.is_none() {
                        break;
                    }
                }
            } else {
                for _ in 0..delta.unsigned_abs() {
                    match q.previous(is_user).cloned() {
                        Some(track) => selected = Some(track),
                        None => break,
                    }
                }
            }

            if let Some(track) = &selected {
                let path = track.file_path.clone();
                let track_eq_override = track_eq_override_for_play(db, &track.id);
                if !PLAYBACK_TRANSITION_TICKETS.is_current(ticket) {
                    *q = previous_queue;
                    return Ok(());
                }
                if let Err(error) = player.load_track_with_eq_override(
                    &path,
                    track.clone(),
                    track_eq_override,
                    ticket,
                ) {
                    *q = previous_queue;
                    return Err(AppError::Other(error));
                }
            } else if !PLAYBACK_TRANSITION_TICKETS.is_current(ticket) {
                *q = previous_queue;
                return Ok(());
            } else if delta > 0 {
                player.stop();
            }

            debug_log_event("skip_tracks", "Emitting queue position");
            (selected, queue_position_payload(&q))
        };
        emit_queue_position_changed(app, &payload);

        if let Some(track) = selected {
            let path = track.file_path.clone();
            debug_log_event(
                "skip_tracks",
                &format!("Selected track: id={}, title={}", track.id, track.title),
            );
            record_play(&app.state::<PlayHistoryWriter>(), &track.id, "skip_tracks");
            debug_log_event("skip_tracks", &format!("Loading track: path={}", path));
            debug_log_event("skip_tracks", "load_track called on player state");
        } else if delta > 0 {
            debug_log_event("skip_tracks", "No track selected; stopping player");
        }

        if playback_debug_enabled() {
            eprintln!(
                "[PlaybackCommand] skip_tracks delta={delta} user_initiated={is_user} took={:?}",
                started.elapsed()
            );
        }
        debug_log_event("skip_tracks", "Completed successfully");

        Ok(())
    })?;
    Ok(())
}

pub(crate) fn play_queue_index(
    app: &AppHandle,
    index: usize,
    player: &AudioPlayer,
    queue: &QueueState,
    db: &Database,
    ticket: PlaybackTransitionTicket,
) -> Result<(), AppError> {
    let _ = run_latest_transition(ticket, || {
        let (selected, payload) = {
            let mut q = queue.0.lock().map_err(|e| AppError::Other(e.to_string()))?;
            let previous_queue = q.clone();
            let selected = q.jump_to(index).cloned();
            if let Some(track) = &selected {
                let path = track.file_path.clone();
                let track_eq_override = track_eq_override_for_play(db, &track.id);
                if !PLAYBACK_TRANSITION_TICKETS.is_current(ticket) {
                    *q = previous_queue;
                    return Ok(());
                }
                if let Err(error) = player.load_track_with_eq_override(
                    &path,
                    track.clone(),
                    track_eq_override,
                    ticket,
                ) {
                    *q = previous_queue;
                    return Err(AppError::Other(error));
                }
            } else if !PLAYBACK_TRANSITION_TICKETS.is_current(ticket) {
                *q = previous_queue;
                return Ok(());
            }
            let payload = selected.as_ref().map(|_| queue_position_payload(&q));
            (selected, payload)
        };
        if let Some(payload) = payload {
            emit_queue_position_changed(app, &payload);
        }

        if let Some(track) = selected {
            record_play(
                &app.state::<PlayHistoryWriter>(),
                &track.id,
                "play_queue_index",
            );
        }

        Ok(())
    })?;
    Ok(())
}
