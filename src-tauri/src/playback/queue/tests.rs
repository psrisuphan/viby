use super::*;
use crate::models::Track;

fn make_track(id: &str, title: &str) -> Track {
    Track {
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
        file_path: format!("/music/{}.mp3", id),
        file_size: 1024,
        replaygain_track_gain: None,
        replaygain_track_peak: None,
        normalization_source: None,
        file_modified_unix: None,
        date_added: "2024-01-01T00:00:00Z".to_string(),
    }
}

#[test]
fn revision_advances_for_cursor_moves_and_queue_edits() {
    let mut q = PlaybackQueue::new();
    let initial = q.revision();
    q.add(make_track("a", "A"));
    let after_add = q.revision();
    assert!(after_add > initial);
    q.add(make_track("b", "B"));
    let after_second_add = q.revision();
    assert!(after_second_add > after_add);
    q.next(true);
    assert!(q.revision() > after_second_add);
}

#[test]
fn add_increases_length() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("1", "A"));
    q.add(make_track("2", "B"));
    assert_eq!(q.tracks.len(), 2);
}

#[test]
fn metadata_refresh_updates_matching_queue_entries_without_changing_order() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("1", "Old A"));
    q.add(make_track("2", "B"));
    q.add(make_track("3", "Old C"));
    q.jump_to(1);

    assert!(q.refresh_track_metadata(&[make_track("1", "Edited A"), make_track("3", "Edited C"),]));
    assert_eq!(
        q.get_play_order_tracks()
            .iter()
            .map(|track| track.title.as_str())
            .collect::<Vec<_>>(),
        vec!["Edited A", "B", "Edited C"]
    );
    assert_eq!(q.get_current_index(), Some(1));
    assert!(
        !q.refresh_track_metadata(&[make_track("1", "Edited A"), make_track("3", "Edited C"),])
    );

    let mut updated = make_track("2", "B");
    updated.normalization_source = Some("replaygain".to_string());
    updated.file_modified_unix = Some(1_700_000_000);
    assert!(q.refresh_track_metadata(&[updated]));
    let current_metadata = q
        .get_play_order_tracks()
        .into_iter()
        .find(|track| track.id == "2")
        .expect("queue entry should remain present");
    assert_eq!(
        current_metadata.normalization_source.as_deref(),
        Some("replaygain")
    );
    assert_eq!(current_metadata.file_modified_unix, Some(1_700_000_000));
}

#[test]
fn metadata_only_refresh_preserves_preloaded_occurrence_revision() {
    let mut q = PlaybackQueue::new();
    q.replace(vec![make_track("A", "A"), make_track("B", "B")]);
    let before = q.revision();
    let (token, _) = q.preload_candidate().unwrap();

    let mut updated = make_track("B", "Edited B");
    updated.artist = "Edited Artist".to_string();
    updated.replaygain_track_gain = Some(-4.5);
    assert!(q.refresh_track_metadata(&[updated]));
    assert!(
        q.revision() > before,
        "metadata-only refresh must advance the payload revision"
    );

    assert!(token.is_current());
    assert_eq!(
        q.commit_preloaded_next(token)
            .map(|track| track.id.as_str()),
        Some("B")
    );
}

#[test]
fn file_identity_refresh_invalidates_preloaded_occurrence_revision() {
    let mut q = PlaybackQueue::new();
    q.replace(vec![make_track("A", "A"), make_track("B", "B")]);
    let before = q.revision();
    let (token, _) = q.preload_candidate().unwrap();

    let mut updated = make_track("B", "B");
    updated.file_path = "/music/B-moved.flac".to_string();
    assert!(q.refresh_track_metadata(&[updated]));
    assert!(q.revision() > before);

    assert!(!token.is_current());
    assert!(q.commit_preloaded_next(token).is_none());
}

#[test]
fn restore_allocates_fresh_revisions_and_invalidates_preload_tokens() {
    let mut q = PlaybackQueue::new();
    q.replace(vec![make_track("A", "A"), make_track("B", "B")]);
    let before = q.revision();
    let (pre_token, _) = q.preload_candidate().unwrap();
    let snapshot = q.clone();

    q.next(true);
    assert!(!pre_token.is_current());
    let mutated_revision = q.revision();
    assert!(mutated_revision > before);

    q.restore(snapshot);
    assert_eq!(q.current().map(|track| track.id.as_str()), Some("A"));
    assert!(
        q.revision() > mutated_revision,
        "restore must not move the payload revision backwards"
    );
    assert!(
        !pre_token.is_current(),
        "pre-rollback preload token must stay invalid after restore"
    );

    let (fresh, _) = q.preload_candidate().unwrap();
    assert!(fresh.is_current());
    assert_eq!(
        q.commit_preloaded_next(fresh)
            .map(|track| track.id.as_str()),
        Some("B")
    );
}

