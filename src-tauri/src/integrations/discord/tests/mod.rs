use super::*;
use crate::models::{AudioPathStatus, RepeatMode, Track};
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;

mod activity;
mod flush;
mod lifecycle;
mod reconnect;
mod revocation;

fn playback_state(is_playing: bool) -> PlaybackState {
    PlaybackState {
        is_playing,
        current_track: Some(Track {
            id: "track-1".to_string(),
            title: "Test Title".to_string(),
            artist: "Test Artist".to_string(),
            album: "Test Album".to_string(),
            album_artist: "Test Album Artist".to_string(),
            genre: "Test Genre".to_string(),
            year: Some(2026),
            track_number: Some(1),
            disc_number: Some(1),
            duration_secs: 240.0,
            file_path: "/tmp/test.flac".to_string(),
            file_size: 1024,
            replaygain_track_gain: None,
            replaygain_track_peak: None,
            normalization_source: None,
            file_modified_unix: None,
            date_added: "2026-06-10T00:00:00Z".to_string(),
        }),
        position_secs: 42.0,
        duration_secs: 240.0,
        progress_generation: 0,
        progress_sequence: 0,
        volume: 1.0,
        is_muted: false,
        previous_volume: 1.0,
        shuffle: false,
        repeat_mode: RepeatMode::Off,
        sample_rate: Some(44_100),
        channels: Some(2),
        bits_per_sample: Some(16),
        audio_path: AudioPathStatus::idle(),
    }
}

struct BlockingClient {
    started: std::sync::mpsc::Sender<()>,
    release: std::sync::mpsc::Receiver<()>,
    sent: Arc<Mutex<Vec<serde_json::Value>>>,
    cleared: Arc<AtomicUsize>,
}

impl ActivityTransport for BlockingClient {
    fn send(&mut self, activity: Activity<'_>) -> bool {
        let activity = serde_json::to_value(&activity).expect("activity json");
        self.sent.lock().unwrap().push(activity);
        self.started.send(()).unwrap();
        self.release.recv().unwrap();
        true
    }

    fn clear(&mut self) -> bool {
        self.cleared.fetch_add(1, Ordering::SeqCst);
        true
    }
}

struct BlockingRpc {
    rpc: DiscordRpcState,
    started: std::sync::mpsc::Receiver<()>,
    release: std::sync::mpsc::Sender<()>,
    sent: Arc<Mutex<Vec<serde_json::Value>>>,
    cleared: Arc<AtomicUsize>,
}

impl BlockingRpc {
    fn new() -> Self {
        let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let sent = Arc::new(Mutex::new(Vec::new()));
        let cleared = Arc::new(AtomicUsize::new(0));
        rpc.0.lock().unwrap().client = Some(Box::new(BlockingClient {
            started: started_tx,
            release: release_rx,
            sent: Arc::clone(&sent),
            cleared: Arc::clone(&cleared),
        }));
        Self {
            rpc,
            started: started_rx,
            release: release_tx,
            sent,
            cleared,
        }
    }

    fn sent_details(&self) -> Vec<String> {
        self.sent
            .lock()
            .unwrap()
            .iter()
            .map(|activity| activity["details"].as_str().unwrap_or_default().to_string())
            .collect()
    }

    fn release_next_send(&self) {
        self.started.recv().unwrap();
        self.release.send(()).unwrap();
    }

    fn backdate_rate_limit(&self) {
        self.rpc.0.lock().unwrap().last_activity_update =
            Instant::now().checked_sub(MIN_ACTIVITY_UPDATE_INTERVAL + Duration::from_secs(1));
    }
}

struct CountingTransport {
    sends: Arc<AtomicUsize>,
    clears: Arc<AtomicUsize>,
}

impl ActivityTransport for CountingTransport {
    fn send(&mut self, _activity: Activity<'_>) -> bool {
        self.sends.fetch_add(1, Ordering::SeqCst);
        true
    }

    fn clear(&mut self) -> bool {
        self.clears.fetch_add(1, Ordering::SeqCst);
        true
    }
}

struct CountingConnector {
    calls: AtomicUsize,
    sends: Arc<AtomicUsize>,
    clears: Arc<AtomicUsize>,
}

impl CountingConnector {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
            sends: Arc::new(AtomicUsize::new(0)),
            clears: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn connect(&self) -> Option<Box<dyn ActivityTransport>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Some(Box::new(CountingTransport {
            sends: Arc::clone(&self.sends),
            clears: Arc::clone(&self.clears),
        }))
    }
}

struct FailingTransport {
    sends: Arc<AtomicUsize>,
}

impl ActivityTransport for FailingTransport {
    fn send(&mut self, _activity: Activity<'_>) -> bool {
        self.sends.fetch_add(1, Ordering::SeqCst);
        false
    }

    fn clear(&mut self) -> bool {
        false
    }
}

struct RevokingFailTransport {
    sends: Arc<AtomicUsize>,
    authorized: Arc<AtomicBool>,
}

impl ActivityTransport for RevokingFailTransport {
    fn send(&mut self, _activity: Activity<'_>) -> bool {
        self.sends.fetch_add(1, Ordering::SeqCst);
        self.authorized.store(false, Ordering::SeqCst);
        false
    }

    fn clear(&mut self) -> bool {
        false
    }
}
