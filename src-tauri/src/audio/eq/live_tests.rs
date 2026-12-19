use super::*;

struct Sine {
    data: std::vec::IntoIter<f32>,
    sr: u32,
}
impl Iterator for Sine {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        self.data.next()
    }
}
impl Source for Sine {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> rodio::ChannelCount {
        std::num::NonZero::new(1).expect("non-zero channels")
    }
    fn sample_rate(&self) -> rodio::SampleRate {
        std::num::NonZero::new(self.sr).expect("non-zero sample rate")
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

#[test]
fn live_param_change_is_picked_up() {
    let sr = 44_100u32;
    let params = Arc::new(EqParams::new());
    params.set(true, 0.0, [0f32; BAND_COUNT]);

    let samples: Vec<f32> = (0..sr as usize * 2)
        .map(|i| (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / sr as f32).sin() * 0.5)
        .collect();
    let mut eq = EqSource::new(
        Sine {
            data: samples.into_iter(),
            sr,
        },
        Arc::clone(&params),
    );

    for _ in 0..sr as usize / 2 {
        eq.next();
    }

    let mut gains = [0f32; BAND_COUNT];
    gains[5] = 12.0;
    params.set(true, 0.0, gains);

    for _ in 0..sr as usize / 2 {
        eq.next();
    }
    let out: Vec<f32> = (0..sr as usize / 2).filter_map(|_| eq.next()).collect();
    let rms = (out.iter().map(|x| x * x).sum::<f32>() / out.len() as f32).sqrt();
    assert!(rms > 0.8, "live change not applied, rms={rms}");
}
