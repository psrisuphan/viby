use super::*;

mod pending_pause;

#[test]
fn eof_survives_a_queue_edit_between_validation_and_commit() {
    let tickets = PlaybackTransitionTickets::default();
    let source = tickets.issue_play();
    tickets.commit_source(source);
    let eof = NextTransition::Source(source);
    let explicit = NextTransition::Explicit(source);
    assert!(eof.is_current(&tickets));
    tickets.issue_queue_edit();
    assert!(eof.is_current(&tickets));
    assert!(!explicit.is_current(&tickets));
    tickets.issue_stop();
    assert!(!eof.is_current(&tickets));
}

#[test]
fn commit_selected_track_reads_eq_override_without_sqlite_lookup() {
    use crate::audio::player::{AudioCommand, AudioPlayer};
    use crate::library::database::Database;
    use crate::library::database::test_support::{
        clear_track_read_hooks_for_test, set_before_track_read_hook_for_test,
    };
    use crate::models::{Track, TrackEqOverride};
    use crate::playback::preferences::PlaybackPreferencesStore;
    use crate::playback::transition::test_support::{
        playback_transition_is_locked, serialize_playback_transition_test,
    };
    use crate::playback::transition::{PLAYBACK_TRANSITION_TICKETS, lock_playback_transition};
    use std::cell::Cell;
    use std::rc::Rc;

    let _serial = serialize_playback_transition_test();
    let db = Database::open(":memory:").expect("open database");
    let track = Track {
        id: "advance-eq".to_string(),
        title: "Advance EQ".to_string(),
        artist: "Artist".to_string(),
        album: "Album".to_string(),
        album_artist: "Artist".to_string(),
        genre: String::new(),
        year: None,
        track_number: None,
        disc_number: None,
        duration_secs: 180.0,
        file_path: "/music/advance-eq.flac".to_string(),
        file_size: 0,
        replaygain_track_gain: None,
        replaygain_track_peak: None,
        normalization_source: None,
        file_modified_unix: None,
        date_added: "2024-01-01T00:00:00Z".to_string(),
    };
    db.upsert_track(&track).expect("seed track");
    let saved_override = TrackEqOverride {
        track_id: track.id.clone(),
        enabled: true,
        preamp_db: -3.0,
        gains: vec![0.25; 10],
        updated_at: "2024-02-01T00:00:00Z".to_string(),
    };
    db.save_track_eq_override(&saved_override)
        .expect("save override");

    let prefs_path =
        std::env::temp_dir().join(format!("viby-advance-eq-{}.json", uuid::Uuid::new_v4()));
    let preferences = PlaybackPreferencesStore::open(&prefs_path);
    let (player, commands) = AudioPlayer::new_without_audio_thread(&preferences);
    let sqlite_read_under_lock = Rc::new(Cell::new(None));
    let observed = Rc::clone(&sqlite_read_under_lock);
    set_before_track_read_hook_for_test(Box::new(move || {
        observed.set(Some(playback_transition_is_locked()));
    }));

    let ticket = PLAYBACK_TRANSITION_TICKETS.issue_play();
    let transition = lock_playback_transition().expect("transition lock");
    assert!(commit_selected_track(&player, &db, ticket, &track).expect("commit selected track"));
    drop(transition);

    assert_eq!(
        sqlite_read_under_lock.get(),
        None,
        "advance must read the EQ override from the in-memory mirror, not SQLite"
    );
    clear_track_read_hooks_for_test();
    let AudioCommand::LoadTrack(request) = commands.try_recv().expect("enqueued load") else {
        panic!("expected a load command");
    };
    let eq_override = request.track_eq_override.expect("cached eq override");
    assert!(eq_override.enabled);
    assert_eq!(eq_override.preamp_db, saved_override.preamp_db);
    assert_eq!(eq_override.gains, saved_override.gains);
    assert_eq!(eq_override.updated_at, saved_override.updated_at);
    let _ = std::fs::remove_file(prefs_path);
}

// Regression tests for review finding S2: selecting an unopenable queue entry
// must not stop the current track. The fixture plays A (cursor 0) with B and
// C queued, using the same no-audio-thread player harness as the start tests,
// plus a real history writer over an in-memory database.

