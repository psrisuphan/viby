use super::*;

#[test]
fn opus_decoder_initialization() {
    let params = symphonia::core::codecs::CodecParameters::default();
    let decoder = SymphoniaOpusDecoder::try_new(&params);
    assert!(decoder.is_ok());
}
