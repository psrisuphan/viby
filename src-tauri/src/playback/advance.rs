use std::time::Instant;
use tauri::{AppHandle, Manager};

use crate::audio::decoder::SymphoniaDecoder;
use crate::audio::player::AudioPlayer;
use crate::error::AppError;
use crate::library::{database::Database, play_history::PlayHistoryWriter};
use crate::models::{QueuePositionPayload, Track};
use crate::utils::{debug_log_event, playback_debug_enabled};

use super::events::{emit_queue_position_changed, queue_position_payload};
use super::queue::{PlaybackQueue, QueueState, same_preload_identity};
use super::support::{record_play, track_eq_override_for_play};
use super::transition::{
    PLAYBACK_TRANSITION_TICKETS, PlaybackTransitionTicket, PlaybackTransitionTickets,
    lock_playback_transition, request_playback_navigation,
    run_latest_prepare_and_apply_with_tickets, run_latest_transition,
};

struct QueueTransaction<'a> {
    queue: &'a mut PlaybackQueue,
    snapshot: Option<PlaybackQueue>,
}

impl<'a> QueueTransaction<'a> {
    fn begin(queue: &'a mut PlaybackQueue) -> Self {
        let snapshot = queue.clone();
        Self {
            queue,
            snapshot: Some(snapshot),
        }
    }

    fn queue(&self) -> &PlaybackQueue {
        self.queue
    }

    fn queue_mut(&mut self) -> &mut PlaybackQueue {
        self.queue
    }

    fn commit(mut self) {
        self.snapshot = None;
    }
}

