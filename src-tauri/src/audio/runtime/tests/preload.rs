use super::*;

#[test]
fn gapless_handoff_moves_cursor_and_player_only_for_the_decoded_occurrence() {
    let mut queue = PlaybackQueue::new();
    let first = test_track("A", 10.0);
    let second = test_track("B", 20.0);
    queue.replace(vec![first.clone(), second.clone(), second.clone()]);
    let mut state = initial_inner_state(&PlaybackPreferences::default());
    state.current_track = Some(first);
    state.load_id = LoadId::new(10);
    let stage_next = |queue: &PlaybackQueue, state: &mut crate::audio::player::AudioPlayerInner| {
        let (token, track) = queue.preload_candidate().unwrap();
        state.queued_track = Some(track.clone());
        state.queued_path = Some(track.file_path.clone());
        token
    };

    let stale = stage_next(&queue, &mut state);
    queue.remove(1); // The same track ID now refers to a different queue occurrence.
    assert!(
        state
            .commit_gapless_handoff(&mut queue, stale, 2.0)
            .is_none()
    );
    assert_eq!(queue.get_current_index(), Some(0));
    assert_eq!(state.current_track.as_ref().unwrap().id, "A");
    assert_eq!(state.load_id, LoadId::new(10));

    let fresh = stage_next(&queue, &mut state);
    let promoted_eq = std::sync::Arc::new(crate::audio::eq::EqParams::new());
    state.queued_track_eq = Some(std::sync::Arc::clone(&promoted_eq));
    assert_eq!(
        state
            .commit_gapless_handoff(&mut queue, fresh, 2.0)
            .as_deref(),
        Some("B")
    );
    assert!(
        state
            .active_track_eq
            .as_ref()
            .is_some_and(|eq| std::sync::Arc::ptr_eq(eq, &promoted_eq))
    );
    assert!(state.queued_track_eq.is_none());
    assert_eq!(queue.get_current_index(), Some(1));
    assert_eq!(state.current_track.as_ref().unwrap().id, "B");
    assert_eq!(
        state.current_path.as_deref(),
        Some(second.file_path.as_str())
    );
    assert_eq!(state.load_id, LoadId::new(11));
    assert!(state.queued_track.is_none());
}

#[test]
fn metadata_only_refresh_still_commits_the_preloaded_gapless_occurrence() {
    let mut queue = PlaybackQueue::new();
    let first = test_track("A", 10.0);
    let second = test_track("B", 20.0);
    queue.replace(vec![first.clone(), second.clone()]);
    let mut state = initial_inner_state(&PlaybackPreferences::default());
    state.current_track = Some(first);
    let (token, _) = queue.preload_candidate().unwrap();
    state.queued_track = Some(second.clone());
    state.queued_path = Some(second.file_path.clone());

    let mut updated = second;
    updated.title = "Edited B".to_string();
    updated.replaygain_track_gain = Some(-2.0);
    assert!(queue.refresh_track_metadata(&[updated]));

    assert_eq!(
        state
            .commit_gapless_handoff(&mut queue, token, 2.0)
            .as_deref(),
        Some("B")
    );
}

