//! AAC-LC decoding through Symphonia's AAC decoder. Samples are raw access
//! units as stored in MP4, configured by the AudioSpecificConfig from `esds`.

use symphonia::core::audio::{Channels, SampleBuffer, SignalSpec};
use symphonia::core::codecs::{Decoder, DecoderOptions, CODEC_TYPE_AAC};
use symphonia::core::formats::Packet;
use symphonia::core::codecs::CodecParameters;
use symphonia_codec_aac::AacDecoder as SymphoniaAac;

pub struct AacDecoder {
    dec: SymphoniaAac,
}

impl AacDecoder {
    pub fn new(asc: &[u8], sample_rate: u32, channels: u16) -> Result<Self, String> {
        let mut params = CodecParameters::new();
        params.codec = CODEC_TYPE_AAC;
        params.sample_rate = Some(sample_rate.max(1));
        params.extra_data = Some(asc.to_vec().into_boxed_slice());
        let chs = match channels {
            1 => Channels::FRONT_LEFT,
            _ => Channels::FRONT_LEFT | Channels::FRONT_RIGHT,
        };
        params.channels = Some(chs);
        let dec = SymphoniaAac::try_new(&params, &DecoderOptions::default())
            .map_err(|e| format!("aac init: {e}"))?;
        Ok(AacDecoder { dec })
    }

    /// Decodes one raw AAC access unit into interleaved `f32` samples.
    pub fn decode(&mut self, data: &[u8], pts: f64) -> Result<Vec<f32>, String> {
        let packet = Packet::new_from_boxed_slice(0, 0, 1024, data.to_vec().into_boxed_slice());
        let decoded = self.dec.decode(&packet).map_err(|e| format!("aac decode: {e}"))?;
        let capacity = decoded.capacity() as u64;
        let spec = *decoded.spec();
        let mut buf = SampleBuffer::<f32>::new(capacity, spec);
        buf.copy_interleaved_ref(decoded);
        let _ = (pts, SignalSpec::new(spec.rate, spec.channels));
        Ok(buf.samples().to_vec())
    }
}
