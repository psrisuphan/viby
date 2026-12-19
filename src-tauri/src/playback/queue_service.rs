//! Playback queue reads and edits, including lookup of requested library IDs.

use tauri::AppHandle;

use crate::error::AppError;
use crate::library::database::Database;
use crate::models::{QueuePayload, Track};

use super::events::{emit_queue_payload_changed, queue_changed_payload};
use super::queue::{PlaybackQueue, QueueState};
use super::transition::{
    PLAYBACK_TRANSITION_TICKETS, lock_playback_transition, run_latest_transition,
};

fn mutate_queue<R>(
    queue: &QueueState,
    update: impl FnOnce(&mut PlaybackQueue) -> R,
) -> Result<(R, QueuePayload), AppError> {
    let mut queue = queue
        .0
        .lock()
        .map_err(|error| AppError::Other(error.to_string()))?;
    let result = update(&mut queue);
    let payload = queue_changed_payload(&queue);
    Ok((result, payload))
}

fn mutate_queue_with_resolved<T>(
    queue: &QueueState,
    db: &Database,
    mut resolve: impl FnMut() -> Result<T, AppError>,
    apply: impl FnOnce(&mut PlaybackQueue, T),
    publish: impl FnOnce(&QueuePayload),
) -> Result<QueuePayload, AppError> {
    // Resolve requested rows outside the transition lock, then validate their
    // track-row epoch under the lock so a rescan or alias merge that committed
    // while resolving forces a reload instead of a stale queue insertion.
    let (resolved, transition) = loop {
        db.wait_for_track_rows_idle();
        let epoch = db.track_rows_epoch();
        let resolved = resolve()?;
        if !db.track_rows_epoch_is_stable(epoch) {
            db.wait_for_track_rows_idle();
            continue;
        }
        let transition = lock_playback_transition()?;
        if !db.track_rows_epoch_is_stable(epoch) {
            drop(transition);
            db.wait_for_track_rows_idle();
            continue;
        }
        break (resolved, transition);
    };
    // Keep the transition lock through publication so concurrent queue actions
    // and commit reconciliation cannot emit payloads out of order.
    let (_, payload) = mutate_queue(queue, |q| apply(q, resolved))?;
    publish(&payload);
    drop(transition);
    Ok(payload)
}

pub(super) fn resolve_queue_track(db: &Database, track_id: &str) -> Result<Track, AppError> {
    db.get_track(track_id)?
        .ok_or_else(|| AppError::NotFound(format!("Track '{}' not found in library", track_id)))
}

pub(super) fn resolve_queue_tracks(
    db: &Database,
    track_ids: &[String],
) -> Result<Vec<Track>, AppError> {
    db.get_tracks_by_ids(track_ids)?
        .into_iter()
        .zip(track_ids)
        .map(|(track, track_id)| {
            track.ok_or_else(|| {
                AppError::NotFound(format!("Track '{}' not found in library", track_id))
            })
        })
        .collect()
}

pub(crate) fn get_queue(queue: &QueueState) -> Result<QueuePayload, AppError> {
    let q = queue.0.lock().map_err(|e| AppError::Other(e.to_string()))?;
    Ok(queue_changed_payload(&q))
}

pub(crate) fn add_to_queue(
    app: &AppHandle,
    track_id: String,
    queue: &QueueState,
    db: &Database,
) -> Result<(), AppError> {
    mutate_queue_with_resolved(
        queue,
        db,
        || resolve_queue_track(db, &track_id),
        |q, track| q.add(track),
        |payload| emit_queue_payload_changed(app, payload),
    )?;
    Ok(())
}

pub(crate) fn add_to_queue_next(
    app: &AppHandle,
    track_id: String,
    queue: &QueueState,
    db: &Database,
) -> Result<(), AppError> {
    mutate_queue_with_resolved(
        queue,
        db,
        || resolve_queue_track(db, &track_id),
        |q, track| q.add_next(track),
        |payload| emit_queue_payload_changed(app, payload),
    )?;
    Ok(())
}

