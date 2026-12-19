use super::decisions::update_position_from_sink_fields;
use super::{PreloadHandoff, SourceOwnership, apply_preload_handoff, finish_gapless_promotion};
use super::{
    pending_state_emit_due, progress_publication_due, refresh_state_progress_for_publication,
};
use crate::audio::player::{AudioPlayer, LoadId, initial_inner_state, tests::test_track};
use crate::playback::preferences::PlaybackPreferences;
use crate::playback::queue::{PlaybackQueue, QueueState};
use std::time::{Duration, Instant};

mod eof_transition;
mod preload;
mod promotion;
mod publication;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NaturalEofDisposition {
    Advance,
    DeferForPendingPlay,
    Revoked,
}

fn natural_eof_disposition(source: SourceOwnership) -> NaturalEofDisposition {
    match source {
        SourceOwnership::Owned(_) => NaturalEofDisposition::Advance,
        SourceOwnership::PendingPlay => NaturalEofDisposition::DeferForPendingPlay,
        SourceOwnership::Revoked => NaturalEofDisposition::Revoked,
    }
}

pub(crate) fn promote_queued_track_for_tests(
    player: &AudioPlayer,
    queue: &QueueState,
    sink_pos: f64,
) -> Result<bool, crate::error::AppError> {
    promote_queued_track_for_tests_with_history(player, queue, sink_pos, |_| {})
}

pub(crate) fn promote_queued_track_for_tests_with_history(
    player: &AudioPlayer,
    queue: &QueueState,
    sink_pos: f64,
    record_history: impl FnOnce(&str),
) -> Result<bool, crate::error::AppError> {
    let transition = crate::playback::transition::lock_playback_transition()?;
    assert!(crate::playback::transition::test_support::playback_transition_is_locked());
    let promoted =
        player.with_inner_for_tests(|inner| -> Result<Option<String>, crate::error::AppError> {
            let Ok(mut q) = queue.0.lock() else {
                return Ok(None);
            };
            let Ok(mut state) = inner.lock() else {
                return Ok(None);
            };
            let Some((token, candidate)) = q.preload_candidate() else {
                return Ok(None);
            };
            let candidate_id = candidate.id.clone();
            if state
                .queued_track
                .as_ref()
                .is_none_or(|queued| queued.id != candidate_id)
            {
                return Ok(None);
            }
            let mut preload_token = Some(token.clone());
            let outcome = apply_preload_handoff(
                PreloadHandoff::Commit,
                token,
                &mut q,
                &mut preload_token,
                &mut state,
                sink_pos,
                true,
            );
            Ok(outcome.promoted.map(|(track_id, _)| track_id))
        })?;
    let Some(track_id) = promoted else {
        drop(transition);
        return Ok(false);
    };
    finish_gapless_promotion(transition, || record_history(&track_id));
    Ok(true)
}

fn staged_preload_state(
    tracks: Vec<crate::models::Track>,
) -> (
    std::sync::Arc<std::sync::Mutex<PlaybackQueue>>,
    std::sync::Arc<std::sync::Mutex<crate::audio::player::AudioPlayerInner>>,
    crate::playback::queue::PreloadToken,
) {
    let mut queue = PlaybackQueue::new();
    queue.replace(tracks);
    let (token, next) = queue.preload_candidate().unwrap();
    let current = queue.current().unwrap().clone();
    let mut state = initial_inner_state(&PlaybackPreferences::default());
    state.current_track = Some(current);
    state.is_playing = true;
    state.queued_track = Some(next.clone());
    state.queued_path = Some(next.file_path.clone());
    (
        std::sync::Arc::new(std::sync::Mutex::new(queue)),
        std::sync::Arc::new(std::sync::Mutex::new(state)),
        token,
    )
}

fn staged_decode_candidate(
    tracks: Vec<crate::models::Track>,
) -> (
    std::sync::Arc<std::sync::Mutex<PlaybackQueue>>,
    std::sync::Arc<std::sync::Mutex<crate::audio::player::AudioPlayerInner>>,
    crate::playback::queue::PreloadToken,
    crate::models::Track,
    u64,
    LoadId,
) {
    let mut queue = PlaybackQueue::new();
    queue.replace(tracks);
    let (token, next) = queue.preload_candidate().unwrap();
    let current = queue.current().unwrap().clone();
    let mut state = initial_inner_state(&PlaybackPreferences::default());
    let source_load_id = LoadId::new(10);
    state.load_id = source_load_id;
    state.current_track = Some(current);
    state.is_playing = true;
    state.progress_generation = 7;
    let decoded_track = next.clone();
    (
        std::sync::Arc::new(std::sync::Mutex::new(queue)),
        std::sync::Arc::new(std::sync::Mutex::new(state)),
        token,
        decoded_track,
        7,
        source_load_id,
    )
}

