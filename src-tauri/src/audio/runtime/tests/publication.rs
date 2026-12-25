use super::*;

#[test]
fn pause_respects_active_seek_guard() {
    use crate::audio::player::initial_inner_state;
    use crate::playback::preferences::PlaybackPreferences;
    use std::time::{Duration, Instant};

    let start = Instant::now();
    let mut state = initial_inner_state(&PlaybackPreferences::default());
    state.position_secs = 12.0;
    state.seek_position_offset = 0.0;
    state.sink_baseline_secs = 0.0;
    state.seek_guard_until = Some(start + Duration::from_millis(50));

    super::super::apply_pause_state(&mut state, 0.0, start + Duration::from_millis(10));

    assert!(!state.is_playing);
    assert_eq!(state.position_secs, 12.0);
    assert_eq!(
        state.seek_guard_until,
        Some(start + Duration::from_millis(50))
    );

    super::super::apply_pause_state(&mut state, 12.5, start + Duration::from_millis(60));

    assert!(!state.is_playing);
    assert_eq!(state.position_secs, 12.5);
    assert_eq!(state.seek_guard_until, None);
}

#[test]
fn queued_commands_cannot_starve_a_due_state_publication() {
    let last_emit = Instant::now();
    assert!(!pending_state_emit_due(
        true,
        last_emit,
        last_emit + Duration::from_millis(49)
    ));
    assert!(pending_state_emit_due(
        true,
        last_emit,
        last_emit + Duration::from_millis(50)
    ));
    assert!(!pending_state_emit_due(
        false,
        last_emit,
        last_emit + Duration::from_secs(1)
    ));
}

#[test]
fn continuous_ready_commands_cannot_starve_progress_publication() {
    let (tx, rx) = std::sync::mpsc::channel();
    let start = Instant::now();
    let mut last_progress = start;
    let mut published_at = Vec::new();

    // Keep the receiver ready on every outer-loop iteration. This exercises
    // the production deadline predicate before a nonblocking command read.
    for elapsed_ms in (25..=300).step_by(25) {
        tx.send(()).unwrap();
        let now = start + Duration::from_millis(elapsed_ms);
        if progress_publication_due(true, true, last_progress, now) {
            published_at.push(elapsed_ms);
            last_progress = now;
        }
        assert!(rx.try_recv().is_ok());
    }

    assert_eq!(published_at, [100, 200, 300]);
    assert!(!progress_publication_due(
        true,
        false,
        last_progress,
        start + Duration::from_millis(300)
    ));
}

#[test]
fn coalesced_state_publications_sample_position_during_continuous_commands() {
    let (tx, rx) = std::sync::mpsc::channel();
    let start = Instant::now();
    let mut last_state_emit = start;
    let mut last_progress_event = start;
    let mut position_secs = 0.0;
    let mut seek_guard_until = None;
    let mut published_positions = Vec::new();

    // A control command stays ready every 25 ms. Coalesced playback-state
    // events also carry playback-progress, so they must sample the sink
    // before resetting the independent progress deadline.
    for elapsed_ms in (25..=300).step_by(25) {
        tx.send(()).unwrap();
        let now = start + Duration::from_millis(elapsed_ms);
        if pending_state_emit_due(true, last_state_emit, now) {
            let sink_position_secs = elapsed_ms as f64 / 1000.0;
            let sampled = refresh_state_progress_for_publication(
                true,
                Some(sink_position_secs),
                &mut last_progress_event,
                now,
                |sink_position| {
                    update_position_from_sink_fields(
                        &mut position_secs,
                        0.0,
                        0.0,
                        &mut seek_guard_until,
                        sink_position,
                        now,
                    );
                },
            );
            assert!(sampled);
            last_state_emit = now;
            published_positions.push(position_secs);
        }
        assert!(rx.try_recv().is_ok());
    }

    assert_eq!(published_positions.len(), 6);
    for (actual, expected) in published_positions
        .iter()
        .zip([0.05_f64, 0.10, 0.15, 0.20, 0.25, 0.30])
    {
        assert!((actual - expected).abs() < 1e-9);
    }
    assert!(!progress_publication_due(
        true,
        true,
        last_progress_event,
        start + Duration::from_millis(300)
    ));
}

