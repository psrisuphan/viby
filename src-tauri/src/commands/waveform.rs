use crate::audio::{
    decoder,
    waveform::{VERSION, Waveform, analyze},
};
use crate::library::{database::Database, metadata::FileFingerprint};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use tauri::State;
use tokio::sync::Semaphore;

#[derive(Clone)]
pub(crate) struct WaveformCache {
    path: PathBuf,
    epoch: Arc<AtomicU64>,
    writes: Arc<Mutex<()>>,
    current: Arc<Semaphore>,
    thumbnails: Arc<Semaphore>,
}

impl WaveformCache {
    pub(crate) fn new(dir: &Path) -> Self {
        Self {
            path: dir.join("waveforms.db"),
            epoch: Arc::default(),
            writes: Arc::default(),
            current: Arc::new(Semaphore::new(1)),
            thumbnails: Arc::new(Semaphore::new(1)),
        }
    }

    fn open(&self) -> Result<Connection, String> {
        let db = Connection::open(&self.path).map_err(|e| e.to_string())?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS waveforms (
            id TEXT PRIMARY KEY, version INTEGER, size INTEGER, modified INTEGER,
            window_ms INTEGER, peaks BLOB, levels BLOB
        )",
        )
        .map_err(|e| e.to_string())?;
        Ok(db)
    }

    fn get(&self, db: &Database, id: &str, epoch: u64) -> Result<Waveform, String> {
        let cancelled = || self.epoch.load(Ordering::Acquire) != epoch;
        if cancelled() {
            return Err("Waveform cancelled".into());
        }
        let track = db
            .get_track(id)
            .map_err(|e| e.to_string())?
            .ok_or("Unknown track")?;
        let path = Path::new(&track.file_path);
        let fingerprint = FileFingerprint::for_path(path);
        let modified = fingerprint
            .file_modified_unix_ns
            .ok_or("File unavailable")?;
        let size = fingerprint.file_size;
        let cache = self.open()?;
        let saved = cache
            .query_row(
                "SELECT window_ms,peaks,levels FROM waveforms
             WHERE id=?1 AND version=?2 AND size=?3 AND modified=?4
               AND length(peaks) BETWEEN 1 AND 131072 AND length(levels)=3*length(peaks)
               AND window_ms BETWEEN 50 AND 5000",
                params![id, VERSION, size, modified],
                |row| {
                    Ok(Waveform {
                        window_ms: row.get(0)?,
                        peaks: row.get(1)?,
                        levels: row.get(2)?,
                    })
                },
            )
            .optional()
            .map_err(|e| e.to_string())?;
        if let Some(saved) = saved {
            return Ok(saved);
        }
        let waveform = analyze(
            decoder::open_track(&track.file_path)?,
            track.duration_secs,
            cancelled,
        )?;
        if FileFingerprint::for_path(path) != fingerprint {
            return Err("File changed during analysis".into());
        }
        // Serialize only the final commit with clear. A stale job cannot refill the cache.
        let _guard = self
            .writes
            .lock()
            .map_err(|_| "Waveform cache unavailable")?;
        if cancelled() {
            return Err("Waveform cancelled".into());
        }
        cache
            .execute(
                "INSERT OR REPLACE INTO waveforms (id,version,size,modified,window_ms,peaks,levels)
                       VALUES (?1,?2,?3,?4,?5,?6,?7)",
                params![
                    id,
                    VERSION,
                    size,
                    modified,
                    waveform.window_ms,
                    waveform.peaks,
                    waveform.levels
                ],
            )
            .map_err(|e| e.to_string())?;
        Ok(waveform)
    }

    fn clear(&self) -> Result<(), String> {
        let _guard = self
            .writes
            .lock()
            .map_err(|_| "Waveform cache unavailable")?;
        self.epoch.fetch_add(1, Ordering::AcqRel);
        self.open()?
            .execute_batch("DELETE FROM waveforms; VACUUM;")
            .map_err(|e| e.to_string())
    }
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn get_waveform(
    db: State<'_, Database>,
    cache: State<'_, WaveformCache>,
    track_id: String,
    thumbnail: bool,
) -> Result<Waveform, String> {
    let cache = cache.inner().clone();
    let db = db.inner().clone();
    let epoch = cache.epoch.load(Ordering::Acquire);
    // Reserve a separate slot for playback so scrolling never queues ahead of it.
    let lane = if thumbnail {
        &cache.thumbnails
    } else {
        &cache.current
    };
    let permit = lane
        .clone()
        .acquire_owned()
        .await
        .map_err(|e| e.to_string())?;
    super::worker::run_blocking("Waveform", move || {
        let _permit = permit;
        let waveform = cache.get(&db, &track_id, epoch)?;
        Ok(if thumbnail {
            waveform.thumbnail()
        } else {
            waveform
        })
    })
    .await?
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn clear_waveform_cache(cache: State<'_, WaveformCache>) -> Result<(), String> {
    let cache = cache.inner().clone();
    super::worker::run_blocking("Clear waveform cache", move || cache.clear()).await?
}

#[cfg(test)]
mod tests;