#[test]
fn concurrent_queue_edit_before_preload_commit_rejects_the_stale_handoff() {
    use std::sync::{Arc, Barrier};
    use std::thread;

    let (queue, state, token) = staged_preload_state(vec![
        test_track("A", 10.0),
        test_track("B", 20.0),
        test_track("C", 30.0),
    ]);
    let barrier = Arc::new(Barrier::new(2));
    let (edited_tx, edited_rx) = std::sync::mpsc::channel();
    let (commit_tx, commit_rx) = std::sync::mpsc::channel();

    let edit_queue = Arc::clone(&queue);
    let edit_barrier = Arc::clone(&barrier);
    let edit = thread::spawn(move || {
        edit_barrier.wait();
        edit_queue.lock().unwrap().remove(1);
        edited_tx.send(()).unwrap();
    });

    let commit_queue = Arc::clone(&queue);
    let commit_state = Arc::clone(&state);
    let commit_token = token.clone();
    let commit_barrier = Arc::clone(&barrier);
    let commit = thread::spawn(move || {
        commit_barrier.wait();
        edited_rx.recv().unwrap();
        let mut queue = commit_queue.lock().unwrap();
        let mut state = commit_state.lock().unwrap();
        commit_tx
            .send(state.commit_gapless_handoff(&mut queue, commit_token, 2.0))
            .unwrap();
    });

    edit.join().unwrap();
    commit.join().unwrap();
    assert_eq!(commit_rx.recv().unwrap(), None);
    assert_eq!(
        state.lock().unwrap().current_track.as_ref().unwrap().id,
        "A"
    );
    assert_eq!(queue.lock().unwrap().get_current_index(), Some(0));
    assert!(!token.is_current());
}

#[test]
fn concurrent_preload_commit_before_queue_edit_promotes_once_then_invalidates() {
    use std::sync::{Arc, Barrier};
    use std::thread;

    let (queue, state, token) = staged_preload_state(vec![
        test_track("A", 10.0),
        test_track("B", 20.0),
        test_track("C", 30.0),
    ]);
    let barrier = Arc::new(Barrier::new(2));
    let (committed_tx, committed_rx) = std::sync::mpsc::channel();
    let (edit_tx, edit_rx) = std::sync::mpsc::channel();

    let commit_queue = Arc::clone(&queue);
    let commit_state = Arc::clone(&state);
    let commit_token = token.clone();
    let commit_barrier = Arc::clone(&barrier);
    let commit = thread::spawn(move || {
        commit_barrier.wait();
        let mut queue = commit_queue.lock().unwrap();
        let mut state = commit_state.lock().unwrap();
        committed_tx
            .send(state.commit_gapless_handoff(&mut queue, commit_token, 2.0))
            .unwrap();
    });

    let edit_queue = Arc::clone(&queue);
    let edit_barrier = Arc::clone(&barrier);
    let edit = thread::spawn(move || {
        edit_barrier.wait();
        committed_rx.recv().unwrap();
        edit_queue.lock().unwrap().remove(2);
        edit_tx.send(()).unwrap();
    });

    commit.join().unwrap();
    edit.join().unwrap();
    edit_rx.recv().unwrap();
    assert_eq!(
        state.lock().unwrap().current_track.as_ref().unwrap().id,
        "B"
    );
    assert_eq!(queue.lock().unwrap().get_current_index(), Some(1));
    assert!(!token.is_current());
}

#[test]
fn preload_handoff_defers_for_pending_play_and_revokes_only_on_stop() {
    use super::super::{PreloadHandoff, classify_preload_handoff};
    use crate::playback::transition::PlaybackTransitionTickets;

    let tickets = PlaybackTransitionTickets::default();
    let source = tickets.issue_play();
    tickets.commit_source(source);
    let pending = tickets.issue_play();
    assert_eq!(
        classify_preload_handoff(true, true, true, true, tickets.source_state(source)),
        PreloadHandoff::PendingPlay
    );
    tickets.abandon_play(pending);
    assert_eq!(
        classify_preload_handoff(true, true, true, true, tickets.source_state(source)),
        PreloadHandoff::Commit
    );
    tickets.issue_stop();
    assert_eq!(
        classify_preload_handoff(true, true, true, true, tickets.source_state(source)),
        PreloadHandoff::Revoked
    );
}