#[test]
fn metadata_refresh_uses_first_update_for_every_duplicate_queue_entry() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("1", "First update"));
    q.add(make_track("2", "Untouched"));
    q.add(make_track("1", "Old duplicate"));
    q.shuffle = true;
    q.shuffle_indices = vec![2, 0, 1];
    q.current_index = Some(0);

    let updates = [
        make_track("1", "First update"),
        make_track("1", "Ignored update"),
        make_track("3", "Not queued"),
    ];
    assert!(q.refresh_track_metadata(&updates));
    assert_eq!(q.tracks[0].title, "First update");
    assert_eq!(q.tracks[1].title, "Untouched");
    assert_eq!(q.tracks[2].title, "First update");
    assert_eq!(q.len(), 3);
    assert_eq!(q.shuffle_indices, vec![2, 0, 1]);
    assert_eq!(q.get_current_index(), Some(0));
    assert!(!q.refresh_track_metadata(&updates));
}

#[test]
fn remove_track_after_current_leaves_index_unchanged() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("1", "A"));
    q.add(make_track("2", "B"));
    q.add(make_track("3", "C"));
    q.current_index = Some(1); // playing B
    q.remove(2); // remove C (after current)
    assert_eq!(q.current_index, Some(1));
}

#[test]
fn remove_track_before_current_shifts_index_down() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("1", "A"));
    q.add(make_track("2", "B"));
    q.add(make_track("3", "C"));
    q.current_index = Some(2); // playing C (index 2)
    q.remove(0); // remove A (before current)
    assert_eq!(q.current_index, Some(1), "index should shift from 2 → 1");
}

#[test]
fn remove_current_track_advances_or_clears() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("1", "A"));
    q.add(make_track("2", "B"));
    q.current_index = Some(0);
    q.remove(0); // remove currently playing track
    // current_index should still be valid or None
    assert!(q.current_index.is_none_or(|i| i < q.tracks.len()));
}

#[test]
fn remove_last_track_clears_index() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("1", "A"));
    q.current_index = Some(0);
    q.remove(0);
    assert_eq!(q.current_index, None);
}

#[test]
fn next_with_repeat_one_stays_on_same_track() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("1", "A"));
    q.add(make_track("2", "B"));
    q.current_index = Some(0);
    q.repeat_mode = RepeatMode::One;
    let next = q.next(false); // not user-initiated, so RepeatOne applies
    assert_eq!(next.map(|t| t.id.as_str()), Some("1"));
}

#[test]
fn next_with_repeat_one_user_initiated_advances() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("1", "A"));
    q.add(make_track("2", "B"));
    q.current_index = Some(0);
    q.repeat_mode = RepeatMode::One;
    let next = q.next(true); // user skips, should advance
    assert_eq!(next.map(|t| t.id.as_str()), Some("2"));
}

#[test]
fn next_with_repeat_all_wraps_around() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("1", "A"));
    q.add(make_track("2", "B"));
    q.current_index = Some(1); // on last track
    q.repeat_mode = RepeatMode::All;
    let next = q.next(false);
    assert_eq!(next.map(|t| t.id.as_str()), Some("1")); // wraps to first
}

#[test]
fn next_without_repeat_at_end_returns_none() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("1", "A"));
    q.current_index = Some(0);
    q.repeat_mode = RepeatMode::Off;
    let next = q.next(false);
    assert!(next.is_none());
}

#[test]
fn restore_does_not_revive_preload_tokens_invalidated_during_transaction() {
    let mut q = PlaybackQueue::new();
    q.replace(vec![
        make_track("A", "A"),
        make_track("B", "B"),
        make_track("C", "C"),
    ]);
    let snapshot = q.clone();
    let (token, _) = q.preload_candidate().unwrap();

    q.remove(1);
    assert!(!token.is_current());
    q.restore(snapshot);

    assert!(
        !token.is_current(),
        "rolling back the edit must not republish the old preload revision"
    );
    assert!(q.commit_preloaded_next(token).is_none());
    assert_eq!(q.get_current_index(), Some(0));

    let (fresh, candidate) = q.preload_candidate().unwrap();
    assert_eq!(candidate.id, "B");
    assert_eq!(
        q.commit_preloaded_next(fresh)
            .map(|track| track.id.as_str()),
        Some("B")
    );
    assert_eq!(q.get_current_index(), Some(1));
}

#[test]
fn preload_cannot_commit_another_occurrence_of_the_same_track() {
    let mut q = PlaybackQueue::new();
    q.replace(vec![
        make_track("A", "A"),
        make_track("B", "B"),
        make_track("B", "B"),
    ]);
    let (old, candidate) = q.preload_candidate().unwrap();
    assert_eq!(candidate.id, "B");
    q.remove(1);
    assert_eq!(q.peek_next(false).unwrap().id, "B");
    assert!(q.commit_preloaded_next(old).is_none());
    assert_eq!(q.get_current_index(), Some(0));

    let (new, _) = q.preload_candidate().unwrap();
    assert_eq!(q.commit_preloaded_next(new).unwrap().id, "B");
    assert_eq!(q.get_current_index(), Some(1));
}