pub(crate) fn add_tracks_to_queue(
    app: &AppHandle,
    track_ids: Vec<String>,
    queue: &QueueState,
    db: &Database,
) -> Result<(), AppError> {
    mutate_queue_with_resolved(
        queue,
        db,
        || resolve_queue_tracks(db, &track_ids),
        |q, tracks| q.add_many(tracks),
        |payload| emit_queue_payload_changed(app, payload),
    )?;
    Ok(())
}

pub(crate) fn add_tracks_to_queue_next(
    app: &AppHandle,
    track_ids: Vec<String>,
    queue: &QueueState,
    db: &Database,
) -> Result<(), AppError> {
    mutate_queue_with_resolved(
        queue,
        db,
        || resolve_queue_tracks(db, &track_ids),
        |q, tracks| q.add_many_next(tracks),
        |payload| emit_queue_payload_changed(app, payload),
    )?;
    Ok(())
}

fn remove_queue_entry_from_state(
    queue: &QueueState,
    entry_id: u64,
) -> Result<QueuePayload, AppError> {
    let _transition = lock_playback_transition()?;
    let (removed, payload) = mutate_queue(queue, |q| q.remove_by_entry_id(entry_id))?;
    // A stale entry ID must be an explicit no-op: never fall back to removing
    // whichever track now sits at the index the user originally clicked.
    removed
        .map(|_| payload)
        .ok_or_else(|| AppError::Other("This queued track was already removed.".to_string()))
}

pub(crate) fn remove_queue_entry(
    app: &AppHandle,
    entry_id: u64,
    queue: &QueueState,
) -> Result<(), AppError> {
    let payload = remove_queue_entry_from_state(queue, entry_id)?;
    emit_queue_payload_changed(app, &payload);
    Ok(())
}

fn reorder_queue_from_state(
    queue: &QueueState,
    from: usize,
    to: usize,
    expected_revision: u64,
) -> Result<QueuePayload, AppError> {
    let _transition = lock_playback_transition()?;
    let (applied, payload) = mutate_queue(queue, |q| {
        // Drag indices are only meaningful for the exact queue revision the
        // frontend rendered; reject stale drags instead of mis-ordering
        // whatever now occupies those indices.
        if q.revision() != expected_revision {
            return false;
        }
        q.move_item(from, to);
        true
    })?;
    if !applied {
        return Err(AppError::Other(
            "Queue changed since the drag started; reorder cancelled.".to_string(),
        ));
    }
    Ok(payload)
}

pub(crate) fn reorder_queue(
    app: &AppHandle,
    from: usize,
    to: usize,
    expected_revision: u64,
    queue: &QueueState,
) -> Result<(), AppError> {
    let payload = reorder_queue_from_state(queue, from, to, expected_revision)?;
    emit_queue_payload_changed(app, &payload);
    Ok(())
}

pub(crate) fn clear_all(app: &AppHandle, queue: &QueueState) -> Result<(), AppError> {
    let ticket = PLAYBACK_TRANSITION_TICKETS.issue_queue_edit();
    let _ = run_latest_transition(ticket, || {
        let (_, payload) = mutate_queue(queue, PlaybackQueue::clear_keeping_current)?;
        emit_queue_payload_changed(app, &payload);
        Ok(())
    })?;
    Ok(())
}

pub(crate) fn clear_up_next(app: &AppHandle, queue: &QueueState) -> Result<(), AppError> {
    let ticket = PLAYBACK_TRANSITION_TICKETS.issue_queue_edit();
    let _ = run_latest_transition(ticket, || {
        let (_, payload) = mutate_queue(queue, PlaybackQueue::clear_up_next)?;
        emit_queue_payload_changed(app, &payload);
        Ok(())
    })?;
    Ok(())
}

pub(crate) fn clear_history(app: &AppHandle, queue: &QueueState) -> Result<(), AppError> {
    let ticket = PLAYBACK_TRANSITION_TICKETS.issue_queue_edit();
    let _ = run_latest_transition(ticket, || {
        let (_, payload) = mutate_queue(queue, PlaybackQueue::clear_history)?;
        emit_queue_payload_changed(app, &payload);
        Ok(())
    })?;
    Ok(())
}

#[cfg(test)]
mod queue_id_tests;
