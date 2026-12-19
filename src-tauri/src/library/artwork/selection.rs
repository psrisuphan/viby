//! Artwork source selection: shared cache keys, album/artist fallback
//! candidates, and bounded reads of embedded or folder artwork.

use std::collections::HashSet;
use std::path::Path;

use crate::error::AppError;
use crate::library::database::Database;
use crate::library::metadata;
use crate::models::Track;

fn has_shared_album_artwork_key(track: &Track) -> bool {
    let album = track.album.trim();
    let artist = track.album_artist.trim();
    !album.is_empty()
        && !artist.is_empty()
        && !album.eq_ignore_ascii_case("Unknown Album")
        && !artist.eq_ignore_ascii_case("Unknown Artist")
}

fn has_shared_artist_artwork_key(track: &Track) -> bool {
    let artist = track.artist.trim();
    !artist.is_empty() && !artist.eq_ignore_ascii_case("Unknown Artist")
}

pub(crate) fn artwork_source_key(track: &Track) -> String {
    if !has_shared_album_artwork_key(track) {
        return format!("track:{}", track.id);
    }
    // Length-prefix the first field so arbitrary tag text cannot collide.
    format!(
        "album:{}:{}{}",
        track.album.len(),
        track.album,
        track.album_artist
    )
}

/// Tracks to inspect when the representative track has no artwork. Same-album
/// tracks come first, then other tracks by the same artist so artist cards can
/// still find artwork when the representative's album has none.
pub(crate) fn artwork_fallback_candidates(
    db: &Database,
    track: &Track,
) -> Result<Vec<Track>, AppError> {
    let mut candidates = Vec::new();
    let mut seen = HashSet::from([track.id.clone()]);
    if has_shared_album_artwork_key(track) {
        let album_tracks = db
            .get_tracks_by_album_and_artist(&track.album, &track.album_artist)
            .map_err(AppError::from)?;
        for candidate in album_tracks {
            if seen.insert(candidate.id.clone()) {
                candidates.push(candidate);
            }
        }
    }
    if has_shared_artist_artwork_key(track) {
        let artist_tracks = db
            .get_tracks_by_artist(&track.artist)
            .map_err(AppError::from)?;
        for candidate in artist_tracks {
            if seen.insert(candidate.id.clone()) {
                candidates.push(candidate);
            }
        }
    }
    Ok(candidates)
}

pub(crate) fn resolve_artwork_source(
    track: &Track,
    candidates: &[Track],
    read_source: impl Fn(&str) -> Result<Option<Vec<u8>>, AppError>,
) -> Result<Option<Vec<u8>>, AppError> {
    if let Some(bytes) = read_source(&track.file_path)? {
        return Ok(Some(bytes));
    }
    let mut first_error = None;
    for candidate in candidates {
        if candidate.id == track.id || candidate.file_path == track.file_path {
            continue;
        }
        match read_source(&candidate.file_path) {
            Ok(Some(bytes)) => return Ok(Some(bytes)),
            Ok(None) => {}
            Err(error) => {
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(None),
    }
}

pub(crate) fn read_artwork_source(file_path: &str) -> Result<Option<Vec<u8>>, AppError> {
    let tags = metadata::extract_metadata(file_path)
        .map_err(|_| AppError::Other("Could not read artwork metadata".into()))?;
    if tags.artwork.is_some() {
        return Ok(tags.artwork);
    }

    let Some(parent) = Path::new(file_path).parent() else {
        return Ok(None);
    };
    let common_names = [
        "cover.jpg",
        "cover.jpeg",
        "cover.png",
        "folder.jpg",
        "folder.jpeg",
        "folder.png",
        "front.jpg",
        "front.jpeg",
        "front.png",
        "artwork.jpg",
        "artwork.jpeg",
        "artwork.png",
    ];
    let mut read_error = None;
    for entry in std::fs::read_dir(parent)? {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                read_error = Some(err);
                continue;
            }
        };
        let name = entry.file_name();
        if !name.to_str().is_some_and(|name| {
            common_names
                .iter()
                .any(|cover| name.eq_ignore_ascii_case(cover))
        }) {
            continue;
        }
        match entry.file_type() {
            Ok(kind) if kind.is_file() => match read_bounded_artwork(&entry.path()) {
                Ok(bytes) => return Ok(Some(bytes)),
                Err(err) => read_error = Some(err),
            },
            Ok(_) => {}
            Err(err) => read_error = Some(err),
        }
    }
    match read_error {
        Some(err) => Err(err.into()),
        None => Ok(None),
    }
}

pub(crate) fn read_bounded_artwork(path: &std::path::Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;

    let file = std::fs::File::open(path)?;
    if file.metadata()?.len() > metadata::MAX_ARTWORK_BYTES as u64 {
        return Err(std::io::Error::other("artwork exceeds size limit"));
    }
    let mut bytes = Vec::new();
    file.take(metadata::MAX_ARTWORK_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > metadata::MAX_ARTWORK_BYTES {
        return Err(std::io::Error::other("artwork exceeds size limit"));
    }
    Ok(bytes)
}