use crate::audio::player::{AudioCommand, AudioPlayer};
use crate::library::database::Database;
use crate::library::play_history::PlayHistoryWriter;
use crate::models::{QueuePositionPayload, Track};
use crate::playback::queue::{PlaybackQueue, QueueState};
use crate::playback::transition::test_support::serialize_playback_transition_test;
use crate::playback::transition::{PLAYBACK_TRANSITION_TICKETS, PlaybackTransitionTicket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

struct QueueIndexHarness {
    db: Database,
    player: Arc<AudioPlayer>,
    commands: mpsc::Receiver<AudioCommand>,
    queue: Arc<QueueState>,
    history: Arc<PlayHistoryWriter>,
}

/// Blocked-preparation thread plus its release channels and observers.
type BlockedPlay = (
    JoinHandle<Result<(), AppError>>,
    mpsc::Receiver<()>,
    mpsc::Sender<()>,
    Arc<Mutex<Vec<QueuePositionPayload>>>,
    Arc<AtomicUsize>,
);

fn queue_index_track(id: &str, file_path: String) -> Track {
    Track {
        id: id.to_string(),
        title: format!("Track {id}"),
        artist: "Artist".to_string(),
        album: "Album".to_string(),
        album_artist: "Artist".to_string(),
        genre: String::new(),
        year: None,
        track_number: None,
        disc_number: None,
        duration_secs: 180.0,
        file_path,
        file_size: 0,
        replaygain_track_gain: None,
        replaygain_track_peak: None,
        normalization_source: None,
        file_modified_unix: None,
        date_added: "2024-01-01T00:00:00Z".to_string(),
    }
}

fn queue_index_harness(c_path: String) -> QueueIndexHarness {
    let db = Database::open(":memory:").expect("open database");
    let track_a = queue_index_track("a", "/music/a.wav".to_string());
    let track_b = queue_index_track("b", "/music/b.wav".to_string());
    let track_c = queue_index_track("c", c_path);
    for track in [&track_a, &track_b, &track_c] {
        db.upsert_track(track).expect("seed track");
    }

    let (player, commands) = AudioPlayer::new_for_test();
    player.seed_current_track_for_tests(track_a.clone(), 12.0);
    player.seed_playing_state_for_tests(true);

    let mut queue = PlaybackQueue::new();
    queue.add(track_a);
    queue.add(track_b);
    queue.add(track_c);
    queue.jump_to(0);

    QueueIndexHarness {
        db: db.clone(),
        player: Arc::new(player),
        commands,
        queue: Arc::new(QueueState(Mutex::new(queue))),
        history: Arc::new(PlayHistoryWriter::new(db).expect("history writer")),
    }
}

fn queue_index_wav_path(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "viby-queue-index-{label}-{}.wav",
        uuid::Uuid::new_v4()
    ))
}

fn write_queue_index_wav(path: &Path) {
    let samples: Vec<i16> = (0..800)
        .map(|i| if i % 2 == 0 { 1000 } else { -1000 })
        .collect();
    let data_len = (samples.len() * 2) as u32;
    let mut wav = Vec::with_capacity(44 + data_len as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&8_000u32.to_le_bytes());
    wav.extend_from_slice(&16_000u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        wav.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, wav).expect("write test wav");
}

impl QueueIndexHarness {
    /// Commit A as the live source, as a completed play of A would.
    fn seed_playing_source(&self) -> PlaybackTransitionTicket {
        let playing = PLAYBACK_TRANSITION_TICKETS.issue_play();
        PLAYBACK_TRANSITION_TICKETS.commit_source(playing);
        playing
    }

    fn assert_current_is_a(&self) {
        let queue = self.queue.0.lock().expect("queue lock");
        assert_eq!(queue.get_current_index(), Some(0));
        assert_eq!(queue.current().map(|track| track.id.as_str()), Some("a"));
        drop(queue);

        let state = self.player.get_state();
        assert_eq!(
            state.current_track.as_ref().map(|track| track.id.as_str()),
            Some("a"),
            "current player track must remain A"
        );
        assert!(state.is_playing, "current track must keep playing");
        assert_eq!(state.position_secs, 12.0);
        assert!(
            matches!(self.commands.try_recv(), Err(mpsc::TryRecvError::Empty)),
            "no load or stop command may be enqueued"
        );
    }

    fn history_ids(&self) -> Vec<String> {
        self.history.flush_for_test();
        self.db
            .play_history_track_ids_for_test()
            .expect("read play history")
    }

    /// Capture the click on `index` (as IPC ingress now does), then run
    /// `play_queue_index_inner` on a thread whose decoder preparation
    /// blocks on the first open until the test releases it.
    fn play_index_with_blocked_open(
        &self,
        ticket: PlaybackTransitionTicket,
        index: usize,
    ) -> BlockedPlay {
        let entry_id = capture_queue_click(&self.queue, index, ticket)
            .expect("entry capture should succeed")
            .expect("queue index should be in range");
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let emitted = Arc::new(Mutex::new(Vec::new()));
        let open_calls = Arc::new(AtomicUsize::new(0));

        let player = Arc::clone(&self.player);
        let queue = Arc::clone(&self.queue);
        let db = self.db.clone();
        let history = Arc::clone(&self.history);
        let thread_emitted = Arc::clone(&emitted);
        let thread_open_calls = Arc::clone(&open_calls);
        let handle = thread::spawn(move || {
            let open_started_tx = started_tx;
            let open = move |path: &str| {
                if thread_open_calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    let _ = open_started_tx.send(());
                    release_rx
                        .recv_timeout(Duration::from_secs(10))
                        .expect("test should release blocked decoder preparation");
                }
                crate::audio::decoder::open_track(path)
            };
            let emit = move |payload: &QueuePositionPayload| {
                thread_emitted
                    .lock()
                    .expect("emitted lock")
                    .push(payload.clone());
            };
            play_queue_index_inner(
                &player,
                &queue,
                &db,
                &history,
                ticket,
                Some(entry_id),
                open,
                &emit,
            )
        });
        (handle, started_rx, release_tx, emitted, open_calls)
    }
}