#[test]
fn metadata_refresh_while_load_pending_survives_load_completion() {
    use crate::audio::output::OutputSummary;
    use crate::audio::player::AudioCommand;
    use crate::audio::session::DecodedTrackSpec;

    let original = test_track("pending", 180.0);
    let (player, commands) = AudioPlayer::new_for_test();
    player
        .load_track(&original.file_path, original.clone())
        .expect("enqueue load");
    let AudioCommand::LoadTrack(request) = commands.try_recv().expect("queued load") else {
        panic!("expected a queued LoadTrack request");
    };
    assert!(player.metadata_track_ids().contains(&original.id));

    let mut refreshed = original.clone();
    refreshed.title = "Refreshed title".to_string();
    refreshed.replaygain_track_gain = Some(-4.5);
    refreshed.replaygain_track_peak = Some(0.8);
    refreshed.normalization_source = Some("analysis".to_string());
    assert!(player.refresh_track_metadata(std::slice::from_ref(&refreshed)));

    let spec = DecodedTrackSpec {
        sample_rate: 48_000,
        channels: 2,
        bits_per_sample: Some(16),
    };
    let output = OutputSummary {
        sample_rate: 48_000,
        channels: 2,
        sample_format: "f32".to_string(),
        fallback_reason: None,
    };
    let installed = player.with_inner_for_tests(|inner| {
        let mut state = inner.lock().expect("state lock");
        super::super::install_loaded_track_state(
            &mut state,
            super::super::LoadedTrackInstall {
                load_id: request.load_id,
                fallback_path: &request.path,
                fallback_track: request.track.as_ref(),
                play_after_load: true,
                seek_after_load: Some(1.0),
                current_baseline: 0.0,
                source_spec: spec,
                output_summary: &output,
                seek_used_fallback: false,
            },
        )
    });
    assert!(installed);
    let current = player.get_state().current_track.expect("current track");
    assert_eq!(current.title, "Refreshed title");
    assert_eq!(current.replaygain_track_gain, Some(-4.5));
    assert_eq!(current.replaygain_track_peak, Some(0.8));
    assert_eq!(current.normalization_source.as_deref(), Some("analysis"));
}

#[test]
fn stale_queued_load_cannot_resurrect_alias_after_transition_rekey() {
    use crate::audio::output::OutputSummary;
    use crate::audio::player::AudioCommand;
    use crate::audio::session::DecodedTrackSpec;
    use crate::playback::metadata_refresh::test_support::apply_playback_alias_merge_for_tests;
    use crate::playback::transition::PlaybackTransitionTicket;
    use crate::playback::transition::test_support::serialize_playback_transition_test;
    use std::collections::HashMap;

    let _serial = serialize_playback_transition_test();
    let duplicate = test_track("duplicate", 180.0);
    let mut survivor = test_track("survivor", 180.0);
    survivor.title = "Survivor title".to_string();
    let (player, commands) = AudioPlayer::new_for_test();
    player
        .load_track_with_eq_override(
            &duplicate.file_path,
            duplicate.clone(),
            None,
            PlaybackTransitionTicket::INITIAL,
            false,
        )
        .expect("enqueue load");
    let AudioCommand::LoadTrack(request) = commands.try_recv().expect("queued load") else {
        panic!("expected a queued LoadTrack request");
    };
    assert_eq!(request.track.id, duplicate.id);
    let queue = QueueState(std::sync::Mutex::new(PlaybackQueue::new()));
    queue.0.lock().expect("queue lock").add(duplicate.clone());
    let replacements = HashMap::from([(duplicate.id.clone(), survivor.clone())]);

    apply_playback_alias_merge_for_tests(&player, &queue, &replacements, || Ok(()))
        .expect("alias merge rekeys live state and pending load");
    assert_eq!(
        player.get_state().current_track.expect("current").id,
        survivor.id
    );

    let spec = DecodedTrackSpec {
        sample_rate: 48_000,
        channels: 2,
        bits_per_sample: Some(16),
    };
    let output = OutputSummary {
        sample_rate: 48_000,
        channels: 2,
        sample_format: "f32".to_string(),
        fallback_reason: None,
    };
    let installed = player.with_inner_for_tests(|inner| {
        let mut state = inner.lock().expect("state lock");
        super::super::install_loaded_track_state(
            &mut state,
            super::super::LoadedTrackInstall {
                load_id: request.load_id,
                fallback_path: &request.path,
                fallback_track: request.track.as_ref(),
                play_after_load: true,
                seek_after_load: Some(4.0),
                current_baseline: 0.0,
                source_spec: spec,
                output_summary: &output,
                seek_used_fallback: false,
            },
        )
    });
    assert!(installed, "queued load should install while still current");
    let current = player.get_state().current_track.expect("current");
    assert_eq!(current.id, survivor.id);
    assert_eq!(current.title, "Survivor title");
    assert_eq!(
        player.track_paths_for_tests().0,
        Some(survivor.file_path.clone())
    );
}

