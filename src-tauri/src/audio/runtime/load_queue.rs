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
mod tests;
