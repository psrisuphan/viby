use crate::integrations::discord_artwork::ArtworkInfo;
use crate::models::PlaybackState;
use discord_rich_presence::{
    DiscordIpc, DiscordIpcClient,
    activity::{Activity, ActivityType, Assets, StatusDisplayType, Timestamps},
};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const CLIENT_ID: &str = "1513249496384016496";
// Discord permits at most 5 activity updates per 20 seconds.
const MIN_ACTIVITY_UPDATE_INTERVAL: Duration = Duration::from_secs(4);
const CONNECT_RETRY_INTERVAL: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct PublicationToken(u64);

impl PublicationToken {
    pub(crate) fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }
}

#[derive(Clone)]
struct PendingPresence {
    publication: PublicationToken,
    state: PlaybackState,
    artwork: Option<ArtworkInfo>,
}

impl PendingPresence {
    fn new(
        publication: PublicationToken,
        state: &PlaybackState,
        artwork: Option<&ArtworkInfo>,
    ) -> Self {
        Self {
            publication,
            state: state.clone(),
            artwork: artwork.cloned(),
        }
    }
}

pub(crate) trait ActivityTransport: Send {
    fn send(&mut self, activity: Activity<'_>) -> bool;
    fn clear(&mut self) -> bool;
}

impl ActivityTransport for DiscordIpcClient {
    fn send(&mut self, activity: Activity<'_>) -> bool {
        DiscordIpcClient::set_activity(self, activity).is_ok()
    }

    fn clear(&mut self) -> bool {
        DiscordIpcClient::clear_activity(self).is_ok()
    }
}

pub struct DiscordRpcInner {
    pub(crate) client: Option<Box<dyn ActivityTransport>>,
    pub last_connect_attempt: Option<Instant>,
    pub last_track_id: Option<String>,
    pub last_is_playing: bool,
    pub last_position_baseline: Option<i64>,
    pub last_artwork_url: Option<String>,
    pub last_show_quality: bool,
    pub last_activity_update: Option<Instant>,
    pending: Option<PendingPresence>,
}

impl DiscordRpcInner {
    pub fn new() -> Self {
        Self {
            client: None,
            last_connect_attempt: None,
            last_track_id: None,
            last_is_playing: false,
            last_position_baseline: None,
            last_artwork_url: None,
            last_show_quality: false,
            last_activity_update: None,
            pending: None,
        }
    }
}

pub struct DiscordRpcState(pub Mutex<DiscordRpcInner>);

fn connect_client() -> Option<Box<dyn ActivityTransport>> {
    let mut client = DiscordIpcClient::new(CLIENT_ID);
    client.connect().ok()?;
    eprintln!("[Discord RPC] Connected.");
    Some(Box::new(client))
}

fn get_quality_desc(state: &PlaybackState) -> Option<String> {
    let sample_rate = state.sample_rate?;

    // Resolution alone cannot establish that a file is lossless. It can only
    // identify high-resolution PCM properties.
    let is_hi_res = sample_rate > 48000 || state.bits_per_sample.is_some_and(|b| b > 16);

    let khz = (sample_rate as f64) / 1000.0;
    let khz_str = if sample_rate % 1000 == 0 {
        format!("{:.0}", khz)
    } else {
        format!("{:.1}", khz)
    };

    let bit_depth = state.bits_per_sample.map(|bits| format!("{}-bit", bits));

    let mut parts = Vec::new();
    if is_hi_res {
        parts.push("Hi-Res".to_string());
    }
    if let Some(bd) = bit_depth {
        parts.push(bd);
    }
    parts.push(format!("{} kHz", khz_str));

    Some(parts.join(" • "))
}

fn artwork_url(artwork: Option<&ArtworkInfo>) -> Option<&str> {
    artwork.and_then(|info| info.art_url.as_deref())
}

fn activity_update_due(last_update: Option<Instant>, now: Instant) -> bool {
    last_update.is_none_or(|last| now.duration_since(last) >= MIN_ACTIVITY_UPDATE_INTERVAL)
}

fn activity_update_delay(last_update: Option<Instant>, now: Instant) -> Duration {
    last_update
        .map(|last| MIN_ACTIVITY_UPDATE_INTERVAL.saturating_sub(now.duration_since(last)))
        .unwrap_or_default()
}

fn connection_retry_delay(last_attempt: Option<Instant>, now: Instant) -> Duration {
    last_attempt
        .map(|last| CONNECT_RETRY_INTERVAL.saturating_sub(now.duration_since(last)))
        .filter(|delay| !delay.is_zero())
        .unwrap_or(CONNECT_RETRY_INTERVAL)
}

fn build_activity<'a>(
    state: &'a PlaybackState,
    artwork: Option<&'a ArtworkInfo>,
    show_quality: bool,
) -> Option<Activity<'a>> {
    if !state.is_playing && state.duration_secs > 0.0 && state.position_secs >= state.duration_secs
    {
        return None;
    }

    let Some(track) = &state.current_track else {
        return None;
    };

    // Line 1: track title
    // Line 2: artist name only
    // Image tooltip: album name (avoids duplicating artist+album on both lines)
    let small_image = if state.is_playing {
        "playing"
    } else {
        "paused"
    };
    let small_text = if state.is_playing {
        "Playing"
    } else {
        "Paused"
    };

    let large_image = artwork
        .and_then(|a| a.art_url.as_deref())
        .unwrap_or("viby_logo");
    let large_text = if !track.album.is_empty() {
        track.album.clone()
    } else {
        "Viby".to_string()
    };

    let mut assets = Assets::new()
        .large_image(large_image)
        .large_text(large_text)
        .small_image(small_image)
        .small_text(small_text);
    if let Some(url) = artwork.and_then(|a| a.collection_url.as_deref()) {
        assets = assets.large_url(url);
    }

    let state_text = if show_quality {
        get_quality_desc(state)
            .map(|quality| format!("{} • {}", track.artist, quality))
            .unwrap_or_else(|| track.artist.clone())
    } else {
        track.artist.clone()
    };

    let mut activity = Activity::new()
        .status_display_type(StatusDisplayType::Details)
        .details(track.title.clone())
        .state(state_text)
        .assets(assets);
    // Clickable links: track title -> song page, artist line -> artist page.
    if let Some(url) = artwork.and_then(|a| a.track_url.as_deref()) {
        activity = activity.details_url(url);
    }
    if let Some(url) = artwork.and_then(|a| a.artist_url.as_deref()) {
        activity = activity.state_url(url);
    }

    if state.is_playing {
        activity = activity.activity_type(ActivityType::Listening);

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let start = now - state.position_secs as i64;
        let end = start + state.duration_secs as i64;
        activity = activity.timestamps(Timestamps::new().start(start).end(end));
    } else {
        // Use Listening activity type when paused as well. Since timestamps are omitted,
        // Discord will not show an elapsed timer. Using Playing (Game) type causes Discord
        // to automatically display a session timer.
        activity = activity.activity_type(ActivityType::Listening);
    }

    Some(activity)
}