#[test]
fn play_queue_index_with_missing_file_preserves_current_track_cursor_and_history() {
    let _serial = serialize_playback_transition_test();
    let missing = queue_index_wav_path("missing");
    let _ = std::fs::remove_file(&missing);
    let harness = queue_index_harness(missing.to_string_lossy().into_owned());
    let playing = harness.seed_playing_source();
    let ticket = PLAYBACK_TRANSITION_TICKETS.issue_play();

    let emitted = Arc::new(Mutex::new(Vec::new()));
    let emit = {
        let emitted = Arc::clone(&emitted);
        move |payload: &QueuePositionPayload| {
            emitted.lock().expect("emitted lock").push(payload.clone());
        }
    };
    let entry_id = capture_queue_entry_id(&harness.queue, 2)
        .expect("entry capture should succeed")
        .expect("queue index should be in range");
    let result = play_queue_index_inner(
        &harness.player,
        &harness.queue,
        &harness.db,
        &harness.history,
        ticket,
        Some(entry_id),
        crate::audio::decoder::open_track,
        &emit,
    );

    assert!(
        result.is_err(),
        "an unopenable queued file must surface an error: {result:?}"
    );
    harness.assert_current_is_a();
    assert_eq!(
        harness.history_ids(),
        Vec::<String>::new(),
        "the failed track must not be recorded in history"
    );
    assert!(
        emitted.lock().unwrap().is_empty(),
        "no queue-position event may be emitted"
    );
    assert!(
        PLAYBACK_TRANSITION_TICKETS.for_source(playing).is_some(),
        "EOF ownership of the still-playing source must be restored so A can advance to B"
    );
    harness.history.shutdown();
}

#[test]
fn play_queue_index_with_openable_file_advances_exactly_once() {
    let _serial = serialize_playback_transition_test();
    let wav_path = queue_index_wav_path("openable");
    write_queue_index_wav(&wav_path);
    let harness = queue_index_harness(wav_path.to_string_lossy().into_owned());
    let playing = harness.seed_playing_source();
    let ticket = PLAYBACK_TRANSITION_TICKETS.issue_play();

    let emitted = Arc::new(Mutex::new(Vec::new()));
    let emit = {
        let emitted = Arc::clone(&emitted);
        move |payload: &QueuePositionPayload| {
            emitted.lock().expect("emitted lock").push(payload.clone());
        }
    };
    let entry_id = capture_queue_entry_id(&harness.queue, 2)
        .expect("entry capture should succeed")
        .expect("queue index should be in range");
    let result = play_queue_index_inner(
        &harness.player,
        &harness.queue,
        &harness.db,
        &harness.history,
        ticket,
        Some(entry_id),
        crate::audio::decoder::open_track,
        &emit,
    );
    result.expect("prepared queue entry should play");

    {
        let queue = harness.queue.0.lock().unwrap();
        assert_eq!(queue.get_current_index(), Some(2));
        assert_eq!(queue.current().map(|track| track.id.as_str()), Some("c"));
    }
    let AudioCommand::LoadTrack(request) = harness.commands.try_recv().expect("one load") else {
        panic!("expected exactly one load command");
    };
    assert_eq!(request.ticket, ticket);
    assert_eq!(request.track.id, "c");
    assert_eq!(request.path, wav_path.to_string_lossy());
    assert!(
        request.prepared_source.is_some(),
        "the prepared decoder source must be handed to the audio thread"
    );
    drop(request);
    assert!(
        matches!(harness.commands.try_recv(), Err(mpsc::TryRecvError::Empty)),
        "exactly one load may be enqueued"
    );
    assert_eq!(harness.history_ids(), ["c"]);
    let emitted = emitted.lock().unwrap();
    assert_eq!(
        emitted.len(),
        1,
        "exactly one position event may be emitted"
    );
    assert_eq!(emitted[0].current_index, Some(2));
    drop(emitted);
    assert!(PLAYBACK_TRANSITION_TICKETS.is_current(ticket));
    assert!(PLAYBACK_TRANSITION_TICKETS.for_source(playing).is_none());
    harness.history.shutdown();
    let _ = std::fs::remove_file(&wav_path);
}

#[test]
fn stop_during_queue_index_preparation_supersedes_without_touching_current_track() {
    let _serial = serialize_playback_transition_test();
    let wav_path = queue_index_wav_path("superseded");
    write_queue_index_wav(&wav_path);
    let harness = queue_index_harness(wav_path.to_string_lossy().into_owned());
    let playing = harness.seed_playing_source();
    let ticket = PLAYBACK_TRANSITION_TICKETS.issue_play();
    let (handle, started_rx, release_tx, emitted, open_calls) =
        harness.play_index_with_blocked_open(ticket, 2);

    started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("preparation should reach the decoder open");
    let _stop = PLAYBACK_TRANSITION_TICKETS.issue_stop();
    release_tx.send(()).expect("release preparation");
    let result = handle.join().expect("play thread should finish");
    assert!(result.is_ok(), "a superseded play returns Ok: {result:?}");
    assert_eq!(open_calls.load(Ordering::SeqCst), 1);

    harness.assert_current_is_a();
    assert_eq!(harness.history_ids(), Vec::<String>::new());
    assert!(emitted.lock().unwrap().is_empty());
    assert!(
        PLAYBACK_TRANSITION_TICKETS.for_source(playing).is_none(),
        "the Stop ticket revokes the previous source"
    );
    harness.history.shutdown();
    let _ = std::fs::remove_file(&wav_path);
}

