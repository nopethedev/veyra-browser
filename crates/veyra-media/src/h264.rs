//! H.264 decoding through OpenH264 (the C library bundled by the `openh264`
//! crate). Samples use the AVCC framing of MP4: each NAL unit is prefixed by
//! its length in 1..4 bytes. OpenH264 takes Annex B start codes, so the
//! decoder rewrites each sample and prepends the SPS/PPS on keyframes.

use openh264::OpenH264API;
use openh264::decoder::{Decoder, DecoderConfig, Flush};
use openh264::formats::YUVSource;

use crate::player::RgbaFrame;

pub struct H264Decoder {
    dec: Decoder,
    /// The avcC payload, kept so the decoder can be rebuilt after an error
    /// (OpenH264 loses its parameter sets when a decode fails).
    avcc: Vec<u8>,
    nal_len: usize,
    /// Annex B SPS/PPS from `avcC`, prepended to every keyframe sample.
    headers: Vec<u8>,
    last_size: Option<(u32, u32)>,
}

impl H264Decoder {
    /// `avcc` is the payload of the `avcC` box; `nal_len` is the length field
    /// size (1..4 bytes).
    pub fn new(avcc: &[u8], nal_len: usize) -> Result<Self, String> {
        let headers = avcc_to_annexb_headers(avcc)?;
        let nal_len = nal_len.clamp(1, 4);
        let dec = make_decoder(avcc)?;
        Ok(H264Decoder { dec, avcc: avcc.to_vec(), nal_len, headers, last_size: None })
    }

    /// Decodes one access unit. Returns a frame when the decoder produced one
    /// (decoding order follows presentation order for the streams we play; B
    /// frames are decoded in order and stamped with the sample's PTS).
    pub fn decode(&mut self, sample: &[u8], keyframe: bool) -> Result<Option<RgbaFrame>, String> {
        let mut annexb = Vec::with_capacity(sample.len() + self.headers.len() + 16);
        if keyframe {
            annexb.extend_from_slice(&self.headers);
        }
        let mut pos = 0usize;
        while pos + self.nal_len <= sample.len() {
            let mut len = 0usize;
            for i in 0..self.nal_len {
                len = (len << 8) | sample[pos + i] as usize;
            }
            pos += self.nal_len;
            if len == 0 || pos + len > sample.len() {
                break;
            }
            annexb.extend_from_slice(&[0, 0, 0, 1]);
            annexb.extend_from_slice(&sample[pos..pos + len]);
            pos += len;
        }
        if annexb.is_empty() {
            return Ok(None);
        }
        let yuv = match self.dec.decode(&annexb) {
            Ok(Some(y)) => y,
            Ok(None) => return Ok(None),
            Err(e) => {
                // A damaged packet must not stop playback; the next keyframe
                // resumes clean decoding. Rebuild the decoder so the failed
                // session's lost parameter sets do not turn every later
                // sample into dsNoParamSets.
                self.dec = make_decoder(&self.avcc)?;
                return Err(format!("h264 decode: {e}"));
            }
        };
        let (w, h) = yuv.dimensions();
        if w == 0 || h == 0 || w > 8192 || h > 8192 {
            return Ok(None);
        }
        let mut pixels = vec![0u8; w * h * 4];
        yuv.write_rgba8(&mut pixels);
        self.last_size = Some((w as u32, h as u32));
        Ok(Some(RgbaFrame { pts: 0.0, width: w as u32, height: h as u32, pixels }))
    }

    /// Drains frames the decoder buffered for reordering, in presentation
    /// order. The caller assigns each frame its pending timestamp.
    pub fn flush(&mut self) -> Vec<RgbaFrame> {
        let mut out = Vec::new();
        if let Ok(frames) = self.dec.flush_remaining() {
            for yuv in frames {
                let (w, h) = yuv.dimensions();
                if w == 0 || h == 0 {
                    continue;
                }
                let mut pixels = vec![0u8; w * h * 4];
                yuv.write_rgba8(&mut pixels);
                self.last_size = Some((w as u32, h as u32));
                out.push(RgbaFrame { pts: 0.0, width: w as u32, height: h as u32, pixels });
            }
        }
        out
    }

    pub fn frame_size(&self) -> Option<(u32, u32)> {
        self.last_size
    }
}

/// Builds a decoder with automatic flushing turned off. The crate default
/// (`Flush::Flush`) flushes the reorder buffer after every packet; on Main and
/// High profile streams with B-frames that fails with `dsOutOfMemory` after a
/// few frames and then loses the parameter sets. OpenH264 reorders internally
/// and emits frames in presentation order; `flush_remaining` drains the tail
/// when the stream ends.
fn make_decoder(_avcc: &[u8]) -> Result<Decoder, String> {
    let config = DecoderConfig::new().flush_after_decode(Flush::NoFlush);
    Decoder::with_api_config(OpenH264API::from_source(), config)
        .map_err(|e| format!("openh264 init: {e}"))
}

/// Extracts SPS and PPS from an `avcC` payload and writes them as Annex B.
fn avcc_to_annexb_headers(avcc: &[u8]) -> Result<Vec<u8>, String> {
    if avcc.len() < 7 {
        return Err("avcC too short".into());
    }
    let mut out = Vec::new();
    let num_sps = (avcc[5] & 0x1f) as usize;
    let mut pos = 6usize;
    for _ in 0..num_sps {
        if pos + 2 > avcc.len() {
            return Err("avcC SPS truncated".into());
        }
        let len = u16::from_be_bytes([avcc[pos], avcc[pos + 1]]) as usize;
        pos += 2;
        if pos + len > avcc.len() {
            return Err("avcC SPS truncated".into());
        }
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(&avcc[pos..pos + len]);
        pos += len;
    }
    if pos >= avcc.len() {
        return Err("avcC missing PPS".into());
    }
    let num_pps = avcc[pos] as usize;
    pos += 1;
    for _ in 0..num_pps {
        if pos + 2 > avcc.len() {
            return Err("avcC PPS truncated".into());
        }
        let len = u16::from_be_bytes([avcc[pos], avcc[pos + 1]]) as usize;
        pos += 2;
        if pos + len > avcc.len() {
            return Err("avcC PPS truncated".into());
        }
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(&avcc[pos..pos + len]);
        pos += len;
    }
    if out.is_empty() {
        return Err("avcC has no parameter sets".into());
    }
    Ok(out)
}
