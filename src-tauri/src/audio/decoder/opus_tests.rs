//! Playback of Ogg Opus streams built in memory: padding, seeking, packet size
//! and header handling.

use super::*;
use rodio::Source;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

/// TOC bytes for mono fullband CELT with one frame per packet.
const TOC_20MS: u8 = 31 << 3;
const TOC_2_5MS: u8 = 28 << 3;

const PRE_SKIP: u16 = 312;

/// CELT decodes any payload, so pseudo-random bytes give distinct loud audio.
fn noise(seed: &mut u32, len: usize) -> Vec<u8> {
    (0..len)
        .map(|_| {
            *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (*seed >> 24) as u8
        })
        .collect()
}

fn packets(toc: u8, count: usize) -> Vec<Vec<u8>> {
    let mut seed = 7;
    (0..count)
        .map(|_| [vec![toc], noise(&mut seed, 60)].concat())
        .collect()
}

/// Every sample the codec produces, padding included.
fn raw_decode(packets: &[Vec<u8>]) -> Vec<f32> {
    let mut decoder = opus_decoder::OpusDecoder::new(48_000, 1).expect("create decoder");
    let mut pcm = vec![0i16; 5760];
    let mut out = Vec::new();
    for packet in packets {
        let frames = decoder.decode(packet, &mut pcm, false).expect("decode");
        out.extend(pcm[..frames].iter().map(|&s| f32::from(s) / 32768.0));
    }
    out
}

fn opus_head(pre_skip: u16, gain_q8: i16) -> Vec<u8> {
    let mut head = b"OpusHead\x01\x01".to_vec();
    head.extend(pre_skip.to_le_bytes());
    head.extend(48_000u32.to_le_bytes());
    head.extend(gain_q8.to_le_bytes());
    head.push(0);
    head
}

fn ogg_page(flags: u8, granule: u64, sequence: u32, packets: &[Vec<u8>]) -> Vec<u8> {
    let mut lacing = Vec::new();
    for packet in packets {
        lacing.resize(lacing.len() + packet.len() / 255, 255);
        lacing.push((packet.len() % 255) as u8);
    }
    let mut page = b"OggS\0".to_vec();
    page.push(flags);
    page.extend(granule.to_le_bytes());
    page.extend(1u32.to_le_bytes());
    page.extend(sequence.to_le_bytes());
    page.extend([0; 4]);
    page.push(u8::try_from(lacing.len()).expect("page fits its packets"));
    page.extend(lacing);
    page.extend(packets.concat());

    let mut crc = 0u32;
    for &byte in &page {
        crc ^= u32::from(byte) << 24;
        for _ in 0..8 {
            let carry = crc >> 31;
            crc = (crc << 1) ^ (carry * 0x04c1_1db7);
        }
    }
    page[22..26].copy_from_slice(&crc.to_le_bytes());
    page
}

struct OpusFile {
    path: std::path::PathBuf,
    raw: Vec<f32>,
    pre_skip: usize,
    end: usize,
}

impl OpusFile {
    /// `end_trim` is the padding after the audio, stated only by the granule
    /// position of the last page, as encoders do.
    fn new(head: &[u8], packets: &[Vec<u8>], per_page: usize, end_trim: usize) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);

        let raw = raw_decode(packets);
        let samples_per_packet = raw.len() / packets.len();
        let end = raw.len() - end_trim;

        let tags = [b"OpusTags".to_vec(), vec![0; 8]].concat();
        let mut file = ogg_page(2, 0, 0, &[head.to_vec()]);
        file.extend(ogg_page(0, 0, 1, &[tags]));
        let pages = packets.chunks(per_page);
        let last = pages.len() - 1;
        for (index, page) in pages.enumerate() {
            let (flags, granule) = if index == last {
                (4, end)
            } else {
                (0, (index + 1) * per_page * samples_per_packet)
            };
            file.extend(ogg_page(flags, granule as u64, index as u32 + 2, page));
        }

        let path = std::env::temp_dir().join(format!(
            "viby-opus-{}-{}.opus",
            std::process::id(),
            NEXT_ID.fetch_add(1, AtomicOrdering::Relaxed)
        ));
        std::fs::write(&path, file).expect("write test file");
        Self {
            path,
            raw,
            pre_skip: usize::from(u16::from_le_bytes([head[10], head[11]])),
            end,
        }
    }

    fn open(&self) -> SymphoniaDecoder {
        let file = File::open(&self.path).expect("open test file");
        SymphoniaDecoder::new(file, Some("opus")).expect("decode test file")
    }

    fn audio(&self) -> &[f32] {
        &self.raw[self.pre_skip..self.end]
    }
}

