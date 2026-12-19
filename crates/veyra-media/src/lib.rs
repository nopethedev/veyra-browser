//! Media for the Veyra browser: ISO BMFF demuxing (progressive and fragmented
//! MP4), H.264 video decoding through OpenH264, AAC audio decoding through
//! Symphonia, and a background decode worker that feeds the painter.
//!
//! Decoding never runs on the page thread. Samples go into a work queue, a
//! worker thread decodes them into RGBA frames or PCM, and paint asks for the
//! frame at a playback time.

pub mod aac;
pub mod h264;
pub mod mp4;
pub mod player;

pub use mp4::{
    Codec, Fmp4Demuxer, InitSegment, InitTrack, Sample, SampleData, TrackKind, parse_progressive,
    supported_mime,
};
pub use player::{MediaPlayer, RgbaFrame, audio_output_available};
