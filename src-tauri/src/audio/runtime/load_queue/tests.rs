use super::*;
use crate::audio::player::{LoadId, tests::test_track};
use std::sync::mpsc;

fn load(id: &str) -> LoadTrackRequest {
    let track = test_track(id, 90.0);
    LoadTrackRequest {
        load_id: LoadId::INITIAL,
        ticket: crate::playback::transition::PlaybackTransitionTicket::INITIAL,
        path: track.file_path.clone(),
        track: Box::new(track),
        prepared_source: None,
        track_eq_override: None,
        start_paused: false,
    }
}

fn paused_load(id: &str) -> LoadTrackRequest {
    LoadTrackRequest {
        start_paused: true,
        ..load(id)
    }
}

#[test]
fn start_paused_targets_one_load_and_yields_to_newer_requests() {
    use AudioCommand::{LoadTrack, Pause, Resume};
    let cases: [(&str, LoadTrackRequest, Vec<AudioCommand>, bool); 9] = [
        ("default load plays", load("a"), vec![], true),
        ("option alone pauses", paused_load("a"), vec![], false),
        ("later Resume wins", paused_load("a"), vec![Resume], true),
        ("later Pause agrees", paused_load("a"), vec![Pause], false),
        (
            "last of several requests wins",
            paused_load("a"),
            vec![Resume, Pause],
            false,
        ),
        (
            "option does not leak into a replacement",
            paused_load("a"),
            vec![LoadTrack(load("b"))],
            true,
        ),
        (
            "option overrides an earlier Resume",
            load("a"),
            vec![Resume, LoadTrack(paused_load("b"))],
            false,
        ),
        (
            "Resume survives a replacement of a paused load",
            paused_load("a"),
            vec![Resume, LoadTrack(load("b"))],
            true,
        ),
        (
            "option settles the Pause it already carries",
            load("a"),
            vec![Pause, LoadTrack(paused_load("b")), LoadTrack(load("c"))],
            true,
        ),
    ];
    for (name, mut request, commands, play) in cases {
        let (tx, rx) = mpsc::channel();
        for command in commands {
            tx.send(command).unwrap();
        }
        let intent = drain_load_commands(&rx, &mut request, |_| unreachable!()).unwrap();
        assert_eq!(intent.play_after_load, play, "{name}");
    }
}

#[test]
fn replacement_preserves_pause_and_volume_but_not_the_previous_loads_seek() {
    let (tx, rx) = mpsc::channel();
    let mut request = load("first");
    for command in [
        AudioCommand::Pause,
        AudioCommand::Seek {
            load_id: LoadId::INITIAL,
            position_secs: 7.0,
        },
        AudioCommand::SetVolume(0.3),
        AudioCommand::LoadTrack(load("last")),
        AudioCommand::ToggleMute,
    ] {
        tx.send(command).unwrap();
    }
    let mut volumes = Vec::new();
    let intent = drain_load_commands(&rx, &mut request, |cmd| volumes.push(cmd)).unwrap();
    assert_eq!(request.track.id, "last");
    assert_eq!(intent.skipped_loads, 1);
    assert!(!intent.play_after_load);
    assert_eq!(intent.seek_after_load, None);
    assert!(
        matches!(volumes.as_slice(), [AudioCommand::SetVolume(v),AudioCommand::ToggleMute] if *v == 0.3)
    );
}

#[test]
fn coalesced_seek_checks_load_identity_and_duration_before_conversion() {
    let (tx, rx) = mpsc::channel();
    let mut request = load("same");
    let mut replacement = load("same");
    replacement.load_id = LoadId::new(1);
    tx.send(AudioCommand::LoadTrack(replacement)).unwrap();
    for (load_id, position_secs) in [
        (LoadId::new(1), f64::MAX),
        (LoadId::INITIAL, 2.0),
        (LoadId::new(1), f64::NAN),
    ] {
        tx.send(AudioCommand::Seek {
            load_id,
            position_secs,
        })
        .unwrap();
    }
    let intent = drain_load_commands(&rx, &mut request, |_| unreachable!()).unwrap();
    assert_eq!(intent.seek_after_load, Some(90.0));
}

#[test]
fn stop_leaves_the_next_load_for_the_worker() {
    let (tx, rx) = mpsc::channel();
    tx.send(AudioCommand::Stop(LoadId::new(1))).unwrap();
    tx.send(AudioCommand::LoadTrack(load("next"))).unwrap();
    assert!(matches!(
        drain_load_commands(&rx, &mut load("first"), |_| unreachable!()),
        Err(LoadInterrupted::Stop(id)) if id == LoadId::new(1)
    ));
    assert!(matches!(rx.try_recv(), Ok(AudioCommand::LoadTrack(next)) if next.track.id == "next"));
}

#[test]
fn shutdown_defers_ack_to_session_teardown_and_disconnect_exits() {
    let (tx, rx) = mpsc::channel();
    let (done, ack) = mpsc::channel();
    tx.send(AudioCommand::Shutdown(done)).unwrap();
    drop(tx);
    let Err(LoadInterrupted::Shutdown(reply)) =
        drain_load_commands(&rx, &mut load("first"), |_| unreachable!())
    else {
        panic!("expected shutdown")
    };
    assert_eq!(ack.try_recv(), Err(TryRecvError::Empty));
    drop(reply);
    assert!(matches!(
        drain_load_commands(&rx, &mut load("next"), |_| unreachable!()),
        Err(LoadInterrupted::Disconnected)
    ));
}
