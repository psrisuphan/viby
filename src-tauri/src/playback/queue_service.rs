//! Playback queue reads and edits, including lookup of requested library IDs.

use std::time::Instant;

use tauri::{AppHandle, Manager};

use crate::diagnostics::{DiagnosticKind, duration_ms_since, record_diagnostic};
use crate::error::AppError;
use crate::library::database::Database;
use crate::models::{QueuePayload, Track};

use super::events::{emit_queue_payload_changed, queue_changed_payload};
use super::queue::{PlaybackQueue, QueueState};
use super::transition::{
    PLAYBACK_TRANSITION_TICKETS, PlaybackTransitionTicket, PlaybackTransitionTickets,
    lock_playback_transition, run_latest_transition,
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

/// Resolve outside the transition lock, then revalidate both the track-row
/// epoch and the ingress ticket under the lock before mutating. A ticket
/// captured at IPC ingress (see `playback_ipc_ingress_ticket`) makes the
/// batch the latest queue edit; if a newer play, stop, or queue edit was
/// issued while the database wait/resolution ran, the batch is dropped
/// instead of applying stale tracks to the superseded queue state. Report
/// the failed edit to the caller so it cannot show a success notification.
pub(super) fn mutate_queue_with_resolved<T>(
    tickets: &PlaybackTransitionTickets,
    ticket: PlaybackTransitionTicket,
    queue: &QueueState,
    db: &Database,
    mut resolve: impl FnMut() -> Result<T, AppError>,
    apply: impl FnOnce(&mut PlaybackQueue, T),
    publish: impl FnOnce(&QueuePayload),
) -> Result<QueuePayload, AppError> {
    let changed = || AppError::Other("Playback changed. Queue unchanged.".to_string());
    // Resolve requested rows outside the transition lock, then validate their
    // track-row epoch under the lock so a rescan or alias merge that committed
    // while resolving forces a reload instead of a stale queue insertion.
    let (resolved, transition) = loop {
        if !tickets.is_current(ticket) {
            return Err(changed());
        }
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
    let payload = {
        let mut q = queue
            .0
            .lock()
            .map_err(|error| AppError::Other(error.to_string()))?;
        // A finished queue still has history, and stopping can leave a cursor.
        // Require both a current entry and a live (possibly paused) source.
        if q.current().is_none() || !tickets.can_add_to_queue(ticket) {
            return Err(changed());
        }
        apply(&mut q, resolved);
        queue_changed_payload(&q)
    };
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

fn record_queue_resolve(app: &AppHandle, started: Instant, count: u64) {
    record_diagnostic(
        app,
        DiagnosticKind::QueueResolve,
        Some(duration_ms_since(started)),
        Some(count),
    );
}

fn add_to_queue_blocking(
    app: &AppHandle,
    track_id: String,
    queue: &QueueState,
    db: &Database,
    ticket: PlaybackTransitionTicket,
) -> Result<(), AppError> {
    let started = Instant::now();
    let _ = mutate_queue_with_resolved(
        &PLAYBACK_TRANSITION_TICKETS,
        ticket,
        queue,
        db,
        || resolve_queue_track(db, &track_id),
        |q, track| q.add(track),
        |payload| emit_queue_payload_changed(app, payload),
    )?;
    record_queue_resolve(app, started, 1);
    Ok(())
}

/// "Play next" follows a queue click that is still opening, since that entry
/// is about to become the current track. The click is read under the queue lock
/// (queue lock, then ticket state, as in a source commit).
pub(super) fn add_track_next(
    queue: &QueueState,
    db: &Database,
    track_id: &str,
    ticket: PlaybackTransitionTicket,
    publish: impl FnOnce(&QueuePayload),
) -> Result<(), AppError> {
    let tickets = &PLAYBACK_TRANSITION_TICKETS;
    mutate_queue_with_resolved(
        tickets,
        ticket,
        queue,
        db,
        || resolve_queue_track(db, track_id),
        |q, track| q.add_next(track, tickets.queue_click_before(ticket)),
        publish,
    )
    .map(|_| ())
}

/// Batch form of [`add_track_next`].
pub(super) fn add_tracks_next(
    queue: &QueueState,
    db: &Database,
    track_ids: &[String],
    ticket: PlaybackTransitionTicket,
    publish: impl FnOnce(&QueuePayload),
) -> Result<(), AppError> {
    let tickets = &PLAYBACK_TRANSITION_TICKETS;
    mutate_queue_with_resolved(
        tickets,
        ticket,
        queue,
        db,
        || resolve_queue_tracks(db, track_ids),
        |q, tracks| q.add_many_next(tracks, tickets.queue_click_before(ticket)),
        publish,
    )
    .map(|_| ())
}

fn add_to_queue_next_blocking(
    app: &AppHandle,
    track_id: String,
    queue: &QueueState,
    db: &Database,
    ticket: PlaybackTransitionTicket,
) -> Result<(), AppError> {
    let started = Instant::now();
    add_track_next(queue, db, &track_id, ticket, |payload| {
        emit_queue_payload_changed(app, payload)
    })?;
    record_queue_resolve(app, started, 1);
    Ok(())
}

fn add_tracks_to_queue_blocking(
    app: &AppHandle,
    track_ids: Vec<String>,
    queue: &QueueState,
    db: &Database,
    ticket: PlaybackTransitionTicket,
) -> Result<(), AppError> {
    let count = track_ids.len() as u64;
    let started = Instant::now();
    let _ = mutate_queue_with_resolved(
        &PLAYBACK_TRANSITION_TICKETS,
        ticket,
        queue,
        db,
        || resolve_queue_tracks(db, &track_ids),
        |q, tracks| q.add_many(tracks),
        |payload| emit_queue_payload_changed(app, payload),
    )?;
    record_queue_resolve(app, started, count);
    Ok(())
}

fn add_tracks_to_queue_next_blocking(
    app: &AppHandle,
    track_ids: Vec<String>,
    queue: &QueueState,
    db: &Database,
    ticket: PlaybackTransitionTicket,
) -> Result<(), AppError> {
    let count = track_ids.len() as u64;
    let started = Instant::now();
    add_tracks_next(queue, db, &track_ids, ticket, |payload| {
        emit_queue_payload_changed(app, payload)
    })?;
    record_queue_resolve(app, started, count);
    Ok(())
}

/// Run a resolved queue addition on a blocking worker so the database idle
/// wait and ID resolution never occupy the IPC thread. The worker still
/// resolves outside the transition/queue locks, revalidates the track-row
/// epoch and ingress ticket under the transition lock, and publishes under
/// that lock; only the waiting/resolution phase moved off the command path.
async fn run_queue_blocking<T>(
    task: impl FnOnce() -> Result<T, AppError> + Send + 'static,
) -> Result<T, AppError>
where
    T: Send + 'static,
{
    tauri::async_runtime::spawn_blocking(task)
        .await
        .map_err(|error| AppError::Other(format!("Queue worker failed: {error}")))?
}

pub(crate) async fn add_to_queue(
    app: AppHandle,
    track_id: String,
    ticket: PlaybackTransitionTicket,
) -> Result<(), AppError> {
    run_queue_blocking(move || {
        let queue = app.state::<QueueState>();
        let db = app.state::<Database>();
        add_to_queue_blocking(&app, track_id, &queue, &db, ticket)
    })
    .await
}

pub(crate) async fn add_to_queue_next(
    app: AppHandle,
    track_id: String,
    ticket: PlaybackTransitionTicket,
) -> Result<(), AppError> {
    run_queue_blocking(move || {
        let queue = app.state::<QueueState>();
        let db = app.state::<Database>();
        add_to_queue_next_blocking(&app, track_id, &queue, &db, ticket)
    })
    .await
}

pub(crate) async fn add_tracks_to_queue(
    app: AppHandle,
    track_ids: Vec<String>,
    ticket: PlaybackTransitionTicket,
) -> Result<(), AppError> {
    run_queue_blocking(move || {
        let queue = app.state::<QueueState>();
        let db = app.state::<Database>();
        add_tracks_to_queue_blocking(&app, track_ids, &queue, &db, ticket)
    })
    .await
}

pub(crate) async fn add_tracks_to_queue_next(
    app: AppHandle,
    track_ids: Vec<String>,
    ticket: PlaybackTransitionTicket,
) -> Result<(), AppError> {
    run_queue_blocking(move || {
        let queue = app.state::<QueueState>();
        let db = app.state::<Database>();
        add_tracks_to_queue_next_blocking(&app, track_ids, &queue, &db, ticket)
    })
    .await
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