#[test]
fn periodic_progress_publication_defers_while_transition_lock_is_held() {
    use super::super::{PeriodicPublish, publish_progress_with_transition_lock};
    use crate::audio::player::{TrackedMutex, initial_inner_state};
    use crate::playback::preferences::PlaybackPreferences;
    use crate::playback::transition::lock_playback_transition;
    use crate::playback::transition::test_support::serialize_playback_transition_test;

    let _serial = serialize_playback_transition_test();
    let load_id = LoadId::new(9);
    let mut state = initial_inner_state(&PlaybackPreferences::default());
    state.load_id = load_id;
    state.current_track = Some(test_track("A", 30.0));
    state.duration_secs = 30.0;
    state.is_playing = true;
    state.position_secs = 1.0;
    state.progress_generation = 4;
    state.progress_sequence = 7;
    state.track_revision = 3;
    let inner = TrackedMutex::new(state);
    let now = std::time::Instant::now();

    {
        let _transition = lock_playback_transition().expect("transition lock");
        let outcome =
            publish_progress_with_transition_lock(&inner, Some(load_id), 2.5, now, |_| {
                panic!("progress must not publish while a transition owns the lock")
            });
        assert!(matches!(outcome, PeriodicPublish::Busy));
        let state = inner.lock().expect("state lock");
        assert_eq!(state.position_secs, 1.0);
        assert_eq!(state.progress_sequence, 7);
        assert_eq!(state.track_revision, 3);
    }

    let outcome =
        publish_progress_with_transition_lock(&inner, Some(load_id), 2.5, now, |progress| {
            (
                progress.position_secs,
                progress.generation,
                progress.sequence,
            )
        });
    match outcome {
        PeriodicPublish::Published((position, generation, sequence)) => {
            assert_eq!(position, 2.5);
            assert_eq!(generation, 4);
            assert_eq!(sequence, 8);
        }
        PeriodicPublish::Busy | PeriodicPublish::Skipped => {
            panic!("progress should publish after the transition lock is released")
        }
    }
    let state = inner.lock().expect("state lock");
    assert_eq!(state.position_secs, 2.5);
    assert_eq!(state.progress_sequence, 8);
}

