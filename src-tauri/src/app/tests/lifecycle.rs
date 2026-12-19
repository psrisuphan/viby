use super::super::runtime::{handle_run_event, initialize_persistence};
use crate::library::play_history::{PlayHistoryQueueError, PlayHistoryWriter};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{
    INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context, noop_assets,
};
use tauri::webview::InvokeRequest;
use tauri::{Manager, WebviewWindow, WebviewWindowBuilder};

struct TempProfile(PathBuf);

impl TempProfile {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("viby-lifecycle-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path).expect("create temporary profile");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempProfile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn invoke(
    webview: &WebviewWindow<MockRuntime>,
    command: &str,
    payload: Value,
) -> Result<Value, Value> {
    get_ipc_response(
        webview,
        InvokeRequest {
            cmd: command.into(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: if cfg!(any(windows, target_os = "android")) {
                "http://tauri.localhost"
            } else {
                "tauri://localhost"
            }
            .parse()
            .expect("valid invoke URL"),
            body: InvokeBody::Json(payload),
            headers: Default::default(),
            invoke_key: INVOKE_KEY.to_string(),
        },
    )
    .map(|body| {
        body.deserialize::<Value>()
            .expect("deserialize IPC response")
    })
}

fn launch(profile: &Path) -> (tauri::App<MockRuntime>, WebviewWindow<MockRuntime>) {
    let app = mock_builder()
        .invoke_handler(tauri::generate_handler![
            crate::commands::playlist::create_playlist,
            crate::commands::playlist::delete_playlist,
            crate::commands::playlist::get_playlist_tracks,
            crate::commands::playlist::get_playlists,
            crate::commands::library::get_library_folders
        ])
        .build(mock_context(noop_assets()))
        .expect("build mock app");
    initialize_persistence(&app, profile).expect("open app storage");
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("build main webview");
    (app, webview)
}

fn close(app: tauri::App<MockRuntime>, webview: WebviewWindow<MockRuntime>) {
    let handle = app.handle().clone();
    handle_run_event(&handle, tauri::RunEvent::Exit, |_| {});
    assert!(matches!(
        handle
            .state::<PlayHistoryWriter>()
            .try_record_play("after-exit", "lifecycle_test"),
        Err(PlayHistoryQueueError::Disconnected)
    ));
    drop(webview);
    drop(app);
}

#[test]
fn offline_startup_ipc_shutdown_round_trip() {
    let profile = TempProfile::new();

    // Startup: a fresh profile opens with an empty library and no playlists.
    let (app, webview) = launch(profile.path());
    assert_eq!(
        invoke(&webview, "get_library_folders", json!({})).unwrap(),
        json!([])
    );
    assert_eq!(
        invoke(&webview, "get_playlists", json!({})).unwrap(),
        json!([])
    );

    // IPC: create a playlist and read it back through the real command handlers.
    let created = invoke(
        &webview,
        "create_playlist",
        json!({ "name": "Offline Smoke" }),
    )
    .unwrap();
    let playlist_id = created["id"]
        .as_str()
        .expect("playlist id should be a string")
        .to_string();
    assert_eq!(created["name"], "Offline Smoke");
    let playlists = invoke(&webview, "get_playlists", json!({})).unwrap();
    assert_eq!(playlists.as_array().expect("playlist list").len(), 1);
    assert_eq!(playlists[0]["id"], playlist_id);
    assert_eq!(
        invoke(
            &webview,
            "get_playlist_tracks",
            json!({ "playlistId": playlist_id }),
        )
        .unwrap(),
        json!([])
    );
    close(app, webview);

    // Shutdown + relaunch: the same profile still contains the playlist.
    let (app, webview) = launch(profile.path());
    let playlists = invoke(&webview, "get_playlists", json!({})).unwrap();
    assert_eq!(playlists.as_array().expect("playlist list").len(), 1);
    assert_eq!(playlists[0]["name"], "Offline Smoke");
    assert_eq!(playlists[0]["id"], playlist_id);
    invoke(&webview, "delete_playlist", json!({ "id": playlist_id })).unwrap();
    assert_eq!(
        invoke(&webview, "get_playlists", json!({})).unwrap(),
        json!([])
    );
    close(app, webview);

    // A third launch confirms the delete was flushed before shutdown.
    let (app, webview) = launch(profile.path());
    assert_eq!(
        invoke(&webview, "get_playlists", json!({})).unwrap(),
        json!([])
    );
    close(app, webview);
}
