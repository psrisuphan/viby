use tauri::State;

use crate::error::AppError;
use crate::library::database::{Database, normalize_playlist_name};
use crate::models::{Playlist, PlaylistEntry};

#[tauri::command]
#[specta::specta]
pub async fn create_playlist(name: String, db: State<'_, Database>) -> Result<Playlist, AppError> {
    let name = normalize_playlist_name(&name).map_err(AppError::Other)?;
    let db = db.inner().clone();
    let now = crate::utils::current_timestamp();
    let playlist = Playlist {
        id: uuid::Uuid::new_v4().to_string(),
        name,
        track_count: 0,
        created_at: now.clone(),
        updated_at: now,
    };
    super::worker::run_blocking_app("Create playlist", move || {
        db.create_playlist_checked(&playlist)
            .map_err(AppError::Other)?;
        Ok(playlist)
    })
    .await?
}

#[tauri::command]
#[specta::specta]
pub async fn delete_playlist(id: String, db: State<'_, Database>) -> Result<(), AppError> {
    let db = db.inner().clone();
    super::worker::run_blocking_app("Delete playlist", move || {
        db.delete_playlist(&id).map_err(AppError::from)
    })
    .await?
}

#[tauri::command]
#[specta::specta]
pub async fn rename_playlist(
    id: String,
    name: String,
    db: State<'_, Database>,
) -> Result<(), AppError> {
    let name = normalize_playlist_name(&name).map_err(AppError::Other)?;
    let db = db.inner().clone();
    super::worker::run_blocking_app("Rename playlist", move || {
        db.rename_playlist_checked(&id, &name)
            .map_err(AppError::Other)
    })
    .await?
}

#[tauri::command]
#[specta::specta]
pub async fn get_playlists(db: State<'_, Database>) -> Result<Vec<Playlist>, AppError> {
    let db = db.inner().clone();
    super::worker::run_blocking_app("Load playlists", move || {
        db.get_playlists().map_err(AppError::from)
    })
    .await?
}

#[tauri::command]
#[specta::specta]
pub async fn get_playlist_tracks(
    playlist_id: String,
    db: State<'_, Database>,
) -> Result<Vec<PlaylistEntry>, AppError> {
    let db = db.inner().clone();
    super::worker::run_blocking_app("Load playlist tracks", move || {
        db.get_playlist_entries(&playlist_id)
            .map_err(AppError::from)
    })
    .await?
}

#[tauri::command]
#[specta::specta]
pub async fn add_to_playlist(
    playlist_id: String,
    track_ids: Vec<String>,
    db: State<'_, Database>,
) -> Result<(), AppError> {
    let db = db.inner().clone();
    super::worker::run_blocking_app("Add to playlist", move || {
        db.add_tracks_to_playlist(&playlist_id, &track_ids)
            .map_err(AppError::from)
    })
    .await?
}

#[tauri::command]
#[specta::specta]
pub async fn remove_from_playlist(
    playlist_id: String,
    entry_id: String,
    db: State<'_, Database>,
) -> Result<(), AppError> {
    let db = db.inner().clone();
    super::worker::run_blocking_app("Remove from playlist", move || {
        db.remove_playlist_entry(&playlist_id, &entry_id)
            .map_err(AppError::from)
    })
    .await?
}

#[tauri::command]
#[specta::specta]
pub async fn reorder_playlist(
    playlist_id: String,
    entry_ids: Vec<String>,
    db: State<'_, Database>,
) -> Result<(), AppError> {
    let db = db.inner().clone();
    super::worker::run_blocking_app("Reorder playlist", move || {
        db.reorder_playlist(&playlist_id, &entry_ids)
            .map_err(AppError::from)
    })
    .await?
}