#[test]
fn newer_play_during_queue_index_preparation_supersedes_without_touching_current_track() {
    let _serial = serialize_playback_transition_test();
    let wav_path = queue_index_wav_path("superseded-by-play");
    write_queue_index_wav(&wav_path);
    let harness = queue_index_harness(wav_path.to_string_lossy().into_owned());
    let playing = harness.seed_playing_source();
    let ticket = PLAYBACK_TRANSITION_TICKETS.issue_play();
    let (handle, started_rx, release_tx, emitted, open_calls) =
        harness.play_index_with_blocked_open(ticket, 2);

    started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("preparation should reach the decoder open");
    let newer = PLAYBACK_TRANSITION_TICKETS.issue_play();
    assert!(PLAYBACK_TRANSITION_TICKETS.is_current(newer));
    assert!(!PLAYBACK_TRANSITION_TICKETS.is_current(ticket));
    release_tx.send(()).expect("release preparation");
    let result = handle.join().expect("play thread should finish");
    assert!(result.is_ok(), "a superseded play returns Ok: {result:?}");
    assert_eq!(open_calls.load(Ordering::SeqCst), 1);

    // After release, the stale queue-index play must commit nothing: no
    // load/stop command, no cursor or player change, no history, no event.
    harness.assert_current_is_a();
    assert_eq!(harness.history_ids(), Vec::<String>::new());
    assert!(
        emitted.lock().unwrap().is_empty(),
        "no queue-position event may be emitted for a superseded play"
    );
    assert!(
        PLAYBACK_TRANSITION_TICKETS.is_current(newer),
        "the newer play remains the latest request"
    );
    assert!(
        PLAYBACK_TRANSITION_TICKETS.for_source(playing).is_none(),
        "the newer pending play owns the transition slot"
    );
    PLAYBACK_TRANSITION_TICKETS.abandon_play(newer);
    harness.history.shutdown();
    let _ = std::fs::remove_file(&wav_path);
}

#[test]
fn play_queue_index_out_of_range_is_silent_noop_and_restores_eof_ownership() {
    let _serial = serialize_playback_transition_test();
    let harness = queue_index_harness("/music/c.wav".to_string());
    let playing = harness.seed_playing_source();
    let ticket = PLAYBACK_TRANSITION_TICKETS.issue_play();

    // Ingress capture of an out-of-range index yields no entry.
    let entry_id =
        capture_queue_entry_id(&harness.queue, 99).expect("entry capture should succeed");
    assert_eq!(entry_id, None);

    let emitted = Arc::new(Mutex::new(Vec::new()));
    let emit = {
        let emitted = Arc::clone(&emitted);
        move |payload: &QueuePositionPayload| {
            emitted.lock().expect("emitted lock").push(payload.clone());
        }
    };
    let result = play_queue_index_inner(
        &harness.player,
        &harness.queue,
        &harness.db,
        &harness.history,
        ticket,
        entry_id,
        |_: &str| panic!("an out-of-range queue index must not open any file"),
        &emit,
    );
    result.expect("an out-of-range queue index is a silent no-op");

    harness.assert_current_is_a();
    assert_eq!(harness.history_ids(), Vec::<String>::new());
    assert!(emitted.lock().unwrap().is_empty());
    assert!(
        PLAYBACK_TRANSITION_TICKETS.for_source(playing).is_some(),
        "EOF ownership of the still-playing source must be restored"
    );
    harness.history.shutdown();
}

#[test]
fn queue_reorder_during_preparation_replays_the_same_entry_at_its_new_position() {
    let _serial = serialize_playback_transition_test();
    let wav_path = queue_index_wav_path("moved");
    write_queue_index_wav(&wav_path);
    let harness = queue_index_harness(wav_path.to_string_lossy().into_owned());
    harness.seed_playing_source();
    let ticket = PLAYBACK_TRANSITION_TICKETS.issue_play();
    let (handle, started_rx, release_tx, emitted, open_calls) =
        harness.play_index_with_blocked_open(ticket, 2);

    started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("preparation should reach the decoder open");
    {
        let mut queue = harness.queue.0.lock().unwrap();
        queue.move_item(2, 1);
        assert_eq!(queue.get_current_index(), Some(0));
    }
    release_tx.send(()).expect("release preparation");
    let result = handle.join().expect("play thread should finish");
    result.expect("the moved entry should still play");

    assert_eq!(
        open_calls.load(Ordering::SeqCst),
        2,
        "a queue revision change must re-prepare under the proven retry loop"
    );
    {
        let queue = harness.queue.0.lock().unwrap();
        assert_eq!(queue.get_current_index(), Some(1));
        assert_eq!(queue.current().map(|track| track.id.as_str()), Some("c"));
    }
    let AudioCommand::LoadTrack(request) = harness.commands.try_recv().expect("one load") else {
        panic!("expected exactly one load command");
    };
    assert_eq!(request.track.id, "c");
    drop(request);
    assert_eq!(harness.history_ids(), ["c"]);
    let emitted = emitted.lock().unwrap();
    assert_eq!(emitted.len(), 1);
    assert_eq!(emitted[0].current_index, Some(1));
    drop(emitted);
    harness.history.shutdown();
    let _ = std::fs::remove_file(&wav_path);
}