impl Drop for OpusFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn assert_same_audio(actual: &[f32], expected: &[f32]) {
    assert_eq!(actual.len(), expected.len(), "decoded length");
    let mismatch = actual.iter().zip(expected).position(|(a, b)| a != b);
    assert_eq!(mismatch, None, "first differing sample");
}

/// Several pages, as in any file over a second.
fn long_file() -> OpusFile {
    OpusFile::new(&opus_head(PRE_SKIP, 0), &packets(TOC_20MS, 60), 5, 500)
}

/// One audio page, where the reader takes the end padding for a start delay.
fn short_file() -> OpusFile {
    OpusFile::new(&opus_head(PRE_SKIP, 0), &packets(TOC_20MS, 6), 6, 500)
}

#[test]
fn padding_is_removed_and_no_audio_is_lost() {
    let file = long_file();
    let source = file.open();
    let duration = source.total_duration().expect("duration").as_secs_f64();
    assert!((duration - file.audio().len() as f64 / 48_000.0).abs() < 1e-6);
    assert_same_audio(&source.collect::<Vec<_>>(), file.audio());
}

#[test]
fn padding_is_removed_from_a_single_page_file() {
    let file = short_file();
    assert_same_audio(&file.open().collect::<Vec<_>>(), file.audio());
}

#[test]
fn packets_of_only_padding_do_not_end_the_stream() {
    // The first two 120-sample packets hold nothing but pre-skip, and the last
    // two nothing but end padding.
    let file = OpusFile::new(&opus_head(PRE_SKIP, 0), &packets(TOC_2_5MS, 100), 10, 250);
    assert_same_audio(&file.open().collect::<Vec<_>>(), file.audio());
}

#[test]
fn seeking_counts_from_the_first_audible_sample() {
    for file in [long_file(), short_file()] {
        let total = file.audio().len();
        // The start, inside the first packet, inside the next two, the middle
        // and near the end. Multiples of 1/128 s are exact as floats, so the
        // target sample isn't rounded.
        let last = (total - 1) / 375;
        for step in [0, 1, 2, 4, 5, last / 2, last] {
            let target = step * 375;
            let mut source = file.open();
            source.next().expect("first sample");
            source
                .try_seek(Duration::from_secs_f64(step as f64 / 128.0))
                .expect("seek");
            assert_eq!(source.count(), total - target, "target {target} of {total}");
        }
    }
}

#[test]
fn seeking_to_the_start_replays_the_first_audio() {
    // A pre-skip of several packets: the decoder must work through all of them.
    let file = OpusFile::new(&opus_head(3840, 0), &packets(TOC_20MS, 60), 5, 500);
    let mut source = file.open();
    source.try_seek(Duration::ZERO).expect("seek");
    let replayed: Vec<f32> = source.collect();
    assert_eq!(replayed.len(), file.audio().len());
    let error = |offset: usize| {
        let pairs = replayed.iter().zip(&file.raw[file.pre_skip - offset..]);
        pairs.take(9600).map(|(a, b)| (a - b).abs()).sum::<f32>()
    };
    // The decoder isn't reset, so samples are close rather than equal.
    assert!(error(0) * 10.0 < error(960), "audio must not be displaced");
}

#[test]
fn seeking_past_the_end_stays_at_the_end() {
    for file in [long_file(), short_file()] {
        let mut source = file.open();
        source
            .try_seek(Duration::from_secs(60))
            .expect("seek past the end");
        assert!(source.count() < 48, "at most a millisecond is left");
    }
}

#[test]
fn packets_over_1500_bytes_are_played() {
    // Six 20 ms frames of 300 bytes in each packet.
    let mut seed = 3;
    let large: Vec<_> = (0..4)
        .map(|_| [vec![TOC_20MS | 3, 6], noise(&mut seed, 1800)].concat())
        .collect();
    let file = OpusFile::new(&opus_head(PRE_SKIP, 0), &large, 2, 500);
    assert_same_audio(&file.open().collect::<Vec<_>>(), file.audio());
}

