use std::hash::{Hash, Hasher};
use std::sync::Mutex;

use tauri::{AppHandle, Manager};

use crate::ArtworkCache;
use crate::library::database::Database;
use crate::models::Track;

#[derive(Default)]
pub(crate) struct NativeMetadataWorker(Mutex<MetadataQueue>);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct MetadataGeneration(u64);

impl MetadataGeneration {
    fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }
}

struct MetadataRequest {
    generation: MetadataGeneration,
    track: Option<Track>,
}

#[derive(Default)]
struct MetadataQueue {
    generation: MetadataGeneration,
    running: bool,
    pending: Option<MetadataRequest>,
}

impl MetadataQueue {
    // At most one job is processing and one (replaceable) request is waiting.
    fn submit(&mut self, track: Option<Track>) -> bool {
        self.generation = self.generation.next();
        self.pending = Some(MetadataRequest {
            generation: self.generation,
            track,
        });
        !std::mem::replace(&mut self.running, true)
    }

    fn next(&mut self) -> Option<MetadataRequest> {
        let request = self.pending.take();
        if request.is_none() {
            self.running = false;
        }
        request
    }

    fn is_current(&self, generation: MetadataGeneration) -> bool {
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
        let Some(MetadataRequest { generation, track }) = request else {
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
        publish_metadata_if_current(&controls, &worker.0, generation, |controls| {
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
        });
    }
}

/// Publishes only if `generation` is still current. Locks controls before the
/// worker queue, matching `queue_metadata`'s lock ordering.
fn publish_metadata_if_current<C>(
    controls: &Mutex<C>,
    worker: &Mutex<MetadataQueue>,
    generation: MetadataGeneration,
    publish: impl FnOnce(&mut C),
) {
    let Ok(mut controls) = controls.lock() else {
        return;
    };
    if !worker.lock().unwrap().is_current(generation) {
        return;
    }
    publish(&mut controls);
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
mod tests;