#[test]
fn superseded_queue_click_that_cannot_open_returns_no_error() {
    let _serial = serialize_playback_transition_test();
    let missing = queue_index_wav_path("superseded-missing");
    let harness = queue_index_harness(missing.to_string_lossy().into_owned());
    for stop in [false, true] {
        harness.seed_playing_source();
        let ticket = PLAYBACK_TRANSITION_TICKETS.issue_play();
        let (handle, started_rx, release_tx, emitted, _) =
            harness.play_index_with_blocked_open(ticket, 2);
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("preparation should reach the decoder open");
        let newer = if stop {
            PLAYBACK_TRANSITION_TICKETS.issue_stop()
        } else {
            PLAYBACK_TRANSITION_TICKETS.issue_play()
        };
        release_tx.send(()).expect("release preparation");
        let result = handle.join().expect("play thread should finish");
        assert!(result.is_ok(), "stop={stop}: {result:?}");
        assert!(PLAYBACK_TRANSITION_TICKETS.is_current(newer));
        assert!(emitted.lock().unwrap().is_empty());
        harness.assert_current_is_a();
        PLAYBACK_TRANSITION_TICKETS.source_stopped(newer);
    }
    harness.history.shutdown();
}

// Queue additions admitted while a clicked entry is still opening. C is the
// clicked entry (the only openable file) and D is the added track.

use crate::library::database::test_support::set_before_track_read_hook_for_test;
use crate::playback::queue_service::{
    add_track_next, add_tracks_next, mutate_queue_with_resolved, resolve_queue_track,
};
use crate::playback::transition::playback_ipc_ingress_ticket;

#[derive(Clone, Copy, Debug)]
enum Addition {
    Append,
    Next,
    BatchNext,
}

const ADDITIONS: [Addition; 3] = [Addition::Append, Addition::Next, Addition::BatchNext];

impl QueueIndexHarness {
    /// Play order `order` with `current` as the cursor.
    fn arrange<const N: usize>(&self, order: [&str; N], current: &str) {
        let mut queue = self.queue.0.lock().unwrap();
        for (to, id) in order.into_iter().enumerate() {
            let tracks = queue.get_play_order_tracks();
            let from = tracks.iter().position(|track| track.id == id);
            queue.move_item(from.expect("arranged track is queued"), to);
        }
        queue.jump_to(order.iter().position(|id| *id == current).unwrap());
    }

    fn add_d_to_library(&self) {
        self.db
            .upsert_track(&queue_index_track("d", "/music/d.wav".to_string()))
            .expect("seed added track");
    }

    fn click(&self, index: usize) -> (PlaybackTransitionTicket, BlockedPlay) {
        let ticket = PLAYBACK_TRANSITION_TICKETS.issue_play();
        let play = self.play_index_with_blocked_open(ticket, index);
        play.1
            .recv_timeout(Duration::from_secs(5))
            .expect("preparation should reach the decoder open");
        (ticket, play)
    }

    fn issue_addition(&self, addition: Addition) -> PlaybackTransitionTicket {
        let command = match addition {
            Addition::Append => "add_to_queue",
            Addition::Next => "add_to_queue_next",
            Addition::BatchNext => "add_tracks_to_queue_next",
        };
        playback_ipc_ingress_ticket(&PLAYBACK_TRANSITION_TICKETS, command).unwrap()
    }

    fn apply_addition(&self, addition: Addition, ticket: PlaybackTransitionTicket) {
        match addition {
            Addition::Append => mutate_queue_with_resolved(
                &PLAYBACK_TRANSITION_TICKETS,
                Some(ticket),
                &self.queue,
                &self.db,
                || resolve_queue_track(&self.db, "d"),
                |queue, track| queue.add(track),
                |_| {},
            )
            .map(|_| ()),
            Addition::Next => add_track_next(&self.queue, &self.db, "d", ticket, |_| {}),
            Addition::BatchNext => {
                add_tracks_next(&self.queue, &self.db, &["d".to_string()], ticket, |_| {})
            }
        }
        .expect("queue addition");
    }

    fn order_and_current(&self) -> (String, Option<String>) {
        let queue = self.queue.0.lock().unwrap();
        let order = queue.get_play_order_tracks();
        (
            order.iter().map(|track| track.id.as_str()).collect(),
            queue.current().map(|track| track.id.clone()),
        )
    }

    /// IDs of the loads sent to the audio thread, with `stop` for a Stop.
    fn sent_commands(&self) -> Vec<String> {
        self.commands
            .try_iter()
            .map(|command| match command {
                AudioCommand::LoadTrack(request) => request.track.id.clone(),
                AudioCommand::Stop(_) => "stop".to_string(),
                _ => "other".to_string(),
            })
            .collect()
    }
}

fn openable_harness(label: &str) -> (QueueIndexHarness, PathBuf) {
    let wav_path = queue_index_wav_path(label);
    write_queue_index_wav(&wav_path);
    let harness = queue_index_harness(wav_path.to_string_lossy().into_owned());
    harness.add_d_to_library();
    (harness, wav_path)
}