/// Codec parameters as the Ogg reader fills them in.
fn ogg_params(extra_data: Option<Vec<u8>>) -> CodecParameters {
    let mut params = CodecParameters::new();
    params
        .for_codec(CODEC_TYPE_OPUS)
        .with_sample_rate(OPUS_RATE)
        .with_time_base(TimeBase::new(1, OPUS_RATE))
        .with_channels(symphonia::core::audio::Channels::FRONT_LEFT)
        .with_delay(u32::from(PRE_SKIP));
    if let Some(extra_data) = extra_data {
        params.with_extra_data(extra_data.into_boxed_slice());
    }
    params
}

fn decode_first(params: &CodecParameters, packet: &[u8]) -> Vec<f32> {
    let mut decoder = SymphoniaOpusDecoder::try_new(params).expect("create decoder");
    let packet = Packet::new_from_slice(0, 0, 960, packet);
    let decoded = decoder.decode(&packet).expect("decode packet");
    let spec = *decoded.spec();
    interleaved_f32(decoded, spec)
}

#[test]
fn frames_over_1275_bytes_are_dropped() {
    let mut seed = 5;
    let packet = [vec![TOC_20MS], noise(&mut seed, 1276)].concat();
    assert!(decode_first(&ogg_params(None), &packet).is_empty());
}

#[test]
fn header_gain_is_applied() {
    let packet = &packets(TOC_20MS, 1)[0];
    let unity = decode_first(&ogg_params(Some(opus_head(PRE_SKIP, 0))), packet);
    assert_eq!(
        unity,
        raw_decode(std::slice::from_ref(packet))[usize::from(PRE_SKIP)..]
    );

    for (gain_q8, factor) in [
        (1541, 2.0), // +6.02 dB
        (-1541, 0.5),
        (5120, 10.0),       // +20 dB takes 16-bit samples far past full scale
        (i16::MAX, 15.849), // capped at +24 dB
        (i16::MIN, 1.0 / 2_512_000.0),
    ] {
        let scaled = decode_first(&ogg_params(Some(opus_head(PRE_SKIP, gain_q8))), packet);
        assert_eq!(scaled.len(), unity.len());
        for (actual, sample) in scaled.iter().zip(&unity) {
            let expected = sample * factor;
            assert!(
                (actual - expected).abs() <= expected.abs() * 0.001,
                "gain {gain_q8}: {actual} should be {expected}"
            );
        }
    }
}

#[test]
fn header_gain_reaches_the_playback_source() {
    let packets = packets(TOC_20MS, 60);
    let file = OpusFile::new(&opus_head(PRE_SKIP, -5120), &packets, 5, 500);
    let decoded: Vec<f32> = file.open().collect();
    assert_eq!(decoded.len(), file.audio().len());
    for (actual, sample) in decoded.iter().zip(file.audio()) {
        assert!((actual - sample * 0.1).abs() < 1e-6);
    }
}

#[test]
fn malformed_headers_are_ignored() {
    // The gain would show if any part of a bad header were used.
    let valid = opus_head(PRE_SKIP, 1541);
    let mut bad_magic = valid.clone();
    bad_magic[0] = b'X';
    let mut bad_version = valid.clone();
    bad_version[8] = 0x10;

    let packet = &packets(TOC_20MS, 1)[0];
    let expected = decode_first(&ogg_params(None), packet);
    assert_eq!(expected.len(), 960 - usize::from(PRE_SKIP));

    let truncated = (0..valid.len()).map(|len| valid[..len].to_vec());
    for data in truncated.chain([bad_magic, bad_version]) {
        let params = ogg_params(Some(data));
        assert_eq!(OpusHeader::from_params(&params), None);
        // The pre-skip from the container still applies.
        assert_eq!(decode_first(&params, packet), expected);
    }
}

#[test]
fn mp4_header_numbers_are_big_endian() {
    let mut params = ogg_params(Some(
        [
            &b"OpusHead\0\x01"[..],
            &PRE_SKIP.to_be_bytes(),
            &48_000u32.to_be_bytes(),
            &(-1541i16).to_be_bytes(),
            &[0],
        ]
        .concat(),
    ));
    params.delay = None;
    let header = OpusHeader::from_params(&params).expect("valid header");
    assert_eq!(header.pre_skip, PRE_SKIP);
    assert_eq!(header.output_gain, -1541);
}