#[test]
fn stale_preload_handoff_defers_pending_play_and_revokes_after_stop() {
    use super::super::{PreloadHandoff, classify_preload_handoff};
    use crate::playback::transition::PlaybackTransitionTickets;

    let tickets = PlaybackTransitionTickets::default();
    let source = tickets.issue_play();
    tickets.commit_source(source);
    let pending = tickets.issue_play();
    assert_eq!(
        classify_preload_handoff(false, true, true, true, tickets.source_state(source)),
        PreloadHandoff::PendingPlay
    );
    tickets.abandon_play(pending);
    assert_eq!(
        classify_preload_handoff(false, true, true, true, tickets.source_state(source)),
        PreloadHandoff::StalePreload
    );
    tickets.issue_stop();
    assert_eq!(
        classify_preload_handoff(false, true, true, true, tickets.source_state(source)),
        PreloadHandoff::Revoked
    );
}

#[test]
fn early_stale_preload_recovery_defers_pending_play_and_clears_revoked() {
    use super::super::{StalePreloadRecovery, stale_preload_recovery};
    use crate::playback::transition::PlaybackTransitionTickets;

    let tickets = PlaybackTransitionTickets::default();
    let source = tickets.issue_play();
    tickets.commit_source(source);
    let pending = tickets.issue_play();
    assert_eq!(
        stale_preload_recovery(tickets.source_state(source)),
        StalePreloadRecovery::DeferPendingPlay
    );
    tickets.abandon_play(pending);
    assert_eq!(
        stale_preload_recovery(tickets.source_state(source)),
        StalePreloadRecovery::ReloadHeld
    );
    tickets.issue_stop();
    assert_eq!(
        stale_preload_recovery(tickets.source_state(source)),
        StalePreloadRecovery::ClearRevoked
    );
}

#[test]
fn concurrent_stop_during_preload_decode_rejects_stale_queued_metadata() {
    use super::super::commit_preload_metadata;
    use crate::audio::session::DecodedTrackSpec;
    use std::sync::{Arc, Barrier, mpsc};
    use std::thread;

    let spec = DecodedTrackSpec {
        sample_rate: 48_000,
        channels: 2,
        bits_per_sample: Some(16),
    };
    let (queue, state, token, decoded_track, generation, source_load_id) =
        staged_decode_candidate(vec![test_track("A", 10.0), test_track("B", 20.0)]);
    let barrier = Arc::new(Barrier::new(2));
    let (decode_started_tx, decode_started_rx) = mpsc::channel();
    let (stop_done_tx, stop_done_rx) = mpsc::channel();
    let (committed_tx, committed_rx) = mpsc::channel();

    let decode_queue = Arc::clone(&queue);
    let decode_state = Arc::clone(&state);
    let decode_token = token.clone();
    let decode_barrier = Arc::clone(&barrier);
    let decode = thread::spawn(move || {
        decode_barrier.wait();
        decode_started_tx.send(()).unwrap();
        stop_done_rx.recv().unwrap();
        let queue = decode_queue.lock().unwrap();
        let mut state = decode_state.lock().unwrap();
        let committed = commit_preload_metadata(
            &queue,
            &mut state,
            Some(source_load_id),
            &decode_token,
            generation,
            &decoded_track,
            spec,
            Arc::new(crate::audio::eq::EqParams::new()),
            None,
        );
        committed_tx.send(committed).unwrap();
    });

    let stop_state = Arc::clone(&state);
    let stop_barrier = Arc::clone(&barrier);
    let stop = thread::spawn(move || {
        stop_barrier.wait();
        decode_started_rx.recv().unwrap();
        {
            let mut state = stop_state.lock().unwrap();
            state.load_id = state.load_id.next();
        }
        stop_done_tx.send(()).unwrap();
    });

    decode.join().unwrap();
    stop.join().unwrap();
    assert!(!committed_rx.recv().unwrap());
    let state = state.lock().unwrap();
    assert_eq!(state.progress_generation, generation);
    assert!(state.queued_track.is_none());
    assert!(state.queued_path.is_none());
    assert!(state.queued_sample_rate.is_none());
    assert!(state.queued_channels.is_none());
    assert!(state.queued_bits_per_sample.is_none());
}

