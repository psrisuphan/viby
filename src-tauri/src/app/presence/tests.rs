use super::*;
use crate::models::{AudioPathStatus, RepeatMode, Track};
use discord_rich_presence::activity::Activity;
use std::sync::atomic::AtomicUsize;

fn playback_state(progress_sequence: u64) -> PlaybackState {
    PlaybackState {
        is_playing: false,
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
        position_secs: 0.0,
        duration_secs: 240.0,
        progress_generation: 0,
        progress_sequence,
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

struct CountingClearTransport {
    clears: Arc<AtomicUsize>,
}

impl discord::ActivityTransport for CountingClearTransport {
    fn send(&mut self, _activity: Activity<'_>) -> bool {
        true
    }

    fn clear(&mut self) -> bool {
        self.clears.fetch_add(1, Ordering::SeqCst);
        true
    }
}

#[test]
fn disable_and_reenable_never_revives_a_request_or_publication() {
    let mut lifecycle = PresenceLifecycle::default();
    lifecycle.set_enabled(true, None);
    let old = lifecycle.next_publication();
    assert!(lifecycle.claim_fetch(old));
    assert!(!lifecycle.claim_fetch(old));
    lifecycle.set_enabled(false, None);
    assert!(!lifecycle.allows(old.generation));
    lifecycle.set_enabled(true, None);
    let new = lifecycle.next_publication();
    assert!(lifecycle.claim_fetch(new));
    assert!(lifecycle.finish_fetch(old.generation).is_none());
    assert!(lifecycle.fetching);
    assert!(!lifecycle.is_current(old));
}

#[test]
fn reenabling_rejects_queued_pre_enable_playback_events() {
    let mut lifecycle = PresenceLifecycle::default();
    lifecycle.set_enabled(true, Some(1));
    lifecycle.set_enabled(false, None);
    let fresh = playback_state(5);
    lifecycle.set_enabled(true, Some(fresh.progress_sequence));

    assert!(
        lifecycle.observe(Arc::new(playback_state(4))).is_none(),
        "an older event queued before enabling must not publish"
    );
    let publication = lifecycle
        .observe(Arc::new(fresh))
        .expect("fresh enable event");
    assert!(lifecycle.is_current(publication));
    assert!(lifecycle.is_current_revision(publication.revision));
}

#[test]
fn playback_during_enable_capture_is_not_dropped() {
    let presence = Arc::new(PresenceState::default());
    let (capture_started_tx, capture_started_rx) = mpsc::channel();
    let (release_capture_tx, release_capture_rx) = mpsc::channel();
    let (contention_tx, contention_rx) = mpsc::channel();

    let enabler = {
        let presence = Arc::clone(&presence);
        std::thread::spawn(move || {
            presence.enable_with_state(|| {
                capture_started_tx.send(()).unwrap();
                release_capture_rx.recv().unwrap();
                playback_state(1)
            })
        })
    };
    capture_started_rx.recv().unwrap();
    *presence.1.lock().unwrap() = Some(Arc::new(move |contended| {
        let _ = contention_tx.send(contended);
    }));

    let observer = {
        let presence = Arc::clone(&presence);
        std::thread::spawn(move || presence.observe(Arc::new(playback_state(2))))
    };
    let contended = contention_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("observer must reach the lifecycle lock");
    presence.1.lock().unwrap().take();
    release_capture_tx.send(()).unwrap();
    let fresh = enabler.join().expect("enabler thread");
    let observed = observer.join().expect("observer thread");
    assert!(
        contended,
        "observer must contend for the lifecycle lock while capture is in progress"
    );
    let newer_publication =
        observed.expect("a playback event observed while enabling must not be dropped");

    assert_eq!(fresh.progress_sequence, 1);
    // The fresh enable snapshot is emitted after enabling, but the newer
    // concurrent event must win as the final published state.
    assert!(presence.observe(Arc::new(fresh)).is_none());
    let lifecycle = presence.lock();
    assert_eq!(
        lifecycle
            .latest
            .as_ref()
            .map(|state| state.progress_sequence),
        Some(2)
    );
    assert!(lifecycle.is_current(newer_publication));
}

#[test]
fn newer_playback_rejects_an_already_queued_publication() {
    let mut lifecycle = PresenceLifecycle::default();
    lifecycle.set_enabled(true, None);
    let older = lifecycle.next_publication();
    let newer = lifecycle.next_publication();
    assert!(!lifecycle.is_current(older));
    assert!(lifecycle.is_current(newer));
    lifecycle.invalidate();
    assert!(!lifecycle.allows(newer.generation));
}

#[test]
fn invalidation_advances_revision_for_pending_flush_guard() {
    let mut lifecycle = PresenceLifecycle::default();
    lifecycle.set_enabled(true, None);
    let publication = lifecycle.next_publication();
    lifecycle.invalidate();
    assert!(!lifecycle.is_current(publication));
    assert!(!lifecycle.is_current_revision(publication.revision));
    assert_ne!(lifecycle.revision, publication.revision);
}

#[test]
fn playback_events_do_not_block_on_a_slow_presence_worker() {
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let (processed_tx, processed_rx) = mpsc::channel();
    let listener = spawn_presence_worker(move |state| {
        if state.progress_sequence == 0 {
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        }
        processed_tx.send(state.progress_sequence).unwrap();
    });

    listener(playback_state(0));
    started_rx.recv().unwrap();
    // The worker is blocked, but emitting the newer state still returns.
    listener(playback_state(1));
    release_tx.send(()).unwrap();
    assert_eq!(processed_rx.recv().unwrap(), 0);
    assert_eq!(processed_rx.recv().unwrap(), 1);
}

#[test]
fn pending_disable_clear_is_superseded_by_reenable() {
    // The deferred clear worker captures the generation returned by
    // `disable()` and rechecks it (via `allows_clear`) after acquiring the
    // RPC lock in `clear_disabled_presence`. Simulate that worker running
    // after a rapid disable -> enable cycle: it must not clear.
    let presence = PresenceState::default();
    presence.enable_with_state(|| playback_state(0));

    let clears = Arc::new(AtomicUsize::new(0));
    let rpc = discord::DiscordRpcState(Mutex::new(discord::DiscordRpcInner::new()));
    {
        let mut guard = rpc.0.lock().unwrap();
        guard.client = Some(Box::new(CountingClearTransport {
            clears: Arc::clone(&clears),
        }));
        guard.last_track_id = Some("track-1".to_string());
        guard.last_is_playing = true;
    }

    let pending_clear = presence.disable();
    assert!(
        presence.allows_clear(pending_clear),
        "a clear queued by this disable is valid while still disabled"
    );

    presence.enable_with_state(|| playback_state(0));
    assert!(
        !presence.allows_clear(pending_clear),
        "re-enabling must supersede the pending clear"
    );
    discord::clear_disabled_presence(&rpc, || presence.allows_clear(pending_clear));
    assert_eq!(
        clears.load(Ordering::SeqCst),
        0,
        "superseded clear must not touch Discord after re-enable"
    );
    assert_eq!(
        rpc.0.lock().unwrap().last_track_id.as_deref(),
        Some("track-1"),
        "superseded clear must not reset the recorded presence"
    );

    // A later disable issues a fresh token whose clear still runs.
    let second_clear = presence.disable();
    assert_ne!(second_clear, pending_clear);
    discord::clear_disabled_presence(&rpc, || presence.allows_clear(second_clear));
    assert_eq!(clears.load(Ordering::SeqCst), 1);
    let guard = rpc.0.lock().unwrap();
    assert!(guard.last_track_id.is_none());
    assert!(!guard.last_is_playing);
}

#[test]
fn changed_album_artist_invalidates_in_flight_lookup() {
    let mut lifecycle = PresenceLifecycle::default();
    lifecycle.set_enabled(true, None);
    let old = lifecycle.observe(Arc::new(playback_state(1))).unwrap();
    assert!(lifecycle.claim_fetch(old));
    let mut updated = playback_state(2);
    updated.current_track.as_mut().unwrap().album_artist = "Corrected".into();
    let new = lifecycle.observe(Arc::new(updated)).unwrap();
    assert!(!lifecycle.allows(old.generation));
    assert!(lifecycle.claim_fetch(new));
}
