use crate::library::{database::Database, play_history::PlayHistoryWriter};
use crate::models::TrackEqOverride;

pub(crate) fn record_play(history: &PlayHistoryWriter, track_id: &str, context: &str) {
    if let Err(error) = history.try_record_play(track_id, context) {
        eprintln!("[PlaybackCommand] Could not queue history for {track_id} ({context}): {error}");
    }
}

pub(crate) fn track_eq_override_for_play(db: &Database, track_id: &str) -> Option<TrackEqOverride> {
    db.cached_track_eq_override(track_id)
}