#[test]
fn concurrent_metadata_refresh_during_preload_decode_uses_fresh_metadata() {
    use super::super::commit_preload_metadata;
    use crate::audio::session::DecodedTrackSpec;
    use std::sync::{Arc, Barrier, mpsc};
    use std::thread;

    let spec = DecodedTrackSpec {
        sample_rate: 44_100,
        channels: 2,
        bits_per_sample: Some(24),
    };
    let (queue, state, token, decoded_track, generation, source_load_id) =
        staged_decode_candidate(vec![test_track("A", 10.0), test_track("B", 20.0)]);
    let barrier = Arc::new(Barrier::new(2));
    let (decode_started_tx, decode_started_rx) = mpsc::channel();
    let (refresh_done_tx, refresh_done_rx) = mpsc::channel();
    let (committed_tx, committed_rx) = mpsc::channel();

    let decode_queue = Arc::clone(&queue);
    let decode_state = Arc::clone(&state);
    let decode_token = token.clone();
    let decode_barrier = Arc::clone(&barrier);
    let decode = thread::spawn(move || {
        decode_barrier.wait();
        decode_started_tx.send(()).unwrap();
        refresh_done_rx.recv().unwrap();
        let queue = decode_queue.lock().unwrap();
        let mut state = decode_state.lock().unwrap();
        let committed = commit_preload_metadata(
            &queue,
            &mut state,
            Some(source_load_id),
            &decode_token,
            generation,
            &decoded_track,
            spec,
            Arc::new(crate::audio::eq::EqParams::new()),
            None,
        );
        committed_tx.send(committed).unwrap();
    });

    let refresh_queue = Arc::clone(&queue);
    let refresh_barrier = Arc::clone(&barrier);
    let refresh = thread::spawn(move || {
        refresh_barrier.wait();
        decode_started_rx.recv().unwrap();
        let mut updated = test_track("B", 20.0);
        updated.title = "Edited B".to_string();
        updated.replaygain_track_gain = Some(-4.5);
        assert!(
            refresh_queue
                .lock()
                .unwrap()
                .refresh_track_metadata(&[updated])
        );
        refresh_done_tx.send(()).unwrap();
    });

    decode.join().unwrap();
    refresh.join().unwrap();
    assert!(committed_rx.recv().unwrap());
    let state = state.lock().unwrap();
    let queued = state.queued_track.as_ref().expect("queued metadata");
    assert_eq!(queued.title, "Edited B");
    assert_eq!(queued.replaygain_track_gain, Some(-4.5));
    assert_eq!(state.queued_path.as_deref(), Some("/music/B.flac"));
    assert_eq!(state.queued_sample_rate, Some(44_100));
    assert_eq!(state.queued_channels, Some(2));
    assert_eq!(state.queued_bits_per_sample, Some(24));
    assert_eq!(state.progress_generation, generation);
}