// Builds and sends the activity for the given state. Returns true on success.
fn send_activity(
    client: &mut dyn ActivityTransport,
    state: &PlaybackState,
    artwork: Option<&ArtworkInfo>,
    show_quality: bool,
) -> bool {
    if !state.is_playing {
        return client.clear();
    }

    let Some(activity) = build_activity(state, artwork, show_quality) else {
        return client.clear();
    };

    client.send(activity)
}

fn drop_revoked_connection(
    guard: &mut DiscordRpcInner,
    connect_attempt_baseline: Option<Instant>,
) -> Result<(), SendFailure> {
    guard.client = None;
    guard.last_connect_attempt = connect_attempt_baseline;
    Err(SendFailure::Stale)
}

fn send_presence(
    guard: &mut DiscordRpcInner,
    state: &PlaybackState,
    artwork: Option<&ArtworkInfo>,
    show_quality: bool,
    now: Instant,
    authorize: &impl Fn() -> bool,
    connect: &dyn Fn() -> Option<Box<dyn ActivityTransport>>,
) -> Result<(), SendFailure> {
    if !authorize() {
        return Err(SendFailure::Stale);
    }
    let mut connect_attempt_baseline = guard.last_connect_attempt;
    let mut connected_here = false;
    if guard.client.is_none() {
        if let Some(last_attempt) = guard.last_connect_attempt
            && now.duration_since(last_attempt) < CONNECT_RETRY_INTERVAL
        {
            return Err(SendFailure::Retry(connection_retry_delay(
                Some(last_attempt),
                now,
            )));
        }
        guard.last_connect_attempt = Some(now);
        guard.client = connect();
        connected_here = true;
        // Preserve the pre-call baseline when this call's initial connect
        // succeeded; only a failed initial connect keeps its backoff timestamp.
        if guard.client.is_none() {
            connect_attempt_baseline = guard.last_connect_attempt;
        }
    }

    if !authorize() {
        if connected_here {
            return drop_revoked_connection(guard, connect_attempt_baseline);
        }
        return Err(SendFailure::Stale);
    }
    let mut sent = guard
        .client
        .as_mut()
        .is_some_and(|client| send_activity(client.as_mut(), state, artwork, show_quality));
    if !sent {
        if !authorize() {
            return drop_revoked_connection(guard, connect_attempt_baseline);
        }
        eprintln!("[Discord RPC] Lost connection — reconnecting...");
        guard.client = None;
        guard.last_connect_attempt = Some(now);
        guard.client = connect();
        if !authorize() {
            return drop_revoked_connection(guard, connect_attempt_baseline);
        }
        sent = guard
            .client
            .as_mut()
            .is_some_and(|client| send_activity(client.as_mut(), state, artwork, show_quality));
        if !sent && !authorize() {
            return drop_revoked_connection(guard, connect_attempt_baseline);
        }
    }

    sent.then_some(())
        .ok_or(SendFailure::Retry(CONNECT_RETRY_INTERVAL))
}

enum SendFailure {
    Stale,
    Retry(Duration),
}

fn record_activity(
    guard: &mut DiscordRpcInner,
    state: &PlaybackState,
    artwork: Option<&ArtworkInfo>,
    show_quality: bool,
    now: Instant,
) {
    let track_id = state.current_track.as_ref().map(|t| t.id.clone());
    let is_playing = state.is_playing;
    let current_artwork_url = artwork_url(artwork).map(str::to_owned);
    let unix_now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    guard.last_track_id = track_id;
    guard.last_is_playing = is_playing;
    guard.last_position_baseline = is_playing.then_some(unix_now - state.position_secs as i64);
    guard.last_artwork_url = current_artwork_url;
    guard.last_show_quality = show_quality;
    guard.last_activity_update = Some(now);
}

fn should_update(
    guard: &DiscordRpcInner,
    state: &PlaybackState,
    artwork: Option<&ArtworkInfo>,
    show_quality: bool,
) -> bool {
    let track_id = state.current_track.as_ref().map(|t| t.id.clone());
    let is_playing = state.is_playing;
    let current_artwork_url = artwork_url(artwork).map(str::to_owned);
    let unix_now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let current_baseline = is_playing.then_some(unix_now - state.position_secs as i64);

    current_artwork_url != guard.last_artwork_url
        || track_id != guard.last_track_id
        || is_playing != guard.last_is_playing
        || show_quality != guard.last_show_quality
        || match (current_baseline, guard.last_position_baseline) {
            (Some(cur), Some(last)) => (cur - last).abs() > 1,
            (Some(_), None) | (None, Some(_)) => true,
            (None, None) => false,
        }
}

/// Sends now or queues the latest state for Discord's next permitted update.
/// Returns the delay a caller should schedule for `flush_pending_presence`.
pub fn update_presence(
    rpc: &DiscordRpcState,
    publication: PublicationToken,
    authorize: impl Fn() -> bool,
    quality: &AtomicBool,
    state: &PlaybackState,
    artwork: Option<&ArtworkInfo>,
) -> Option<Duration> {
    update_presence_with_connect(
        rpc,
        publication,
        authorize,
        quality,
        state,
        artwork,
        &connect_client,
    )
}

fn update_presence_with_connect(
    rpc: &DiscordRpcState,
    publication: PublicationToken,
    authorize: impl Fn() -> bool,
    quality: &AtomicBool,
    state: &PlaybackState,
    artwork: Option<&ArtworkInfo>,
    connect: &dyn Fn() -> Option<Box<dyn ActivityTransport>>,
) -> Option<Duration> {
    let Ok(mut guard) = rpc.0.lock() else {
        return None;
    };
    // Recheck after waiting for the IPC lock, at the publication boundary.
    if !authorize() {
        return None;
    }
    let show_quality = quality.load(Ordering::SeqCst);
    if !should_update(&guard, state, artwork, show_quality) && guard.client.is_some() {
        guard.pending = None;
        return None;
    }

    let now = Instant::now();
    if guard.client.is_some() && !activity_update_due(guard.last_activity_update, now) {
        guard.pending = Some(PendingPresence::new(publication, state, artwork));
        return Some(activity_update_delay(guard.last_activity_update, now));
    }

    match send_presence(
        &mut guard,
        state,
        artwork,
        show_quality,
        now,
        &authorize,
        connect,
    ) {
        Ok(()) => {
            // Discord accepted this activity even if a newer revision arrived
            // while the blocking IPC call was in flight. Record what Discord
            // actually displays so the next current publication compares
            // against the real remote state instead of a stale baseline.
            record_activity(&mut guard, state, artwork, show_quality, now);
            guard.pending = None;
            None
        }
        Err(SendFailure::Stale) => {
            guard.pending = None;
            None
        }
        Err(SendFailure::Retry(delay)) => {
            if !authorize() {
                guard.pending = None;
                return None;
            }
            guard.pending = Some(PendingPresence::new(publication, state, artwork));
            Some(delay)
        }
    }
}

