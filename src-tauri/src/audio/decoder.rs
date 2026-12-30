use rodio::Source;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use symphonia::core::audio::{AudioBufferRef, SampleBuffer, Signal, SignalSpec};
use symphonia::core::codecs::{
    CODEC_TYPE_AAC, CODEC_TYPE_FLAC, CODEC_TYPE_MP3, CODEC_TYPE_NULL, CODEC_TYPE_OPUS,
    CODEC_TYPE_VORBIS, CodecParameters, CodecType, Decoder, DecoderOptions,
};
use symphonia::core::formats::{FormatOptions, FormatReader, Packet, SeekMode, SeekTo};
use symphonia::core::io::{MediaSource, MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::{self, Time, TimeBase};

const MAX_DECODE_RETRIES: usize = 3;

/// Upper bound on interleaved f32 samples buffered between the decode worker
/// and the audio callback (262,144 samples = 1 MiB). This bounds memory per
/// active decoder and applies backpressure to the worker.
const MAX_BUFFERED_SAMPLES: usize = 262_144;

/// Opus timestamps, pre-skip and granule positions always count at this rate.
const OPUS_RATE: u32 = 48_000;

/// Samples to decode and discard before a seek target. These codecs build their
/// output from earlier packets too, so audio straight after a reset is wrong.
fn seek_preroll(codec: CodecType) -> u64 {
    match codec {
        // Two frames: one for the overlap, one for the synthesis filter.
        CODEC_TYPE_MP3 => 2 * 1152,
        // One frame of overlap, and one because seeks land on frame boundaries.
        CODEC_TYPE_AAC => 2 * 1024,
        // Two blocks of the largest size, for the same reasons.
        CODEC_TYPE_VORBIS => 2 * 4096,
        // 160 ms. RFC 7845 section 4.6 asks for at least 80 ms, which still leaves
        // clear differences in loud passages.
        CODEC_TYPE_OPUS => 7680,
        _ => 0,
    }
}

/// Headers can ask for up to 128 dB. No real file needs this much, and a corrupt
/// one would play at full scale even with the volume turned down.
const MAX_HEADER_BOOST_DB: f32 = 24.0;

/// Fields of the Opus identification header that affect playback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct OpusHeader {
    /// Samples at 48 kHz to discard from the start of the decoded stream.
    pre_skip: u16,
    /// Gain in dB, times 256, that every player must apply.
    output_gain: i16,
}

impl OpusHeader {
    const MAGIC: &'static [u8] = b"OpusHead";
    const MIN_LEN: usize = 19;

    /// Read the header Symphonia leaves in `extra_data`, if it is a valid one.
    ///
    /// For MP4 that is the `dOps` payload behind an added magic: the offsets are
    /// the same as in Ogg, but the numbers are big-endian and the version is 0.
    /// The Ogg reader always sets `delay` and the MP4 reader never does.
    fn from_params(params: &CodecParameters) -> Option<Self> {
        let data = params.extra_data.as_deref()?;
        if data.len() < Self::MIN_LEN || !data.starts_with(Self::MAGIC) {
            return None;
        }
        let version = data[8];
        if version & 0xf0 != 0 {
            return None;
        }
        let is_mp4 = version == 0 && params.delay.is_none();
        let read_u16 = |offset: usize| {
            let bytes = [data[offset], data[offset + 1]];
            if is_mp4 {
                u16::from_be_bytes(bytes)
            } else {
                u16::from_le_bytes(bytes)
            }
        };
        Some(Self {
            pre_skip: read_u16(10),
            output_gain: read_u16(16) as i16,
        })
    }

    fn linear_gain(self) -> f32 {
        let gain_db = f32::from(self.output_gain) / 256.0;
        10.0_f32.powf(gain_db.min(MAX_HEADER_BOOST_DB) / 20.0)
    }
}

/// Which part of an Opus stream is audio rather than encoder padding.
///
/// Positions count decoded samples from the start of the stream, pre-skip
/// included. `Packet::trim_start` and `trim_end` are not used, because
/// Symphonia's Ogg reader doesn't know about the pre-skip and because the
/// packets it buffers while opening a file carry no trim values at all.
#[derive(Clone, Copy, Debug)]
struct OpusTimeline {
    start_ts: u64,
    pre_skip: u64,
    /// End of the audio, when the container states it.
    end: Option<u64>,
    /// End padding that the Ogg reader took for a start delay. When the only
    /// audio page is also the last one, its granule position is lower than its
    /// decoded length. The reader then moves every timestamp back by the
    /// difference and stores that in `delay`, in place of the pre-skip.
    ts_shift: u64,
}