#[test]
fn preload_commit_applies_eq_profile_saved_or_deleted_during_decode() {
    use super::super::commit_preload_metadata;
    use crate::audio::eq::{BAND_COUNT, EqParams, TrackEqProfile};
    use crate::audio::session::DecodedTrackSpec;

    let spec = DecodedTrackSpec {
        sample_rate: 48_000,
        channels: 2,
        bits_per_sample: Some(16),
    };
    let (queue, state, token, decoded_track, generation, source_load_id) =
        staged_decode_candidate(vec![test_track("A", 10.0), test_track("B", 20.0)]);
    let global = std::sync::Arc::new(EqParams::new());
    global.set(true, 1.0, [0.5; BAND_COUNT]);
    let track_eq = std::sync::Arc::new(EqParams::for_track(std::sync::Arc::clone(&global)));

    let saved = TrackEqProfile::new(true, -3.0, [1.5; BAND_COUNT]);
    let committed = commit_preload_metadata(
        &queue.lock().unwrap(),
        &mut state.lock().unwrap(),
        Some(source_load_id),
        &token,
        generation,
        &decoded_track,
        spec,
        std::sync::Arc::clone(&track_eq),
        Some(Some(saved)),
    );
    assert!(committed);
    let snapshot = track_eq.snapshot();
    assert!(snapshot.enabled);
    assert_eq!(snapshot.preamp_db, -3.0);
    assert_eq!(snapshot.gains_db, [1.5; BAND_COUNT]);

    let (queue, state, token, decoded_track, generation, source_load_id) =
        staged_decode_candidate(vec![test_track("A", 10.0), test_track("B", 20.0)]);
    let deleted_eq = std::sync::Arc::new(EqParams::for_track(std::sync::Arc::clone(&global)));
    deleted_eq.set_track_override(Some(saved));
    let committed = commit_preload_metadata(
        &queue.lock().unwrap(),
        &mut state.lock().unwrap(),
        Some(source_load_id),
        &token,
        generation,
        &decoded_track,
        spec,
        std::sync::Arc::clone(&deleted_eq),
        Some(None),
    );
    assert!(committed);
    let restored = deleted_eq.snapshot();
    assert!(restored.enabled);
    assert_eq!(restored.preamp_db, 1.0);
    assert_eq!(restored.gains_db, [0.5; BAND_COUNT]);
}

#[test]
fn clearing_preload_state_resets_token_and_queued_metadata_only_for_owned_source() {
    use super::super::clear_preload_state;

    let mut queue = PlaybackQueue::new();
    queue.replace(vec![test_track("A", 10.0), test_track("B", 20.0)]);
    let (token, next) = queue.preload_candidate().unwrap();
    let mut state = initial_inner_state(&PlaybackPreferences::default());
    state.current_track = Some(test_track("A", 10.0));
    state.queued_track = Some(next.clone());
    state.queued_path = Some(next.file_path.clone());
    state.queued_sample_rate = Some(48_000);
    state.queued_channels = Some(2);
    state.queued_bits_per_sample = Some(16);

    let mut preload_token = Some(token.clone());
    clear_preload_state(&mut preload_token, &mut state, false);
    assert!(preload_token.is_none());
    assert!(state.queued_track.is_some());
    assert!(state.queued_path.is_some());

    let mut preload_token = Some(token);
    clear_preload_state(&mut preload_token, &mut state, true);
    assert!(preload_token.is_none());
    assert!(state.queued_track.is_none());
    assert!(state.queued_path.is_none());
    assert!(state.queued_sample_rate.is_none());
    assert!(state.queued_channels.is_none());
    assert!(state.queued_bits_per_sample.is_none());
}

#[test]
fn stalled_output_recovery_clears_stale_preload_and_restores_playing_state() {
    use super::super::apply_recovered_state;
    use crate::audio::output::OutputSummary;
    use crate::audio::session::DecodedTrackSpec;

    let mut queue = PlaybackQueue::new();
    queue.replace(vec![test_track("A", 10.0), test_track("B", 20.0)]);
    let (token, next) = queue.preload_candidate().unwrap();
    let mut state = initial_inner_state(&PlaybackPreferences::default());
    state.current_track = Some(test_track("A", 10.0));
    state.is_playing = false;
    state.queued_track = Some(next.clone());
    state.queued_path = Some(next.file_path.clone());
    state.queued_sample_rate = Some(48_000);
    state.queued_channels = Some(2);
    state.queued_bits_per_sample = Some(16);
    let mut preload_token = Some(token);
    let output_summary = OutputSummary {
        sample_rate: 48_000,
        channels: 2,
        sample_format: "f32".to_string(),
        fallback_reason: None,
    };
    let spec = DecodedTrackSpec {
        sample_rate: 44_100,
        channels: 2,
        bits_per_sample: Some(24),
    };

    apply_recovered_state(
        &mut state,
        &mut preload_token,
        12.5,
        spec,
        &output_summary,
        false,
        Instant::now(),
    );

    assert!(preload_token.is_none());
    assert!(state.queued_track.is_none());
    assert!(state.queued_path.is_none());
    assert!(state.queued_sample_rate.is_none());
    assert!(state.queued_channels.is_none());
    assert!(state.queued_bits_per_sample.is_none());
    assert!(state.is_playing);
    assert_eq!(state.position_secs, 12.5);
    assert_eq!(state.sample_rate, 44_100);
    assert_eq!(state.channels, 2);
    assert_eq!(state.bits_per_sample, Some(24));
    assert_eq!(state.output_sample_rate, Some(48_000));
    assert_eq!(state.output_channels, Some(2));
}

