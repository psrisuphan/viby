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
// Version every entry. Legacy searches could permanently cache an unrelated song.
const CACHE_VERSION: u8 = 2;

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
    pub cache_version: u8,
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
        // Entries from the song-first lookup lack cache_version and default to zero.
        let loaded_count = entries.len();
        entries.retain(|_, entry| entry.cache_version == CACHE_VERSION);
        if entries.len() > MAX_ENTRIES {
            entries = entries.into_iter().take(MAX_ENTRIES).collect();
        }
        let order: VecDeque<String> = entries.keys().cloned().collect();
        let inner = Self {
            entries,
            order,
            cache_file,
        };
        if inner.entries.len() != loaded_count {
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
                cache_version: CACHE_VERSION,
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
                cache_version: CACHE_VERSION,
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

/// Keep results specific to both artist credits and the requested storefront.
/// Escape separators so arbitrary tag text cannot collide with another album.
fn cache_key(artist: &str, album_artist: &str, album: &str, country: &str) -> String {
    [artist, album_artist, album, country]
        .map(|field| escape_cache_key_field(&field.trim().to_lowercase()))
        .join("||")
}

#[cfg(test)]
mod tests;

mod region;

#[derive(Deserialize)]
struct ItunesResponse {
    results: Vec<ItunesResult>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ItunesResult {
    artist_name: Option<String>,
    collection_name: Option<String>,
    artwork_url100: Option<String>,
    collection_view_url: Option<String>,
    artist_view_url: Option<String>,
}

fn normalized(value: &str) -> String {
    use icu_normalizer::ComposingNormalizer;
    use icu_properties::{
        CodePointMapData,
        props::{GeneralCategory, GeneralCategoryGroup},
    };
    let categories = CodePointMapData::<GeneralCategory>::new();
    // Preserve combining marks, including Thai vowels and tones.
    ComposingNormalizer::new_nfc()
        .normalize(&value.to_lowercase())
        .chars()
        .filter(|&c| {
            !c.is_whitespace() && !GeneralCategoryGroup::Punctuation.contains(categories.get(c))
        })
        .collect()
}

fn album_name(value: &str) -> String {
    let value = value.trim();
    let base = value.rsplit_once(" -").and_then(|(name, suffix)| {
        let suffix = suffix.trim();
        (suffix.eq_ignore_ascii_case("single") || suffix.eq_ignore_ascii_case("ep")).then_some(name)
    });
    normalized(base.unwrap_or(value))
}

pub struct AlbumLookup {
    country: String,
    term: String,
    artists: [Option<String>; 2],
    album: String,
    pub key: String,
}

impl AlbumLookup {
    pub fn for_track(track: &crate::models::Track) -> Option<Self> {
        Self::new(
            &track.artist,
            &track.album_artist,
            &track.album,
            region::storefront(),
        )
    }

    fn new(artist: &str, album_artist: &str, album: &str, country: String) -> Option<Self> {
        let credits = [album_artist, artist];
        let artists = credits.map(|credit| {
            let name = normalized(credit);
            (!matches!(name.as_str(), "" | "unknown" | "unknownartist")).then_some(name)
        });
        let index = artists.iter().position(Option::is_some)?;
        let title = album_name(album);
        if matches!(title.as_str(), "" | "unknown" | "unknownalbum") {
            return None;
        }
        let credit = credits[index].trim();
        Some(Self {
            key: cache_key(artist, album_artist, album, &country),
            term: format!("{credit} {}", album.trim()),
            artists,
            album: title,
            country,
        })
    }

    fn select(&self, response: ItunesResponse) -> Option<ArtworkInfo> {
        // A compilation may share its title with a track artist's own release.
        // Prefer the album credit, preserving Apple's ordering within each credit.
        let (_, art, result) = response
            .results
            .into_iter()
            .filter_map(|mut result| {
                let artist = normalized(result.artist_name.as_deref()?);
                let rank = self
                    .artists
                    .iter()
                    .position(|name| name.as_ref() == Some(&artist))?;
                if album_name(result.collection_name.as_deref()?) != self.album {
                    return None;
                }
                let art = result
                    .artwork_url100
                    .take()
                    .filter(|url| !url.trim().is_empty())?;
                Some((rank, art, result))
            })
            .min_by_key(|(rank, _, _)| *rank)?;
        Some(ArtworkInfo {
            art_url: Some(art.replace("100x100bb", "1024x1024bb")),
            track_url: None,
            collection_url: result.collection_view_url,
            artist_url: result.artist_view_url,
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ArtworkFetchError {
    #[error("iTunes artwork lookup failed")]
    Failed,
    #[error("iTunes artwork lookup no longer authorized")]
    Cancelled,
}

fn album_request(client: &reqwest::Client, term: &str, country: &str) -> reqwest::RequestBuilder {
    client.get("https://itunes.apple.com/search").query(&[
        ("term", term),
        ("entity", "album"),
        ("limit", "25"),
        ("country", country),
    ])
}

pub async fn fetch_itunes_info(
    lookup: &AlbumLookup,
    is_authorized: impl Fn() -> bool,
) -> Result<Option<ArtworkInfo>, ArtworkFetchError> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .map_err(|_| ArtworkFetchError::Failed)?;

    fetch_itunes_attempts(lookup, is_authorized, |country| {
        let request = album_request(&client, &lookup.term, country);
        async move {
            request
                .send()
                .await
                .and_then(reqwest::Response::error_for_status)
                .map_err(|_| ArtworkFetchError::Failed)?
                .json::<ItunesResponse>()
                .await
                .map_err(|_| ArtworkFetchError::Failed)
        }
    })
    .await
}

async fn fetch_itunes_attempts<'a, F>(
    lookup: &'a AlbumLookup,
    is_authorized: impl Fn() -> bool,
    mut search: impl FnMut(&'a str) -> F,
) -> Result<Option<ArtworkInfo>, ArtworkFetchError>
where
    F: Future<Output = Result<ItunesResponse, ArtworkFetchError>>,
{
    let local = lookup.country.as_str();
    let fallback = (local != "US").then_some("US");
    let mut failed = false;
    for country in std::iter::once(local).chain(fallback) {
        if !is_authorized() {
            return Err(ArtworkFetchError::Cancelled);
        }
        match search(country).await {
            Ok(response) => {
                if let Some(info) = lookup.select(response) {
                    return Ok(Some(info));
                }
            }
            Err(ArtworkFetchError::Failed) => failed = true,
            Err(ArtworkFetchError::Cancelled) => return Err(ArtworkFetchError::Cancelled),
        }
    }
    // Only a complete search can justify caching a miss for 30 days.
    if failed {
        Err(ArtworkFetchError::Failed)
    } else {
        Ok(None)
    }
}

#[cfg(test)]
mod itunes_tests;
