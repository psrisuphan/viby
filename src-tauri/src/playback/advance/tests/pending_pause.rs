//! Pause/Resume issued while a queue entry is still being opened. The play and
//! the transport requests run the production functions against the global
//! tickets; only the audio thread is replaced by a drained channel.

use super::*;
use crate::playback::controls::{pause_playback, resume_playback, toggle_playback};

/// Compact view of the channel: `load:<id>:<paused|playing>` for loads.
fn sent(commands: &mpsc::Receiver<AudioCommand>) -> Vec<String> {
    commands
        .try_iter()
        .map(|command| match command {
            AudioCommand::Pause => "pause".to_string(),
            AudioCommand::Resume => "resume".to_string(),
            AudioCommand::Stop(_) => "stop".to_string(),
            AudioCommand::LoadTrack(request) => {
                let start = if request.start_paused {
                    "paused"
                } else {
                    "playing"
                };
                format!("load:{}:{start}", request.track.id)
            }
            _ => "other".to_string(),
        })
        .collect()
}

/// Play C, run `during` while its file is opening, and return what was sent.
fn sent_when_opening(old_is_playing: bool, during: impl FnOnce(&AudioPlayer)) -> Vec<String> {
    let _serial = serialize_playback_transition_test();
    let wav_path = queue_index_wav_path("pending-pause");
    write_queue_index_wav(&wav_path);
    let harness = queue_index_harness(wav_path.to_string_lossy().into_owned());
    harness.player.seed_playing_state_for_tests(old_is_playing);
    harness.seed_playing_source();
    let ticket = PLAYBACK_TRANSITION_TICKETS.issue_play();
    let (handle, started_rx, release_tx, _, _) = harness.play_index_with_blocked_open(ticket, 2);
    started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("preparation should reach the decoder open");
    during(&harness.player);
    release_tx.send(()).expect("release preparation");
    handle.join().unwrap().expect("play should finish");
    harness.history.shutdown();
    let _ = std::fs::remove_file(&wav_path);
    sent(&harness.commands)
}

#[test]
fn pause_while_opening_starts_the_new_track_paused() {
    assert_eq!(
        sent_when_opening(true, pause_playback),
        ["pause", "load:c:paused"]
    );
}

#[test]
fn resume_after_pause_while_opening_starts_the_new_track_playing() {
    let commands = sent_when_opening(true, |player| {
        pause_playback(player);
        resume_playback(player);
    });
    assert_eq!(commands, ["pause", "resume", "load:c:playing"]);
}

#[test]
fn toggle_while_opening_flips_the_requested_track_not_the_old_one() {
    // The old track's `is_playing` never changes here, as when the audio
    // thread has not handled the first toggle before the second arrives.
    for old_is_playing in [true, false] {
        assert_eq!(
            sent_when_opening(old_is_playing, toggle_playback),
            ["pause", "load:c:paused"],
            "one toggle, old_is_playing={old_is_playing}"
        );
        let commands = sent_when_opening(old_is_playing, |player| {
            toggle_playback(player);
            toggle_playback(player);
        });
        assert_eq!(
            commands,
            ["pause", "resume", "load:c:playing"],
            "two toggles, old_is_playing={old_is_playing}"
        );
    }
}

#[test]
fn toggle_after_an_explicit_pause_while_opening_plays() {
    let commands = sent_when_opening(true, |player| {
        pause_playback(player);
        toggle_playback(player);
    });
    assert_eq!(commands, ["pause", "resume", "load:c:playing"]);
}

#[test]
fn failed_open_after_pause_keeps_the_old_track_paused_and_drops_the_intent() {
    let _serial = serialize_playback_transition_test();
    let missing = queue_index_wav_path("pending-pause-missing");
    let harness = queue_index_harness(missing.to_string_lossy().into_owned());
    let playing = harness.seed_playing_source();
    let ticket = PLAYBACK_TRANSITION_TICKETS.issue_play();
    let (handle, started_rx, release_tx, _, _) = harness.play_index_with_blocked_open(ticket, 2);
    started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    pause_playback(&harness.player);
    release_tx.send(()).unwrap();
    assert!(handle.join().unwrap().is_err());

    // Nothing follows the Pause, so the audio thread leaves the old track paused.
    assert_eq!(sent(&harness.commands), ["pause"]);
    // The old source owns transitions again and its next track is not paused.
    let source = PLAYBACK_TRANSITION_TICKETS.for_source(playing).unwrap();
    assert_eq!(commit_next(&harness, source), ["load:b:playing"]);
    harness.history.shutdown();
}

/// Commit B the way next, previous, skip and natural advance do.
fn commit_next(harness: &QueueIndexHarness, ticket: PlaybackTransitionTicket) -> Vec<String> {
    let track = queue_index_track("b", "/music/b.wav".to_string());
    let _transition = lock_playback_transition().unwrap();
    assert!(commit_selected_track(&harness.player, &harness.db, ticket, &track).unwrap());
    sent(&harness.commands)
}