impl OpusTimeline {
    fn from_params(params: &CodecParameters) -> Option<Self> {
        if params.codec != CODEC_TYPE_OPUS
            || params.sample_rate != Some(OPUS_RATE)
            || params.time_base != Some(TimeBase::new(1, OPUS_RATE))
        {
            return None;
        }
        let header_pre_skip = OpusHeader::from_params(params).map(|h| u32::from(h.pre_skip));
        let pre_skip = header_pre_skip.or(params.delay).unwrap_or(0);
        let ts_shift = params.delay.filter(|&delay| delay != pre_skip);
        // Only Ogg states the exact end. An MP4 duration can be missing or cover
        // just the first fragment.
        let end = params.delay.and(params.n_frames);
        Some(Self {
            start_ts: params.start_ts,
            pre_skip: u64::from(pre_skip),
            end,
            ts_shift: u64::from(ts_shift.unwrap_or(0)),
        })
    }

    fn position(&self, packet: &Packet) -> u64 {
        match packet.ts().saturating_sub(self.start_ts) {
            // The reader can't go below 0, so the first packet isn't shifted.
            0 => 0,
            ts => ts.saturating_add(self.ts_shift),
        }
    }

    /// The samples to keep out of the `frames` decoded from `packet`.
    fn audible_range(&self, packet: &Packet, frames: usize) -> Range<usize> {
        let position = self.position(packet);
        let clip = |limit: u64| {
            usize::try_from(limit.saturating_sub(position)).map_or(frames, |n| n.min(frames))
        };
        let start = clip(self.pre_skip);
        let end = self.end.map_or(frames, clip);
        start..end.max(start)
    }

    /// Reader timestamp of a position, or an earlier one near the start.
    fn ts_at(&self, position: u64) -> u64 {
        self.start_ts
            .saturating_add(position.saturating_sub(self.ts_shift))
    }
}

pub struct SymphoniaOpusDecoder {
    params: CodecParameters,
    timeline: Option<OpusTimeline>,
    /// Converts 16-bit PCM to f32, with the output gain included. The result can
    /// exceed 1.0, as with any lossy codec: normalization runs later and has to
    /// see the real peak, so nothing is clamped here.
    pcm_scale: f32,
    decoder: opus_decoder::OpusDecoder,
    spec: SignalSpec,
    last_buf: symphonia::core::audio::AudioBuffer<f32>,
    out_pcm: Vec<i16>,
}

impl SymphoniaOpusDecoder {
    pub fn try_new(params: &CodecParameters) -> Result<Self, symphonia::core::errors::Error> {
        let sample_rate = params.sample_rate.unwrap_or(48000);
        let channels_count = params.channels.map(|c| c.count()).unwrap_or(2);
        let channels = if channels_count == 1 {
            symphonia::core::audio::Channels::FRONT_LEFT
        } else {
            symphonia::core::audio::Channels::FRONT_LEFT
                | symphonia::core::audio::Channels::FRONT_RIGHT
        };
        let spec = SignalSpec::new(sample_rate, channels);
        let last_buf = symphonia::core::audio::AudioBuffer::new(0, spec);

        let decoder =
            opus_decoder::OpusDecoder::new(sample_rate, channels_count).map_err(|_| {
                symphonia::core::errors::Error::DecodeError("Failed to initialize Opus decoder")
            })?;

        Ok(Self {
            params: params.clone(),
            timeline: OpusTimeline::from_params(params),
            pcm_scale: OpusHeader::from_params(params).map_or(1.0, OpusHeader::linear_gain)
                / 32768.0,
            decoder,
            spec,
            last_buf,
            out_pcm: vec![0i16; 11520],
        })
    }
}

impl Decoder for SymphoniaOpusDecoder {
    fn try_new(
        params: &CodecParameters,
        _options: &symphonia::core::codecs::DecoderOptions,
    ) -> Result<Self, symphonia::core::errors::Error>
    where
        Self: Sized,
    {
        Self::try_new(params)
    }