#[test]
fn changing_repeat_mode_rejects_the_same_id_at_a_different_cursor() {
    let mut q = PlaybackQueue::new();
    q.replace(vec![make_track("A", "A"), make_track("A", "A")]);
    let (old, _) = q.preload_candidate().unwrap();
    q.set_repeat_mode(RepeatMode::One);
    assert!(q.commit_preloaded_next(old).is_none());
    let (new, _) = q.preload_candidate().unwrap();
    assert_eq!(q.commit_preloaded_next(new).unwrap().id, "A");
    assert_eq!(q.get_current_index(), Some(0));
}

#[test]
fn peek_next_does_not_advance_queue() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("1", "A"));
    q.add(make_track("2", "B"));
    q.current_index = Some(0);
    let next = q.peek_next(false);
    assert_eq!(next.map(|t| t.id.as_str()), Some("2"));
    assert_eq!(q.current_index, Some(0));
}

#[test]
fn peek_next_repeat_one_natural_returns_current() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("1", "A"));
    q.add(make_track("2", "B"));
    q.current_index = Some(0);
    q.repeat_mode = RepeatMode::One;
    let next = q.peek_next(false);
    assert_eq!(next.map(|t| t.id.as_str()), Some("1"));
}

#[test]
fn peek_next_repeat_all_wraps_without_advancing() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("1", "A"));
    q.add(make_track("2", "B"));
    q.current_index = Some(1);
    q.repeat_mode = RepeatMode::All;
    let next = q.peek_next(false);
    assert_eq!(next.map(|t| t.id.as_str()), Some("1"));
    assert_eq!(q.current_index, Some(1));
}

#[test]
fn peek_next_without_repeat_at_end_returns_none() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("1", "A"));
    q.current_index = Some(0);
    q.repeat_mode = RepeatMode::Off;
    let next = q.peek_next(false);
    assert!(next.is_none());
}

#[test]
fn set_shuffle_preserves_current_track() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("1", "A"));
    q.add(make_track("2", "B"));
    q.add(make_track("3", "C"));
    q.current_index = Some(1); // playing B
    q.set_shuffle(true);
    // After shuffle, the current track should still be B
    let current = q
        .current_index
        .map(|i| q.shuffle_indices[i])
        .map(|ti| &q.tracks[ti]);
    assert_eq!(current.map(|t| t.id.as_str()), Some("2"));
}

#[test]
fn shuffle_upcoming_from_current_starts_selected_track_without_fake_history() {
    let mut q = PlaybackQueue::new();
    for id in ["A", "B", "C", "D"] {
        q.add(make_track(id, id));
    }
    q.jump_to(2);

    q.shuffle_upcoming_from_current();

    assert!(q.is_shuffle());
    assert_eq!(q.get_current_index(), Some(0));
    assert_eq!(q.current().map(|track| track.id.as_str()), Some("C"));
    let play_order = q.get_play_order_tracks();
    assert_eq!(play_order[0].id, "C");
    let mut upcoming: Vec<_> = play_order[1..]
        .iter()
        .map(|track| track.id.as_str())
        .collect();
    upcoming.sort_unstable();
    assert_eq!(upcoming, ["A", "B", "D"]);
}

#[test]
fn peek_next_uses_shuffle_play_order() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("1", "A"));
    q.add(make_track("2", "B"));
    q.add(make_track("3", "C"));
    q.shuffle = true;
    q.shuffle_indices = vec![1, 2, 0];
    q.current_index = Some(0);
    let next = q.peek_next(false);
    assert_eq!(next.map(|t| t.id.as_str()), Some("3"));
}

#[test]
fn jump_to_out_of_bounds_is_safe() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("1", "A"));
    let result = q.jump_to(99);
    assert!(result.is_none());
}

#[test]
fn play_now_sets_current_to_new_track() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("1", "A"));
    q.add(make_track("2", "B"));
    q.current_index = Some(1);
    q.play_now(make_track("3", "C"));
    // C should be inserted after current and set as current
    let current = q.current_index.map(|i| &q.tracks[i]);
    assert_eq!(current.map(|t| t.id.as_str()), Some("3"));
}

#[test]
fn play_now_at_end_when_finished() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("1", "A"));
    q.add(make_track("2", "B"));
    q.current_index = None; // playback finished
    q.play_now(make_track("3", "C"));

    // C should be inserted at the end of the queue and become current
    assert_eq!(q.tracks.len(), 3);
    assert_eq!(q.current_index, Some(2));
    assert_eq!(q.tracks[2].id, "3");
    assert_eq!(q.tracks[0].id, "1");
    assert_eq!(q.tracks[1].id, "2");
}

#[test]
fn add_next_inserts_after_current_track() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("1", "A"));
    q.add(make_track("2", "B"));
    q.current_index = Some(0);
    q.add_next(make_track("3", "C"), None);

    assert_eq!(
        q.tracks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
        vec!["1", "3", "2"]
    );
    assert_eq!(q.current_index, Some(0));
}