impl Drop for QueueTransaction<'_> {
    fn drop(&mut self) {
        if let Some(snapshot) = self.snapshot.take() {
            self.queue.restore(snapshot);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AdvanceOutcome {
    /// The next track was committed and queued for loading.
    Advanced,
    /// A pending explicit play owns the source; EOF must retry later.
    Deferred,
    /// The queue had no next track or the transition was otherwise handled.
    Handled,
    /// The source ownership was revoked (for example by Stop).
    Revoked,
}

pub(crate) enum AdvanceAttempt<T> {
    Completed(T),
    Terminal,
    Superseded,
}

#[derive(Clone, Copy)]
pub(crate) enum NextTransition {
    Explicit(PlaybackTransitionTicket),
    Source(PlaybackTransitionTicket),
}

impl NextTransition {
    fn is_current(self, tickets: &PlaybackTransitionTickets) -> bool {
        match self {
            Self::Explicit(ticket) => tickets.is_current(ticket),
            Self::Source(owner) => tickets.for_source(owner).is_some(),
        }
    }
}

fn classify_unavailable(
    tickets: &PlaybackTransitionTickets,
    transition: NextTransition,
) -> AdvanceOutcome {
    match transition {
        NextTransition::Explicit(_) => AdvanceOutcome::Handled,
        NextTransition::Source(owner) => match tickets.source_state(owner) {
            // A pending play that failed or was cancelled restores ownership
            // of the still-active source. EOF must retry rather than treat
            // that as a terminal stop and release the output session.
            crate::playback::transition::SourceOwnership::Owned(_)
            | crate::playback::transition::SourceOwnership::PendingPlay => AdvanceOutcome::Deferred,
            crate::playback::transition::SourceOwnership::Revoked => AdvanceOutcome::Revoked,
        },
    }
}

pub(crate) fn advance_with_tickets<T>(
    tickets: &PlaybackTransitionTickets,
    transition: NextTransition,
    attempt: impl FnOnce(
        &dyn Fn() -> bool,
        PlaybackTransitionTicket,
    ) -> Result<AdvanceAttempt<T>, AppError>,
) -> Result<(AdvanceOutcome, Option<T>), AppError> {
    let _transition = lock_playback_transition()?;
    // Queue-only edits may issue a ticket while EOF waits for this lock or
    // during source lookup. They cannot revoke an active source's ownership.
    let current = || transition.is_current(tickets);
    if !current() {
        return Ok((classify_unavailable(tickets, transition), None));
    }
    let ticket = match transition {
        NextTransition::Explicit(ticket) => ticket,
        NextTransition::Source(owner) => match tickets.for_source(owner) {
            Some(ticket) => ticket,
            None => return Ok((classify_unavailable(tickets, transition), None)),
        },
    };
    match attempt(&current, ticket)? {
        AdvanceAttempt::Completed(value) => Ok((AdvanceOutcome::Advanced, Some(value))),
        AdvanceAttempt::Terminal => Ok((AdvanceOutcome::Handled, None)),
        AdvanceAttempt::Superseded => Ok((classify_unavailable(tickets, transition), None)),
    }
}

fn commit_selected_track(
    player: &AudioPlayer,
    db: &Database,
    ticket: PlaybackTransitionTicket,
    track: &Track,
) -> Result<bool, AppError> {
    let path = track.file_path.clone();
    let track_eq_override = track_eq_override_for_play(db, &track.id);
    let loaded = PLAYBACK_TRANSITION_TICKETS
        .commit_source_with_load(ticket, |start_paused| {
            player.load_track_with_eq_override(
                &path,
                track.clone(),
                track_eq_override,
                ticket,
                start_paused,
            )
        })
        .map_err(AppError::Other)?;
    Ok(loaded.is_some())
}

/// Enqueue an already-opened decoder source. Unlike
/// [`commit_selected_track`], the audio thread never re-opens the file, so a
/// missing or undecodable file cannot reach `end_session` and stop the track
/// that is currently playing.
fn commit_prepared_selected_track(
    player: &AudioPlayer,
    db: &Database,
    ticket: PlaybackTransitionTicket,
    track: &Track,
    prepared_source: SymphoniaDecoder,
) -> Result<bool, AppError> {
    let path = track.file_path.clone();
    let track_eq_override = track_eq_override_for_play(db, &track.id);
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
}

/// Step explicit navigation from the queue click it replaced, as if that click
/// had already played. The cursor stays put when that entry is gone.
fn jump_to_navigation_base(
    queue: &mut PlaybackQueue,
    ticket: PlaybackTransitionTicket,
) -> Option<Track> {
    let entry_id = PLAYBACK_TRANSITION_TICKETS.navigation_base(ticket)?;
    queue.jump_to_entry(entry_id).cloned()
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
    .map(|_| ())
}

pub(crate) fn advance_to_next_from_source(
    app: &AppHandle,
    player: &AudioPlayer,
    queue: &QueueState,
    db: &Database,
    owner: PlaybackTransitionTicket,
) -> Result<AdvanceOutcome, AppError> {
    advance_to_next_impl(app, false, player, queue, db, NextTransition::Source(owner))
}

fn advance_to_next_impl(
    app: &AppHandle,
    user_initiated: bool,
    player: &AudioPlayer,
    queue: &QueueState,
    db: &Database,
    next_transition: NextTransition,
) -> Result<AdvanceOutcome, AppError> {
    advance_to_next_inner(
        user_initiated,
        player,
        queue,
        db,
        &app.state::<PlayHistoryWriter>(),
        next_transition,
        &|payload| emit_queue_position_changed(app, payload),
    )
}

fn advance_to_next_inner(
    user_initiated: bool,
    player: &AudioPlayer,
    queue: &QueueState,
    db: &Database,
    history: &PlayHistoryWriter,
    next_transition: NextTransition,
    emit_position: &dyn Fn(&QueuePositionPayload),
) -> Result<AdvanceOutcome, AppError> {
    let explicit_ticket = match next_transition {
        NextTransition::Explicit(ticket) => Some(ticket),
        NextTransition::Source(_) => None,
    };
    let result = advance_with_tickets(
        &PLAYBACK_TRANSITION_TICKETS,
        next_transition,
        |current, ticket| {
            let started = Instant::now();
            let (next, payload) = {
                let mut q = queue.0.lock().map_err(|e| AppError::Other(e.to_string()))?;
                let mut transaction = QueueTransaction::begin(&mut q);
                // EOF advancement always steps from the playing track.
                if let Some(ticket) = explicit_ticket {
                    jump_to_navigation_base(transaction.queue_mut(), ticket);
                }
                let next = transaction.queue_mut().next(user_initiated).cloned();
                if let Some(track) = &next {
                    if !commit_selected_track(player, db, ticket, track)? {
                        return Ok(AdvanceAttempt::Superseded);
                    }
                } else if !current() {
                    return Ok(AdvanceAttempt::Superseded);
                }
                let payload = queue_position_payload(transaction.queue());
                transaction.commit();
                (next, payload)
            };
            emit_position(&payload);

            let attempt = if let Some(track) = next {
                record_play(history, &track.id, "next_track");
                AdvanceAttempt::Completed(())
            } else {
                player.stop();
                PLAYBACK_TRANSITION_TICKETS.source_stopped(ticket);
                AdvanceAttempt::Terminal
            };

            if playback_debug_enabled() {
                eprintln!(
                    "[PlaybackCommand] next_track user_initiated={user_initiated} took={:?}",
                    started.elapsed()
                );
            }
            Ok(attempt)
        },
    );
    if result.is_err()
        && let Some(ticket) = explicit_ticket
    {
        PLAYBACK_TRANSITION_TICKETS.abandon_play(ticket);
    }
    result.map(|(outcome, _)| outcome)
}

#[cfg(test)]
mod tests;

pub(crate) fn previous_track(
    app: &AppHandle,
    user_initiated: Option<bool>,
    player: &AudioPlayer,
    queue: &QueueState,
    db: &Database,
    ticket: PlaybackTransitionTicket,
) -> Result<(), AppError> {
    previous_track_inner(
        user_initiated.unwrap_or(true),
        player,
        queue,
        db,
        &app.state::<PlayHistoryWriter>(),
        ticket,
        &|payload| emit_queue_position_changed(app, payload),
    )
}

fn previous_track_inner(
    is_user: bool,
    player: &AudioPlayer,
    queue: &QueueState,
    db: &Database,
    history: &PlayHistoryWriter,
    ticket: PlaybackTransitionTicket,
    emit_position: &dyn Fn(&QueuePositionPayload),
) -> Result<(), AppError> {
    let _ = run_latest_transition(ticket, || {
        let started = Instant::now();
        let (previous, payload) = {
            let mut q = queue.0.lock().map_err(|e| AppError::Other(e.to_string()))?;
            let mut transaction = QueueTransaction::begin(&mut q);
            let before = transaction.queue().get_current_index();
            let base = jump_to_navigation_base(transaction.queue_mut(), ticket);
            // With nothing before the clicked entry, play that entry: the
            // cursor must not move to a track that was never loaded.
            let previous = transaction.queue_mut().previous(is_user).cloned().or(base);
            if let Some(track) = &previous {
                if !commit_selected_track(player, db, ticket, track)? {
                    return Ok(());
                }
            } else if !PLAYBACK_TRANSITION_TICKETS.is_current(ticket) {
                return Ok(());
            }
            let payload = (previous.is_some() || transaction.queue().get_current_index() != before)
                .then(|| queue_position_payload(transaction.queue()));
            transaction.commit();
            (previous, payload)
        };
        if let Some(payload) = payload {
            emit_position(&payload);
        }

        if let Some(track) = previous {
            record_play(history, &track.id, "previous_track");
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
    skip_tracks_inner(
        delta,
        user_initiated.unwrap_or(true),
        player,
        queue,
        db,
        &app.state::<PlayHistoryWriter>(),
        &|payload| emit_queue_position_changed(app, payload),
    )
}

fn skip_tracks_inner(
    delta: i32,
    is_user: bool,
    player: &AudioPlayer,
    queue: &QueueState,
    db: &Database,
    history: &PlayHistoryWriter,
    emit_position: &dyn Fn(&QueuePositionPayload),
) -> Result<(), AppError> {
    let started = Instant::now();
    debug_log_event(
        "skip_tracks",
        &format!("Entered: delta={delta}, user={is_user}"),
    );

    if delta == 0 {
        return Ok(());
    }

    let ticket = request_playback_navigation();
    let _ = run_latest_transition(ticket, || {
        let (selected, payload) = {
            debug_log_event("skip_tracks", "Locking queue");
            let mut q = queue.0.lock().map_err(|e| AppError::Other(e.to_string()))?;
            let mut transaction = QueueTransaction::begin(&mut q);
            debug_log_event("skip_tracks", "Queue locked");
            let base = jump_to_navigation_base(transaction.queue_mut(), ticket);
            let mut selected = None;

            if delta > 0 {
                for _ in 0..delta {
                    selected = transaction.queue_mut().next(is_user).cloned();
                    if selected.is_none() {
                        break;
                    }
                }
            } else {
                for _ in 0..delta.unsigned_abs() {
                    match transaction.queue_mut().previous(is_user).cloned() {
                        Some(track) => selected = Some(track),
                        None => break,
                    }
                }
                // As in `previous_track_inner`, never move onto the clicked
                // entry without loading it.
                selected = selected.or(base);
            }

            if let Some(track) = &selected {
                if !commit_selected_track(player, db, ticket, track)? {
                    return Ok(());
                }
            } else if !PLAYBACK_TRANSITION_TICKETS.is_current(ticket) {
                return Ok(());
            } else if delta > 0 {
                player.stop();
                PLAYBACK_TRANSITION_TICKETS.source_stopped(ticket);
            }

            debug_log_event("skip_tracks", "Emitting queue position");
            let payload = queue_position_payload(transaction.queue());
            transaction.commit();
            (selected, payload)
        };
        emit_position(&payload);

        if let Some(track) = selected {
            let path = track.file_path.clone();
            debug_log_event(
                "skip_tracks",
                &format!("Selected track: id={}, title={}", track.id, track.title),
            );
            record_play(history, &track.id, "skip_tracks");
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

/// Capture the stable identity of the queue occurrence at a play-order
/// index. This is a brief queue lock with no I/O, so [`capture_queue_click`]
/// can run it at IPC ingress (before any slow preparation is scheduled) and
/// pass the result to [`play_queue_index`]. `Ok(None)` means the index was out of
/// range (or no queue state was available to the caller); passing that
/// `None` through abandons the transition ticket as a silent no-op.
fn capture_queue_entry_id(queue: &QueueState, index: usize) -> Result<Option<u64>, AppError> {
    let q = queue
        .0
        .lock()
        .map_err(|error| AppError::Other(error.to_string()))?;
    Ok(q.entry_snapshot_at_play_order(index)
        .map(|(entry_id, _)| entry_id))
}

/// Capture the clicked entry and record it with the pending play, so queue
/// additions made while the file opens keep the click alive. A failed capture
/// abandons the ticket at once, restoring EOF ownership of a playing source.
pub(crate) fn capture_queue_click(
    queue: &QueueState,
    index: usize,
    ticket: PlaybackTransitionTicket,
) -> Result<Option<u64>, AppError> {
    // The queue lock is released before the ticket state is touched.
    let entry_id = capture_queue_entry_id(queue, index)
        .inspect_err(|_| PLAYBACK_TRANSITION_TICKETS.abandon_play(ticket))?;
    if let Some(entry_id) = entry_id {
        PLAYBACK_TRANSITION_TICKETS.attach_queue_click(ticket, entry_id);
    }
    Ok(entry_id)
}

pub(crate) fn play_queue_index(
    app: &AppHandle,
    entry_id: Option<u64>,
    player: &AudioPlayer,
    queue: &QueueState,
    db: &Database,
    ticket: PlaybackTransitionTicket,
) -> Result<(), AppError> {
    let history = app.state::<PlayHistoryWriter>();
    play_queue_index_inner(
        player,
        queue,
        db,
        &history,
        ticket,
        entry_id,
        crate::audio::decoder::open_track,
        &|payload| emit_queue_position_changed(app, payload),
    )
}

/// Play the queue entry identified by `entry_id`, mirroring the preparation
/// pattern in `play_track_with_ticket`: the caller captures the exact entry
/// identity when the command is accepted (at IPC ingress, via
/// [`capture_queue_click`]), preparation opens the decoder outside the
/// queue and transition locks, then the ticket, track-row epoch, queue
/// revision, and entry identity are revalidated before moving the cursor,
/// emitting the position event, or recording history. A file that cannot be
/// opened therefore leaves the current source, cursor, and history
/// untouched, and the error is returned to the caller instead of stopping
/// the playing track on the audio thread.
// The injected opener and emitter seams keep this testable without a Tauri
// app; bundling them would only obscure the transition wiring.
#[allow(clippy::too_many_arguments)]
fn play_queue_index_inner(
    player: &AudioPlayer,
    queue: &QueueState,
    db: &Database,
    history: &PlayHistoryWriter,
    ticket: PlaybackTransitionTicket,
    entry_id: Option<u64>,
    mut open_track: impl FnMut(&str) -> Result<SymphoniaDecoder, String>,
    emit_position: &dyn Fn(&QueuePositionPayload),
) -> Result<(), AppError> {
    // No entry was captured at ingress (out-of-range index or unavailable
    // queue state): keep the previous silent no-op, except that the pending
    // play is abandoned so ownership of a still-playing source is restored
    // for EOF advancement.
    let Some(entry_id) = entry_id else {
        PLAYBACK_TRANSITION_TICKETS.abandon_play(ticket);
        return Ok(());
    };

    let _ = run_latest_prepare_and_apply_with_tickets(
        &PLAYBACK_TRANSITION_TICKETS,
        ticket,
        || {
            db.wait_for_track_rows_idle();
            let epoch = db.track_rows_epoch();
            let (track, queue_revision) = {
                let q = queue
                    .0
                    .lock()
                    .map_err(|error| AppError::Other(error.to_string()))?;
                let track = q.entry_track_by_id(entry_id).ok_or_else(|| {
                    AppError::Other(
                        "The selected queue entry is no longer available; playback was not changed"
                            .to_string(),
                    )
                })?;
                (track, q.revision())
            };
            let prepared_source = open_track(&track.file_path).map_err(AppError::Other)?;
            Ok((epoch, queue_revision, track, prepared_source))
        },
        |(epoch, queue_revision, track, _)| {
            if !db.track_rows_epoch_is_stable(*epoch) {
                return false;
            }
            let Ok(q) = queue.0.lock() else {
                return false;
            };
            q.revision() == *queue_revision
                && q.entry_track_by_id(entry_id)
                    .is_some_and(|current| same_preload_identity(&current, track))
        },
        |(_, _, track, prepared_source)| {
            let track_id = track.id.clone();
            let payload = {
                let mut q = queue
                    .0
                    .lock()
                    .map_err(|error| AppError::Other(error.to_string()))?;
                let mut transaction = QueueTransaction::begin(&mut q);
                // Defensive revalidation inside the cursor transaction: the
                // still-current check above already ran under the transition
                // lock, but never enqueue a prepared source for a different
                // entry than the one that was opened.
                let Some(selected) = transaction.queue_mut().jump_to_entry(entry_id).cloned()
                else {
                    return Ok(());
                };
                if !same_preload_identity(&selected, &track) {
                    return Ok(());
                }
                if !commit_prepared_selected_track(player, db, ticket, &selected, prepared_source)?
                {
                    return Ok(());
                }
                let payload = queue_position_payload(transaction.queue());
                transaction.commit();
                payload
            };
            emit_position(&payload);
            record_play(history, &track_id, "play_queue_index");
            Ok(())
        },
    )?;
    Ok(())
}

#[cfg(test)]
mod queue_transaction_tests;

#[cfg(test)]
mod concurrency_tests;
