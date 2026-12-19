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