#[test]
fn add_many_next_keeps_album_order_after_current() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("1", "A"));
    q.add(make_track("2", "B"));
    q.current_index = Some(0);
    q.add_many_next(vec![make_track("3", "C"), make_track("4", "D")], None);

    assert_eq!(
        q.tracks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
        vec!["1", "3", "4", "2"]
    );
    assert_eq!(q.current_index, Some(0));
}

#[test]
fn remove_keeps_shuffled_play_order_of_remaining_tracks() {
    let mut q = PlaybackQueue::new();
    for id in ["1", "2", "3", "4"] {
        q.add(make_track(id, id));
    }
    q.shuffle = true;
    // Play order: C, A, D, B
    q.shuffle_indices = vec![2, 0, 3, 1];
    q.current_index = Some(1); // playing A

    q.remove(2); // remove D (play-order index 2, after current)

    assert_eq!(q.current_index, Some(1));
    assert_eq!(
        q.get_play_order_tracks()
            .iter()
            .map(|t| t.id.as_str())
            .collect::<Vec<_>>(),
        vec!["3", "1", "2"]
    );
}

#[test]
fn remove_before_current_in_play_order_shifts_current_index() {
    let mut q = PlaybackQueue::new();
    for id in ["1", "2", "3", "4"] {
        q.add(make_track(id, id));
    }
    q.shuffle = true;
    // Play order: C, A, D, B
    q.shuffle_indices = vec![2, 0, 3, 1];
    q.current_index = Some(2); // playing D

    q.remove(0); // remove C (first in play order, before current)

    assert_eq!(q.current_index, Some(1)); // D shifted back to play position 1
    assert_eq!(
        q.get_play_order_tracks()
            .iter()
            .map(|t| t.id.as_str())
            .collect::<Vec<_>>(),
        vec!["1", "4", "2"]
    );
}

#[test]
fn remove_uses_play_order_index_when_it_differs_from_natural_index() {
    let mut q = PlaybackQueue::new();
    for id in ["1", "2", "3", "4"] {
        q.add(make_track(id, id));
    }
    q.shuffle = true;
    // Play order: C, A, D, B
    q.shuffle_indices = vec![2, 0, 3, 1];
    q.current_index = Some(1); // playing A

    let removed = q
        .remove(2)
        .expect("displayed play-order track should exist");

    assert_eq!(removed.id, "4", "play index 2 displays D, not natural C");
    assert_eq!(
        q.get_play_order_tracks()
            .iter()
            .map(|t| t.id.as_str())
            .collect::<Vec<_>>(),
        vec!["3", "1", "2"]
    );
    assert_eq!(q.current().map(|t| t.id.as_str()), Some("1"));
    assert_eq!(q.current_index, Some(1));
    assert_eq!(
        q.tracks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
        vec!["1", "2", "3"]
    );
}

#[test]
fn play_order_entry_ids_are_parallel_to_tracks_under_shuffle() {
    let mut q = PlaybackQueue::new();
    for id in ["a", "b", "a", "c"] {
        q.add(make_track(id, id));
    }
    q.shuffle = true;
    // Play order: second "a", first "a", "c", "b" (entry IDs 3, 1, 4, 2).
    q.shuffle_indices = vec![2, 0, 3, 1];
    q.current_index = Some(1);

    assert_eq!(
        q.get_play_order_tracks()
            .iter()
            .map(|t| t.id.as_str())
            .collect::<Vec<_>>(),
        vec!["a", "a", "c", "b"]
    );
    assert_eq!(q.get_play_order_entry_ids(), vec![3, 1, 4, 2]);
}

#[test]
fn remove_by_entry_id_removes_the_clicked_duplicate_occurrence() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("x", "X first"));
    q.add(make_track("x", "X second"));
    q.add(make_track("y", "Y"));

    let removed = q.remove_by_entry_id(2).expect("second occurrence exists");

    assert_eq!(removed.title, "X second");
    assert_eq!(q.get_play_order_entry_ids(), vec![1, 3]);
    assert_eq!(
        q.get_play_order_tracks()
            .iter()
            .map(|t| t.title.as_str())
            .collect::<Vec<_>>(),
        vec!["X first", "Y"]
    );
}

#[test]
fn remove_by_entry_id_after_earlier_removal_still_hits_the_intended_track() {
    // A17 race: [A, B, C, D] rendered in two windows. One window removes B;
    // the other then removes the entry it rendered as index 2 (C). By entry
    // ID it must remove C, not D which shifted into index 2.
    let mut q = PlaybackQueue::new();
    for id in ["A", "B", "C", "D"] {
        q.add(make_track(id, id));
    }
    let rendered_entry_ids = q.get_play_order_entry_ids();

    q.remove_by_entry_id(rendered_entry_ids[1])
        .expect("B still queued");
    let removed = q
        .remove_by_entry_id(rendered_entry_ids[2])
        .expect("C still queued");

    assert_eq!(removed.id, "C");
    assert_eq!(
        q.get_play_order_tracks()
            .iter()
            .map(|t| t.id.as_str())
            .collect::<Vec<_>>(),
        vec!["A", "D"]
    );
    assert_eq!(
        q.get_play_order_entry_ids(),
        vec![rendered_entry_ids[0], rendered_entry_ids[3]]
    );
}

