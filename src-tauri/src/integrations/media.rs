use std::hash::{Hash, Hasher};
use std::sync::Mutex;

use tauri::{AppHandle, Manager};

use crate::ArtworkCache;
use crate::library::database::Database;
use crate::models::Track;

#[derive(Default)]
pub(crate) struct NativeMetadataWorker(Mutex<MetadataQueue<Option<Track>>>);

#[derive(Default)]
struct MetadataQueue<T> {
    generation: u64,
    running: bool,
    pending: Option<(u64, T)>,
}

impl<T> MetadataQueue<T> {
    // At most one job is processing and one (replaceable) request is waiting.
    fn submit(&mut self, metadata: T) -> bool {
        self.generation += 1;
        self.pending = Some((self.generation, metadata));
        !std::mem::replace(&mut self.running, true)
    }

    fn next(&mut self) -> Option<(u64, T)> {
        let request = self.pending.take();
        if request.is_none() {
            self.running = false;
        }
        request
    }

    fn is_current(&self, generation: u64) -> bool {
        self.generation == generation
    }
}

/// Call with the native controls lock held, serializing submissions with
/// the worker's final generation check and metadata publication.
pub(crate) fn queue_metadata(app: &AppHandle, track: Option<Track>) {
    let Some(worker) = app.try_state::<NativeMetadataWorker>() else {
        return;
    };
    if worker.0.lock().unwrap().submit(track) {
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || publish_metadata(&app));
    }
}

fn publish_metadata(app: &AppHandle) {
    let worker = app.state::<NativeMetadataWorker>();
    loop {
        let request = worker.0.lock().unwrap().next();
        let Some((generation, track)) = request else {
            break;
        };
        // DB, tag/artwork reads, image decoding and file writes happen off
        // transport and without holding either the queue or controls lock.
        let cover_url = track
            .as_ref()
            .and_then(|track| native_cover_url(app, track));
        let Some(controls) = app.try_state::<Mutex<souvlaki::MediaControls>>() else {
            continue;
        };
        if let Ok(mut controls) = controls.lock() {
            if !worker.0.lock().unwrap().is_current(generation) {
                continue;
            }
            let metadata = track
                .as_ref()
                .map_or_else(souvlaki::MediaMetadata::default, |track| {
                    souvlaki::MediaMetadata {
                        title: Some(&track.title),
                        artist: Some(&track.artist),
                        album: Some(&track.album),
                        cover_url: cover_url.as_deref(),
                        duration: Some(std::time::Duration::from_secs_f64(
                            track.duration_secs.max(0.0),
                        )),
                    }
                });
            if let Err(error) = controls.set_metadata(metadata) {
                eprintln!("[Viby] Failed to update system media metadata: {error}");
            }
        }
    }
}

fn native_cover_url(app_handle: &AppHandle, track: &Track) -> Option<String> {
    let db = app_handle.state::<Database>();
    let artwork_cache = app_handle.state::<Mutex<ArtworkCache>>();
    let (artwork_bytes, mime_type) =
        crate::commands::library::fetch_raw_artwork(&track.id, &db, &artwork_cache)
            .ok()
            .flatten()?;

    let extension = match mime_type.as_str() {
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => "jpg",
    };

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    track.album.hash(&mut hasher);
    track.album_artist.hash(&mut hasher);
    let file_name = format!("{:x}.{extension}", hasher.finish());

    let dir = app_handle.path().app_data_dir().ok()?.join("mpris-artwork");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(file_name);
    if !path.exists() {
        std::fs::write(&path, artwork_bytes).ok()?;
        prune_artwork_files(&dir, 96, 64 * 1024 * 1024);
    }

    Some(path_to_file_uri(&path))
}

pub(crate) fn prune_artwork_files(dir: &std::path::Path, max_files: usize, max_bytes: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<_> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| {
            let metadata = entry.metadata().ok()?;
            let modified = metadata.modified().ok()?;
            Some((modified, metadata.len(), entry.path()))
        })
        .collect();
    files.sort_unstable_by_key(|(modified, _, _)| *modified);
    let mut total_bytes: u64 = files.iter().map(|(_, len, _)| len).sum();
    let mut remaining_files = files.len();
    for (_, len, path) in files {
        if remaining_files <= max_files && total_bytes <= max_bytes {
            break;
        }
        let _ = std::fs::remove_file(path);
        remaining_files -= 1;
        total_bytes = total_bytes.saturating_sub(len);
    }
}

pub(crate) fn path_to_file_uri(path: &std::path::Path) -> String {
    fn encode_segment(input: &str) -> String {
        let mut out = String::new();
        for byte in input.bytes() {
            let keep = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
            if keep {
                out.push(byte as char);
            } else {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
        out
    }

    let encoded = path
        .components()
        .filter_map(|component| match component {
            std::path::Component::RootDir => None,
            std::path::Component::Normal(part) => Some(encode_segment(&part.to_string_lossy())),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/");
    format!("file:///{encoded}")
}

#[cfg(test)]
mod tests {
    use super::MetadataQueue;

    #[test]
    fn slow_artwork_completion_cannot_publish_after_new_requests_or_clear() {
        let queue = std::sync::Mutex::new(MetadataQueue::default());
        let (started, waiting) = std::sync::mpsc::channel();
        let (resume, paused) = std::sync::mpsc::channel();
        assert!(queue.lock().unwrap().submit(Some("old track")));
        std::thread::scope(|scope| {
            let queue_ref = &queue;
            let worker = scope.spawn(move || {
                let (generation, track) = queue_ref.lock().unwrap().next().unwrap();
                assert_eq!(track, Some("old track"));
                started.send(()).unwrap();
                paused.recv().unwrap();
                let mut queue = queue_ref.lock().unwrap();
                assert!(!queue.is_current(generation));
                let (newest, clear) = queue.next().unwrap();
                assert_eq!(newest, generation + 100);
                assert!(clear.is_none());
                assert!(queue.is_current(newest));
                assert!(queue.next().is_none());
            });
            waiting.recv().unwrap();
            for _ in 0..99 {
                assert!(!queue.lock().unwrap().submit(Some("intermediate track")));
            }
            assert!(!queue.lock().unwrap().submit(None));
            resume.send(()).unwrap();
            worker.join().unwrap();
        });
        assert!(queue.lock().unwrap().submit(None));
    }
}