    fn supported_codecs() -> &'static [symphonia::core::codecs::CodecDescriptor] {
        &[]
    }

    fn reset(&mut self) {
        self.decoder.reset();
    }

    fn codec_params(&self) -> &CodecParameters {
        &self.params
    }

    fn decode(
        &mut self,
        packet: &Packet,
    ) -> Result<AudioBufferRef<'_>, symphonia::core::errors::Error> {
        // The decoder and PCM buffer are exclusively borrowed here; contain an
        // unwind at this mutable-state boundary and convert it to a silent packet.
        let decode_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.decoder.decode(packet.buf(), &mut self.out_pcm, false)
        }));
        let samples_per_channel = crate::utils::recover_opus_decode_result(decode_result);

        // A packet of nothing but padding gives an empty buffer, which callers
        // skip like the silent-packet fallback above.
        let audible = match &self.timeline {
            Some(timeline) => timeline.audible_range(packet, samples_per_channel),
            None => 0..samples_per_channel,
        };

        let num_channels = self.spec.channels.count();
        let mut buf = symphonia::core::audio::AudioBuffer::new(audible.len() as u64, self.spec);
        if !audible.is_empty() {
            buf.render_reserved(Some(audible.len()));

            let audible_pcm = &self.out_pcm[audible.start * num_channels..];
            for ch in 0..num_channels {
                let source = audible_pcm.iter().skip(ch).step_by(num_channels);
                for (sample, &pcm) in buf.chan_mut(ch).iter_mut().zip(source) {
                    *sample = f32::from(pcm) * self.pcm_scale;
                }
            }
        }

        self.last_buf = buf;
        Ok(AudioBufferRef::F32(std::borrow::Cow::Borrowed(
            &self.last_buf,
        )))
    }

    fn finalize(&mut self) -> symphonia::core::codecs::FinalizeResult {
        symphonia::core::codecs::FinalizeResult::default()
    }

    fn last_decoded(&self) -> AudioBufferRef<'_> {
        AudioBufferRef::F32(std::borrow::Cow::Borrowed(&self.last_buf))
    }
}

#[cfg(test)]
mod opus_tests;
#[cfg(test)]
mod seek_tests;
#[cfg(test)]
pub(crate) mod tests;

pub struct SeekableFileSource {
    file: File,
    length: u64,
}

impl SeekableFileSource {
    pub fn new(file: File) -> Self {
        let length = file.metadata().map(|m| m.len()).unwrap_or(0);
        Self { file, length }
    }
}

impl Read for SeekableFileSource {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.file.read(buf)
    }
}

impl Seek for SeekableFileSource {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.file.seek(pos)
    }
}

impl MediaSource for SeekableFileSource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.length)
    }
}

/// One decoded packet of interleaved f32 samples produced by the worker.
struct DecodedChunk {
    generation: u64,
    spec: SignalSpec,
    samples: Vec<f32>,
}

struct SeekRequest {
    generation: u64,
    time: Time,
}

struct SeekOutcome {
    generation: u64,
    result: Result<SignalSpec, String>,
}

struct ReadyInfo {
    spec: SignalSpec,
    total_duration: Option<Time>,
    bits_per_sample: Option<u32>,
}

struct DecodeBufferState {
    chunks: VecDeque<DecodedChunk>,
    buffered_samples: usize,
    pending_seek: Option<SeekRequest>,
    seek_outcome: Option<SeekOutcome>,
    terminal_generation: Option<u64>,
    worker_finished: bool,
}

struct SharedDecodeState {
    buffer: Mutex<DecodeBufferState>,
    /// Wakes the callback when a chunk, terminal state, seek result, or worker
    /// exit becomes available.
    source_ready: Condvar,
    /// Wakes the worker when buffer space, a seek request, or shutdown arrives.
    worker_ready: Condvar,
    shutdown: AtomicBool,
}

impl SharedDecodeState {
    fn new() -> Self {
        Self {
            buffer: Mutex::new(DecodeBufferState {
                chunks: VecDeque::new(),
                buffered_samples: 0,
                pending_seek: None,
                seek_outcome: None,
                terminal_generation: None,
                worker_finished: false,
            }),
            source_ready: Condvar::new(),
            worker_ready: Condvar::new(),
            shutdown: AtomicBool::new(false),
        }
    }