#[test]
fn remove_by_entry_id_under_shuffle_uses_entry_identity_not_position() {
    let mut q = PlaybackQueue::new();
    for id in ["1", "2", "3", "4"] {
        q.add(make_track(id, id));
    }
    q.shuffle = true;
    // Play order: C, A, D, B (entry IDs 3, 1, 4, 2); playing A.
    q.shuffle_indices = vec![2, 0, 3, 1];
    q.current_index = Some(1);

    let removed = q.remove_by_entry_id(4).expect("D still queued");

    assert_eq!(removed.id, "4");
    assert_eq!(q.get_play_order_entry_ids(), vec![3, 1, 2]);
    assert_eq!(q.current().map(|t| t.id.as_str()), Some("1"));
    assert_eq!(q.current_index, Some(1));
}

#[test]
fn remove_by_unknown_entry_id_is_a_no_op() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("A", "A"));
    q.add(make_track("B", "B"));

    assert!(q.remove_by_entry_id(999).is_none());
    assert_eq!(q.len(), 2);

    // The second removal of an already-removed entry is also a no-op.
    assert!(q.remove_by_entry_id(1).is_some());
    assert!(q.remove_by_entry_id(1).is_none());
    assert_eq!(
        q.get_play_order_tracks()
            .iter()
            .map(|t| t.id.as_str())
            .collect::<Vec<_>>(),
        vec!["B"]
    );
}

#[test]
fn restore_never_reuses_entry_ids_allocated_before_the_snapshot() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("A", "A"));
    q.add(make_track("B", "B"));
    let snapshot = q.clone();
    q.add(make_track("C", "C")); // entry ID 3, then rolled back below

    q.restore(snapshot);
    q.add(make_track("D", "D"));

    assert_eq!(q.get_play_order_entry_ids(), vec![1, 2, 4]);
}

#[test]
fn clear_up_next_under_shuffle_keeps_history_and_current_only() {
    let mut q = PlaybackQueue::new();
    for id in ["1", "2", "3", "4"] {
        q.add(make_track(id, id));
    }
    q.shuffle = true;
    // Play order: C, A, D, B
    q.shuffle_indices = vec![2, 0, 3, 1];
    q.current_index = Some(0); // playing C

    q.clear_up_next();

    assert_eq!(q.tracks.len(), 1);
    assert_eq!(q.tracks[0].id, "3");
    assert_eq!(q.current_index, Some(0));
}

#[test]
fn clear_up_next_under_shuffle_never_removes_the_playing_track() {
    let mut q = PlaybackQueue::new();
    for id in ["1", "2", "3", "4"] {
        q.add(make_track(id, id));
    }
    q.shuffle = true;
    // Play order: C, A, D, B — C plays even though it sits late in the
    // natural order, so a natural-order drain would wrongly delete it.
    q.shuffle_indices = vec![2, 0, 3, 1];
    q.current_index = Some(0);

    q.clear_up_next();

    assert!(q.tracks.iter().any(|t| t.id == "3"));
}

#[test]
fn clear_history_under_shuffle_keeps_current_and_up_next_in_play_order() {
    let mut q = PlaybackQueue::new();
    for id in ["1", "2", "3", "4"] {
        q.add(make_track(id, id));
    }
    q.shuffle = true;
    // Play order: C, A, D, B
    q.shuffle_indices = vec![2, 0, 3, 1];
    q.current_index = Some(2); // playing D

    q.clear_history();

    assert_eq!(q.current_index, Some(0));
    assert_eq!(
        q.get_play_order_tracks()
            .iter()
            .map(|t| t.id.as_str())
            .collect::<Vec<_>>(),
        vec!["4", "2"]
    );
    // Survivors keep their natural order too.
    assert_eq!(
        q.tracks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
        vec!["2", "4"]
    );
}

#[test]
fn add_when_finished_keeps_current_index_none() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("1", "A"));
    q.current_index = None; // playback finished
    q.add(make_track("2", "B"));

    // Current index should remain None, and B should be appended to tracks
    assert_eq!(q.tracks.len(), 2);
    assert_eq!(q.current_index, None);
    assert_eq!(q.tracks[1].id, "2");
}