/// Flushes the newest rate-limited presence update, if any.
pub fn flush_pending_presence(
    rpc: &DiscordRpcState,
    authorize: impl Fn(PublicationToken) -> bool,
    quality: &AtomicBool,
) -> Option<Duration> {
    flush_pending_presence_with_connect(rpc, authorize, quality, &connect_client)
}

fn flush_pending_presence_with_connect(
    rpc: &DiscordRpcState,
    authorize: impl Fn(PublicationToken) -> bool,
    quality: &AtomicBool,
    connect: &dyn Fn() -> Option<Box<dyn ActivityTransport>>,
) -> Option<Duration> {
    let Ok(mut guard) = rpc.0.lock() else {
        return None;
    };
    let pending = guard.pending.clone()?;
    if !authorize(pending.publication) {
        guard.pending = None;
        return None;
    }
    let now = Instant::now();
    if !activity_update_due(guard.last_activity_update, now) {
        return Some(activity_update_delay(guard.last_activity_update, now));
    }

    let show_quality = quality.load(Ordering::SeqCst);
    match send_presence(
        &mut guard,
        &pending.state,
        pending.artwork.as_ref(),
        show_quality,
        now,
        &|| authorize(pending.publication),
        connect,
    ) {
        Ok(()) => {
            // As in `update_presence`, a successful send is authoritative
            // remote state even when a newer revision superseded this flush.
            record_activity(
                &mut guard,
                &pending.state,
                pending.artwork.as_ref(),
                show_quality,
                now,
            );
            guard.pending = None;
            None
        }
        Err(SendFailure::Stale) => {
            guard.pending = None;
            None
        }
        Err(SendFailure::Retry(delay)) => {
            if !authorize(pending.publication) {
                guard.pending = None;
                return None;
            }
            Some(delay)
        }
    }
}