    fn lock_buffer(&self) -> MutexGuard<'_, DecodeBufferState> {
        self.buffer.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait_for_source<'a>(
        &self,
        guard: MutexGuard<'a, DecodeBufferState>,
    ) -> MutexGuard<'a, DecodeBufferState> {
        self.source_ready
            .wait(guard)
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn wait_for_worker<'a>(
        &self,
        guard: MutexGuard<'a, DecodeBufferState>,
    ) -> MutexGuard<'a, DecodeBufferState> {
        self.worker_ready
            .wait(guard)
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// Marks the worker as finished (including on panic/unwind) and wakes any
/// callback or seek waiting for it, so failures surface as end-of-stream
/// instead of hanging.
struct WorkerExitGuard {
    shared: Arc<SharedDecodeState>,
}

impl Drop for WorkerExitGuard {
    fn drop(&mut self) {
        let mut state = self.shared.lock_buffer();
        state.worker_finished = true;
        drop(state);
        self.shared.source_ready.notify_all();
        self.shared.worker_ready.notify_all();
    }
}

struct DecoderContext {
    decoder: Box<dyn Decoder>,
    format: Box<dyn FormatReader>,
    spec: SignalSpec,
    track_id: u32,
    /// Set for Opus, where timestamps include the pre-skip.
    opus_timeline: Option<OpusTimeline>,
}

/// Symphonia-backed rodio `Source`.
///
/// File reads, probing, codec decoding, and sample-buffer allocation all run
/// on a dedicated bounded decode worker thread. The audio callback only moves
/// decoded chunks from the bounded buffer and selects samples, waiting on the
/// condition variable only when the prefetch buffer is empty (initial
/// playback, underrun, or right after a seek).
///
/// Seeks are handed to the worker and acknowledged with the next decoded
/// chunk, keeping `try_seek` error reporting and sample-exact positioning
/// identical to decoding inline while keeping the file I/O off the callback.
pub struct SymphoniaDecoder {
    shared: Arc<SharedDecodeState>,
    worker: Option<JoinHandle<()>>,
    current_chunk: Option<DecodedChunk>,
    chunk_offset: usize,
    generation: u64,
    total_duration: Option<Time>,
    spec: SignalSpec,
    bits_per_sample: Option<u32>,
}

pub(crate) fn open_track(path: &str) -> Result<SymphoniaDecoder, String> {
    let file = File::open(path)
        .map_err(|error| format!("[AudioPlayer] Failed to open file '{path}': {error}"))?;
    let extension = std::path::Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str());
    SymphoniaDecoder::new(file, extension)
        .map_err(|error| format!("[AudioPlayer] Failed to decode '{path}': {error}"))
}

impl SymphoniaDecoder {
    pub fn bits_per_sample(&self) -> Option<u32> {
        self.bits_per_sample
    }

    pub fn new(
        file: File,
        extension: Option<&str>,
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let shared = Arc::new(SharedDecodeState::new());
        let (worker, ready_rx) = spawn_worker(file, extension, Arc::clone(&shared))?;

        let ready = match ready_rx.recv() {
            Ok(Ok(ready)) => ready,
            Ok(Err(message)) => {
                shared.shutdown.store(true, Ordering::SeqCst);
                shared.worker_ready.notify_all();
                return Err(message.into());
            }
            Err(_) => {
                shared.shutdown.store(true, Ordering::SeqCst);
                shared.worker_ready.notify_all();
                return Err("Audio decoder worker stopped before opening the track".into());
            }
        };

        Ok(Self {
            shared,
            worker: Some(worker),
            current_chunk: None,
            chunk_offset: 0,
            generation: 0,
            total_duration: ready.total_duration,
            spec: ready.spec,
            bits_per_sample: ready.bits_per_sample,
        })
    }

    fn seek_time(&self, pos: Duration) -> Time {
        let seek_beyond_end = self
            .total_duration()
            .is_some_and(|duration| duration.saturating_sub(pos).as_millis() < 1);

        if seek_beyond_end {
            let time = self.total_duration.expect("if guarantees this is Some");
            skip_back_a_tiny_bit(time)
        } else {
            pos.as_secs_f64().into()
        }
    }
}