#[test]
fn queue_addition_applied_before_the_clicked_entry_opens_keeps_both() {
    let _serial = serialize_playback_transition_test();
    for addition in ADDITIONS {
        let (harness, wav_path) = openable_harness("add-first");
        harness.arrange(["a", "c", "b"], "a");
        let playing = harness.seed_playing_source();
        let (click, (handle, _, release_tx, emitted, open_calls)) = harness.click(1);

        let ticket = harness.issue_addition(addition);
        harness.apply_addition(addition, ticket);
        let expected = match addition {
            Addition::Append => "acbd",
            Addition::Next | Addition::BatchNext => "acdb",
        };
        assert_eq!(
            harness.order_and_current(),
            (expected.to_string(), Some("a".to_string())),
            "{addition:?}"
        );

        release_tx.send(()).expect("release preparation");
        handle.join().unwrap().expect("the click should still play");
        assert_eq!(
            open_calls.load(Ordering::SeqCst),
            2,
            "{addition:?}: the changed queue revision must re-prepare"
        );
        assert_eq!(
            harness.order_and_current(),
            (expected.to_string(), Some("c".to_string())),
            "{addition:?}"
        );
        assert_eq!(harness.sent_commands(), ["c"], "{addition:?}");
        assert_eq!(harness.history_ids(), ["c"]);
        assert_eq!(emitted.lock().unwrap().len(), 1);
        assert!(PLAYBACK_TRANSITION_TICKETS.for_source(click).is_some());
        assert!(PLAYBACK_TRANSITION_TICKETS.for_source(playing).is_none());
        harness.history.shutdown();
        let _ = std::fs::remove_file(&wav_path);
    }
}

#[test]
fn queue_addition_still_resolving_when_the_click_commits_keeps_both() {
    let _serial = serialize_playback_transition_test();
    for addition in ADDITIONS {
        let (harness, wav_path) = openable_harness("click-first");
        harness.arrange(["a", "c", "b"], "a");
        harness.seed_playing_source();
        let (_, (handle, _, release_tx, _, open_calls)) = harness.click(1);

        let ticket = harness.issue_addition(addition);
        // Let the click commit while the addition is reading its rows.
        let queue = Arc::clone(&harness.queue);
        set_before_track_read_hook_for_test(Box::new(move || {
            release_tx.send(()).expect("release preparation");
            handle.join().unwrap().expect("the click should play");
            let current = queue.0.lock().unwrap().current().cloned();
            assert_eq!(current.map(|track| track.id).as_deref(), Some("c"));
        }));
        harness.apply_addition(addition, ticket);

        let expected = match addition {
            Addition::Append => "acbd",
            Addition::Next | Addition::BatchNext => "acdb",
        };
        assert_eq!(open_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            harness.order_and_current(),
            (expected.to_string(), Some("c".to_string())),
            "{addition:?}"
        );
        assert_eq!(harness.sent_commands(), ["c"], "{addition:?}");
        harness.history.shutdown();
        let _ = std::fs::remove_file(&wav_path);
    }
}

#[test]
fn play_next_follows_a_pending_click_in_shuffled_play_order() {
    let _serial = serialize_playback_transition_test();
    for addition in [Addition::Next, Addition::BatchNext] {
        let (harness, wav_path) = openable_harness("shuffled");
        harness.queue.0.lock().unwrap().set_shuffle(true);
        // Pin a play order that differs from the natural order.
        harness.arrange(["a", "c", "b"], "a");
        harness.seed_playing_source();
        let (_, (handle, _, release_tx, _, _)) = harness.click(1);
        let ticket = harness.issue_addition(addition);
        harness.apply_addition(addition, ticket);
        release_tx.send(()).expect("release preparation");
        handle.join().unwrap().expect("the click should still play");

        assert_eq!(
            harness.order_and_current(),
            ("acdb".to_string(), Some("c".to_string())),
            "{addition:?}"
        );
        harness.history.shutdown();
        let _ = std::fs::remove_file(&wav_path);
    }
}

#[test]
fn play_next_after_an_earlier_pending_click_keeps_the_cursor_on_the_playing_track() {
    let _serial = serialize_playback_transition_test();
    for addition in [Addition::Next, Addition::BatchNext] {
        let (harness, wav_path) = openable_harness("earlier");
        harness.arrange(["c", "a", "b"], "a");
        harness.seed_playing_source();
        let (_, (handle, _, release_tx, _, _)) = harness.click(0);
        let ticket = harness.issue_addition(addition);
        harness.apply_addition(addition, ticket);
        assert_eq!(
            harness.order_and_current(),
            ("cdab".to_string(), Some("a".to_string())),
            "{addition:?}: A is still playing"
        );
        release_tx.send(()).expect("release preparation");
        handle.join().unwrap().expect("the click should still play");
        assert_eq!(
            harness.order_and_current(),
            ("cdab".to_string(), Some("c".to_string())),
            "{addition:?}"
        );
        harness.history.shutdown();
        let _ = std::fs::remove_file(&wav_path);
    }
}

#[test]
fn clicked_entry_that_cannot_open_after_an_addition_still_reports_the_error() {
    let _serial = serialize_playback_transition_test();
    let missing = queue_index_wav_path("add-missing");
    let harness = queue_index_harness(missing.to_string_lossy().into_owned());
    harness.add_d_to_library();
    let playing = harness.seed_playing_source();
    let (_, (handle, _, release_tx, _, _)) = harness.click(2);
    let ticket = harness.issue_addition(Addition::Append);
    harness.apply_addition(Addition::Append, ticket);
    release_tx.send(()).expect("release preparation");

    assert!(
        handle.join().unwrap().is_err(),
        "nothing replaced the click, so its failure must be reported"
    );
    harness.assert_current_is_a();
    assert_eq!(harness.order_and_current().0, "abcd");
    assert!(
        PLAYBACK_TRANSITION_TICKETS.for_source(playing).is_some(),
        "the failed click must return ownership to A"
    );
    harness.history.shutdown();
}