#[test]
fn stale_preload_handoff_preserves_current_source_and_requests_repreload() {
    use super::super::{PreloadHandoff, apply_preload_handoff, classify_preload_handoff};
    use crate::playback::transition::SourceOwnership;

    let mut queue = PlaybackQueue::new();
    queue.replace(vec![
        test_track("A", 10.0),
        test_track("B", 20.0),
        test_track("C", 30.0),
    ]);
    let (token, next) = queue.preload_candidate().unwrap();
    let current = queue.current().unwrap().clone();
    let mut state = initial_inner_state(&PlaybackPreferences::default());
    state.load_id = LoadId::new(10);
    state.current_track = Some(current);
    state.is_playing = true;
    state.queued_track = Some(next.clone());
    state.queued_path = Some(next.file_path.clone());
    let mut preload_token = Some(token.clone());

    queue.remove(1);
    let handoff = classify_preload_handoff(
        token.is_current(),
        true,
        state.is_playing,
        state.queued_track.is_some(),
        SourceOwnership::Owned(crate::playback::transition::PlaybackTransitionTicket::INITIAL),
    );
    assert_eq!(handoff, PreloadHandoff::StalePreload);

    let outcome = apply_preload_handoff(
        handoff,
        token,
        &mut queue,
        &mut preload_token,
        &mut state,
        2.0,
        true,
    );

    assert!(outcome.reload_preload);
    assert!(!outcome.ended);
    assert!(outcome.promoted.is_none());
    assert!(preload_token.is_none());
    assert!(state.is_playing);
    assert_eq!(state.current_track.as_ref().unwrap().id, "A");
    assert!(state.queued_track.is_none());
    assert!(state.queued_path.is_none());
    let (_, candidate) = queue.preload_candidate().expect("edited queue candidate");
    assert_eq!(candidate.id, "C");
}

#[test]
fn held_preload_keeps_token_while_pending_play_defers_retry() {
    use super::super::{HeldPreloadStart, held_preload_start, should_retry_deferred_preload};
    use crate::playback::transition::PlaybackTransitionTickets;

    let tickets = PlaybackTransitionTickets::default();
    let source = tickets.issue_play();
    tickets.commit_source(source);
    let mut queue = PlaybackQueue::new();
    queue.replace(vec![test_track("A", 10.0), test_track("B", 20.0)]);
    let (token, _) = queue.preload_candidate().unwrap();

    let pending = tickets.issue_play();
    assert_eq!(
        held_preload_start(tickets.source_state(source)),
        HeldPreloadStart::DeferPendingPlay
    );
    assert!(
        token.is_current(),
        "existing held preload must not be cleared"
    );
    assert!(!should_retry_deferred_preload(
        true,
        true,
        tickets.source_state(source)
    ));
    assert!(!should_retry_deferred_preload(
        true,
        false,
        tickets.source_state(source)
    ));

    tickets.abandon_play(pending);
    assert_eq!(
        held_preload_start(tickets.source_state(source)),
        HeldPreloadStart::Start
    );
    assert!(should_retry_deferred_preload(
        true,
        false,
        tickets.source_state(source)
    ));
    assert!(token.is_current());
    assert_eq!(
        queue
            .commit_preloaded_next(token)
            .map(|track| track.id.as_str()),
        Some("B")
    );
}