impl Drop for SymphoniaDecoder {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::SeqCst);
        {
            let mut state = self.shared.lock_buffer();
            state.chunks.clear();
            state.buffered_samples = 0;
            state.pending_seek = None;
            drop(state);
            self.shared.worker_ready.notify_all();
            self.shared.source_ready.notify_all();
        }
        if let Some(worker) = self.worker.take()
            && worker.is_finished()
        {
            let _ = worker.join();
        }
        // If the worker is still finishing a packet, it is detached instead of
        // blocking a real-time caller; shutdown wakes it immediately and it
        // exits on its own without touching the dropped source.
    }
}

type ReadyReceiver = mpsc::Receiver<Result<ReadyInfo, String>>;
type DecoderOpenError = Box<dyn std::error::Error + Send + Sync>;

fn spawn_worker(
    file: File,
    extension: Option<&str>,
    shared: Arc<SharedDecodeState>,
) -> Result<(JoinHandle<()>, ReadyReceiver), DecoderOpenError> {
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    let extension = extension.map(str::to_string);
    let worker = thread::Builder::new()
        .name("viby-audio-decoder".to_string())
        .spawn(move || run_worker(file, extension, shared, ready_tx))
        .map_err(|error| Box::new(error) as Box<dyn std::error::Error + Send + Sync>)?;
    Ok((worker, ready_rx))
}

fn run_worker(
    file: File,
    extension: Option<String>,
    shared: Arc<SharedDecodeState>,
    ready_tx: SyncSender<Result<ReadyInfo, String>>,
) {
    let _exit_guard = WorkerExitGuard {
        shared: Arc::clone(&shared),
    };

    let (mut context, ready, first_samples) = match open_decoder(file, extension.as_deref()) {
        Ok(opened) => opened,
        Err(error) => {
            let _ = ready_tx.send(Err(error.to_string()));
            return;
        }
    };

    {
        let mut state = shared.lock_buffer();
        if !first_samples.is_empty() {
            state.buffered_samples += first_samples.len();
            state.chunks.push_back(DecodedChunk {
                generation: 0,
                spec: ready.spec,
                samples: first_samples,
            });
        }
    }

    if ready_tx.send(Ok(ready)).is_err() {
        return;
    }

    run_decode_loop(&mut context, &shared);
}

