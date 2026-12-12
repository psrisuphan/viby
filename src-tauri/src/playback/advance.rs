use std::time::Instant;
use tauri::{AppHandle, Manager};

use crate::audio::player::AudioPlayer;
use crate::error::AppError;
use crate::library::{database::Database, play_history::PlayHistoryWriter};

use super::events::{emit_queue_position_changed, queue_position_payload};
use super::queue::QueueState;
use super::support::{playback_debug_enabled, record_play, track_eq_override_for_play};
use super::transition::{
    PLAYBACK_TRANSITION_TICKETS, PlaybackTransitionTicket, run_latest_transition,
};

/// Skip to the next track in the queue.
pub(crate) fn advance_to_next(
    app: &AppHandle,
    user_initiated: bool,
    player: &AudioPlayer,
    queue: &QueueState,
    db: &Database,
    ticket: PlaybackTransitionTicket,
) -> Result<(), AppError> {
    let _ = run_latest_transition(ticket, || {
        let started = Instant::now();
        let (next, payload) = {
            let mut q = queue.0.lock().map_err(|e| AppError::Other(e.to_string()))?;
            let previous_queue = q.clone();
            let next = q.next(user_initiated).cloned();
            if let Some(track) = &next {
                let path = track.file_path.clone();
                let track_eq_override = track_eq_override_for_play(db, &track.id);
                if !PLAYBACK_TRANSITION_TICKETS.is_current(ticket) {
                    *q = previous_queue;
                    return Ok(());
                }
                if let Err(error) =
                    player.load_track_with_eq_override(&path, track.clone(), track_eq_override)
                {
                    *q = previous_queue;
                    return Err(AppError::Other(error));
                }
            } else if !PLAYBACK_TRANSITION_TICKETS.is_current(ticket) {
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
    })?;
    Ok(())
}
