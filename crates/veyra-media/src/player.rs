//! Background decode worker for one media element.
//!
//! The page thread pushes init data, video/audio samples and control markers
//! into a queue and never blocks on decoding. The worker decodes H.264 into
//! RGBA frames kept in a bounded look-behind cache and AAC into PCM (sent to
//! the system audio device when the `audio` feature is on). Paint asks
//! `frame_at(time)` for the frame that should be on screen.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use crate::aac::AacDecoder;
use crate::h264::H264Decoder;

/// A decoded video frame, RGBA8 straight alpha.
#[derive(Clone, Debug)]
pub struct RgbaFrame {
    pub pts: f64,
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// Keeps memory bounded for long videos: the worker keeps this many decoded
/// frames around the newest one and drops the oldest beyond it.
const MAX_CACHED_FRAMES: usize = 48;

/// True when this build can play through a system audio device.
pub fn audio_output_available() -> bool {
    cfg!(feature = "audio")
}

enum Job {
    InitVideo { avcc: Vec<u8>, nal_len: usize },
    InitAudio { asc: Vec<u8>, sample_rate: u32, channels: u16 },
    Video { epoch: u64, pts: f64, keyframe: bool, data: Vec<u8> },
    Audio { epoch: u64, data: Vec<u8> },
    Flush { epoch: u64 },
    EndOfStream { epoch: u64 },
}

struct SharedState {
    frames: BTreeMap<u64, Arc<RgbaFrame>>,
    video_size: Option<(u32, u32)>,
    errors: Vec<String>,
    frames_decoded: u64,
    audio_frames_decoded: u64,
    audio_samples: u64,
    end_of_stream: bool,
    /// Presentation timestamps of frames the H.264 decoder still holds.
    pending_pts: Vec<f64>,
    /// Latest epoch; jobs carrying an older epoch are stale (seek/flush).
    epoch: u64,
}

struct Shared {
    queue: Mutex<VecDeque<Job>>,
    cv: Condvar,
    state: Mutex<SharedState>,
    stop: AtomicBool,
    frame_seq: AtomicU64,
}

pub struct MediaPlayer {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl MediaPlayer {
    pub fn new() -> MediaPlayer {
        let shared = Arc::new(Shared {
            queue: Mutex::new(VecDeque::new()),
            cv: Condvar::new(),
            state: Mutex::new(SharedState {
                frames: BTreeMap::new(),
                video_size: None,
                errors: Vec::new(),
                frames_decoded: 0,
                audio_frames_decoded: 0,
                audio_samples: 0,
                end_of_stream: false,
                pending_pts: Vec::new(),
                epoch: 0,
            }),
            stop: AtomicBool::new(false),
            frame_seq: AtomicU64::new(0),
        });
        let worker = shared.clone();
        let thread = std::thread::Builder::new()
            .name("veyra-media-decoder".into())
            .spawn(move || worker_loop(worker))
            .ok();
        MediaPlayer { shared, thread }
    }

    fn push(&self, job: Job) {
        if let Ok(mut q) = self.shared.queue.lock() {
            q.push_back(job);
            self.shared.cv.notify_one();
        }
    }

    pub fn push_init_video(&self, avcc: Vec<u8>, nal_len: usize) {
        self.push(Job::InitVideo { avcc, nal_len });
    }

    pub fn push_init_audio(&self, asc: Vec<u8>, sample_rate: u32, channels: u16) {
        self.push(Job::InitAudio { asc, sample_rate, channels });
    }

    pub fn push_video(&self, epoch: u64, pts: f64, keyframe: bool, data: Vec<u8>) {
        self.push(Job::Video { epoch, pts, keyframe, data });
    }

    pub fn push_audio(&self, epoch: u64, data: Vec<u8>) {
        self.push(Job::Audio { epoch, data });
    }

    /// Drops cached frames and decoding state and starts a new epoch. Samples
    /// pushed after this carry the returned epoch.
    pub fn flush(&mut self) -> u64 {
        let (epoch, frames) = {
            let mut s = lock_state(&self.shared);
            s.epoch += 1;
            s.end_of_stream = false;
            s.pending_pts.clear();
            (s.epoch, std::mem::take(&mut s.frames))
        };
        drop(frames);
        self.shared.frame_seq.fetch_add(1, Ordering::Relaxed);
        self.push(Job::Flush { epoch });
        epoch
    }

    pub fn epoch(&self) -> u64 {
        lock_state(&self.shared).epoch
    }

    pub fn end_of_stream(&self) {
        let epoch = self.epoch();
        self.push(Job::EndOfStream { epoch });
    }

