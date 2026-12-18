use super::{AudioCommand, LoadTrackRequest, normalized_seek_position};
use crate::audio::player::LoadId;
use std::sync::mpsc::{Receiver, Sender, TryRecvError};

#[derive(Debug)]
pub(super) struct LoadIntent {
    pub play_after_load: bool,
    pub seek_after_load: Option<f64>,
    pub skipped_loads: usize,
}

#[derive(Debug)]
pub(super) enum LoadInterrupted {
    Stop(LoadId),
    Shutdown(Sender<()>),
    Disconnected,
}

// Pause/resume and volume survive a replacement load; seek targets one load.
// Stop and shutdown are barriers: leave later commands for the next iteration.
pub(super) fn drain_load_commands(
    rx: &Receiver<AudioCommand>,
    request: &mut LoadTrackRequest,
    mut apply_volume: impl FnMut(AudioCommand),
) -> Result<LoadIntent, LoadInterrupted> {
    let mut intent = LoadIntent {
        play_after_load: true,
        seek_after_load: None,
        skipped_loads: 0,
    };
    loop {
        match rx.try_recv() {
            Ok(AudioCommand::LoadTrack(next)) => {
                *request = next;
                intent.seek_after_load = None;
                intent.skipped_loads += 1;
            }
            Ok(AudioCommand::Pause) => intent.play_after_load = false,
            Ok(AudioCommand::Resume) => intent.play_after_load = true,
            Ok(AudioCommand::Seek {
                load_id,
                position_secs,
            }) => {
                if load_id == request.load_id
                    && let Some(position) =
                        normalized_seek_position(position_secs, request.track.duration_secs)
                {
                    intent.seek_after_load = Some(position);
                }
            }
            Ok(
                command @ (AudioCommand::SetVolume(_)
                | AudioCommand::ToggleMute
                | AudioCommand::RestoreVolumePreferences(..)),
            ) => apply_volume(command),
            Ok(AudioCommand::Stop(id)) => return Err(LoadInterrupted::Stop(id)),
            Ok(AudioCommand::Shutdown(done)) => return Err(LoadInterrupted::Shutdown(done)),
            Err(TryRecvError::Empty) => return Ok(intent),
            Err(TryRecvError::Disconnected) => return Err(LoadInterrupted::Disconnected),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::player::{LoadId, test_track};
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
        assert!(
            matches!(rx.try_recv(), Ok(AudioCommand::LoadTrack(next)) if next.track.id == "next")
        );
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
}
