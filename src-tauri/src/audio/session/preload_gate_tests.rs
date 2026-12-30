use super::*;
use crate::audio::player::tests::test_track;
use crate::playback::queue::PlaybackQueue;

struct TestSource {
    samples: std::vec::IntoIter<f32>,
}

impl Iterator for TestSource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        self.samples.next()
    }
}

impl Source for TestSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> rodio::ChannelCount {
        std::num::NonZero::new(1).expect("non-zero channels")
    }

    fn sample_rate(&self) -> rodio::SampleRate {
        std::num::NonZero::new(48_000).expect("non-zero sample rate")
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

fn gated_source(queue: &PlaybackQueue, samples: Vec<f32>) -> PreloadGate<TestSource> {
    let (token, _) = queue.preload_candidate().expect("next preload candidate");
    PreloadGate::new(
        TestSource {
            samples: samples.into_iter(),
        },
        token,
    )
}

#[test]
fn stale_preloaded_source_produces_no_audible_samples_after_queue_edit() {
    let mut queue = PlaybackQueue::new();
    queue.replace(vec![
        test_track("A", 10.0),
        test_track("B", 20.0),
        test_track("C", 30.0),
    ]);
    let mut source = gated_source(&queue, vec![0.5, 0.5, 0.5]);

    assert_eq!(source.next(), Some(0.5));
    queue.remove(1); // remove B while its source is already appended
    assert_eq!(source.next(), None);
    assert_eq!(source.next(), None);
}

#[test]
fn promoted_preloaded_source_stays_audible_after_queue_cursor_commit() {
    let mut queue = PlaybackQueue::new();
    queue.replace(vec![test_track("A", 10.0), test_track("B", 20.0)]);
    let (token, _) = queue.preload_candidate().unwrap();
    let mut source = PreloadGate::new(
        TestSource {
            samples: vec![0.25, 0.25].into_iter(),
        },
        token.clone(),
    );

    assert_eq!(
        queue
            .commit_preloaded_next(token)
            .map(|track| track.id.as_str()),
        Some("B")
    );
    assert_eq!(source.next(), Some(0.25));
    assert_eq!(source.next(), Some(0.25));
}

#[test]
fn stale_preload_replacement_stays_silent_until_promotion_commits() {
    let mut queue = PlaybackQueue::new();
    queue.replace(vec![test_track("A", 10.0), test_track("B", 20.0)]);
    let (token, _) = queue.preload_candidate().unwrap();
    token.hold_until_promotion();
    let mut source = PreloadGate::new(
        TestSource {
            samples: vec![0.5, 0.5].into_iter(),
        },
        token.clone(),
    );

    assert_eq!(token.gate_state(), PreloadGateState::Held);
    assert_eq!(source.next(), Some(0.0));
    assert_eq!(source.next(), Some(0.0));

    assert_eq!(
        queue
            .commit_preloaded_next(token)
            .map(|track| track.id.as_str()),
        Some("B")
    );
    assert_eq!(source.next(), Some(0.5));
    assert_eq!(source.next(), Some(0.5));
}

#[test]
fn holding_runtime_token_clone_silences_attached_preload_until_promotion() {
    let mut queue = PlaybackQueue::new();
    queue.replace(vec![test_track("A", 10.0), test_track("B", 20.0)]);
    let (token, _) = queue.preload_candidate().unwrap();
    let mut source = PreloadGate::new(
        TestSource {
            samples: vec![0.5, 0.5].into_iter(),
        },
        token.clone(),
    );

    assert_eq!(source.next(), Some(0.5));
    token.hold_until_promotion();
    assert_eq!(token.gate_state(), PreloadGateState::Held);
    assert_eq!(source.next(), Some(0.0));
    assert_eq!(source.next(), Some(0.0));

    assert_eq!(
        queue
            .commit_preloaded_next(token)
            .map(|track| track.id.as_str()),
        Some("B")
    );
    assert_eq!(source.next(), Some(0.5));
}

#[test]
fn invalidated_held_replacement_terminates_without_sound_before_promotion() {
    let mut queue = PlaybackQueue::new();
    queue.replace(vec![
        test_track("A", 10.0),
        test_track("B", 20.0),
        test_track("C", 30.0),
    ]);
    let (token, _) = queue.preload_candidate().unwrap();
    token.hold_until_promotion();
    let mut source = PreloadGate::new(
        TestSource {
            samples: vec![0.5, 0.5].into_iter(),
        },
        token,
    );

    queue.remove(1);
    assert_eq!(source.next(), None);
}

#[test]
fn valid_preloaded_source_keeps_gapless_samples_after_metadata_refresh() {
    let mut queue = PlaybackQueue::new();
    queue.replace(vec![test_track("A", 10.0), test_track("B", 20.0)]);
    let mut source = gated_source(&queue, vec![0.25, 0.25]);

    let mut updated = test_track("B", 20.0);
    updated.title = "Edited title".to_string();
    updated.replaygain_track_gain = Some(-3.0);
    assert!(queue.refresh_track_metadata(&[updated]));
    assert_eq!(source.next(), Some(0.25));
    assert_eq!(source.next(), Some(0.25));
}

#[test]
fn metered_gapless_repeat_and_seek_recovery_only_count_consumed_content() {
    use crate::library::{database::Database, play_history::PlayHistoryWriter};
    let db = Database::open(":memory:").unwrap();
    let history = PlayHistoryWriter::new(db.clone()).unwrap();
    let track = test_track("A", 4.);
    let mut queue = PlaybackQueue::new();
    queue.replace(vec![track.clone(), track.clone()]);
    let (token, _) = queue.preload_candidate().unwrap();
    token.hold_until_promotion();
    let source = || TestSource {
        samples: vec![0.5; 48000 * 4].into_iter(),
    };
    let first = history.meter(&track).unwrap();
    let mut playing = Metered::new(source(), Some(first.clone())).pausable(true);
    assert!(playing.by_ref().take(48000).all(|v| v == 0.));
    history.flush_for_test();
    assert!(db.listens_for_test().is_empty());
    playing.set_paused(false);
    let mut next = PreloadGate::new(Metered::new(source(), history.meter(&track)), token.clone());
    assert_eq!(playing.by_ref().take(48000).count(), 48000);
    drop(playing);
    let reopened = Metered::new(source().skip_duration(Duration::from_secs(3)), Some(first));
    assert_eq!(reopened.count(), 48000);
    assert!(next.by_ref().take(48000).all(|v| v == 0.));
    history.flush_for_test();
    assert_eq!(db.listens_for_test(), [(2000, true, "finished".into())]);
    queue.commit_preloaded_next(token).unwrap();
    assert_eq!(next.count(), 192000);
    history.shutdown();
    assert_eq!(
        db.listens_for_test(),
        [
            (2000, true, "finished".into()),
            (4000, true, "finished".into())
        ]
    );
}

#[test]
fn stereo_native_seeks_and_player_pause_preserve_only_rendered_time() {
    use crate::library::{database::Database, play_history::PlayHistoryWriter};
    use rodio::buffer::SamplesBuffer;
    let db = Database::open(":memory:").unwrap();
    let history = PlayHistoryWriter::new(db.clone()).unwrap();
    let track = test_track("stereo", 60.);
    let input = SamplesBuffer::new(
        ChannelCount::new(2).unwrap(),
        SampleRate::new(48000).unwrap(),
        vec![0.25; 96000 * 60],
    );
    let mut source = Metered::new(input, history.meter(&track));
    assert_eq!(source.by_ref().take(96000).count(), 96000);
    source.try_seek(Duration::from_secs(50)).unwrap();
    assert_eq!(source.by_ref().take(96000).count(), 96000);
    source.try_seek(Duration::from_secs(48)).unwrap();

    // Drive the actual player without a device. A blocked SQLite writer
    // cannot prevent the player from draining its sources.
    let (player, mut output) = Player::new();
    db.with_writer_lock_for_test(|| {
        player.pause();
        player.append(source);
        assert!(output.by_ref().take(96000).all(|s| s == 0.));
        player.play();
        assert_eq!(
            output.by_ref().take_while(|s| *s == 0.25).count(),
            12 * 96000
        );
    });
    history.shutdown();
    assert_eq!(db.listens_for_test(), [(14000, false, "finished".into())]);
}