#[test]
fn concurrent_queue_edit_during_preload_append_schedules_replacement_preload() {
    use super::super::{
        commit_preload_metadata, settle_preload_commit, should_retry_deferred_preload,
    };
    use crate::audio::session::DecodedTrackSpec;
    use crate::playback::transition::PlaybackTransitionTickets;
    use std::sync::{Arc, Barrier, mpsc};
    use std::thread;

    let spec = DecodedTrackSpec {
        sample_rate: 48_000,
        channels: 2,
        bits_per_sample: Some(16),
    };
    let (queue, state, token, decoded_track, generation, source_load_id) =
        staged_decode_candidate(vec![
            test_track("A", 10.0),
            test_track("B", 20.0),
            test_track("C", 30.0),
        ]);
    let barrier = Arc::new(Barrier::new(2));
    let (append_started_tx, append_started_rx) = mpsc::channel();
    let (edit_done_tx, edit_done_rx) = mpsc::channel();
    let (committed_tx, committed_rx) = mpsc::channel();

    let append_queue = Arc::clone(&queue);
    let append_state = Arc::clone(&state);
    let append_token = token.clone();
    let append_barrier = Arc::clone(&barrier);
    let append = thread::spawn(move || {
        append_barrier.wait();
        append_started_tx.send(()).unwrap();
        edit_done_rx.recv().unwrap();
        let queue = append_queue.lock().unwrap();
        let mut state = append_state.lock().unwrap();
        let committed = commit_preload_metadata(
            &queue,
            &mut state,
            Some(source_load_id),
            &append_token,
            generation,
            &decoded_track,
            spec,
            Arc::new(crate::audio::eq::EqParams::new()),
            None,
        );
        committed_tx.send(committed).unwrap();
    });

    let edit_queue = Arc::clone(&queue);
    let edit_barrier = Arc::clone(&barrier);
    let edit = thread::spawn(move || {
        edit_barrier.wait();
        append_started_rx.recv().unwrap();
        edit_queue.lock().unwrap().remove(1);
        edit_done_tx.send(()).unwrap();
    });

    append.join().unwrap();
    edit.join().unwrap();
    let committed = committed_rx.recv().unwrap();
    assert!(!committed);
    assert!(!token.is_current());

    let mut preload_token = Some(token.clone());
    let mut preload_deferred = false;
    {
        let mut state = state.lock().unwrap();
        settle_preload_commit(
            committed,
            token,
            &mut preload_token,
            &mut state,
            true,
            &mut preload_deferred,
        );
        assert!(preload_token.is_none());
        assert!(preload_deferred);
        assert!(state.queued_track.is_none());
    }
    let tickets = PlaybackTransitionTickets::default();
    let source = tickets.issue_play();
    tickets.commit_source(source);
    assert!(should_retry_deferred_preload(
        preload_deferred,
        preload_token.is_some(),
        tickets.source_state(source)
    ));

    let (fresh_token, fresh_track) = {
        let queue = queue.lock().unwrap();
        let (token, track) = queue.preload_candidate().unwrap();
        (token, track.clone())
    };
    assert_eq!(fresh_track.id, "C");
    let committed = {
        let queue = queue.lock().unwrap();
        let mut state = state.lock().unwrap();
        commit_preload_metadata(
            &queue,
            &mut state,
            Some(source_load_id),
            &fresh_token,
            generation,
            &fresh_track,
            spec,
            Arc::new(crate::audio::eq::EqParams::new()),
            None,
        )
    };
    assert!(committed);
    assert_eq!(
        state
            .lock()
            .unwrap()
            .queued_track
            .as_ref()
            .map(|track| track.id.as_str()),
        Some("C")
    );
}