#[test]
fn entry_snapshots_distinguish_duplicate_occurrences() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("a", "A"));
    q.add(make_track("x", "X"));
    q.add(make_track("b", "B"));
    q.add(make_track("x", "X"));

    let (first_entry, first_track) = q.entry_snapshot_at_play_order(1).unwrap();
    let (second_entry, second_track) = q.entry_snapshot_at_play_order(3).unwrap();
    assert_ne!(first_entry, second_entry);
    assert_eq!(first_track.id, second_track.id);
    assert!(q.entry_snapshot_at_play_order(4).is_none());

    assert_eq!(
        q.jump_to_entry(second_entry).map(|track| track.id.as_str()),
        Some("x")
    );
    assert_eq!(q.get_current_index(), Some(3));
    assert_eq!(
        q.entry_track_by_id(first_entry).map(|track| track.id),
        Some("x".to_string())
    );

    q.jump_to_entry(first_entry);
    assert_eq!(q.get_current_index(), Some(1));
    q.remove(1);
    assert!(q.entry_track_by_id(first_entry).is_none());
    assert!(q.entry_track_by_id(second_entry).is_some());
}

#[test]
fn jump_to_entry_follows_shuffle_play_order() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("a", "A"));
    q.add(make_track("b", "B"));
    q.add(make_track("c", "C"));
    let (entry_a, _) = q.entry_snapshot_at_play_order(0).unwrap();
    let (entry_c, _) = q.entry_snapshot_at_play_order(2).unwrap();

    q.shuffle = true;
    q.shuffle_indices = vec![2, 0, 1];
    q.current_index = Some(0);

    let (shuffled_entry, shuffled_track) = q.entry_snapshot_at_play_order(0).unwrap();
    assert_eq!(shuffled_entry, entry_c);
    assert_eq!(shuffled_track.id, "c");

    assert_eq!(
        q.jump_to_entry(entry_a).map(|track| track.id.as_str()),
        Some("a")
    );
    assert_eq!(q.get_current_index(), Some(1));
    assert_eq!(
        q.jump_to_entry(entry_c).map(|track| track.id.as_str()),
        Some("c")
    );
    assert_eq!(q.get_current_index(), Some(0));
}

#[test]
fn add_many_advances_revision_and_invalidates_preload_token() {
    let mut q = PlaybackQueue::new();
    q.replace(vec![
        make_track("A", "A"),
        make_track("B", "B"),
        make_track("C", "C"),
    ]);
    let (token, _) = q.preload_candidate().unwrap();
    let revision = q.revision();

    q.add_many(vec![make_track("D", "D")]);

    assert!(q.revision() > revision);
    assert!(!token.is_current());
    assert!(q.commit_preloaded_next(token).is_none());
}

#[test]
fn add_many_matches_sequential_add_in_natural_order() {
    let mut batch = PlaybackQueue::new();
    batch.add(make_track("1", "A"));
    batch.add(make_track("2", "B"));
    batch.current_index = Some(1);

    let mut sequential = batch.clone();
    for track in batch_tracks() {
        sequential.add(track);
    }
    batch.add_many(batch_tracks());

    assert_eq!(queue_snapshot(&batch), queue_snapshot(&sequential));
    assert_eq!(batch.get_current_index(), Some(1));
}

#[test]
fn add_many_next_matches_sequential_insertions_in_natural_order() {
    let mut batch = PlaybackQueue::new();
    for id in ["1", "2", "3"] {
        batch.add(make_track(id, id));
    }
    batch.current_index = Some(0);

    let mut sequential = batch.clone();
    for (insert_at, track) in (1..).zip(batch_tracks()) {
        sequential.insert_at_play_order(insert_at, track);
    }
    batch.add_many_next(batch_tracks(), None);

    assert_eq!(queue_snapshot(&batch), queue_snapshot(&sequential));
    assert_eq!(
        batch
            .tracks
            .iter()
            .map(|track| track.id.as_str())
            .collect::<Vec<_>>(),
        vec!["1", "3", "2", "4", "2", "3"]
    );
    assert_eq!(batch.get_current_index(), Some(0));
}