fn promotion_fixture() -> (
    AudioPlayer,
    QueueState,
    std::path::PathBuf,
    crate::models::Track,
    crate::models::Track,
) {
    use crate::models::Track;
    use crate::playback::preferences::PlaybackPreferencesStore;
    use crate::playback::queue::PlaybackQueue;
    use std::sync::Mutex;

    let track = |id: &str, title: &str| Track {
        id: id.to_string(),
        title: title.to_string(),
        artist: "Artist".to_string(),
        album: "Album".to_string(),
        album_artist: "Artist".to_string(),
        genre: "Genre".to_string(),
        year: Some(2024),
        track_number: Some(1),
        disc_number: Some(1),
        duration_secs: 180.0,
        file_path: format!("/music/{id}.mp3"),
        file_size: 1024,
        replaygain_track_gain: None,
        replaygain_track_peak: None,
        normalization_source: None,
        file_modified_unix: None,
        date_added: "2024-01-01T00:00:00Z".to_string(),
    };
    let current = track("current", "Current title");
    let duplicate = track("duplicate", "Duplicate title");
    let survivor = track("survivor", "Survivor title");
    let prefs_path =
        std::env::temp_dir().join(format!("viby-gapless-alias-{}.json", uuid::Uuid::new_v4()));
    let preferences = PlaybackPreferencesStore::open(&prefs_path);
    let (player, _commands) = AudioPlayer::new_without_audio_thread(&preferences);
    player.seed_current_track_for_tests(current.clone(), 1.0);
    player.seed_queued_track_for_tests(duplicate.clone());
    player.seed_playing_state_for_tests(true);
    let queue = QueueState(Mutex::new(PlaybackQueue::new()));
    {
        let mut q = queue.0.lock().expect("queue lock");
        q.add(current);
        q.add(duplicate.clone());
        q.jump_to(0);
    }
    (player, queue, prefs_path, duplicate, survivor)
}

fn assert_promotion_waits_for_alias_merge(commit_succeeds: bool) {
    use crate::error::AppError;
    use crate::playback::metadata_refresh::test_support::apply_playback_alias_merge_for_tests;
    use crate::playback::transition::test_support::{
        playback_transition_is_locked, serialize_playback_transition_test,
    };
    use std::collections::HashMap;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    let _serial = serialize_playback_transition_test();
    let (player, queue, prefs_path, duplicate, survivor) = promotion_fixture();
    let survivor_id = survivor.id.clone();
    let replacements = HashMap::from([(duplicate.id.clone(), survivor)]);
    let (commit_entered_tx, commit_entered_rx) = mpsc::channel();
    let (release_commit_tx, release_commit_rx) = mpsc::channel();
    let (promotion_started_tx, promotion_started_rx) = mpsc::channel();
    let (promotion_done_tx, promotion_done_rx) = mpsc::channel();
    thread::scope(|scope| {
        let player_ref = &player;
        let queue_ref = &queue;
        let replacements_ref = &replacements;
        let merge = scope.spawn(move || {
            let result = apply_playback_alias_merge_for_tests(
                player_ref,
                queue_ref,
                replacements_ref,
                || {
                    assert!(playback_transition_is_locked());
                    commit_entered_tx.send(()).expect("signal commit");
                    release_commit_rx
                        .recv_timeout(Duration::from_secs(5))
                        .expect("wait for commit release");
                    if commit_succeeds {
                        Ok(())
                    } else {
                        Err(AppError::Other("injected merge failure".to_string()))
                    }
                },
            );
            assert_eq!(result.is_ok(), commit_succeeds);
        });
        commit_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("merge reached commit");
        let promotion = scope.spawn(move || {
            promotion_started_tx
                .send(())
                .expect("signal promotion start");
            let result = promote_queued_track_for_tests(player_ref, queue_ref, 2.0);
            promotion_done_tx
                .send(result)
                .expect("signal promotion done");
        });
        promotion_started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("promotion started");
        assert!(playback_transition_is_locked());
        release_commit_tx.send(()).expect("release commit");
        merge.join().expect("merge join");
        let promoted = promotion_done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("promotion completes after merge transition")
            .expect("promotion succeeds");
        assert!(promoted);
        promotion.join().expect("promotion join");
    });

    let expected_id = if commit_succeeds {
        survivor_id.as_str()
    } else {
        duplicate.id.as_str()
    };
    let state = player.get_state();
    assert_eq!(state.current_track.expect("current track").id, expected_id);
    let q = queue.0.lock().expect("queue lock");
    assert_eq!(
        q.current().map(|track| track.id.as_str()),
        Some(expected_id)
    );
    let _ = std::fs::remove_file(prefs_path);
}
