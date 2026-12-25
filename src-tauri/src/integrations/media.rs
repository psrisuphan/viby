use std::hash::{Hash, Hasher};
use std::sync::Mutex;

use tauri::{AppHandle, Manager};

use crate::ArtworkCache;
use crate::audio::player::{AudioPlayer, media_playback_for};
use crate::library::database::Database;
use crate::models::{PlaybackState, Track};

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
    if worker
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .submit(track)
    {
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || publish_metadata(&app));
    }
}

/// Republishes the loaded track after its cover or tags may have changed.
pub(crate) fn refresh_current_metadata(app: &AppHandle) {
    let (Some(controls), Some(player)) = (
        app.try_state::<Mutex<souvlaki::MediaControls>>(),
        app.try_state::<AudioPlayer>(),
    ) else {
        return;
    };
    submit_current_track(
        &controls,
        || player.get_state().current_track,
        |track| queue_metadata(app, Some(track)),
    );
}

/// Reads the current track only after locking controls. The player changes its
/// track before submitting it under the same lock, so a track that replaces the
/// one read here is always submitted later and wins.
pub(crate) fn submit_current_track<C>(
    controls: &Mutex<C>,
    current_track: impl FnOnce() -> Option<Track>,
    submit: impl FnOnce(Track),
) {
    let _controls = controls
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(track) = current_track() {
        submit(track);
    }
}

fn publish_metadata(app: &AppHandle) {
    let worker = app.state::<NativeMetadataWorker>();
    loop {
        let request = worker
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .next();
        let Some(MetadataRequest { generation, track }) = request else {
            break;
        };
        // DB, tag/artwork reads, image decoding and file writes happen off
        // transport and without holding either the queue or controls lock.
        let track = track.map(|track| latest_track_row(&app.state::<Database>(), track));
        let cover_url = track
            .as_ref()
            .and_then(|track| native_cover_url(app, track));
        let Some(controls) = app.try_state::<Mutex<souvlaki::MediaControls>>() else {
            continue;
        };
        publish_metadata_if_current(&controls, &worker.0, generation, |controls| {
            apply_metadata(
                controls,
                track.as_ref(),
                |controls| set_track_metadata(controls, track.as_ref(), cover_url.as_deref()),
                || {
                    app.try_state::<AudioPlayer>()
                        .map(|player| player.get_state())
                },
                |controls, playback| {
                    if let Err(error) = controls.set_playback(playback) {
                        eprintln!("[Viby] Failed to restore system media playback state: {error}");
                    }
                },
            );
        });
    }
}

/// The player's copy of a track can predate the scan that requested a refresh.
/// A track without a library row keeps the submitted values.
fn latest_track_row(db: &Database, track: Track) -> Track {
    db.get_track(&track.id).ok().flatten().unwrap_or(track)
}

fn set_track_metadata(
    controls: &mut souvlaki::MediaControls,
    track: Option<&Track>,
    cover_url: Option<&str>,
) {
    let metadata = track.map_or_else(souvlaki::MediaMetadata::default, |track| {
        souvlaki::MediaMetadata {
            title: Some(&track.title),
            artist: Some(&track.artist),
            album: Some(&track.album),
            cover_url,
            duration: Some(std::time::Duration::from_secs_f64(
                track.duration_secs.max(0.0),
            )),
        }
    });
    if let Err(error) = controls.set_metadata(metadata) {
        eprintln!("[Viby] Failed to update system media metadata: {error}");
    }
}

