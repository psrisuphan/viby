use crate::audio::player::AudioPlayer;
use crate::library::database::Database;
use crate::playback::{advance, queue::QueueState, transition::request_playback_transition};
use tauri::{AppHandle, Manager};

pub(super) enum Direction {
    Next,
    Previous,
}

pub(super) fn toggle(player: &AudioPlayer) {
    if player.is_playing() {
        player.pause();
    } else {
        player.resume();
    }
}

/// Tray, media keys and second-instance CLI actions are user-initiated.
pub(super) fn navigate(app: &AppHandle, direction: Direction) {
    let player = app.state::<AudioPlayer>();
    let queue = app.state::<QueueState>();
    let db = app.state::<Database>();
    let ticket = request_playback_transition();
    let result = match direction {
        Direction::Next => advance::advance_to_next(app, true, &player, &queue, &db, ticket),
        Direction::Previous => {
            advance::previous_track(app, Some(true), &player, &queue, &db, ticket)
        }
    };
    if result.is_err() {
        eprintln!("[Viby] Native track navigation failed");
    }
}
