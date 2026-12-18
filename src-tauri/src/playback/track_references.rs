//! Shared track metadata comparison and live-reference update helpers.

use std::collections::HashMap;

use crate::models::Track;

pub(crate) fn same_track_metadata(left: &Track, right: &Track) -> bool {
    left.title == right.title
        && left.artist == right.artist
        && left.album == right.album
        && left.album_artist == right.album_artist
        && left.genre == right.genre
        && left.year == right.year
        && left.track_number == right.track_number
        && left.disc_number == right.disc_number
        && left.duration_secs == right.duration_secs
        && left.file_path == right.file_path
        && left.file_size == right.file_size
        && left.replaygain_track_gain == right.replaygain_track_gain
        && left.replaygain_track_peak == right.replaygain_track_peak
        && left.normalization_source == right.normalization_source
        && left.file_modified_unix == right.file_modified_unix
        && left.date_added == right.date_added
}

pub(crate) fn track_updates_by_id(tracks: &[Track]) -> HashMap<&str, &Track> {
    let mut updates = HashMap::with_capacity(tracks.len());
    for track in tracks {
        // The first update for an ID wins, as with a linear search.
        updates.entry(track.id.as_str()).or_insert(track);
    }
    updates
}

pub(crate) fn refresh_track_from_updates(
    current: &mut Track,
    updates: &HashMap<&str, &Track>,
) -> bool {
    let Some(updated) = updates.get(current.id.as_str()) else {
        return false;
    };
    if same_track_metadata(current, updated) {
        return false;
    }
    *current = (*updated).clone();
    true
}

pub(crate) fn replace_track_from_map(
    current: &mut Track,
    replacements: &HashMap<String, Track>,
) -> bool {
    let Some(updated) = replacements.get(&current.id) else {
        return false;
    };
    if current.id == updated.id && same_track_metadata(current, updated) {
        return false;
    }
    *current = updated.clone();
    true
}

pub(crate) fn replace_tracks_in_place(
    tracks: &mut [Track],
    replacements: &HashMap<String, Track>,
) -> bool {
    if replacements.is_empty() {
        return false;
    }
    let mut changed = false;
    for current in tracks {
        changed |= replace_track_from_map(current, replacements);
    }
    changed
}