/// Sets the metadata, then the playback state. On macOS new metadata drops the
/// elapsed time, and no progress update would restore it while paused. The state
/// is skipped if the player has moved on, since that track publishes its own.
fn apply_metadata<C>(
    controls: &mut C,
    track: Option<&Track>,
    set_metadata: impl FnOnce(&mut C),
    playback_state: impl FnOnce() -> Option<PlaybackState>,
    set_playback: impl FnOnce(&mut C, souvlaki::MediaPlayback),
) {
    set_metadata(controls);
    let Some(track) = track else {
        return;
    };
    if let Some(state) = playback_state()
        && state
            .current_track
            .is_some_and(|current| current.id == track.id)
    {
        set_playback(
            controls,
            media_playback_for(state.is_playing, true, state.position_secs),
        );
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
    let mut controls = controls
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !worker
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .is_current(generation)
    {
        return;
    }
    publish(&mut controls);
}

fn native_cover_url(app_handle: &AppHandle, track: &Track) -> Option<String> {
    let db = app_handle.state::<Database>();
    let artwork_cache = app_handle.state::<Mutex<ArtworkCache>>();
    let (artwork_bytes, mime_type) =
        crate::library::artwork::fetch_raw_artwork(&track.id, &db, &artwork_cache)
            .ok()
            .flatten()?;

    let extension = match mime_type.as_str() {
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => "jpg",
    };

    let dir = app_handle.path().app_data_dir().ok()?.join("mpris-artwork");
    let path = store_artwork_file(&dir, &artwork_bytes, extension).ok()?;
    Some(path_to_file_uri(&path))
}

/// Stores a cover under a name derived from its content, so that a changed cover
/// gets a new URL and identical covers share one file.
fn store_artwork_file(
    dir: &std::path::Path,
    bytes: &[u8],
    extension: &str,
) -> std::io::Result<std::path::PathBuf> {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    let path = dir.join(format!("{:x}.{extension}", hasher.finish()));
    if std::fs::metadata(&path).is_ok_and(|file| file.len() == bytes.len() as u64) {
        return Ok(path);
    }

    std::fs::create_dir_all(dir)?;
    // Rename into place so an interrupted write never leaves a truncated cover
    // under its final name. Only the single metadata worker writes here, so one
    // fixed temporary name is enough.
    let temporary = dir.join("cover.tmp");
    let written =
        std::fs::write(&temporary, bytes).and_then(|()| std::fs::rename(&temporary, &path));
    if let Err(error) = written {
        let _ = std::fs::remove_file(&temporary);
        return Err(error);
    }
    prune_artwork_files(dir, &path, 96, 64 * 1024 * 1024);
    Ok(path)
}

/// Deletes the oldest files until both limits are met, never deleting `keep`.
pub(crate) fn prune_artwork_files(
    dir: &std::path::Path,
    keep: &std::path::Path,
    max_files: usize,
    max_bytes: u64,
) {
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
        if path == keep {
            continue;
        }
        let _ = std::fs::remove_file(path);
        remaining_files -= 1;
        total_bytes = total_bytes.saturating_sub(len);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum FileUriPrefix {
    Drive(u8),
    Unc { server: String, share: String },
}

fn encode_uri_segment(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for &byte in input.as_bytes() {
        let keep = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if keep {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0F) as usize] as char);
        }
    }
    out
}

fn build_file_uri(prefix: Option<FileUriPrefix>, segments: &[String]) -> String {
    let encoded = segments
        .iter()
        .map(|segment| encode_uri_segment(segment))
        .collect::<Vec<_>>()
        .join("/");
    match prefix {
        None => format!("file:///{encoded}"),
        Some(FileUriPrefix::Drive(drive)) => {
            format!("file:///{drive}:/{encoded}", drive = char::from(drive))
        }
        Some(FileUriPrefix::Unc { server, share }) => format!(
            "file://{}/{}/{encoded}",
            encode_uri_segment(&server),
            encode_uri_segment(&share)
        ),
    }
}

pub(crate) fn path_to_file_uri(path: &std::path::Path) -> String {
    let mut prefix = None;
    let mut segments = Vec::new();
    for component in path.components() {
        match component {
            std::path::Component::Prefix(prefix_component) => match prefix_component.kind() {
                std::path::Prefix::Disk(drive) | std::path::Prefix::VerbatimDisk(drive) => {
                    prefix = Some(FileUriPrefix::Drive(drive));
                }
                std::path::Prefix::UNC(server, share)
                | std::path::Prefix::VerbatimUNC(server, share) => {
                    prefix = Some(FileUriPrefix::Unc {
                        server: server.to_string_lossy().into_owned(),
                        share: share.to_string_lossy().into_owned(),
                    });
                }
                _ => {}
            },
            std::path::Component::Normal(part) => {
                segments.push(part.to_string_lossy().into_owned());
            }
            std::path::Component::RootDir
            | std::path::Component::CurDir
            | std::path::Component::ParentDir => {}
        }
    }
    build_file_uri(prefix, &segments)
}

#[cfg(test)]
mod tests;
