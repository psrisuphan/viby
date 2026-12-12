use crate::library::{database::Database, play_history::PlayHistoryWriter};
use crate::models::TrackEqOverride;

pub(crate) fn record_play(history: &PlayHistoryWriter, track_id: &str, context: &str) {
    if let Err(error) = history.try_record_play(track_id, context) {
        eprintln!("[PlaybackCommand] Could not queue history for {track_id} ({context}): {error}");
    }
}

pub(crate) fn playback_debug_enabled() -> bool {
    std::env::var("VIBY_PLAYBACK_DEBUG")
        .map(|value| matches!(value.as_str(), "1" | "true" | "TRUE" | "yes" | "on"))
        .unwrap_or(false)
}

pub(crate) fn track_eq_override_for_play(db: &Database, track_id: &str) -> Option<TrackEqOverride> {
    db.get_track_eq_override(track_id).ok().flatten()
}