#[test]
fn newer_play_stop_or_clear_after_an_addition_still_cancels_the_click() {
    let _serial = serialize_playback_transition_test();
    let cancellations: [fn() -> PlaybackTransitionTicket; 3] = [
        || PLAYBACK_TRANSITION_TICKETS.issue_play(),
        || PLAYBACK_TRANSITION_TICKETS.issue_stop(),
        || PLAYBACK_TRANSITION_TICKETS.issue_queue_edit(),
    ];
    for cancel in cancellations {
        let (harness, wav_path) = openable_harness("cancelled");
        harness.seed_playing_source();
        let (_, (handle, _, release_tx, emitted, open_calls)) = harness.click(2);
        let ticket = harness.issue_addition(Addition::Append);
        harness.apply_addition(Addition::Append, ticket);
        let newer = cancel();
        release_tx.send(()).expect("release preparation");
        handle
            .join()
            .unwrap()
            .expect("a superseded click returns Ok");

        assert_eq!(open_calls.load(Ordering::SeqCst), 1);
        harness.assert_current_is_a();
        assert!(emitted.lock().unwrap().is_empty());
        PLAYBACK_TRANSITION_TICKETS.source_stopped(newer);
        harness.history.shutdown();
        let _ = std::fs::remove_file(&wav_path);
    }
}

// Next and Previous pressed while a clicked entry is still opening.

use crate::models::RepeatMode;

#[derive(Clone, Copy, Debug)]
enum Navigation {
    Next,
    Previous,
    Skip(i32),
}

impl QueueIndexHarness {
    /// Drive the production navigation behind the transport commands.
    fn navigate(&self, navigation: Navigation) {
        let emit = |_: &QueuePositionPayload| {};
        match navigation {
            Navigation::Next => advance_to_next_inner(
                true,
                &self.player,
                &self.queue,
                &self.db,
                &self.history,
                NextTransition::Explicit(request_playback_navigation()),
                &emit,
            )
            .map(|_| ()),
            Navigation::Previous => previous_track_inner(
                true,
                &self.player,
                &self.queue,
                &self.db,
                &self.history,
                request_playback_navigation(),
                &emit,
            ),
            Navigation::Skip(delta) => skip_tracks_inner(
                delta,
                true,
                &self.player,
                &self.queue,
                &self.db,
                &self.history,
                &emit,
            ),
        }
        .expect("navigation");
    }
}

/// Harness with D queued as well, playing `current` in play order `order`.
fn navigation_harness(order: [&str; 4], current: &str, shuffle: bool) -> QueueIndexHarness {
    let harness = queue_index_harness("/music/c.wav".to_string());
    harness.add_d_to_library();
    {
        let mut queue = harness.queue.0.lock().unwrap();
        queue.add(queue_index_track("d", "/music/d.wav".to_string()));
        queue.set_shuffle(shuffle);
    }
    harness.arrange(order, current);
    harness.seed_playing_source();
    harness
}

/// Click `clicked`, navigate while it opens, then let it finish. Returns the
/// commands sent to the audio thread and the resulting current track.
fn click_then_navigate(
    harness: &QueueIndexHarness,
    clicked: &str,
    navigation: Navigation,
) -> (Vec<String>, Option<String>) {
    let index = harness.order_and_current().0.find(clicked).unwrap();
    let (_, (handle, _, release_tx, emitted, _)) = harness.click(index);
    harness.navigate(navigation);
    release_tx.send(()).expect("release preparation");
    handle
        .join()
        .unwrap()
        .expect("a superseded click returns Ok");
    assert!(emitted.lock().unwrap().is_empty());
    harness.history.shutdown();
    (harness.sent_commands(), harness.order_and_current().1)
}

#[test]
fn navigation_steps_from_the_pending_queue_click() {
    let _serial = serialize_playback_transition_test();
    let natural = ["a", "b", "c", "d"];
    let shuffled = ["a", "c", "d", "b"];
    for (order, shuffle, clicked, navigation, expected) in [
        (natural, false, "c", Navigation::Next, "d"),
        (natural, false, "c", Navigation::Previous, "b"),
        (natural, false, "c", Navigation::Skip(1), "d"),
        (natural, false, "b", Navigation::Skip(2), "d"),
        (natural, false, "d", Navigation::Skip(-2), "b"),
        (shuffled, true, "c", Navigation::Next, "d"),
        (shuffled, true, "b", Navigation::Previous, "d"),
        (shuffled, true, "c", Navigation::Skip(2), "b"),
    ] {
        let harness = navigation_harness(order, "a", shuffle);
        assert_eq!(
            click_then_navigate(&harness, clicked, navigation),
            (vec![expected.to_string()], Some(expected.to_string())),
            "click {clicked}, {navigation:?}, shuffle={shuffle}"
        );
    }
}

