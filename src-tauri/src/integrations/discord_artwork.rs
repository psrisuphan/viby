use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError, RwLock},
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_ENTRIES: usize = 1000;
const MAX_CACHE_FILE_BYTES: u64 = 2 * 1024 * 1024;
// Negative hits (confirmed not found) are cached for 30 days so we don't spam
// the iTunes API on every play of a track with no album art on iTunes.
const NOT_FOUND_TTL_SECS: u64 = 30 * 24 * 60 * 60;
const TRANSIENT_FAILURE_TTL_SECS: u64 = 60;
// Bump this when negative entries need one-time invalidation. Positive hits
// remain valid indefinitely.
const NEGATIVE_CACHE_VERSION: u8 = 1;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ArtworkInfo {
    /// 1024×1024 artwork URL (None when the album has no iTunes artwork).
    pub art_url: Option<String>,
    /// iTunes/Apple Music page for the exact track.
    pub track_url: Option<String>,
    /// iTunes/Apple Music page for the album.
    pub collection_url: Option<String>,
    /// iTunes/Apple Music page for the artist.
    pub artist_url: Option<String>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct CacheEntry {
    pub info: Option<ArtworkInfo>,
    pub fetched_at: u64,
    #[serde(default)]
    pub negative_cache_version: u8,
    #[serde(default)]
    pub transient_failure: bool,
}

impl CacheEntry {
    fn is_valid(&self) -> bool {
        if self.info.is_some() {
            return true; // Positive hits never expire
        }
        let now = unix_now();
        let ttl = if self.transient_failure {
            TRANSIENT_FAILURE_TTL_SECS
        } else {
            NOT_FOUND_TTL_SECS
        };
        now.saturating_sub(self.fetched_at) < ttl
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

struct Inner {
    entries: HashMap<String, CacheEntry>,
    // FIFO insertion order for bounded eviction
    order: VecDeque<String>,
    cache_file: PathBuf,
}

impl Inner {
    fn load(cache_file: PathBuf) -> Self {
        let mut entries = read_cache_file(&cache_file)
            .and_then(|s| serde_json::from_str::<HashMap<String, CacheEntry>>(&s).ok())
            .unwrap_or_default();
        // Retry negatives written before failures were distinguished from
        // confirmed empty results. Keep positive artwork hits intact.
        let has_stale_negatives = entries.values().any(|entry| {
            entry.info.is_none() && entry.negative_cache_version != NEGATIVE_CACHE_VERSION
        });
        entries.retain(|_, entry| {
            entry.info.is_some() || entry.negative_cache_version == NEGATIVE_CACHE_VERSION
        });
        if entries.len() > MAX_ENTRIES {
            entries = entries.into_iter().take(MAX_ENTRIES).collect();
        }
        let order: VecDeque<String> = entries.keys().cloned().collect();
        let inner = Self {
            entries,
            order,
            cache_file,
        };
        if has_stale_negatives {
            inner.save();
        }
        inner
    }

    // Returns:
    //   Some(Some(info)) — positive cache hit, use the info
    //   Some(None)       — negative hit still within TTL, skip lookup
    //   None             — not cached or expired TTL, caller must fetch
    fn get(&self, key: &str) -> Option<Option<ArtworkInfo>> {
        let entry = self.entries.get(key)?;
        if !entry.is_valid() {
            return None;
        }
        Some(entry.info.clone())
    }

    fn insert(&mut self, key: String, info: Option<ArtworkInfo>) {
        self.insert_entry(
            key,
            CacheEntry {
                info,
                fetched_at: unix_now(),
                negative_cache_version: NEGATIVE_CACHE_VERSION,
                transient_failure: false,
            },
        );
    }

    fn insert_failure(&mut self, key: String) {
        self.insert_entry(
            key,
            CacheEntry {
                info: None,
                fetched_at: unix_now(),
                negative_cache_version: NEGATIVE_CACHE_VERSION,
                transient_failure: true,
            },
        );
    }

    fn insert_entry(&mut self, key: String, entry: CacheEntry) {
        // Remove existing key from order so we don't leave a dangling entry
        if self.entries.contains_key(&key) {
            self.order.retain(|k| k != &key);
        }
        self.entries.insert(key.clone(), entry);
        self.order.push_back(key);

        // FIFO eviction once over the limit
        while self.order.len() > MAX_ENTRIES {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            }
        }
    }

    fn to_json(&self) -> Option<String> {
        serde_json::to_string(&self.entries).ok()
    }

    fn save(&self) {
        if let Some(json) = self.to_json() {
            write_cache_file(&self.cache_file, &json);
        }
    }
}

fn write_cache_file(path: &Path, json: &str) {
    let _ = std::fs::write(path, json);
}

fn read_cache_file(path: &std::path::Path) -> Option<String> {
    use std::io::Read;

    let file = std::fs::File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_CACHE_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_CACHE_FILE_BYTES {
        return None;
    }
    String::from_utf8(bytes).ok()
}

pub struct DiscordArtworkCache {
    inner: Arc<RwLock<Inner>>,
    // Serializes file writes so a slower snapshot cannot overwrite a newer
    // one, without holding the cache state lock across filesystem I/O.
    save: Mutex<()>,
}

impl DiscordArtworkCache {
    pub fn load(cache_file: PathBuf) -> Self {
        Self {
            inner: Arc::new(RwLock::new(Inner::load(cache_file))),
            save: Mutex::new(()),
        }
    }

    pub fn get(&self, key: &str) -> Option<Option<ArtworkInfo>> {
        self.inner
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
    }

    pub fn insert_and_save(&self, key: String, info: Option<ArtworkInfo>) {
        self.update_and_save(|inner| inner.insert(key, info), write_cache_file);
    }

    pub fn record_failure(&self, key: String) {
        self.update_and_save(|inner| inner.insert_failure(key), write_cache_file);
    }

    fn update_and_save(&self, update: impl FnOnce(&mut Inner), write: impl FnOnce(&Path, &str)) {
        let _save_guard = self.save.lock().unwrap_or_else(PoisonError::into_inner);
        let (cache_file, json) = {
            let mut inner = self.inner.write().unwrap_or_else(PoisonError::into_inner);
            update(&mut inner);
            (inner.cache_file.clone(), inner.to_json())
        };
        if let Some(json) = json {
            write(&cache_file, &json);
        }
    }
}

fn escape_cache_key_field(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '%' => escaped.push_str("%25"),
            '|' => escaped.push_str("%7C"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

/// Normalised cache key: lowercase, trimmed artist + album separated by "||".
/// `%` and `|` are escaped so tag text cannot forge the separator.
pub fn cache_key(artist: &str, album: &str) -> String {
    format!(
        "{}||{}",
        escape_cache_key_field(&artist.trim().to_lowercase()),
        escape_cache_key_field(&album.trim().to_lowercase())
    )
}

#[cfg(test)]
mod tests;

#[derive(Deserialize)]
struct ItunesResponse {
    results: Vec<ItunesResult>,
}

#[derive(Deserialize)]
struct ItunesResult {
    #[serde(rename = "artworkUrl100")]
    artwork_url_100: Option<String>,
    #[serde(rename = "trackViewUrl")]
    track_view_url: Option<String>,
    #[serde(rename = "collectionViewUrl")]
    collection_view_url: Option<String>,
    #[serde(rename = "artistViewUrl")]
    artist_view_url: Option<String>,
}

fn normalize_artwork_url(url: Option<String>) -> Option<String> {
    url.map(|url| url.replace("100x100bb", "1024x1024bb"))
}

fn merge_itunes_results(
    song: Option<ItunesResult>,
    album: Option<ItunesResult>,
) -> Option<ArtworkInfo> {
    let art_url = song
        .as_ref()
        .and_then(|result| result.artwork_url_100.clone())
        .or_else(|| {
            album
                .as_ref()
                .and_then(|result| result.artwork_url_100.clone())
        });
    let track_url = song
        .as_ref()
        .and_then(|result| result.track_view_url.clone())
        .or_else(|| {
            album
                .as_ref()
                .and_then(|result| result.track_view_url.clone())
        });
    let collection_url = song
        .as_ref()
        .and_then(|result| result.collection_view_url.clone())
        .or_else(|| {
            album
                .as_ref()
                .and_then(|result| result.collection_view_url.clone())
        });
    let artist_url = song
        .as_ref()
        .and_then(|result| result.artist_view_url.clone())
        .or_else(|| {
            album
                .as_ref()
                .and_then(|result| result.artist_view_url.clone())
        });

    let info = ArtworkInfo {
        art_url: normalize_artwork_url(art_url),
        track_url,
        collection_url,
        artist_url,
    };
    info.art_url.is_some().then_some(info)
}

#[derive(Debug, thiserror::Error)]
pub enum ArtworkFetchError {
    #[error("iTunes artwork lookup failed")]
    Failed,
    #[error("iTunes artwork lookup no longer authorized")]
    Cancelled,
}

async fn search_itunes(
    client: &reqwest::Client,
    term: &str,
    entity: &str,
) -> Result<Option<ItunesResult>, ArtworkFetchError> {
    let resp = client
        .get("https://itunes.apple.com/search")
        .query(&[("term", term), ("entity", entity), ("limit", "1")])
        .send()
        .await
        .map_err(|_| ArtworkFetchError::Failed)?;

    if !resp.status().is_success() {
        return Err(ArtworkFetchError::Failed);
    }

    Ok(resp
        .json::<ItunesResponse>()
        .await
        .map_err(|_| ArtworkFetchError::Failed)?
        .results
        .into_iter()
        .next())
}

/// Queries the iTunes Search API for the track, then the album if needed.
/// `Ok(None)` is a confirmed no-artwork result; `Err` is transient and
/// must not be persisted as a negative cache hit.
pub async fn fetch_itunes_info(
    artist: &str,
    album: &str,
    is_authorized: impl Fn() -> bool,
) -> Result<Option<ArtworkInfo>, ArtworkFetchError> {
    if artist.is_empty() && album.is_empty() {
        return Ok(None);
    }

    let term = format!("{} {}", artist.trim(), album.trim());
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .map_err(|_| ArtworkFetchError::Failed)?;

    fetch_itunes_attempts(!album.trim().is_empty(), is_authorized, |entity| {
        search_itunes(&client, &term, entity)
    })
    .await
}

async fn fetch_itunes_attempts<F>(
    has_album: bool,
    is_authorized: impl Fn() -> bool,
    mut search: impl FnMut(&'static str) -> F,
) -> Result<Option<ArtworkInfo>, ArtworkFetchError>
where
    F: Future<Output = Result<Option<ItunesResult>, ArtworkFetchError>>,
{
    if !is_authorized() {
        return Err(ArtworkFetchError::Cancelled);
    }
    let song = search("song").await?;
    let song_has_artwork = song
        .as_ref()
        .and_then(|result| result.artwork_url_100.as_ref())
        .is_some();
    let album_result = if song_has_artwork || !has_album {
        None
    } else {
        if !is_authorized() {
            return Err(ArtworkFetchError::Cancelled);
        }
        search("album").await?
    };

    Ok(merge_itunes_results(song, album_result))
}

#[cfg(test)]
mod itunes_tests;