#[test]
fn periodic_publish_is_deferred_while_alias_merge_holds_transition_lock() {
    use super::super::{
        PeriodicPublish, playback_state_from_inner, publish_with_transition_try_lock,
    };
    use crate::playback::metadata_refresh::test_support::apply_playback_alias_merge_for_tests;
    use crate::playback::preferences::PlaybackPreferencesStore;
    use crate::playback::transition::test_support::{
        playback_transition_is_locked, serialize_playback_transition_test,
    };
    use std::collections::HashMap;
    use std::sync::{Mutex, mpsc};
    use std::thread;
    use std::time::Duration;

    let _serial = serialize_playback_transition_test();
    let duplicate = test_track("duplicate", 180.0);
    let mut survivor = test_track("survivor", 180.0);
    survivor.title = "Survivor title".to_string();
    let prefs_path =
        std::env::temp_dir().join(format!("viby-publish-alias-{}.json", uuid::Uuid::new_v4()));
    let preferences = PlaybackPreferencesStore::open(&prefs_path);
    let (player, _commands) = AudioPlayer::new_without_audio_thread(&preferences);
    player.seed_current_track_for_tests(duplicate.clone(), 1.0);
    let queue = QueueState(Mutex::new(PlaybackQueue::new()));
    queue.0.lock().expect("queue lock").add(duplicate.clone());
    let replacements = HashMap::from([(duplicate.id.clone(), survivor.clone())]);
    let eq_params = std::sync::Arc::clone(player.eq_params());
    let (commit_entered_tx, commit_entered_rx) = mpsc::channel();
    let (release_commit_tx, release_commit_rx) = mpsc::channel();
    let (published_tx, published_rx) = mpsc::channel();
    let (merge_done_tx, merge_done_rx) = mpsc::channel();
    thread::scope(|scope| {
        let player_ref = &player;
        let queue_ref = &queue;
        let replacements_ref = &replacements;
        let published_ref = &published_tx;
        let merge = scope.spawn(move || {
            let result = apply_playback_alias_merge_for_tests(
                player_ref,
                queue_ref,
                replacements_ref,
                || {
                    assert!(playback_transition_is_locked());
                    let id = player_ref
                        .get_state()
                        .current_track
                        .map(|track| track.id)
                        .unwrap_or_default();
                    published_ref.send(("merge", id)).expect("publish merge");
                    commit_entered_tx.send(()).expect("signal commit");
                    release_commit_rx
                        .recv_timeout(Duration::from_secs(5))
                        .expect("wait for commit release");
                    Ok(())
                },
            );
            assert!(result.is_ok());
            merge_done_tx.send(()).expect("signal merge done");
        });
        commit_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("merge reached publish callback");
        let periodic = player.with_inner_for_tests(|inner| {
            publish_with_transition_try_lock(
                inner,
                |state| Some(playback_state_from_inner(state, &eq_params)),
                |state| {
                    let id = state
                        .current_track
                        .as_ref()
                        .map(|track| track.id.clone())
                        .unwrap_or_default();
                    published_tx
                        .send(("periodic", id))
                        .expect("publish periodic");
                },
            )
        });
        assert!(
            matches!(periodic, PeriodicPublish::Busy),
            "periodic audio publication must yield while a merge owns the transition lock"
        );
        release_commit_tx.send(()).expect("release commit");
        merge_done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("merge finished");
        merge.join().expect("merge join");
        let retry = player.with_inner_for_tests(|inner| {
            publish_with_transition_try_lock(
                inner,
                |state| Some(playback_state_from_inner(state, &eq_params)),
                |state| {
                    let id = state
                        .current_track
                        .as_ref()
                        .map(|track| track.id.clone())
                        .unwrap_or_default();
                    published_tx
                        .send(("periodic", id))
                        .expect("publish periodic");
                },
            )
        });
        assert!(matches!(retry, PeriodicPublish::Published(())));
    });
    let first = published_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("merge publication");
    let second = published_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("retried periodic publication");
    assert_eq!(first, ("merge", survivor.id.clone()));
    assert_eq!(second, ("periodic", survivor.id.clone()));
    let _ = std::fs::remove_file(prefs_path);
}

#[test]
fn start_paused_load_installs_silent_at_the_start_and_resume_plays_it() {
    use crate::audio::output::OutputSummary;
    use crate::audio::player::AudioCommand;
    use crate::audio::session::DecodedTrackSpec;
    use crate::playback::transition::PlaybackTransitionTicket;

    let (player, commands) = AudioPlayer::new_for_test();
    player.seed_current_track_for_tests(test_track("old", 60.0), 12.0);
    player.seed_playing_state_for_tests(true);
    let next = test_track("next", 180.0);
    player
        .load_track_with_eq_override(
            &next.file_path,
            next.clone(),
            None,
            PlaybackTransitionTicket::INITIAL,
            true,
        )
        .expect("enqueue load");
    let AudioCommand::LoadTrack(mut request) = commands.try_recv().expect("queued load") else {
        panic!("expected a queued LoadTrack request");
    };
    let intent =
        super::super::drain_load_commands(&commands, &mut request, |_| unreachable!()).unwrap();

    let output = OutputSummary {
        sample_rate: 48_000,
        channels: 2,
        sample_format: "f32".to_string(),
        fallback_reason: None,
    };
    let installed = player.with_inner_for_tests(|inner| {
        super::super::install_loaded_track_state(
            &mut inner.lock().expect("state lock"),
            super::super::LoadedTrackInstall {
                load_id: request.load_id,
                fallback_path: &request.path,
                fallback_track: request.track.as_ref(),
                play_after_load: intent.play_after_load,
                seek_after_load: intent.seek_after_load,
                current_baseline: 0.0,
                source_spec: DecodedTrackSpec {
                    sample_rate: 48_000,
                    channels: 2,
                    bits_per_sample: Some(16),
                },
                output_summary: &output,
                seek_used_fallback: false,
            },
        )
    });
    assert!(installed);
    let state = player.get_state();
    assert!(!state.is_playing);
    assert_eq!(state.current_track.expect("current track").id, "next");
    assert_eq!(state.position_secs, 0.0);

    let mut eof_retry_pending = false;
    player.with_inner_for_tests(|inner| {
        super::super::resume_transport(&mut inner.lock().unwrap(), &mut eof_retry_pending);
    });
    let state = player.get_state();
    assert!(state.is_playing);
    assert_eq!(state.position_secs, 0.0);
}