#[test]
fn backward_navigation_from_a_clicked_first_entry_loads_that_entry() {
    let _serial = serialize_playback_transition_test();
    for navigation in [
        Navigation::Previous,
        Navigation::Skip(-1),
        Navigation::Skip(-3),
    ] {
        // Without the click, going back from B would play A.
        let harness = navigation_harness(["c", "a", "b", "d"], "b", false);
        assert_eq!(
            click_then_navigate(&harness, "c", navigation),
            (vec!["c".to_string()], Some("c".to_string())),
            "{navigation:?}"
        );
    }

    let harness = navigation_harness(["c", "a", "b", "d"], "b", false);
    let repeat = RepeatMode::All;
    harness.queue.0.lock().unwrap().set_repeat_mode(repeat);
    assert_eq!(
        click_then_navigate(&harness, "c", Navigation::Previous),
        (vec!["d".to_string()], Some("d".to_string())),
        "repeat-all still wraps"
    );
}

#[test]
fn forward_navigation_past_a_clicked_last_entry_stops() {
    let _serial = serialize_playback_transition_test();
    for navigation in [Navigation::Next, Navigation::Skip(1)] {
        let harness = navigation_harness(["a", "b", "c", "d"], "a", false);
        assert_eq!(
            click_then_navigate(&harness, "d", navigation),
            (vec!["stop".to_string()], None),
            "{navigation:?}"
        );
    }
}

#[test]
fn navigation_falls_back_to_the_cursor_when_the_clicked_entry_was_removed() {
    let _serial = serialize_playback_transition_test();
    for (navigation, expected) in [
        (Navigation::Next, "d"),
        (Navigation::Previous, "a"),
        (Navigation::Skip(1), "d"),
        (Navigation::Skip(-1), "a"),
    ] {
        let harness = navigation_harness(["c", "a", "b", "d"], "b", false);
        let (_, (handle, _, release_tx, _, _)) = harness.click(0);
        harness.queue.0.lock().unwrap().remove(0);
        harness.navigate(navigation);
        release_tx.send(()).expect("release preparation");
        handle
            .join()
            .unwrap()
            .expect("a superseded click returns Ok");
        assert_eq!(harness.sent_commands(), [expected], "{navigation:?}");
        assert_eq!(harness.order_and_current().1.as_deref(), Some(expected));
        harness.history.shutdown();
    }
}

#[test]
fn navigation_replacing_an_unstarted_navigation_keeps_the_clicked_base() {
    let _serial = serialize_playback_transition_test();
    let harness = navigation_harness(["a", "b", "c", "d"], "a", false);
    let (_, (handle, _, release_tx, _, _)) = harness.click(2);
    let first = request_playback_navigation();
    harness.navigate(Navigation::Next);
    assert!(!PLAYBACK_TRANSITION_TICKETS.is_current(first));
    assert_eq!(harness.sent_commands(), ["d"]);

    // Once a navigation has committed, the next one steps from its track.
    harness.navigate(Navigation::Previous);
    assert_eq!(harness.sent_commands(), ["c"]);
    harness.navigate(Navigation::Previous);
    assert_eq!(harness.sent_commands(), ["b"]);

    release_tx.send(()).expect("release preparation");
    handle
        .join()
        .unwrap()
        .expect("a superseded click returns Ok");
    assert!(harness.sent_commands().is_empty());
    harness.history.shutdown();
}

#[test]
fn next_after_play_next_plays_the_track_added_behind_the_click() {
    let _serial = serialize_playback_transition_test();
    let (harness, wav_path) = openable_harness("add-then-next");
    harness.arrange(["a", "c", "b"], "a");
    harness.seed_playing_source();
    let (_, (handle, _, release_tx, _, _)) = harness.click(1);
    let ticket = harness.issue_addition(Addition::Next);
    harness.apply_addition(Addition::Next, ticket);
    harness.navigate(Navigation::Next);
    release_tx.send(()).expect("release preparation");
    handle
        .join()
        .unwrap()
        .expect("a superseded click returns Ok");
    assert_eq!(harness.sent_commands(), ["d"]);
    assert_eq!(
        harness.order_and_current(),
        ("acdb".to_string(), Some("d".to_string()))
    );
    harness.history.shutdown();
    let _ = std::fs::remove_file(&wav_path);
}

#[test]
fn eof_advancement_ignores_the_pending_queue_click() {
    let _serial = serialize_playback_transition_test();
    let harness = navigation_harness(["a", "b", "c", "d"], "a", false);
    let playing = harness.seed_playing_source();
    let click = PLAYBACK_TRANSITION_TICKETS.issue_play();
    capture_queue_click(&harness.queue, 2, click).expect("capture click");
    let advance = || {
        advance_to_next_inner(
            false,
            &harness.player,
            &harness.queue,
            &harness.db,
            &harness.history,
            NextTransition::Source(playing),
            &|_| {},
        )
        .expect("EOF advancement")
    };

    assert_eq!(advance(), AdvanceOutcome::Deferred);
    assert!(harness.sent_commands().is_empty());
    PLAYBACK_TRANSITION_TICKETS.abandon_play(click);
    assert_eq!(advance(), AdvanceOutcome::Advanced);
    assert_eq!(harness.sent_commands(), ["b"]);
    harness.history.shutdown();
}