pub fn clear_disabled_presence(rpc: &DiscordRpcState, is_disabled: impl FnOnce() -> bool) {
    let Ok(mut guard) = rpc.0.lock() else { return };
    if !is_disabled() {
        return;
    }
    if let Some(client) = guard.client.as_mut() {
        let _ = client.clear();
    }
    guard.last_track_id = None;
    guard.last_is_playing = false;
    guard.last_position_baseline = None;
    guard.last_artwork_url = None;
    guard.last_show_quality = false;
    guard.last_activity_update = None;
    guard.pending = None;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{AudioPathStatus, RepeatMode, Track};
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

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

    #[test]
    fn paused_activity_uses_listening_without_timestamps() {
        let state = playback_state(false);
        let activity = build_activity(&state, None, false).expect("activity");
        let value = serde_json::to_value(activity).expect("activity json");

        assert_eq!(value["type"], 2);
        assert!(value.get("timestamps").is_none());
        assert_eq!(value["assets"]["small_image"], "paused");
        assert_eq!(value["assets"]["small_text"], "Paused");
    }

    #[test]
    fn playing_activity_uses_listening_with_timestamps() {
        let state = playback_state(true);
        let activity = build_activity(&state, None, false).expect("activity");
        let value = serde_json::to_value(activity).expect("activity json");

        assert_eq!(value["type"], 2);
        assert!(value["timestamps"]["start"].is_i64());
        assert!(value["timestamps"]["end"].is_i64());
        assert_eq!(value["assets"]["small_image"], "playing");
        assert_eq!(value["assets"]["small_text"], "Playing");
    }

    #[test]
    fn activity_includes_playback_quality_when_enabled() {
        let state = playback_state(true);
        let activity = build_activity(&state, None, true).expect("activity");
        let value = serde_json::to_value(activity).expect("activity json");

        assert_eq!(value["state"], "Test Artist • 16-bit • 44.1 kHz");
    }

    #[test]
    fn activity_omits_playback_quality_when_disabled() {
        let state = playback_state(true);
        let activity = build_activity(&state, None, false).expect("activity");
        let value = serde_json::to_value(activity).expect("activity json");

        assert_eq!(value["state"], "Test Artist");
    }

    #[test]
    fn activity_links_track_artist_and_album_pages() {
        let state = playback_state(true);
        let info = ArtworkInfo {
            art_url: Some("https://example.com/art.jpg".into()),
            track_url: Some("https://music.apple.com/track".into()),
            collection_url: Some("https://music.apple.com/album".into()),
            artist_url: Some("https://music.apple.com/artist".into()),
        };
        let activity = build_activity(&state, Some(&info), false).expect("activity");
        let value = serde_json::to_value(activity).expect("activity json");

        assert_eq!(value["details_url"], "https://music.apple.com/track");
        assert_eq!(value["state_url"], "https://music.apple.com/artist");
        assert_eq!(
            value["assets"]["large_image"],
            "https://example.com/art.jpg"
        );
        assert_eq!(
            value["assets"]["large_url"],
            "https://music.apple.com/album"
        );
    }

    #[test]
    fn activity_falls_back_to_logo_without_artwork() {
        let state = playback_state(true);
        let activity = build_activity(&state, None, false).expect("activity");
        let value = serde_json::to_value(activity).expect("activity json");

        assert_eq!(value["assets"]["large_image"], "viby_logo");
        assert!(value.get("details_url").is_none());
        assert!(value.get("state_url").is_none());
        assert!(value["assets"].get("large_url").is_none());
    }

    #[test]
    fn finished_track_clears_activity() {
        let mut state = playback_state(false);
        state.position_secs = state.duration_secs;

        assert!(build_activity(&state, None, false).is_none());
    }

    #[test]
    fn rejected_publication_does_not_start_ipc_or_queue_a_retry() {
        let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
        let quality = AtomicBool::new(true);

        assert_eq!(
            update_presence(
                &rpc,
                PublicationToken(1),
                || false,
                &quality,
                &playback_state(true),
                None
            ),
            None
        );

        let guard = rpc.0.lock().expect("rpc lock");
        assert!(guard.client.is_none());
        assert!(guard.last_track_id.is_none());
        assert!(guard.pending.is_none());
        assert!(guard.last_connect_attempt.is_none());
    }

    #[test]
    fn timed_flush_drops_obsolete_revision_without_ipc() {
        let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
        let quality = AtomicBool::new(false);
        rpc.0.lock().unwrap().pending = Some(PendingPresence::new(
            PublicationToken(4),
            &playback_state(true),
            None,
        ));
        assert_eq!(
            flush_pending_presence(&rpc, |token| token == PublicationToken(5), &quality),
            None
        );
        let guard = rpc.0.lock().unwrap();
        assert!(guard.pending.is_none());
        assert!(guard.last_connect_attempt.is_none());
    }

    #[test]
    fn activity_updates_are_limited_to_discords_rate() {
        let now = Instant::now();

        assert!(activity_update_due(None, now));
        assert!(!activity_update_due(
            Some(now),
            now + Duration::from_secs(3)
        ));
        assert!(activity_update_due(
            Some(now),
            now + MIN_ACTIVITY_UPDATE_INTERVAL
        ));
    }

    #[test]
    fn artwork_arrival_is_detected_as_a_presence_change() {
        let info = ArtworkInfo {
            art_url: Some("https://example.com/art.jpg".to_string()),
            track_url: None,
            collection_url: None,
            artist_url: None,
        };
        let cached_artwork_url = artwork_url(Some(&info)).map(str::to_owned);
        let last_artwork_url: Option<String> = None;

        assert_ne!(cached_artwork_url, last_artwork_url);
        assert_eq!(artwork_url(None), None);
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

    #[test]
    fn blocking_send_does_not_hold_the_lifecycle_lock() {
        let harness = BlockingRpc::new();
        let authorization = Mutex::new(true);
        let quality = AtomicBool::new(false);
        let state = playback_state(true);
        let publication = PublicationToken(1);

        std::thread::scope(|scope| {
            let sender = scope.spawn(|| {
                update_presence(
                    &harness.rpc,
                    publication,
                    || *authorization.lock().unwrap(),
                    &quality,
                    &state,
                    None,
                )
            });
            harness.started.recv().unwrap();
            assert!(
                authorization.try_lock().is_ok(),
                "lifecycle lock must not be held across Discord IPC"
            );
            harness.release.send(()).unwrap();
            assert_eq!(sender.join().unwrap(), None);
        });

        let guard = harness.rpc.0.lock().unwrap();
        assert_eq!(guard.last_track_id.as_deref(), Some("track-1"));
    }

    #[test]
    fn stale_successful_send_records_received_activity_and_next_revision_reconciles() {
        let harness = BlockingRpc::new();
        let quality = AtomicBool::new(false);
        let state_a = playback_state(true);
        let mut state_b = playback_state(true);
        {
            let track = state_b.current_track.as_mut().unwrap();
            track.id = "track-2".to_string();
            track.title = "Track B".to_string();
        }
        let current = Mutex::new(PublicationToken(1));

        std::thread::scope(|scope| {
            let sender = scope.spawn(|| {
                update_presence(
                    &harness.rpc,
                    PublicationToken(1),
                    || *current.lock().unwrap() == PublicationToken(1),
                    &quality,
                    &state_a,
                    None,
                )
            });
            harness.release_next_send();
            assert_eq!(sender.join().unwrap(), None);
        });

        harness.backdate_rate_limit();
        let publication_b = PublicationToken(2);
        *current.lock().unwrap() = publication_b;
        std::thread::scope(|scope| {
            let sender = scope.spawn(|| {
                update_presence(
                    &harness.rpc,
                    publication_b,
                    || *current.lock().unwrap() == publication_b,
                    &quality,
                    &state_b,
                    None,
                )
            });
            harness.started.recv().unwrap();
            // A newer revision (A again) arrives while Discord IPC is blocked.
            *current.lock().unwrap() = PublicationToken(3);
            harness.release.send(()).unwrap();
            assert_eq!(sender.join().unwrap(), None);
        });

        assert_eq!(harness.sent_details(), vec!["Test Title", "Track B"]);
        {
            let guard = harness.rpc.0.lock().unwrap();
            assert_eq!(guard.last_track_id.as_deref(), Some("track-2"));
            assert!(guard.last_is_playing);
            assert!(guard.last_activity_update.is_some());
            assert!(guard.pending.is_none());
        }

        harness.backdate_rate_limit();
        let publication_a = PublicationToken(3);
        std::thread::scope(|scope| {
            let sender = scope.spawn(|| {
                update_presence(
                    &harness.rpc,
                    publication_a,
                    || *current.lock().unwrap() == publication_a,
                    &quality,
                    &state_a,
                    None,
                )
            });
            harness.release_next_send();
            assert_eq!(sender.join().unwrap(), None);
        });

        assert_eq!(
            harness.sent_details(),
            vec!["Test Title", "Track B", "Test Title"]
        );
        let guard = harness.rpc.0.lock().unwrap();
        assert_eq!(guard.last_track_id.as_deref(), Some("track-1"));
        assert!(guard.last_activity_update.is_some());
    }

    #[test]
    fn stale_successful_flush_records_received_activity_and_next_revision_reconciles() {
        let harness = BlockingRpc::new();
        let quality = AtomicBool::new(false);
        let state_a = playback_state(true);
        let mut state_b = playback_state(true);
        {
            let track = state_b.current_track.as_mut().unwrap();
            track.id = "track-2".to_string();
            track.title = "Track B".to_string();
        }
        let publication_b = PublicationToken(2);
        harness.rpc.0.lock().unwrap().pending =
            Some(PendingPresence::new(publication_b, &state_b, None));
        let current = Mutex::new(publication_b);

        std::thread::scope(|scope| {
            let sender = scope.spawn(|| {
                flush_pending_presence(
                    &harness.rpc,
                    |revision| *current.lock().unwrap() == revision,
                    &quality,
                )
            });
            harness.started.recv().unwrap();
            // A newer revision arrives while the flush's IPC send is blocked.
            *current.lock().unwrap() = PublicationToken(3);
            harness.release.send(()).unwrap();
            assert_eq!(sender.join().unwrap(), None);
        });

        assert_eq!(harness.sent_details(), vec!["Track B"]);
        {
            let guard = harness.rpc.0.lock().unwrap();
            assert_eq!(guard.last_track_id.as_deref(), Some("track-2"));
            assert!(guard.last_activity_update.is_some());
            assert!(guard.pending.is_none());
        }

        harness.backdate_rate_limit();
        let publication_a = PublicationToken(3);
        std::thread::scope(|scope| {
            let sender = scope.spawn(|| {
                update_presence(
                    &harness.rpc,
                    publication_a,
                    || *current.lock().unwrap() == publication_a,
                    &quality,
                    &state_a,
                    None,
                )
            });
            harness.release_next_send();
            assert_eq!(sender.join().unwrap(), None);
        });

        assert_eq!(harness.sent_details(), vec!["Track B", "Test Title"]);
        let guard = harness.rpc.0.lock().unwrap();
        assert_eq!(guard.last_track_id.as_deref(), Some("track-1"));
        assert!(guard.last_activity_update.is_some());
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

    #[test]
    fn revocation_before_connect_prevents_update_from_connecting_or_sending() {
        let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
        let quality = AtomicBool::new(false);
        let connector = CountingConnector::new();
        let authorize_checks = AtomicUsize::new(0);
        let state = playback_state(true);

        assert_eq!(
            update_presence_with_connect(
                &rpc,
                PublicationToken(1),
                || authorize_checks.fetch_add(1, Ordering::SeqCst) == 0,
                &quality,
                &state,
                None,
                &|| connector.connect(),
            ),
            None
        );

        assert_eq!(connector.calls.load(Ordering::SeqCst), 0);
        assert_eq!(connector.sends.load(Ordering::SeqCst), 0);
        let guard = rpc.0.lock().expect("rpc lock");
        assert!(guard.client.is_none());
        assert!(guard.last_connect_attempt.is_none());
        assert!(guard.pending.is_none());
    }

    #[test]
    fn revocation_before_connect_prevents_flush_from_connecting_or_sending() {
        let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
        let quality = AtomicBool::new(false);
        let connector = CountingConnector::new();
        let authorize_checks = AtomicUsize::new(0);
        let pending_publication = PublicationToken(3);
        rpc.0.lock().unwrap().pending = Some(PendingPresence::new(
            pending_publication,
            &playback_state(true),
            None,
        ));

        assert_eq!(
            flush_pending_presence_with_connect(
                &rpc,
                |_| authorize_checks.fetch_add(1, Ordering::SeqCst) == 0,
                &quality,
                &|| connector.connect(),
            ),
            None
        );

        assert_eq!(connector.calls.load(Ordering::SeqCst), 0);
        assert_eq!(connector.sends.load(Ordering::SeqCst), 0);
        let guard = rpc.0.lock().expect("rpc lock");
        assert!(guard.client.is_none());
        assert!(guard.last_connect_attempt.is_none());
        assert!(guard.pending.is_none());
    }

    #[test]
    fn revocation_during_connect_prevents_update_from_sending_and_drops_connection() {
        let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
        let quality = AtomicBool::new(false);
        let connector = CountingConnector::new();
        let authorized = AtomicBool::new(true);
        let state = playback_state(true);

        assert_eq!(
            update_presence_with_connect(
                &rpc,
                PublicationToken(1),
                || authorized.load(Ordering::SeqCst),
                &quality,
                &state,
                None,
                &|| {
                    authorized.store(false, Ordering::SeqCst);
                    connector.connect()
                },
            ),
            None
        );

        assert_eq!(connector.calls.load(Ordering::SeqCst), 1);
        assert_eq!(connector.sends.load(Ordering::SeqCst), 0);
        assert_eq!(connector.clears.load(Ordering::SeqCst), 0);
        let guard = rpc.0.lock().expect("rpc lock");
        assert!(guard.client.is_none());
        assert!(guard.last_connect_attempt.is_none());
        assert!(guard.pending.is_none());
    }

    #[test]
    fn revocation_during_connect_prevents_flush_from_sending_and_drops_connection() {
        let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
        let quality = AtomicBool::new(false);
        let connector = CountingConnector::new();
        let authorized = AtomicBool::new(true);
        let pending_publication = PublicationToken(3);
        rpc.0.lock().unwrap().pending = Some(PendingPresence::new(
            pending_publication,
            &playback_state(true),
            None,
        ));

        assert_eq!(
            flush_pending_presence_with_connect(
                &rpc,
                |_| authorized.load(Ordering::SeqCst),
                &quality,
                &|| {
                    authorized.store(false, Ordering::SeqCst);
                    connector.connect()
                },
            ),
            None
        );

        assert_eq!(connector.calls.load(Ordering::SeqCst), 1);
        assert_eq!(connector.sends.load(Ordering::SeqCst), 0);
        assert_eq!(connector.clears.load(Ordering::SeqCst), 0);
        let guard = rpc.0.lock().expect("rpc lock");
        assert!(guard.client.is_none());
        assert!(guard.last_connect_attempt.is_none());
        assert!(guard.pending.is_none());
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

    #[test]
    fn revocation_during_reconnect_drops_connection_without_delaying_next_attempt() {
        let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
        let quality = AtomicBool::new(false);
        let connector = CountingConnector::new();
        let authorized = AtomicBool::new(true);
        let initial_sends = Arc::new(AtomicUsize::new(0));
        rpc.0.lock().unwrap().client = Some(Box::new(FailingTransport {
            sends: Arc::clone(&initial_sends),
        }));

        assert_eq!(
            update_presence_with_connect(
                &rpc,
                PublicationToken(1),
                || authorized.load(Ordering::SeqCst),
                &quality,
                &playback_state(true),
                None,
                &|| {
                    authorized.store(false, Ordering::SeqCst);
                    connector.connect()
                },
            ),
            None
        );

        assert_eq!(initial_sends.load(Ordering::SeqCst), 1);
        assert_eq!(connector.calls.load(Ordering::SeqCst), 1);
        assert_eq!(connector.sends.load(Ordering::SeqCst), 0);
        let guard = rpc.0.lock().expect("rpc lock");
        assert!(guard.client.is_none());
        assert!(guard.last_connect_attempt.is_none());
        assert!(guard.pending.is_none());
    }

    #[test]
    fn revocation_during_reconnect_after_initial_connect_allows_immediate_retry() {
        let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
        let quality = AtomicBool::new(false);
        let authorized = AtomicBool::new(true);
        let connect_calls = AtomicUsize::new(0);
        let failed_sends = Arc::new(AtomicUsize::new(0));
        let successful_sends = Arc::new(AtomicUsize::new(0));
        let clears = Arc::new(AtomicUsize::new(0));
        let state = playback_state(true);

        assert_eq!(
            update_presence_with_connect(
                &rpc,
                PublicationToken(1),
                || authorized.load(Ordering::SeqCst),
                &quality,
                &state,
                None,
                &|| {
                    let call = connect_calls.fetch_add(1, Ordering::SeqCst);
                    if call == 0 {
                        Some(Box::new(FailingTransport {
                            sends: Arc::clone(&failed_sends),
                        }))
                    } else {
                        if call == 1 {
                            authorized.store(false, Ordering::SeqCst);
                        }
                        Some(Box::new(CountingTransport {
                            sends: Arc::clone(&successful_sends),
                            clears: Arc::clone(&clears),
                        }))
                    }
                },
            ),
            None
        );

        assert_eq!(failed_sends.load(Ordering::SeqCst), 1);
        assert_eq!(connect_calls.load(Ordering::SeqCst), 2);
        assert_eq!(successful_sends.load(Ordering::SeqCst), 0);
        {
            let guard = rpc.0.lock().expect("rpc lock");
            assert!(guard.client.is_none());
            assert!(guard.last_connect_attempt.is_none());
            assert!(guard.pending.is_none());
        }

        authorized.store(true, Ordering::SeqCst);
        assert_eq!(
            update_presence_with_connect(
                &rpc,
                PublicationToken(2),
                || authorized.load(Ordering::SeqCst),
                &quality,
                &state,
                None,
                &|| {
                    connect_calls.fetch_add(1, Ordering::SeqCst);
                    Some(Box::new(CountingTransport {
                        sends: Arc::clone(&successful_sends),
                        clears: Arc::clone(&clears),
                    }))
                },
            ),
            None
        );

        assert_eq!(connect_calls.load(Ordering::SeqCst), 3);
        assert_eq!(successful_sends.load(Ordering::SeqCst), 1);
        let guard = rpc.0.lock().expect("rpc lock");
        assert!(guard.client.is_some());
        assert!(guard.last_connect_attempt.is_some());
    }

    #[test]
    fn revocation_before_preexisting_send_preserves_connection() {
        let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
        let quality = AtomicBool::new(false);
        let connector = CountingConnector::new();
        let checks = AtomicUsize::new(0);
        let baseline = Instant::now()
            .checked_sub(CONNECT_RETRY_INTERVAL)
            .expect("baseline instant");
        {
            let mut guard = rpc.0.lock().expect("rpc lock");
            guard.client = Some(Box::new(CountingTransport {
                sends: Arc::clone(&connector.sends),
                clears: Arc::clone(&connector.clears),
            }));
            guard.last_connect_attempt = Some(baseline);
        }

        assert_eq!(
            update_presence_with_connect(
                &rpc,
                PublicationToken(1),
                || checks.fetch_add(1, Ordering::SeqCst) < 1,
                &quality,
                &playback_state(true),
                None,
                &|| connector.connect(),
            ),
            None
        );

        assert_eq!(connector.calls.load(Ordering::SeqCst), 0);
        assert_eq!(connector.sends.load(Ordering::SeqCst), 0);
        let guard = rpc.0.lock().expect("rpc lock");
        assert!(guard.client.is_some());
        assert_eq!(guard.last_connect_attempt, Some(baseline));
        assert!(guard.pending.is_none());
    }

    #[test]
    fn failed_initial_connect_revoked_reconnect_retains_backoff() {
        let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
        let quality = AtomicBool::new(false);
        let authorized = AtomicBool::new(true);
        let connect_calls = AtomicUsize::new(0);
        let successful_sends = Arc::new(AtomicUsize::new(0));
        let clears = Arc::new(AtomicUsize::new(0));
        let state = playback_state(true);

        assert_eq!(
            update_presence_with_connect(
                &rpc,
                PublicationToken(1),
                || authorized.load(Ordering::SeqCst),
                &quality,
                &state,
                None,
                &|| {
                    let call = connect_calls.fetch_add(1, Ordering::SeqCst);
                    if call == 0 {
                        None
                    } else {
                        if call == 1 {
                            authorized.store(false, Ordering::SeqCst);
                        }
                        Some(Box::new(CountingTransport {
                            sends: Arc::clone(&successful_sends),
                            clears: Arc::clone(&clears),
                        }))
                    }
                },
            ),
            None
        );

        assert_eq!(connect_calls.load(Ordering::SeqCst), 2);
        {
            let guard = rpc.0.lock().expect("rpc lock");
            assert!(guard.client.is_none());
            assert!(guard.last_connect_attempt.is_some());
            assert!(guard.pending.is_none());
        }

        authorized.store(true, Ordering::SeqCst);
        assert!(
            update_presence_with_connect(
                &rpc,
                PublicationToken(2),
                || authorized.load(Ordering::SeqCst),
                &quality,
                &state,
                None,
                &|| {
                    connect_calls.fetch_add(1, Ordering::SeqCst);
                    Some(Box::new(CountingTransport {
                        sends: Arc::clone(&successful_sends),
                        clears: Arc::clone(&clears),
                    }))
                },
            )
            .is_some()
        );

        assert_eq!(connect_calls.load(Ordering::SeqCst), 2);
        assert_eq!(successful_sends.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn revocation_after_failed_send_drops_dead_connection_and_allows_immediate_retry() {
        let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
        let quality = AtomicBool::new(false);
        let authorized = Arc::new(AtomicBool::new(true));
        let connect_calls = AtomicUsize::new(0);
        let failed_sends = Arc::new(AtomicUsize::new(0));
        let successful_sends = Arc::new(AtomicUsize::new(0));
        let clears = Arc::new(AtomicUsize::new(0));
        let state = playback_state(true);

        assert_eq!(
            update_presence_with_connect(
                &rpc,
                PublicationToken(1),
                || authorized.load(Ordering::SeqCst),
                &quality,
                &state,
                None,
                &|| {
                    connect_calls.fetch_add(1, Ordering::SeqCst);
                    Some(Box::new(RevokingFailTransport {
                        sends: Arc::clone(&failed_sends),
                        authorized: Arc::clone(&authorized),
                    }))
                },
            ),
            None
        );

        assert_eq!(failed_sends.load(Ordering::SeqCst), 1);
        assert_eq!(connect_calls.load(Ordering::SeqCst), 1);
        {
            let guard = rpc.0.lock().expect("rpc lock");
            assert!(guard.client.is_none());
            assert!(guard.last_connect_attempt.is_none());
            assert!(guard.pending.is_none());
        }

        authorized.store(true, Ordering::SeqCst);
        assert_eq!(
            update_presence_with_connect(
                &rpc,
                PublicationToken(2),
                || authorized.load(Ordering::SeqCst),
                &quality,
                &state,
                None,
                &|| {
                    connect_calls.fetch_add(1, Ordering::SeqCst);
                    Some(Box::new(CountingTransport {
                        sends: Arc::clone(&successful_sends),
                        clears: Arc::clone(&clears),
                    }))
                },
            ),
            None
        );

        assert_eq!(connect_calls.load(Ordering::SeqCst), 2);
        assert_eq!(successful_sends.load(Ordering::SeqCst), 1);
        let guard = rpc.0.lock().expect("rpc lock");
        assert!(guard.client.is_some());
        assert!(guard.last_connect_attempt.is_some());
    }

    #[test]
    fn revocation_after_failed_send_drops_preexisting_connection_and_restores_baseline() {
        let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
        let quality = AtomicBool::new(false);
        let authorized = Arc::new(AtomicBool::new(true));
        let failed_sends = Arc::new(AtomicUsize::new(0));
        let connector = CountingConnector::new();
        let baseline = Instant::now()
            .checked_sub(CONNECT_RETRY_INTERVAL + Duration::from_secs(1))
            .expect("baseline instant");
        {
            let mut guard = rpc.0.lock().expect("rpc lock");
            guard.client = Some(Box::new(RevokingFailTransport {
                sends: Arc::clone(&failed_sends),
                authorized: Arc::clone(&authorized),
            }));
            guard.last_connect_attempt = Some(baseline);
        }
        let state = playback_state(true);

        assert_eq!(
            update_presence_with_connect(
                &rpc,
                PublicationToken(1),
                || authorized.load(Ordering::SeqCst),
                &quality,
                &state,
                None,
                &|| connector.connect(),
            ),
            None
        );

        assert_eq!(failed_sends.load(Ordering::SeqCst), 1);
        assert_eq!(connector.calls.load(Ordering::SeqCst), 0);
        {
            let guard = rpc.0.lock().expect("rpc lock");
            assert!(guard.client.is_none());
            assert_eq!(guard.last_connect_attempt, Some(baseline));
            assert!(guard.pending.is_none());
        }

        authorized.store(true, Ordering::SeqCst);
        assert_eq!(
            update_presence_with_connect(
                &rpc,
                PublicationToken(2),
                || authorized.load(Ordering::SeqCst),
                &quality,
                &state,
                None,
                &|| connector.connect(),
            ),
            None
        );
        assert_eq!(connector.calls.load(Ordering::SeqCst), 1);
        assert_eq!(connector.sends.load(Ordering::SeqCst), 1);
        let guard = rpc.0.lock().expect("rpc lock");
        assert!(guard.client.is_some());
        assert!(guard.last_connect_attempt.is_some());
    }

    #[test]
    fn failed_initial_connect_revoked_after_send_attempt_retains_backoff() {
        let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
        let quality = AtomicBool::new(false);
        let connector = CountingConnector::new();
        let checks = AtomicUsize::new(0);
        let state = playback_state(true);

        assert_eq!(
            update_presence_with_connect(
                &rpc,
                PublicationToken(1),
                || checks.fetch_add(1, Ordering::SeqCst) < 3,
                &quality,
                &state,
                None,
                &|| {
                    connector.calls.fetch_add(1, Ordering::SeqCst);
                    None
                },
            ),
            None
        );

        assert_eq!(connector.calls.load(Ordering::SeqCst), 1);
        let baseline = {
            let guard = rpc.0.lock().expect("rpc lock");
            assert!(guard.client.is_none());
            assert!(guard.pending.is_none());
            guard
                .last_connect_attempt
                .expect("failed connect backoff should be retained")
        };

        assert!(
            update_presence_with_connect(
                &rpc,
                PublicationToken(2),
                || true,
                &quality,
                &state,
                None,
                &|| connector.connect(),
            )
            .is_some()
        );
        assert_eq!(connector.calls.load(Ordering::SeqCst), 1);
        let guard = rpc.0.lock().expect("rpc lock");
        assert_eq!(guard.last_connect_attempt, Some(baseline));
        assert!(guard.client.is_none());
    }

    #[test]
    fn revocation_during_reconnected_send_drops_dead_connection_and_allows_immediate_retry() {
        let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
        let quality = AtomicBool::new(false);
        let authorized = Arc::new(AtomicBool::new(true));
        let connect_calls = AtomicUsize::new(0);
        let failed_sends = Arc::new(AtomicUsize::new(0));
        let revoking_failed_sends = Arc::new(AtomicUsize::new(0));
        let successful_sends = Arc::new(AtomicUsize::new(0));
        let clears = Arc::new(AtomicUsize::new(0));
        let state = playback_state(true);

        assert_eq!(
            update_presence_with_connect(
                &rpc,
                PublicationToken(1),
                || authorized.load(Ordering::SeqCst),
                &quality,
                &state,
                None,
                &|| {
                    let call = connect_calls.fetch_add(1, Ordering::SeqCst);
                    if call == 0 {
                        Some(Box::new(FailingTransport {
                            sends: Arc::clone(&failed_sends),
                        }))
                    } else {
                        Some(Box::new(RevokingFailTransport {
                            sends: Arc::clone(&revoking_failed_sends),
                            authorized: Arc::clone(&authorized),
                        }))
                    }
                },
            ),
            None
        );

        assert_eq!(failed_sends.load(Ordering::SeqCst), 1);
        assert_eq!(revoking_failed_sends.load(Ordering::SeqCst), 1);
        assert_eq!(connect_calls.load(Ordering::SeqCst), 2);
        {
            let guard = rpc.0.lock().expect("rpc lock");
            assert!(guard.client.is_none());
            assert!(guard.last_connect_attempt.is_none());
            assert!(guard.pending.is_none());
        }

        authorized.store(true, Ordering::SeqCst);
        assert_eq!(
            update_presence_with_connect(
                &rpc,
                PublicationToken(2),
                || authorized.load(Ordering::SeqCst),
                &quality,
                &state,
                None,
                &|| {
                    connect_calls.fetch_add(1, Ordering::SeqCst);
                    Some(Box::new(CountingTransport {
                        sends: Arc::clone(&successful_sends),
                        clears: Arc::clone(&clears),
                    }))
                },
            ),
            None
        );

        assert_eq!(connect_calls.load(Ordering::SeqCst), 3);
        assert_eq!(successful_sends.load(Ordering::SeqCst), 1);
        let guard = rpc.0.lock().expect("rpc lock");
        assert!(guard.client.is_some());
        assert!(guard.last_connect_attempt.is_some());
    }

    #[test]
    fn revocation_during_reconnected_send_after_failed_initial_connect_retains_backoff() {
        let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
        let quality = AtomicBool::new(false);
        let authorized = Arc::new(AtomicBool::new(true));
        let connect_calls = AtomicUsize::new(0);
        let revoking_failed_sends = Arc::new(AtomicUsize::new(0));
        let state = playback_state(true);

        assert_eq!(
            update_presence_with_connect(
                &rpc,
                PublicationToken(1),
                || authorized.load(Ordering::SeqCst),
                &quality,
                &state,
                None,
                &|| {
                    let call = connect_calls.fetch_add(1, Ordering::SeqCst);
                    if call == 0 {
                        None
                    } else {
                        Some(Box::new(RevokingFailTransport {
                            sends: Arc::clone(&revoking_failed_sends),
                            authorized: Arc::clone(&authorized),
                        }))
                    }
                },
            ),
            None
        );

        assert_eq!(connect_calls.load(Ordering::SeqCst), 2);
        assert_eq!(revoking_failed_sends.load(Ordering::SeqCst), 1);
        let baseline = {
            let guard = rpc.0.lock().expect("rpc lock");
            assert!(guard.client.is_none());
            assert!(guard.pending.is_none());
            guard
                .last_connect_attempt
                .expect("failed connect backoff should be retained")
        };

        authorized.store(true, Ordering::SeqCst);
        let connector = CountingConnector::new();
        assert!(
            update_presence_with_connect(
                &rpc,
                PublicationToken(2),
                || authorized.load(Ordering::SeqCst),
                &quality,
                &state,
                None,
                &|| connector.connect(),
            )
            .is_some()
        );
        assert_eq!(connector.calls.load(Ordering::SeqCst), 0);
        let guard = rpc.0.lock().expect("rpc lock");
        assert_eq!(guard.last_connect_attempt, Some(baseline));
        assert!(guard.client.is_none());
    }

    #[test]
    fn revocation_during_reconnected_send_drops_preexisting_connection_and_restores_baseline() {
        let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
        let quality = AtomicBool::new(false);
        let authorized = Arc::new(AtomicBool::new(true));
        let failed_sends = Arc::new(AtomicUsize::new(0));
        let revoking_failed_sends = Arc::new(AtomicUsize::new(0));
        let connect_calls = AtomicUsize::new(0);
        let baseline = Instant::now()
            .checked_sub(CONNECT_RETRY_INTERVAL + Duration::from_secs(1))
            .expect("baseline instant");
        {
            let mut guard = rpc.0.lock().expect("rpc lock");
            guard.client = Some(Box::new(FailingTransport {
                sends: Arc::clone(&failed_sends),
            }));
            guard.last_connect_attempt = Some(baseline);
        }
        let state = playback_state(true);

        assert_eq!(
            update_presence_with_connect(
                &rpc,
                PublicationToken(1),
                || authorized.load(Ordering::SeqCst),
                &quality,
                &state,
                None,
                &|| {
                    connect_calls.fetch_add(1, Ordering::SeqCst);
                    Some(Box::new(RevokingFailTransport {
                        sends: Arc::clone(&revoking_failed_sends),
                        authorized: Arc::clone(&authorized),
                    }))
                },
            ),
            None
        );

        assert_eq!(failed_sends.load(Ordering::SeqCst), 1);
        assert_eq!(revoking_failed_sends.load(Ordering::SeqCst), 1);
        assert_eq!(connect_calls.load(Ordering::SeqCst), 1);
        let guard = rpc.0.lock().expect("rpc lock");
        assert!(guard.client.is_none());
        assert_eq!(guard.last_connect_attempt, Some(baseline));
        assert!(guard.pending.is_none());
    }

    #[test]
    fn failed_initial_connect_revoked_during_connect_retains_backoff() {
        let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
        let quality = AtomicBool::new(false);
        let authorized = AtomicBool::new(true);
        let connect_calls = AtomicUsize::new(0);
        let successful_sends = Arc::new(AtomicUsize::new(0));
        let clears = Arc::new(AtomicUsize::new(0));
        let state = playback_state(true);

        assert_eq!(
            update_presence_with_connect(
                &rpc,
                PublicationToken(1),
                || authorized.load(Ordering::SeqCst),
                &quality,
                &state,
                None,
                &|| {
                    connect_calls.fetch_add(1, Ordering::SeqCst);
                    authorized.store(false, Ordering::SeqCst);
                    None
                },
            ),
            None
        );

        assert_eq!(connect_calls.load(Ordering::SeqCst), 1);
        {
            let guard = rpc.0.lock().expect("rpc lock");
            assert!(guard.client.is_none());
            assert!(guard.last_connect_attempt.is_some());
            assert!(guard.pending.is_none());
        }

        authorized.store(true, Ordering::SeqCst);
        assert!(
            update_presence_with_connect(
                &rpc,
                PublicationToken(2),
                || authorized.load(Ordering::SeqCst),
                &quality,
                &state,
                None,
                &|| {
                    connect_calls.fetch_add(1, Ordering::SeqCst);
                    Some(Box::new(CountingTransport {
                        sends: Arc::clone(&successful_sends),
                        clears: Arc::clone(&clears),
                    }))
                },
            )
            .is_some()
        );

        assert_eq!(connect_calls.load(Ordering::SeqCst), 1);
        assert_eq!(successful_sends.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn clear_disabled_presence_evaluates_disabled_after_acquiring_the_lock() {
        let rpc = DiscordRpcState(Mutex::new(DiscordRpcInner::new()));
        rpc.0.lock().unwrap().last_track_id = Some("track-1".to_string());

        clear_disabled_presence(&rpc, || {
            assert!(
                rpc.0.try_lock().is_err(),
                "disabled state must be checked while holding the RPC lock"
            );
            false
        });

        let guard = rpc.0.lock().unwrap();
        assert_eq!(guard.last_track_id.as_deref(), Some("track-1"));
    }

    #[test]
    fn disabled_clear_resets_recorded_presence_and_pending_flush() {
        let harness = BlockingRpc::new();
        {
            let mut guard = harness.rpc.0.lock().unwrap();
            guard.last_track_id = Some("track-1".to_string());
            guard.last_is_playing = true;
            guard.pending = Some(PendingPresence::new(
                PublicationToken(2),
                &playback_state(true),
                None,
            ));
        }

        clear_disabled_presence(&harness.rpc, || true);

        let guard = harness.rpc.0.lock().unwrap();
        assert_eq!(harness.cleared.load(Ordering::SeqCst), 1);
        assert!(guard.last_track_id.is_none());
        assert!(!guard.last_is_playing);
        assert!(guard.pending.is_none());
    }
}