    pub fn frame_seq(&self) -> u64 {
        self.shared.frame_seq.load(Ordering::Relaxed)
    }

    /// The frame that belongs on screen at `time` seconds: the newest decoded
    /// frame at or before it, else the earliest frame decoded so far.
    pub fn frame_at(&self, time: f64) -> Option<Arc<RgbaFrame>> {
        let s = lock_state(&self.shared);
        if s.frames.is_empty() {
            return None;
        }
        let ms = (time.max(0.0) * 1000.0).round() as u64;
        let probe = ms.saturating_add(8);
        if let Some((_, f)) = s.frames.range(..=probe).next_back() {
            return Some(f.clone());
        }
        s.frames.values().next().cloned()
    }

    pub fn video_size(&self) -> Option<(u32, u32)> {
        lock_state(&self.shared).video_size
    }

    pub fn errors(&self) -> Vec<String> {
        lock_state(&self.shared).errors.clone()
    }

    pub fn stats(&self) -> (u64, u64, u64) {
        let s = lock_state(&self.shared);
        (s.frames_decoded, s.audio_frames_decoded, s.audio_samples)
    }

    pub fn is_end_of_stream(&self) -> bool {
        lock_state(&self.shared).end_of_stream
    }
}

impl Drop for MediaPlayer {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.shared.cv.notify_all();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn lock_state(shared: &Shared) -> std::sync::MutexGuard<'_, SharedState> {
    shared.state.lock().unwrap_or_else(|e| e.into_inner())
}

fn worker_loop(shared: Arc<Shared>) {
    let mut video: Option<H264Decoder> = None;
    let mut audio: Option<AacDecoder> = None;
    let mut current_epoch = 0u64;
    let mut audio_sink = AudioSink::new();
    loop {
        let job = {
            let mut q = match shared.queue.lock() {
                Ok(q) => q,
                Err(e) => e.into_inner(),
            };
            loop {
                if shared.stop.load(Ordering::Relaxed) {
                    return;
                }
                if let Some(j) = q.pop_front() {
                    break j;
                }
                q = match shared.cv.wait(q) {
                    Ok(q) => q,
                    Err(e) => e.into_inner(),
                };
            }
        };
        match job {
            Job::InitVideo { avcc, nal_len } => {
                // A new decoder session starts here: frames buffered for
                // reordering by the old decoder will never come out.
                lock_state(&shared).pending_pts.clear();
                video = None;
                match H264Decoder::new(&avcc, nal_len) {
                    Ok(d) => video = Some(d),
                    Err(e) => push_error(&shared, e),
                }
            }
            Job::InitAudio { asc, sample_rate, channels } => {
                audio = None;
                match AacDecoder::new(&asc, sample_rate, channels) {
                    Ok(d) => {
                        audio = Some(d);
                        AudioSink::start(&mut audio_sink, sample_rate, channels);
                    }
                    Err(e) => push_error(&shared, e),
                }
            }
            Job::Flush { epoch } => {
                current_epoch = epoch;
                video = None;
                audio = None;
                lock_state(&shared).pending_pts.clear();
                shared.frame_seq.fetch_add(1, Ordering::Relaxed);
            }
            Job::Video { epoch, pts, keyframe, data } => {
                if epoch != current_epoch {
                    continue;
                }
                let Some(dec) = video.as_mut() else { continue };
                match dec.decode(&data, keyframe) {
                    Ok(Some(mut frame)) => {
                        let mut s = lock_state(&shared);
                        // OpenH264 reorders B-frames and emits pictures in
                        // presentation order. Inputs arrive in decode order, so
                        // the current sample joins the waiting timestamps and
                        // the output picture takes the smallest one.
                        s.pending_pts.push(pts);
                        let stamp = take_earliest_pts(&mut s.pending_pts).unwrap_or(pts);
                        frame.pts = stamp;
                        s.video_size = Some((frame.width, frame.height));
                        let key = (stamp.max(0.0) * 1000.0).round() as u64;
                        let frame = Arc::new(frame);
                        s.frames.insert(key, frame);
                        s.frames_decoded += 1;
                        while s.frames.len() > MAX_CACHED_FRAMES {
                            let first = *s.frames.keys().next().unwrap();
                            s.frames.remove(&first);
                        }
                        drop(s);
                        shared.frame_seq.fetch_add(1, Ordering::Relaxed);
                    }
                    Ok(None) => {
                        lock_state(&shared).pending_pts.push(pts);
                    }
                    Err(e) => {
                        let mut s = lock_state(&shared);
                        if s.errors.len() < 16 {
                            s.errors.push(format!("{e} (video pts={pts:.3} key={keyframe})"));
                        }
                    }
                }
            }
            Job::Audio { epoch, data } => {
                if epoch != current_epoch {
                    continue;
                }
                let Some(dec) = audio.as_mut() else { continue };
                match dec.decode(&data, 0.0) {
                    Ok(pcm) => {
                        if !pcm.is_empty() {
                            AudioSink::feed(&mut audio_sink, &pcm);
                            let mut s = lock_state(&shared);
                            s.audio_frames_decoded += 1;
                            s.audio_samples += pcm.len() as u64;
                        }
                    }
                    Err(e) => push_error(&shared, e),
                }
            }
            Job::EndOfStream { epoch } => {
                if epoch != current_epoch {
                    continue;
                }
                if let Some(dec) = video.as_mut() {
                    let flushed = dec.flush();
                    let mut s = lock_state(&shared);
                    for mut frame in flushed {
                        let stamp = take_earliest_pts(&mut s.pending_pts).unwrap_or(0.0);
                        frame.pts = stamp;
                        let key = (stamp.max(0.0) * 1000.0).round() as u64;
                        s.video_size = Some((frame.width, frame.height));
                        s.frames.insert(key, Arc::new(frame));
                        s.frames_decoded += 1;
                    }
                    while s.frames.len() > MAX_CACHED_FRAMES {
                        let first = *s.frames.keys().next().unwrap();
                        s.frames.remove(&first);
                    }
                    s.end_of_stream = true;
                } else {
                    lock_state(&shared).end_of_stream = true;
                }
                shared.frame_seq.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

/// Removes and returns the smallest timestamp waiting for a decoded picture.
fn take_earliest_pts(q: &mut Vec<f64>) -> Option<f64> {
    let mut best: Option<usize> = None;
    for i in 0..q.len() {
        if best.is_none_or(|b| q[i] < q[b]) {
            best = Some(i);
        }
    }
    best.map(|i| q.swap_remove(i))
}

fn push_error(shared: &Shared, e: String) {
    let mut s = lock_state(shared);
    if s.errors.len() < 16 {
        s.errors.push(e);
    }
}

// ---------------------------------------------------------------------------
// Optional system audio output
// ---------------------------------------------------------------------------

#[cfg(feature = "audio")]
struct AudioSink {
    queue: Arc<Mutex<VecDeque<f32>>>,
    channels: u16,
    sample_rate: u32,
    stream: Option<cpal::Stream>,
}

#[cfg(feature = "audio")]
impl AudioSink {
    fn new() -> Self {
        AudioSink {
            queue: Arc::new(Mutex::new(VecDeque::new())),
            channels: 2,
            sample_rate: 48_000,
            stream: None,
        }
    }

    fn start(sink: &mut AudioSink, sample_rate: u32, channels: u16) {
        use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
        sink.stream = None;
        sink.sample_rate = sample_rate;
        sink.channels = channels;
        let host = cpal::default_host();
        let Some(device) = host.default_output_device() else { return };
        let config = cpal::StreamConfig {
            channels: channels.max(1),
            sample_rate: cpal::SampleRate(sample_rate),
            buffer_size: cpal::BufferSize::Default,
        };
        let queue = sink.queue.clone();
        let stream = device.build_output_stream(
            &config,
            move |out: &mut [f32], _| {
                let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
                for s in out.iter_mut() {
                    *s = q.pop_front().unwrap_or(0.0);
                }
            },
            |_| {},
            None,
        );
        if let Ok(stream) = stream {
            let _ = stream.play();
            sink.stream = Some(stream);
        }
    }

    fn feed(sink: &mut AudioSink, pcm: &[f32]) {
        if sink.stream.is_none() {
            return;
        }
        let mut q = sink.queue.lock().unwrap_or_else(|e| e.into_inner());
        const MAX_QUEUED: usize = 48_000 * 2; // one second of stereo
        for &s in pcm {
            if q.len() >= MAX_QUEUED {
                break;
            }
            q.push_back(s);
        }
    }
}

#[cfg(not(feature = "audio"))]
struct AudioSink;

#[cfg(not(feature = "audio"))]
impl AudioSink {
    fn new() -> Self {
        AudioSink
    }
    fn start(_sink: &mut AudioSink, _sample_rate: u32, _channels: u16) {}
    fn feed(_sink: &mut AudioSink, _pcm: &[f32]) {}
}
