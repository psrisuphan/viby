//! Artwork service: cache-aware fetch used by the `viby-artwork` protocol,
//! the track-artwork IPC command (Windows webview path) and native media
//! metadata. Adapters own transport/encoding; selection, decoding and
//! resizing live here and in `selection`/`resize`.

use std::sync::Mutex;

use crate::ArtworkCache;
use crate::error::AppError;
use crate::library::database::Database;

use super::resize::resize_artwork;
use super::selection::{
    artwork_fallback_candidates, artwork_source_key, read_artwork_source, resolve_artwork_source,
};

/// Get validated original artwork for consumers that do not need a thumbnail.
pub fn fetch_raw_artwork(
    track_id: &str,
    db: &Database,
    artwork_cache: &Mutex<ArtworkCache>,
) -> Result<Option<(Vec<u8>, String)>, AppError> {
    fetch_artwork(track_id, None, db, artwork_cache)
}

pub fn fetch_sized_artwork(
    track_id: &str,
    size: u32,
    db: &Database,
    artwork_cache: &Mutex<ArtworkCache>,
) -> Result<Option<(Vec<u8>, String)>, AppError> {
    fetch_artwork(track_id, Some(size), db, artwork_cache)
}

fn fetch_artwork(
    track_id: &str,
    size: Option<u32>,
    db: &Database,
    artwork_cache: &Mutex<ArtworkCache>,
) -> Result<Option<(Vec<u8>, String)>, AppError> {
    // Capture before looking up the track so a pre-clear DB snapshot cannot
    // populate the post-clear cache.
    let epoch = artwork_cache.lock().ok().map(|cache| cache.epoch());
    let Some(track) = db.get_track(track_id).map_err(AppError::from)? else {
        return Ok(None);
    };
    let source_key = artwork_source_key(&track);
    let raw_key = format!("raw:{source_key}");
    let sized_key = size.map(|size| format!("sized:{size}:{source_key}"));
    let cached_raw = if let Ok(cache) = artwork_cache.lock()
        && Some(cache.epoch()) == epoch
    {
        if let Some(hit) = cache.get(sized_key.as_deref().unwrap_or(&raw_key)) {
            return Ok(Some(hit));
        }
        sized_key.as_ref().and_then(|_| cache.get(&raw_key))
    } else {
        None
    };
    let (bytes, cache_raw) = match cached_raw {
        Some((bytes, _)) => (bytes, false),
        None => {
            let candidates = artwork_fallback_candidates(db, &track)?;
            let Some(bytes) = resolve_artwork_source(&track, &candidates, read_artwork_source)?
            else {
                return Ok(None);
            };
            (bytes, true)
        }
    };

    let (resized, mime) = resize_artwork(&bytes, size)?;
    if let Some(epoch) = epoch
        && let Ok(mut cache) = artwork_cache.lock()
        && epoch == cache.epoch()
    {
        if cache_raw {
            cache.insert_if_current(epoch, raw_key, (bytes.clone(), mime.clone()));
        }
        if let Some(sized_key) = sized_key {
            let payload = resized.as_ref().unwrap_or(&bytes);
            cache.insert_if_current(epoch, sized_key, (payload.clone(), mime.clone()));
        }
    }
    Ok(Some((resized.unwrap_or(bytes), mime)))
}