fn open_decoder(
    file: File,
    extension: Option<&str>,
) -> Result<(DecoderContext, ReadyInfo, Vec<f32>), Box<dyn std::error::Error + Send + Sync>> {
    let source = SeekableFileSource::new(file);
    let mss = MediaSourceStream::new(
        Box::new(source),
        MediaSourceStreamOptions {
            buffer_len: 512 * 1024,
        },
    );

    let mut hint = Hint::new();
    if let Some(ext) = extension {
        hint.with_extension(ext);
    }

    let format_opts = FormatOptions {
        enable_gapless: true,
        ..Default::default()
    };
    let metadata_opts: MetadataOptions = Default::default();
    let probed =
        symphonia::default::get_probe().format(&hint, mss, &format_opts, &metadata_opts)?;

    let format = probed.format;

    let track = format
        .default_track()
        .filter(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .or_else(|| {
            format
                .tracks()
                .iter()
                .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        })
        .ok_or("No track with supported codec")?;

    let track_id = track.id;
    let bits_per_sample = track.codec_params.bits_per_sample;

    let mut decoder: Box<dyn Decoder> = match symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
    {
        Ok(dec) => dec,
        Err(_) if track.codec_params.codec == CODEC_TYPE_OPUS => {
            Box::new(SymphoniaOpusDecoder::try_new(&track.codec_params)?)
        }
        Err(e) => return Err(Box::new(e)),
    };

    let opus_timeline = OpusTimeline::from_params(&track.codec_params);
    let pre_skip = opus_timeline.map_or(0, |timeline| timeline.pre_skip);
    let total_duration = track
        .codec_params
        .time_base
        .zip(track.codec_params.n_frames)
        .map(|(base, frames)| base.calc_time(frames.saturating_sub(pre_skip)));

    let mut probed_format = format;
    let mut decode_errors = 0;
    let decoded = loop {
        let current_frame = probed_format.next_packet()?;

        if current_frame.track_id() != track_id {
            continue;
        }

        match decoder.decode(&current_frame) {
            Ok(decoded) => break decoded,
            Err(e) => {
                decode_errors += 1;
                if decode_errors > MAX_DECODE_RETRIES {
                    return Err(Box::new(e));
                }
            }
        }
    };

    let spec = decoded.spec().to_owned();
    let first_samples = interleaved_f32(decoded, spec);
    let context = DecoderContext {
        decoder,
        format: probed_format,
        spec,
        track_id,
        opus_timeline,
    };
    let ready = ReadyInfo {
        spec,
        total_duration,
        bits_per_sample,
    };
    Ok((context, ready, first_samples))
}

fn interleaved_f32(decoded: AudioBufferRef<'_>, spec: SignalSpec) -> Vec<f32> {
    let duration = units::Duration::from(decoded.capacity() as u64);
    let mut buffer = SampleBuffer::<f64>::new(duration, spec);
    buffer.copy_interleaved_ref(decoded);
    buffer
        .samples()
        .iter()
        .map(|&sample| sample as f32)
        .collect()
}

enum DecodeStep {
    Chunk { spec: SignalSpec, samples: Vec<f32> },
    End,
}

/// Decode the next packet with the same retry/EOF-swallowing semantics as the
/// previous inline `Iterator::next` implementation.
fn decode_next_packet(context: &mut DecoderContext) -> DecodeStep {
    let mut decode_errors = 0;
    loop {
        let packet = match context.format.next_packet() {
            Ok(packet) => packet,
            Err(_) => return DecodeStep::End,
        };
        match context.decoder.decode(&packet) {
            Ok(decoded) => {
                decoded.spec().clone_into(&mut context.spec);
                let samples = interleaved_f32(decoded, context.spec);
                return DecodeStep::Chunk {
                    spec: context.spec,
                    samples,
                };
            }
            Err(_) => {
                decode_errors += 1;
                if decode_errors > MAX_DECODE_RETRIES {
                    return DecodeStep::End;
                }
            }
        }
    }
}

/// Seek so that `time` counts from the first audible sample, and return the audio
/// from there to the end of its packet.
fn seek_and_refine(context: &mut DecoderContext, time: Time) -> Result<Vec<f32>, String> {
    let params = context.decoder.codec_params();
    let time_base = params
        .time_base
        .or_else(|| params.sample_rate.map(|rate| TimeBase::new(1, rate)))
        .ok_or("the track has no time base")?;
    let preroll = seek_preroll(params.codec);
    let start_ts = params.start_ts;
    let opus_timeline = context.opus_timeline;

    let mut target = time_base.calc_timestamp(time);
    let seek_ts = match opus_timeline {
        Some(timeline) => {
            target = target.saturating_add(timeline.pre_skip);
            timeline.ts_at(target.saturating_sub(preroll))
        }
        None => target.saturating_sub(preroll).max(start_ts),
    };

    // Symphonia keeps old FLAC parser state, and then drops packets, if a seek
    // starts its search right at the target frame. Going to a later frame first
    // clears it. Remove this once Symphonia issue 564 is fixed.
    if params.codec == CODEC_TYPE_FLAC {
        let later = seek_ts.saturating_add(params.max_frames_per_packet.unwrap_or(65_535));
        // The real seek below reports any error that matters.
        let _ = context.format.seek(
            SeekMode::Accurate,
            SeekTo::TimeStamp {
                ts: params.n_frames.map_or(later, |end| later.min(end)),
                track_id: context.track_id,
            },
        );
    }

    context
        .format
        .seek(
            SeekMode::Accurate,
            SeekTo::TimeStamp {
                ts: seek_ts,
                track_id: context.track_id,
            },
        )
        .map_err(|error| error.to_string())?;
    context.decoder.reset();

    let mut decode_errors = 0;
    loop {
        let packet = context
            .format
            .next_packet()
            .map_err(|error| error.to_string())?;
        if packet.track_id() != context.track_id {
            continue;
        }

        let (start, end) = match opus_timeline {
            Some(timeline) => {
                let position = timeline.position(&packet);
                let end = position.saturating_add(packet.block_dur());
                (position.max(timeline.pre_skip), end)
            }
            None => (packet.ts(), packet.ts().saturating_add(packet.dur())),
        };
        let decoded = context.decoder.decode(&packet);
        if end <= target {
            // Errors are expected here: the first packets can refer to data from
            // before the point where reading resumed.
            continue;
        }

        match decoded {
            Ok(decoded) => {
                decoded.spec().clone_into(&mut context.spec);
                let mut samples = interleaved_f32(decoded, context.spec);
                let skip = ticks_to_frames(target.saturating_sub(start), time_base, context.spec);
                let skip = skip.saturating_mul(context.spec.channels.count());
                samples.drain(..skip.min(samples.len()));
                return Ok(samples);
            }
            Err(error) => {
                decode_errors += 1;
                if decode_errors > MAX_DECODE_RETRIES {
                    return Err(error.to_string());
                }
            }
        }
    }
}

/// Timestamps usually count samples, but an MP4 track can use any time base.
fn ticks_to_frames(ticks: u64, time_base: TimeBase, spec: SignalSpec) -> usize {
    let frames = u128::from(ticks) * u128::from(time_base.numer) * u128::from(spec.rate)
        / u128::from(time_base.denom.max(1));
    usize::try_from(frames).unwrap_or(usize::MAX)
}

fn run_decode_loop(context: &mut DecoderContext, shared: &SharedDecodeState) {
    let mut generation: u64 = 0;

    enum NextAction {
        Seek(SeekRequest),
        Decode,
        Stop,
    }

    loop {
        let action = {
            let mut state = shared.lock_buffer();
            loop {
                if shared.shutdown.load(Ordering::SeqCst) {
                    break NextAction::Stop;
                }
                if let Some(request) = state.pending_seek.take() {
                    break NextAction::Seek(request);
                }
                if state.terminal_generation == Some(generation) {
                    state = shared.wait_for_worker(state);
                    continue;
                }
                if state.buffered_samples >= MAX_BUFFERED_SAMPLES {
                    state = shared.wait_for_worker(state);
                    continue;
                }
                break NextAction::Decode;
            }
        };

        match action {
            NextAction::Stop => return,
            NextAction::Seek(request) => {
                generation = request.generation;
                let outcome = seek_and_refine(context, request.time);
                let spec = context.spec;

                let mut state = shared.lock_buffer();
                if shared.shutdown.load(Ordering::SeqCst) {
                    return;
                }
                match outcome {
                    Ok(samples) => {
                        state.terminal_generation = None;
                        if !samples.is_empty() {
                            state.buffered_samples += samples.len();
                            state.chunks.push_back(DecodedChunk {
                                generation,
                                spec,
                                samples,
                            });
                        }
                        state.seek_outcome = Some(SeekOutcome {
                            generation,
                            result: Ok(spec),
                        });
                    }
                    Err(message) => {
                        state.terminal_generation = Some(generation);
                        state.seek_outcome = Some(SeekOutcome {
                            generation,
                            result: Err(message),
                        });
                    }
                }
                drop(state);
                shared.source_ready.notify_all();
            }
            NextAction::Decode => match decode_next_packet(context) {
                DecodeStep::Chunk { spec, samples } => {
                    if samples.is_empty() {
                        continue;
                    }
                    let mut state = shared.lock_buffer();
                    let mut samples = Some(samples);
                    loop {
                        if shared.shutdown.load(Ordering::SeqCst) {
                            return;
                        }
                        if state.pending_seek.is_some() {
                            // Superseded by a seek; discard and handle the seek next.
                            break;
                        }
                        let len = samples
                            .as_ref()
                            .map(|samples| samples.len())
                            .unwrap_or_default();
                        if state.buffered_samples == 0
                            || state.buffered_samples + len <= MAX_BUFFERED_SAMPLES
                        {
                            let samples = samples.take().expect("pending samples checked above");
                            state.buffered_samples += len;
                            state.chunks.push_back(DecodedChunk {
                                generation,
                                spec,
                                samples,
                            });
                            drop(state);
                            shared.source_ready.notify_all();
                            break;
                        }
                        state = shared.wait_for_worker(state);
                    }
                }
                DecodeStep::End => {
                    let mut state = shared.lock_buffer();
                    if shared.shutdown.load(Ordering::SeqCst) {
                        return;
                    }
                    if state.pending_seek.is_none() && state.terminal_generation != Some(generation)
                    {
                        state.terminal_generation = Some(generation);
                        drop(state);
                        shared.source_ready.notify_all();
                    }
                }
            },
        }
    }
}

impl Iterator for SymphoniaDecoder {
    type Item = f32;

    #[inline]
    fn next(&mut self) -> Option<f32> {
        loop {
            if let Some(chunk) = self.current_chunk.as_ref() {
                if self.chunk_offset < chunk.samples.len() {
                    let sample = chunk.samples[self.chunk_offset];
                    self.chunk_offset += 1;
                    return Some(sample);
                }
                self.current_chunk = None;
                self.chunk_offset = 0;
            }

            let next_chunk = {
                let shared = &self.shared;
                let mut state = shared.lock_buffer();
                loop {
                    let mut popped = None;
                    let mut drained = false;
                    while let Some(chunk) = state.chunks.pop_front() {
                        state.buffered_samples -= chunk.samples.len();
                        drained = true;
                        if chunk.generation == self.generation {
                            popped = Some(chunk);
                            break;
                        }
                    }
                    if drained {
                        drop(state);
                        shared.worker_ready.notify_all();
                        if let Some(chunk) = popped {
                            break Some(chunk);
                        }
                        state = shared.lock_buffer();
                        continue;
                    }
                    if state.worker_finished || state.terminal_generation == Some(self.generation) {
                        break None;
                    }
                    state = shared.wait_for_source(state);
                }
            };

            let chunk = next_chunk?;
            self.spec = chunk.spec;
            self.current_chunk = Some(chunk);
            self.chunk_offset = 0;
        }
    }
}

impl Source for SymphoniaDecoder {
    #[inline]
    fn current_span_len(&self) -> Option<usize> {
        self.current_chunk.as_ref().map(|chunk| chunk.samples.len())
    }

    #[inline]
    fn channels(&self) -> rodio::ChannelCount {
        std::num::NonZero::new(self.spec.channels.count() as u16)
            .unwrap_or_else(|| std::num::NonZero::new(1).expect("one is non-zero"))
    }

    #[inline]
    fn sample_rate(&self) -> rodio::SampleRate {
        std::num::NonZero::new(self.spec.rate)
            .unwrap_or_else(|| std::num::NonZero::new(1).expect("one is non-zero"))
    }

    #[inline]
    fn total_duration(&self) -> Option<Duration> {
        self.total_duration
            .map(|Time { seconds, frac }| Duration::new(seconds, (frac * 1_000_000_000.0) as u32))
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), rodio::source::SeekError> {
        let time = self.seek_time(pos);
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.current_chunk = None;
        self.chunk_offset = 0;

        {
            let mut state = self.shared.lock_buffer();
            state.chunks.clear();
            state.buffered_samples = 0;
            state.terminal_generation = None;
            state.seek_outcome = None;
            state.pending_seek = Some(SeekRequest { generation, time });
        }
        self.shared.worker_ready.notify_all();

        let mut state = self.shared.lock_buffer();
        loop {
            if let Some(outcome) = state.seek_outcome.take()
                && outcome.generation == generation
            {
                drop(state);
                return match outcome.result {
                    Ok(spec) => {
                        self.spec = spec;
                        Ok(())
                    }
                    Err(message) => Err(rodio::source::SeekError::Other(std::sync::Arc::new(
                        std::io::Error::other(message),
                    ))),
                };
            }
            if state.worker_finished {
                drop(state);
                return Err(rodio::source::SeekError::Other(std::sync::Arc::new(
                    std::io::Error::other("audio decoder worker stopped"),
                )));
            }
            state = self.shared.wait_for_source(state);
        }
    }
}

fn skip_back_a_tiny_bit(Time { seconds, frac }: Time) -> Time {
    if frac >= 0.0001 {
        Time {
            seconds,
            frac: frac - 0.0001,
        }
    } else {
        Time {
            seconds: seconds.saturating_sub(1),
            frac: 0.9999,
        }
    }
}