#[test]
fn add_many_next_under_shuffle_inserts_one_block_in_play_order() {
    let shuffled = || {
        let mut q = PlaybackQueue::new();
        for id in ["1", "2", "3", "4"] {
            q.add(make_track(id, id));
        }
        q.shuffle = true;
        // Play order: C, A, D, B
        q.shuffle_indices = vec![2, 0, 3, 1];
        q.current_index = Some(1); // playing A
        q
    };

    let mut batch = shuffled();
    let mut sequential = shuffled();
    for (insert_at, track) in (2..).zip(batch_tracks()) {
        sequential.insert_at_play_order(insert_at, track);
    }
    batch.add_many_next(batch_tracks(), None);

    assert_eq!(queue_snapshot(&batch), queue_snapshot(&sequential));
    // New natural indices form one block after the current play position.
    assert_eq!(batch.shuffle_indices, vec![2, 0, 4, 5, 6, 3, 1]);
    // Natural order appends the batch in input order, duplicates included.
    assert_eq!(
        batch
            .tracks
            .iter()
            .map(|track| track.id.as_str())
            .collect::<Vec<_>>(),
        vec!["1", "2", "3", "4", "3", "2", "4"]
    );
    assert_eq!(batch.entry_ids, vec![1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(batch.get_current_index(), Some(1));
}

#[test]
fn add_many_next_without_current_appends_and_keeps_current_none() {
    let mut batch = PlaybackQueue::new();
    batch.add(make_track("1", "A"));
    batch.add(make_track("2", "B"));
    batch.current_index = None; // playback finished

    let mut sequential = batch.clone();
    let start = sequential.tracks.len();
    for (insert_at, track) in (start..).zip([make_track("3", "C"), make_track("4", "D")]) {
        sequential.insert_at_play_order(insert_at, track);
    }
    batch.add_many_next(vec![make_track("3", "C"), make_track("4", "D")], None);

    assert_eq!(queue_snapshot(&batch), queue_snapshot(&sequential));
    assert_eq!(batch.get_current_index(), None);

    let mut empty = PlaybackQueue::new();
    empty.add_many_next(vec![make_track("1", "A"), make_track("2", "B")], None);
    assert_eq!(
        empty
            .tracks
            .iter()
            .map(|track| track.id.as_str())
            .collect::<Vec<_>>(),
        vec!["1", "2"]
    );
    assert_eq!(empty.get_current_index(), None);
    assert_eq!(empty.shuffle_indices, vec![0, 1]);
}

#[test]
fn add_many_to_empty_queue_sets_current_like_sequential_add() {
    let mut batch = PlaybackQueue::new();
    let mut sequential = PlaybackQueue::new();
    for track in batch_tracks() {
        sequential.add(track);
    }
    batch.add_many(batch_tracks());

    assert_eq!(queue_snapshot(&batch), queue_snapshot(&sequential));
    assert_eq!(batch.get_current_index(), Some(0));
}

#[test]
fn add_many_under_shuffle_preserves_play_order_and_appends_new_indices() {
    let shuffled = || {
        let mut q = PlaybackQueue::new();
        for id in ["1", "2", "3", "4"] {
            q.add(make_track(id, id));
        }
        q.shuffle = true;
        // Play order: C, A, D, B
        q.shuffle_indices = vec![2, 0, 3, 1];
        q.current_index = Some(1); // playing A
        q
    };

    let mut batch = shuffled();
    let mut sequential = shuffled();
    for track in batch_tracks() {
        sequential.add(track);
    }
    batch.add_many(batch_tracks());

    assert_eq!(queue_snapshot(&batch), queue_snapshot(&sequential));
    assert_eq!(batch.shuffle_indices, vec![2, 0, 3, 1, 4, 5, 6]);
    assert_eq!(
        batch
            .get_play_order_tracks()
            .iter()
            .map(|track| track.id.as_str())
            .collect::<Vec<_>>(),
        vec!["3", "1", "4", "2", "3", "2", "4"]
    );
    assert_eq!(batch.get_current_index(), Some(1));
    assert_eq!(batch.current().map(|track| track.id.as_str()), Some("1"));
}

#[test]
fn add_many_when_finished_keeps_current_index_none() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("1", "A"));
    q.current_index = None; // playback finished
    q.add_many(batch_tracks());

    assert_eq!(q.tracks.len(), 4);
    assert_eq!(q.get_current_index(), None);
}

fn batch_tracks() -> Vec<Track> {
    vec![
        make_track("3", "C"),
        make_track("2", "B again"), // duplicate ID, distinct entry
        make_track("4", "D"),
    ]
}

#[test]
fn empty_batch_additions_are_noops_and_keep_preload_current() {
    let mut q = PlaybackQueue::new();
    q.replace(vec![make_track("A", "A"), make_track("B", "B")]);
    let (token, _) = q.preload_candidate().unwrap();
    let before = queue_snapshot(&q);
    let revision = q.revision();

    q.add_many(Vec::new());
    q.add_many_next(Vec::new(), None);

    assert_eq!(queue_snapshot(&q), before);
    assert_eq!(q.revision(), revision);
    assert!(token.is_current());
}

// Opt-in, intentionally ignored: run with
// `cargo test --lib --release queue_scale_benchmark -- --ignored --nocapture`.
// Measures only `add_many` into an empty queue (shuffle off), tracks are
// prepared before timing; medians of 3 runs per size.
#[ignore = "opt-in queue scale benchmark; see test documentation"]
#[test]
fn queue_scale_benchmark() {
    for n in [1000, 2000, 4000, 8000] {
        let mut times = Vec::new();
        for _ in 0..3 {
            let mut q = PlaybackQueue::new();
            let tracks = vec![make_track("A", "A"); n];
            let now = std::time::Instant::now();
            q.add_many(tracks);
            times.push(now.elapsed());
            std::hint::black_box(&q);
        }
        times.sort();
        eprintln!("{n} tracks median {:?}", times[1]);
    }
}

/// Observable queue state a batch must reproduce exactly: natural order,
/// entry identities, play-order indices, cursor, and the next entry ID.
type QueueSnapshot = (
    Vec<(String, String)>,
    Vec<u64>,
    Vec<usize>,
    Option<usize>,
    u64,
);

