//! These use the real Windows media session, so they run only on Windows.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use windows::core::{w, HSTRING};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSessionManager as SessionManager,
    GlobalSystemMediaTransportControlsSessionMediaProperties as SessionProperties,
};
use windows::Storage::StorageFile;
use windows::Win32::Foundation::{HINSTANCE, HWND};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DispatchMessageW, PeekMessageW, HMENU, MSG, PM_REMOVE, WINDOW_EX_STYLE,
    WS_OVERLAPPEDWINDOW,
};

use super::load_cover;
use crate::{MediaControls, MediaMetadata, MediaPlayback, PlatformConfig};

/// A 1x1 PNG.
const COVER: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0xF0,
    0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF, 0x89, 0x99, 0x3D, 0x1D, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
];

/// Writes a cover and returns its path and `file:///C:/...` URL.
fn write_cover(name: &str) -> (PathBuf, String) {
    let path = std::env::temp_dir().join(format!("souvlaki {} {name}.png", std::process::id()));
    std::fs::write(&path, COVER).unwrap();
    let url = format!(
        "file:///{}",
        path.to_str()
            .unwrap()
            .replace('\\', "/")
            .replace(' ', "%20")
    );
    (path, url)
}

#[test]
fn cover_file_url_opens_the_file() {
    let (path, url) = write_cover("open");

    // The path that `set_metadata` used before converting the URL.
    let unconverted = url.trim_start_matches("file://").replace("%20", " ");
    let rejected = StorageFile::GetFileFromPathAsync(&HSTRING::from(unconverted))
        .and_then(|loader| loader.get());
    let stream = load_cover(&url).and_then(|cover| cover.OpenReadAsync()?.get()?.Size());
    std::fs::remove_file(path).unwrap();

    println!("unconverted path: {rejected:?}");
    assert!(rejected.is_err());
    assert_eq!(stream.unwrap(), COVER.len() as u64);
}

/// What Windows shows for a session: title, artist and whether there is a cover.
type Shown = (String, String, bool);

fn shown(properties: &SessionProperties) -> Shown {
    (
        properties.Title().unwrap().to_string(),
        properties.Artist().unwrap().to_string(),
        properties.Thumbnail().is_ok(),
    )
}

/// Waits until a session shows exactly this. Windows updates sessions in its own
/// time and can show the new text before the new cover.
fn wait_until_shown(manager: &SessionManager, title: &str, artist: &str, cover: bool) {
    let expected = (title.to_string(), artist.to_string(), cover);
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut seen: Vec<Shown> = Vec::new();
    while Instant::now() < deadline {
        let mut message = MSG::default();
        while unsafe { PeekMessageW(&mut message, HWND(0), 0, 0, PM_REMOVE) }.as_bool() {
            unsafe { DispatchMessageW(&message) };
        }
        for session in manager.GetSessions().unwrap() {
            let Ok(properties) = session
                .TryGetMediaPropertiesAsync()
                .and_then(|request| request.get())
            else {
                continue;
            };
            let current = shown(&properties);
            if current == expected {
                println!("{:?} after {:?}", expected, seen);
                return;
            }
            if seen.last() != Some(&current) {
                seen.push(current);
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("Windows never showed {:?}; it showed {:?}", expected, seen);
}

fn metadata<'a>(
    title: &'a str,
    artist: Option<&'a str>,
    cover_url: Option<&'a str>,
) -> MediaMetadata<'a> {
    MediaMetadata {
        title: Some(title),
        artist,
        cover_url,
        ..MediaMetadata::default()
    }
}

#[test]
fn windows_shows_each_track_with_only_its_own_cover() {
    let window = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!("souvlaki test"),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            100,
            100,
            HWND(0),
            HMENU(0),
            HINSTANCE(0),
            None,
        )
    };
    assert_ne!(window.0, 0);
    let mut controls = MediaControls::new(PlatformConfig {
        dbus_name: "souvlaki_test",
        display_name: "souvlaki test",
        desktop_entry: None,
        hwnd: Some(window.0 as *mut std::ffi::c_void),
    })
    .unwrap();
    controls.attach(|_| {}).unwrap();
    controls
        .set_playback(MediaPlayback::Playing { progress: None })
        .unwrap();

    let (path, url) = write_cover("session");
    let missing = "file:///C:/souvlaki-missing-cover.png";
    let manager = SessionManager::RequestAsync().unwrap().get().unwrap();

    // Several rounds, because the order in which Windows updates varies.
    for round in 0..10 {
        let title = format!("With cover {round}");
        controls
            .set_metadata(metadata(&title, Some("Artist"), Some(&url)))
            .unwrap();
        wait_until_shown(&manager, &title, "Artist", true);

        let title = format!("No cover {round}");
        controls.set_metadata(metadata(&title, None, None)).unwrap();
        wait_until_shown(&manager, &title, "", false);

        let title = format!("Broken cover {round}");
        assert!(controls
            .set_metadata(metadata(&title, None, Some(missing)))
            .is_err());
        wait_until_shown(&manager, &title, "", false);
    }

    std::fs::remove_file(path).unwrap();
}