#[test]
fn newer_play_or_navigation_does_not_inherit_the_paused_intent() {
    let _serial = serialize_playback_transition_test();
    let harness = queue_index_harness("/music/c.wav".to_string());
    harness.seed_playing_source();
    PLAYBACK_TRANSITION_TICKETS.issue_play();
    pause_playback(&harness.player);
    let newer = PLAYBACK_TRANSITION_TICKETS.issue_play();
    assert_eq!(commit_next(&harness, newer), ["pause", "load:b:playing"]);

    // A Pause during the newer play itself still counts, and only once: the
    // committed source's natural advance reuses the same ticket.
    let paused = PLAYBACK_TRANSITION_TICKETS.issue_play();
    pause_playback(&harness.player);
    assert_eq!(commit_next(&harness, paused), ["pause", "load:b:paused"]);
    let advance = PLAYBACK_TRANSITION_TICKETS.for_source(paused).unwrap();
    assert_eq!(advance, paused);
    assert_eq!(commit_next(&harness, advance), ["load:b:playing"]);
    harness.history.shutdown();
}

#[test]
fn stop_or_queue_edit_drops_the_paused_intent() {
    let _serial = serialize_playback_transition_test();
    let harness = queue_index_harness("/music/c.wav".to_string());
    for stop in [false, true] {
        let playing = harness.seed_playing_source();
        PLAYBACK_TRANSITION_TICKETS.issue_play();
        pause_playback(&harness.player);
        if stop {
            crate::playback::controls::stop_playback(&harness.player).unwrap();
            assert_eq!(sent(&harness.commands), ["pause", "stop"]);
            let next = PLAYBACK_TRANSITION_TICKETS.issue_play();
            assert_eq!(commit_next(&harness, next), ["load:b:playing"]);
        } else {
            PLAYBACK_TRANSITION_TICKETS.issue_queue_edit();
            let source = PLAYBACK_TRANSITION_TICKETS.for_source(playing).unwrap();
            assert_eq!(commit_next(&harness, source), ["pause", "load:b:playing"]);
        }
    }
    harness.history.shutdown();
}

#[test]
fn transport_without_a_pending_play_only_reaches_the_audio_thread() {
    let _serial = serialize_playback_transition_test();
    let harness = queue_index_harness("/music/c.wav".to_string());
    harness.seed_playing_source();
    toggle_playback(&harness.player);
    harness.player.seed_playing_state_for_tests(false);
    toggle_playback(&harness.player);
    resume_playback(&harness.player);
    pause_playback(&harness.player);
    assert_eq!(
        sent(&harness.commands),
        ["pause", "resume", "resume", "pause"]
    );
    let next = PLAYBACK_TRANSITION_TICKETS.issue_play();
    assert_eq!(commit_next(&harness, next), ["load:b:playing"]);
    harness.history.shutdown();
}

#[test]
fn pause_racing_the_commit_waits_and_reaches_the_audio_thread_after_the_load() {
    let _serial = serialize_playback_transition_test();
    let harness = queue_index_harness("/music/c.wav".to_string());
    harness.seed_playing_source();
    let ticket = PLAYBACK_TRANSITION_TICKETS.issue_play();
    let track = queue_index_track("b", "/music/b.wav".to_string());
    let (paused_tx, paused_rx) = mpsc::channel();
    let pause = PLAYBACK_TRANSITION_TICKETS
        .commit_source_with_load(ticket, |start_paused| -> Result<_, String> {
            let player = Arc::clone(&harness.player);
            let pause = thread::spawn(move || {
                pause_playback(&player);
                paused_tx.send(()).unwrap();
            });
            assert!(
                paused_rx.recv_timeout(Duration::from_millis(100)).is_err(),
                "pause must wait for the commit in flight"
            );
            harness.player.load_track_with_eq_override(
                &track.file_path,
                track.clone(),
                None,
                ticket,
                start_paused,
            )?;
            Ok(pause)
        })
        .unwrap()
        .expect("current play commits");
    pause.join().unwrap();
    assert_eq!(sent(&harness.commands), ["load:b:playing", "pause"]);
    harness.history.shutdown();
}

#[test]
fn transport_during_a_pending_play_never_waits_for_the_player_state_lock() {
    // Gapless promotion reads ticket state while holding the player state
    // lock, so taking them in the opposite order here could deadlock.
    let _serial = serialize_playback_transition_test();
    let harness = queue_index_harness("/music/c.wav".to_string());
    let ticket = PLAYBACK_TRANSITION_TICKETS.issue_play();
    let (done_tx, done_rx) = mpsc::channel();
    let transport = harness.player.with_inner_for_tests(|inner| {
        let _state = inner.lock().unwrap();
        let player = Arc::clone(&harness.player);
        let transport = thread::spawn(move || {
            pause_playback(&player);
            resume_playback(&player);
            toggle_playback(&player);
            done_tx.send(()).unwrap();
        });
        done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("transport requests must not need the player state lock");
        transport
    });
    transport.join().unwrap();
    PLAYBACK_TRANSITION_TICKETS.abandon_play(ticket);
    assert_eq!(sent(&harness.commands), ["pause", "resume", "pause"]);
    harness.history.shutdown();
}

#[test]
fn pause_survives_a_queue_addition_but_not_navigation() {
    let _serial = serialize_playback_transition_test();
    let harness = queue_index_harness("/music/c.wav".to_string());
    harness.seed_playing_source();
    for navigate in [false, true] {
        let click = PLAYBACK_TRANSITION_TICKETS.issue_play();
        capture_queue_click(&harness.queue, 2, click).unwrap();
        pause_playback(&harness.player);
        PLAYBACK_TRANSITION_TICKETS.issue_queue_addition();
        let (ticket, expected) = if navigate {
            (request_playback_navigation(), "load:b:playing")
        } else {
            (click, "load:b:paused")
        };
        assert_eq!(commit_next(&harness, ticket), ["pause", expected]);
    }
    harness.history.shutdown();
}