fn queue_snapshot(q: &PlaybackQueue) -> QueueSnapshot {
    (
        q.tracks
            .iter()
            .map(|track| (track.id.clone(), track.title.clone()))
            .collect(),
        q.entry_ids.clone(),
        q.shuffle_indices.clone(),
        q.current_index,
        q.next_entry_id,
    )
}

#[test]
fn clear_keeping_current_under_shuffle_keeps_duplicate_occurrence() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("1", "A"));
    q.add(make_track("2", "B"));
    q.add(make_track("1", "A"));
    q.shuffle = true;
    // Play order: second A occurrence, first A, B.
    q.shuffle_indices = vec![2, 0, 1];
    q.current_index = Some(0);
    let occurrence = q.entry_ids[2];
    assert_ne!(occurrence, q.entry_ids[0]);
    assert_eq!(q.current().map(|track| track.id.as_str()), Some("1"));

    q.clear_keeping_current();

    assert_eq!(q.len(), 1);
    assert_eq!(q.current().map(|track| track.id.as_str()), Some("1"));
    assert_eq!(
        q.entry_ids,
        [occurrence],
        "must keep the playing duplicate occurrence, not the first match"
    );
    assert_eq!(q.get_current_index(), Some(0));
}

#[test]
fn clear_keeping_current_under_shuffle_keeps_playing_occurrence() {
    let mut q = PlaybackQueue::new();
    q.replace(vec![
        make_track("A", "A"),
        make_track("B", "B"),
        make_track("C", "C"),
    ]);
    q.jump_to(2);
    q.shuffle_upcoming_from_current();
    assert_eq!(q.current().unwrap().id, "C");
    // Play-order position 0 is natural index 2 (C); its entry ID must be
    // the one kept, not the entry ID at natural index 0 (A).
    let occurrence = q.entry_ids[2];
    assert_ne!(occurrence, q.entry_ids[0]);

    q.clear_keeping_current();

    assert_eq!(q.len(), 1);
    assert_eq!(q.current().map(|track| track.id.as_str()), Some("C"));
    assert_eq!(q.entry_ids, [occurrence]);
    assert_eq!(q.get_current_index(), Some(0));
    assert_eq!(q.shuffle_indices, [0]);
}

#[test]
fn clear_keeping_current_without_current_clears_queue() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("1", "A"));
    q.add(make_track("2", "B"));
    q.current_index = None;
    q.clear_keeping_current();
    assert!(q.is_empty());
    assert_eq!(q.get_current_index(), None);

    // An out-of-range play-order cursor must not panic; it clears instead.
    let mut q = PlaybackQueue::new();
    q.add(make_track("1", "A"));
    q.add(make_track("2", "B"));
    q.shuffle = true;
    q.shuffle_indices = vec![1, 0];
    q.current_index = Some(99);
    q.clear_keeping_current();
    assert!(q.is_empty());
    assert_eq!(q.get_current_index(), None);
}

#[test]
fn clear_keeping_current_without_shuffle_keeps_current_track() {
    let mut q = PlaybackQueue::new();
    q.add(make_track("1", "A"));
    q.add(make_track("2", "B"));
    q.add(make_track("3", "C"));
    q.jump_to(1);
    let occurrence = q.entry_ids[1];

    q.clear_keeping_current();

    assert_eq!(q.len(), 1);
    assert_eq!(q.current().map(|track| track.id.as_str()), Some("2"));
    assert_eq!(q.entry_ids, [occurrence]);
    assert_eq!(q.get_current_index(), Some(0));
}

#[test]
fn add_next_after_an_entry_keeps_the_cursor_and_falls_back_when_it_is_gone() {
    for shuffle in [false, true] {
        for batch in [false, true] {
            // Play order A, B, C with C current; insert after A, then after an
            // entry that is no longer queued.
            let mut q = PlaybackQueue::new();
            for id in ["A", "B", "C"] {
                q.add(make_track(id, id));
            }
            q.jump_to(2);
            q.set_shuffle(shuffle);
            let first = q.get_play_order_entry_ids()[0];
            let add = |q: &mut PlaybackQueue, ids: [&str; 2], after| {
                if batch {
                    q.add_many_next(ids.map(|id| make_track(id, id)).to_vec(), after);
                } else {
                    q.add_next(make_track(ids[1], ids[1]), after);
                    q.add_next(make_track(ids[0], ids[0]), after);
                }
            };
            add(&mut q, ["D", "E"], Some(first));
            assert_eq!(q.current().map(|track| track.id.as_str()), Some("C"));
            assert!(q.remove_by_entry_id(first).is_some());
            add(&mut q, ["F", "G"], Some(first));

            let order = q.get_play_order_tracks();
            assert_eq!(
                order.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
                ["D", "E", "B", "C", "F", "G"],
                "shuffle={shuffle} batch={batch}"
            );
            assert_eq!(q.current().map(|track| track.id.as_str()), Some("C"));
        }
    }
}
