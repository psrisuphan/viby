use super::{AudioPathStatus, PlaybackProgressPayload, PlaybackState, RepeatMode};

#[test]
fn versioned_progress_payload_is_smaller_than_playback_snapshot() {
    let progress = PlaybackProgressPayload {
        position_secs: 42.0,
        duration_secs: 240.0,
        generation: 7,
        sequence: 1234,
    };
    let state = PlaybackState {
        is_playing: true,
        current_track: None,
        position_secs: 42.0,
        duration_secs: 240.0,
        progress_generation: 7,
        progress_sequence: 1234,
        volume: 1.0,
        is_muted: false,
        previous_volume: 1.0,
        shuffle: false,
        repeat_mode: RepeatMode::Off,
        sample_rate: None,
        channels: None,
        bits_per_sample: None,
        audio_path: AudioPathStatus::idle(),
    };
    let progress_json = serde_json::to_vec(&progress).expect("progress json");
    let state_json = serde_json::to_vec(&state).expect("state json");

    assert!(progress_json.len() < state_json.len());
    println!(
        "versioned playback-progress payload: {} bytes; playback-state without track: {} bytes",
        progress_json.len(),
        state_json.len()
    );
}
