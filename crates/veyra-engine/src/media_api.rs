//! HTML media elements and Media Source Extensions.
//!
//! The page-facing side of `<video>`, `<audio>`, `MediaSource` and
//! `SourceBuffer`. Demuxing and decoding live in `veyra-media` on a worker
//! thread; this module owns element state, the playback clock, MSE buffers,
//! events and the pending `play()` promises. Paint reads decoded frames
//! through `update_frames`.

use std::cell::RefCell;
use std::collections::{HashSet, HashMap, VecDeque};
use std::rc::Rc;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Instant;

use veyra_dom::NodeId;
use veyra_js::value::PromiseData;
use veyra_js::value::{define, define_accessor};
use veyra_js::{Interp, JsError, ObjRef, Value};
use veyra_media::{
    Codec, Fmp4Demuxer, InitSegment, MediaPlayer, SampleData, TrackKind, parse_progressive,
    supported_mime,
};
use veyra_paint::Image;

use crate::bindings::{arg, node_of};
use crate::state::DomState;

/// Prints one media diagnostic line when `VEYRA_MEDIA_TRACE` is set, so a
/// live page's media calls can be recorded without changing the page.
pub fn trace(line: impl AsRef<str>) {
    if std::env::var_os("VEYRA_MEDIA_TRACE").is_some() {
        eprintln!("[media] {}", line.as_ref());
    }
}

const HAVE_NOTHING: u16 = 0;
pub const HAVE_METADATA: u16 = 1;
pub const HAVE_CURRENT_DATA: u16 = 2;
pub const HAVE_FUTURE_DATA: u16 = 3;
pub const HAVE_ENOUGH_DATA: u16 = 4;

pub const NETWORK_EMPTY: u16 = 0;
pub const NETWORK_IDLE: u16 = 1;
pub const NETWORK_LOADING: u16 = 2;
pub const NETWORK_NO_SOURCE: u16 = 3;

pub const MEDIA_ERR_ABORTED: u16 = 1;
pub const MEDIA_ERR_NETWORK: u16 = 2;
pub const MEDIA_ERR_DECODE: u16 = 3;
pub const MEDIA_ERR_SRC_NOT_SUPPORTED: u16 = 4;

#[derive(Clone)]
pub struct StoredSample {
    pub track_id: u32,
    pub is_video: bool,
    pub pts: f64,
    pub duration: f64,
    pub keyframe: bool,
    pub data: Arc<Vec<u8>>,
}

pub struct MediaElement {
    pub is_video: bool,
    /// Resolved URL the element currently points at.
    pub src: String,
    pub load_gen: u64,
    pub mse_id: Option<u64>,
    pub player: Option<MediaPlayer>,
    pub epoch: u64,
    pub inited_video: bool,
    pub inited_audio: bool,
    pub tracks: Vec<veyra_media::InitTrack>,
    pub samples: Vec<StoredSample>,
    pub pushed_max: f64,
    /// (track, pts bits) already handed to the decoder worker. Frames arrive
    /// in decode order, so B-frames have lower pts than the frame before them;
    /// a "pts above the last pushed" filter dropped them, and dedup that way
    /// also skipped audio interspersed with video. The key set remembers only
    /// what was really pushed (a repeated segment after a player retry is
    /// skipped without losing reordered frames).
    pushed_keys: HashSet<(u32, bool, u64)>,
    pub buffered: Vec<(f64, f64)>,
    pub network_state: u16,
    pub ready_state: u16,
    pub current_time: f64,
    pub duration: f64,
    pub paused: bool,
    pub muted: bool,
    pub volume: f64,
    pub playback_rate: f64,
    pub default_playback_rate: f64,
    pub seeking: bool,
    /// When the current seek started (ms), for the decoded-or-timeout check.
    seek_started_ms: f64,
    pub ended: bool,
    pub error: Option<(u16, String)>,
    fired_loadstart: bool,
    fired_metadata: bool,
    fired_canplay: bool,
    fired_play: bool,
    fired_playing: bool,
    fired_ended: bool,
    fired_error: bool,
    last_timeupdate_emit: f64,
    last_tick_ms: f64,
    frame_seq_seen: u64,
    pub video_width: u32,
    pub video_height: u32,
    autoplay_checked: bool,
    pub pending_play: VecDeque<Rc<RefCell<PromiseData>>>,
    pub events: VecDeque<String>,
    /// True once a player for the current load exists.
    started: bool,
    pub autoplay_attr: bool,
    pub default_muted_attr: bool,
    pub loop_attr: bool,
    last_img_key: Option<(NodeId, u64)>,
}

impl MediaElement {
    fn new(is_video: bool) -> MediaElement {
        MediaElement {
            is_video,
            src: String::new(),
            load_gen: 0,
            mse_id: None,
            player: None,
            epoch: 0,
            inited_video: false,
            inited_audio: false,
            tracks: Vec::new(),
            samples: Vec::new(),
            pushed_max: -1.0,
            pushed_keys: HashSet::new(),
            buffered: Vec::new(),
            network_state: NETWORK_EMPTY,
            ready_state: HAVE_NOTHING,
            current_time: 0.0,
            duration: f64::NAN,
            paused: true,
            muted: false,
            volume: 1.0,
            playback_rate: 1.0,
            default_playback_rate: 1.0,
            seeking: false,
            seek_started_ms: 0.0,
            ended: false,
            error: None,
            fired_loadstart: false,
            fired_metadata: false,
            fired_canplay: false,
            fired_play: false,
            fired_playing: false,
            fired_ended: false,
            fired_error: false,
            last_timeupdate_emit: -1.0,
            last_tick_ms: 0.0,
            frame_seq_seen: u64::MAX,
            video_width: 0,
            video_height: 0,
            autoplay_checked: false,
            pending_play: VecDeque::new(),
            events: VecDeque::new(),
            started: false,
            autoplay_attr: false,
            default_muted_attr: false,
            loop_attr: false,
            last_img_key: None,
        }
    }

    fn reset_for_load(&mut self, src: String) {
        self.src = src;
        self.load_gen = self.load_gen.wrapping_add(1);
        self.mse_id = None;
        self.player = None;
        self.epoch = 0;
        self.inited_video = false;
        self.inited_audio = false;
        self.tracks.clear();
        self.samples.clear();
        self.pushed_max = -1.0;
        self.pushed_keys.clear();
        self.buffered.clear();
        self.network_state = NETWORK_EMPTY;
        self.ready_state = HAVE_NOTHING;
        self.current_time = 0.0;
        self.duration = f64::NAN;
        self.seeking = false;
        self.seek_started_ms = 0.0;
        self.ended = false;
        self.error = None;
        self.fired_loadstart = false;
        self.fired_metadata = false;
        self.fired_canplay = false;
        self.fired_play = false;
        self.fired_playing = false;
        self.fired_ended = false;
        self.fired_error = false;
        self.last_timeupdate_emit = -1.0;
        self.frame_seq_seen = u64::MAX;
        self.video_width = 0;
        self.video_height = 0;
        self.autoplay_checked = false;
        self.pending_play.clear();
        self.started = false;
        self.last_img_key = None;
    }
}

pub struct MseState {
    pub id: u64,
    pub ready_state: &'static str,
    pub duration: f64,
    pub attached_to: Option<NodeId>,
    pub sbs: Vec<u64>,
    pub end_of_stream: bool,
}

pub struct SbState {
    pub id: u64,
    pub ms_id: u64,
    pub mime: String,
    pub demuxer: Fmp4Demuxer,
    pub updating: bool,
    pub buffered: Vec<(f64, f64)>,
    pub timestamp_offset: f64,
    pub mode: String,
    pub append_window_start: f64,
    pub append_window_end: f64,
    pub aborted: bool,
}

pub struct MediaHub {
    started: Instant,
    pub elements: HashMap<NodeId, MediaElement>,
    next_id: u64,
    pub mse: HashMap<u64, MseState>,
    pub sbs: HashMap<u64, SbState>,
    pub url_to_mse: HashMap<String, u64>,
    pub mse_pending: VecDeque<String>,
    fetch_tx: mpsc::Sender<FetchResult>,
    fetch_rx: mpsc::Receiver<FetchResult>,
    fetch_requests: Vec<FetchRequest>,
    /// Set on a user gesture (click, key). Unmuted playback needs it.
    pub autoplay_allowed: bool,
    frame_dirty: bool,
    last_scan_seq: u64,
}

pub struct FetchRequest {
    pub node: NodeId,
    pub generation: u64,
    pub url: String,
}

pub struct FetchResult {
    pub node: NodeId,
    pub generation: u64,
    pub url: String,
    pub result: Result<Vec<u8>, String>,
}

impl Default for MediaHub {
    fn default() -> Self {
        Self::new()
    }
}

pub fn merge_ranges(v: &mut Vec<(f64, f64)>) {
    v.retain(|(s, e)| e > s);
    v.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut out: Vec<(f64, f64)> = Vec::with_capacity(v.len());
    for (s, e) in v.drain(..) {
        if let Some(last) = out.last_mut() {
            if s <= last.1 + 0.02 {
                if e > last.1 {
                    last.1 = e;
                }
                continue;
            }
        }
        out.push((s, e));
    }
    *v = out;
}

impl MediaHub {
    pub fn new() -> MediaHub {
        let (tx, rx) = mpsc::channel();
        MediaHub {
            started: Instant::now(),
            elements: HashMap::new(),
            next_id: 1,
            mse: HashMap::new(),
            sbs: HashMap::new(),
            url_to_mse: HashMap::new(),
            mse_pending: VecDeque::new(),
            fetch_tx: tx,
            fetch_rx: rx,
            fetch_requests: Vec::new(),
            autoplay_allowed: false,
            frame_dirty: false,
            last_scan_seq: u64::MAX,
        }
    }

    fn now_ms(&self) -> f64 {
        self.started.elapsed().as_secs_f64() * 1000.0
    }

    pub fn fetch_sender(&self) -> mpsc::Sender<FetchResult> {
        self.fetch_tx.clone()
    }

    pub fn take_fetch_requests(&mut self) -> Vec<FetchRequest> {
        std::mem::take(&mut self.fetch_requests)
    }

    pub fn element(&mut self, node: NodeId, is_video: bool) -> &mut MediaElement {
        self.elements.entry(node).or_insert_with(|| MediaElement::new(is_video))
    }

    pub fn element_if(&mut self, node: NodeId) -> Option<&mut MediaElement> {
        self.elements.get_mut(&node)
    }

    pub fn has_element(&self, node: NodeId) -> bool {
        self.elements.contains_key(&node)
    }

    /// True while a video element is playing or decoded frames arrived since
    /// the last paint: the window loop should keep asking for frames.
    pub fn wants_paint(&self) -> bool {
        if self.frame_dirty {
            return true;
        }
        self.elements.values().any(|e| e.is_video && e.player.is_some() && !e.paused && !e.ended)
    }

    fn queue(&mut self, node: NodeId, kind: &str) {
        if let Some(el) = self.elements.get_mut(&node) {
            el.events.push_back(kind.to_string());
        }
    }

    /// Starts (or restarts) loading `src` for `node`.
    pub fn load(&mut self, node: NodeId, is_video: bool, src: String) {
        trace(format!("load node={node:?} video={is_video} src={src}"));
        let now = self.now_ms();
        {
            let el = self.element(node, is_video);
            let gen = el.load_gen.wrapping_add(1);
            el.reset_for_load(src.clone());
            el.load_gen = gen;
            el.last_tick_ms = now;
        }
        self.queue(node, "loadstart");
        if let Some(el) = self.elements.get_mut(&node) {
            el.fired_loadstart = true;
        }
        if src.is_empty() {
            if let Some(el) = self.elements.get_mut(&node) {
                el.network_state = NETWORK_NO_SOURCE;
            }
            return;
        }
        // A MediaSource object URL attaches the source directly.
        if let Some(&ms_id) = self.url_to_mse.get(&src) {
            let gen = self.elements.get(&node).map(|e| e.load_gen).unwrap_or(0);
            self.attach_mse(node, gen, ms_id);
            return;
        }
        {
            let Some(el) = self.elements.get_mut(&node) else { return };
            el.network_state = NETWORK_LOADING;
            let generation = el.load_gen;
            self.fetch_requests.push(FetchRequest { node, generation, url: src });
        }
    }

    fn attach_mse(&mut self, node: NodeId, generation: u64, ms_id: u64) {
        let (already_open, mse_duration) = match self.mse.get_mut(&ms_id) {
            Some(ms) => {
                let prev = ms.attached_to;
                ms.attached_to = Some(node);
                let mut open = true;
                if ms.ready_state == "closed" {
                    ms.ready_state = "open";
                    self.mse_pending.push_back(format!("{ms_id}|sourceopen"));
                    open = false;
                }
                if let Some(prev) = prev {
                    if prev != node {
                        if let Some(pe) = self.elements.get_mut(&prev) {
                            pe.mse_id = None;
                        }
                    }
                }
                (open, ms.duration)
            }
            None => return,
        };
        let _ = already_open;
        let Some(el) = self.elements.get_mut(&node) else { return };
        if el.load_gen != generation {
            return;
        }
        el.mse_id = Some(ms_id);
        el.network_state = NETWORK_LOADING;
        if el.player.is_none() {
            el.player = Some(MediaPlayer::new());
            el.epoch = el.player.as_ref().map(|p| p.epoch()).unwrap_or(0);
        }
        el.started = true;
        if mse_duration.is_finite() && mse_duration > 0.0 {
            el.duration = mse_duration;
        }
    }

    pub fn deliver_fetch(&mut self, node: NodeId, generation: u64, url: String, result: Result<Vec<u8>, String>) {
        {
            let Some(el) = self.elements.get(&node) else { return };
            if el.load_gen != generation || el.src != url {
                return;
            }
        }
        match result {
            Ok(bytes) => self.load_direct_bytes(node, generation, &bytes),
            Err(e) => {
                if let Some(el) = self.elements.get_mut(&node) {
                    el.network_state = NETWORK_IDLE;
                    el.error = Some((MEDIA_ERR_NETWORK, format!("media fetch failed: {e}")));
                }
            }
        }
    }

    fn load_direct_bytes(&mut self, node: NodeId, generation: u64, bytes: &[u8]) {
        {
            let Some(el) = self.elements.get(&node) else { return };
            if el.load_gen != generation {
                return;
            }
        }
        // Progressive MP4 first; fragmented-only files have no sample tables,
        // so fall back to the fMP4 demuxer fed with the whole file.
        let mut parsed: Option<(InitSegment, Vec<veyra_media::Sample>, Option<Vec<u8>>)> = None;
        if let Ok((init, samples)) = parse_progressive(bytes) {
            if !samples.is_empty() {
                parsed = Some((init, samples, None));
            }
        }
        if parsed.is_none() {
            let mut d = Fmp4Demuxer::new();
            let samples = d.append(bytes);
            if let Some(init) = d.init.take() {
                if !samples.is_empty() {
                    parsed = Some((init, samples, Some(bytes.to_vec())));
                }
            }
        }
        let Some((init, samples, owned)) = parsed else {
            if let Some(el) = self.elements.get_mut(&node) {
                el.network_state = NETWORK_IDLE;
                el.error = Some((
                    MEDIA_ERR_SRC_NOT_SUPPORTED,
                    "unsupported media container or codec".into(),
                ));
            }
            return;
        };
        let timed = prepare_samples(&init, &samples, owned.as_deref().unwrap_or(bytes));
        let mut max_end: f64 = 0.0;
        let mut dur = init.duration_secs.unwrap_or(0.0);
        for s in &timed {
            max_end = max_end.max(s.pts + s.duration);
        }
        if dur <= 0.0 || !dur.is_finite() {
            dur = max_end;
        }
        {
            let Some(el) = self.elements.get_mut(&node) else { return };
            el.tracks = init.tracks.clone();
            el.network_state = NETWORK_IDLE;
            el.duration = dur;
            el.samples = timed;
            el.pushed_max = -1.0;
            el.pushed_keys.clear();
            el.buffered = if dur > 0.0 { vec![(0.0, dur)] } else { Vec::new() };
            if el.player.is_none() {
                el.player = Some(MediaPlayer::new());
                el.epoch = el.player.as_ref().map(|p| p.epoch()).unwrap_or(0);
            }
            el.started = true;
            el.inited_video = false;
            el.inited_audio = false;
            el.ready_state = HAVE_METADATA;
        }
        self.push_pending_samples(node, false);
    }

    /// Pushes init data (first time) and samples with pts above `pushed_max`.
    fn push_pending_samples(&mut self, node: NodeId, all: bool) {
        let Some(el) = self.elements.get_mut(&node) else { return };
        let Some(player) = el.player.as_ref() else { return };
        if !el.inited_video {
            if let Some(t) = el.tracks.iter().find(|t| t.kind == TrackKind::Video) {
                if let Codec::Avc { avcc, nal_len } = &t.codec {
                    player.push_init_video(avcc.clone(), *nal_len);
                    el.inited_video = true;
                }
            }
        }
        if !el.inited_audio {
            if let Some(t) = el.tracks.iter().find(|t| t.kind == TrackKind::Audio) {
                if let Codec::Aac { asc } = &t.codec {
                    player.push_init_audio(asc.clone(), t.sample_rate, t.channels);
                    el.inited_audio = true;
                }
            }
        }
        let epoch = el.epoch;
        let mut last = el.pushed_max;
        for s in &el.samples {
            if !s.pts.is_finite() {
                continue;
            }
            // Audio and video track ids can repeat across source buffers, so
            // the kind is part of the key: pts alone collides between a video
            // frame and an audio sample and would drop one of them.
            let key = (s.track_id, s.is_video, s.pts.to_bits());
            if !all && el.pushed_keys.contains(&key) {
                continue;
            }
            el.pushed_keys.insert(key);
            if s.is_video {
                player.push_video(epoch, s.pts, s.keyframe, (*s.data).clone());
            } else {
                player.push_audio(epoch, (*s.data).clone());
            }
            last = last.max(s.pts);
        }
        el.pushed_max = last;
    }

    /// Syncs elements with the document: new `<video>`/`<audio>` tags and
    /// changed `src` attributes or `<source>` children start a load.
    pub fn sync_from_doc(&mut self, doc: &veyra_dom::Document, base: &veyra_common::Url, mutation_seq: u64) {
        if self.last_scan_seq == mutation_seq {
            return;
        }
        self.last_scan_seq = mutation_seq;
        let mut found = Vec::new();
        for n in doc.elements_in_document_order() {
            let tag = doc.tag_name(n);
            if tag != "video" && tag != "audio" {
                continue;
            }
            let mut src = doc.attr(n, "src").unwrap_or("").to_string();
            if src.is_empty() {
                for c in doc.children(n).iter().copied() {
                    if doc.tag_name(c) == "source" {
                        if let Some(s) = doc.attr(c, "src") {
                            if !s.is_empty() {
                                src = s.to_string();
                                break;
                            }
                        }
                    }
                }
            }
            let resolved = if src.is_empty() { String::new() } else { base.resolve(&src).to_string() };
            let autoplay = doc.attr(n, "autoplay").is_some();
            let default_muted = doc.attr(n, "muted").is_some();
            let loop_attr = doc.attr(n, "loop").is_some();
            found.push((n, tag == "video", resolved, autoplay, default_muted, loop_attr));
        }
        for (n, is_video, resolved, autoplay, default_muted, loop_attr) in found {
            let need = match self.elements.get(&n) {
                None => true,
                Some(el) => el.src != resolved && !(el.src.is_empty() && resolved.is_empty()),
            };
            if need {
                self.load(n, is_video, resolved);
            }
            if let Some(el) = self.elements.get_mut(&n) {
                el.autoplay_attr = autoplay;
                el.default_muted_attr = default_muted;
                el.loop_attr = loop_attr;
                if default_muted && el.fired_metadata == false && !el.muted {
                    el.muted = true;
                }
            }
        }
    }

    pub fn play(&mut self, node: NodeId, is_video: bool) -> Result<(), (&'static str, String)> {
        trace(format!("play node={node:?} video={is_video}"));
        let now = self.now_ms();
        let allowed = self.autoplay_allowed;
        let Some(el) = self.elements.get_mut(&node) else {
            // Nothing loaded yet: spec rejects with NotSupportedError.
            let _ = is_video;
            return Err(("NotSupportedError", "The element has no supported sources.".into()));
        };
        if let Some((_, msg)) = &el.error {
            return Err(("NotSupportedError", msg.clone()));
        }
        if el.src.is_empty() {
            return Err(("NotSupportedError", "The element has no supported sources.".into()));
        }
        if !el.muted && !allowed {
            trace("play rejected NotAllowedError (unmuted, no gesture)");
            return Err((
                "NotAllowedError",
                "play() failed because the user didn't interact with the document first.".into(),
            ));
        }
        el.paused = false;
        el.ended = false;
        el.last_tick_ms = now;
        el.fired_ended = false;
        Ok(())
    }

    pub fn pause(&mut self, node: NodeId) {
        if let Some(el) = self.elements.get_mut(&node) {
            el.paused = true;
        }
    }

    pub fn seek(&mut self, node: NodeId, target: f64) {
        let now = self.now_ms();
        let Some(el) = self.elements.get_mut(&node) else { return };
        let dur = if el.duration.is_finite() && el.duration > 0.0 { el.duration } else { f64::MAX };
        let t = target.clamp(0.0, dur.max(0.0));
        el.current_time = t;
        el.ended = false;
        el.fired_ended = false;
        el.last_timeupdate_emit = -1.0;
        el.last_tick_ms = now;
        el.seeking = true;
        el.seek_started_ms = now;
        el.pushed_max = -1.0;
        el.pushed_keys.clear();
        if let Some(p) = el.player.as_mut() {
            let epoch = p.flush();
            el.epoch = epoch;
            el.inited_video = false;
            el.inited_audio = false;
        }
        el.events.push_back("seeking".into());
        // Re-enqueue from the keyframe at or before the target so decoding can
        // start without waiting for a new segment. The seek stays in progress
        // (`seeking` reads true, the clock is frozen) until a later poll sees
        // the target frame decoded, or the timeout passes when no frame can
        // arrive (an unseekable region or an audio-only stream).
        self.push_seek_window(node, t);
    }

    fn push_seek_window(&mut self, node: NodeId, t: f64) {
        let Some(el) = self.elements.get_mut(&node) else { return };
        let Some(player) = el.player.as_ref() else { return };
        let mut audio_start = f64::NEG_INFINITY;
        for tr in &el.tracks {
            if tr.kind == TrackKind::Video {
                // Last keyframe at or before t.
                let key = el
                    .samples
                    .iter()
                    .filter(|s| s.is_video && s.keyframe && s.pts <= t + 0.001)
                    .map(|s| s.pts)
                    .fold(f64::NEG_INFINITY, f64::max);
                if key.is_finite() {
                    audio_start = audio_start.min(key);
                }
            }
        }
        if !audio_start.is_finite() {
            audio_start = 0.0;
        }
        if !el.inited_video {
            if let Some(t) = el.tracks.iter().find(|t| t.kind == TrackKind::Video) {
                if let Codec::Avc { avcc, nal_len } = &t.codec {
                    player.push_init_video(avcc.clone(), *nal_len);
                    el.inited_video = true;
                }
            }
        }
        if !el.inited_audio {
            if let Some(t) = el.tracks.iter().find(|t| t.kind == TrackKind::Audio) {
                if let Codec::Aac { asc } = &t.codec {
                    player.push_init_audio(asc.clone(), t.sample_rate, t.channels);
                    el.inited_audio = true;
                }
            }
        }
        let epoch = el.epoch;
        let mut max_pts = -1.0f64;
        for s in &el.samples {
            let window = if s.is_video {
                let key = el
                    .samples
                    .iter()
                    .filter(|v| v.is_video && v.keyframe && v.pts <= t + 0.001)
                    .map(|v| v.pts)
                    .fold(f64::NEG_INFINITY, f64::max);
                let start = if key.is_finite() { key } else { 0.0 };
                s.pts >= start - 1e-6 && s.pts <= start + 3.0
            } else {
                s.pts >= audio_start - 1e-6 && s.pts <= t + 3.0
            };
            if !window {
                continue;
            }
            let key = (s.track_id, s.is_video, s.pts.to_bits());
            if !el.pushed_keys.insert(key) {
                continue;
            }
            if s.is_video {
                player.push_video(epoch, s.pts, s.keyframe, (*s.data).clone());
            } else {
                player.push_audio(epoch, (*s.data).clone());
            }
            max_pts = max_pts.max(s.pts);
        }
        el.pushed_max = max_pts;
        if let Some(p) = el.player.as_ref() {
            if t >= el.duration.max(0.0) - 0.001 && el.duration.is_finite() {
                p.end_of_stream();
            }
        }
    }

    /// Runs one media turn: fetch results, clocks, state transitions and
    /// events. Called from `Page::pump`.
    pub fn poll(&mut self) {
        while let Ok(res) = self.fetch_rx.try_recv() {
            self.deliver_fetch(res.node, res.generation, res.url, res.result);
        }
        let now = self.now_ms();
        let ids: Vec<NodeId> = self.elements.keys().copied().collect();
        for node in ids {
            self.poll_element(node, now);
        }
    }

    fn poll_element(&mut self, node: NodeId, now: f64) {
        let allowed = self.autoplay_allowed;
        let mut loop_restart = false;
        let mut frame_dirty = false;
        {
            let Some(el) = self.elements.get_mut(&node) else { return };
            let Some(player) = el.player.as_ref() else { return };
            let seq = player.frame_seq();
            if seq != el.frame_seq_seen {
                el.frame_seq_seen = seq;
                frame_dirty = true;
            }
            if let Some((w, h)) = player.video_size() {
                el.video_width = w;
                el.video_height = h;
            }
            if el.error.is_none() {
                let errs = player.errors();
                if let Some(e) = errs.iter().find(|e| !e.contains("aac decode")) {
                    el.error = Some((MEDIA_ERR_DECODE, e.clone()));
                }
            }
            if el.error.is_some() {
                if !el.fired_error {
                    el.fired_error = true;
                    if let Some((code, msg)) = el.error.as_ref() {
                        trace(format!("element error node={node:?} code={code} message={msg}"));
                    }
                    el.events.push_back("error".into());
                }
                el.network_state = NETWORK_IDLE;
                self.frame_dirty |= frame_dirty;
                return;
            }
            if !el.fired_metadata && (!el.tracks.is_empty() || el.duration.is_finite()) {
                el.fired_metadata = true;
                el.ready_state = el.ready_state.max(HAVE_METADATA);
                el.events.push_back("loadedmetadata".into());
                el.events.push_back("loadeddata".into());
            }
            let frames = player.stats().0;
            let has_video = el.tracks.iter().any(|t| t.kind == TrackKind::Video);
            let has_frame = !has_video || frames > 0;
            if el.seeking {
                let target_ready = if has_video {
                    player.frame_at(el.current_time).is_some()
                } else {
                    !el.tracks.is_empty() || el.duration.is_finite()
                };
                if target_ready || now - el.seek_started_ms >= 400.0 {
                    el.seeking = false;
                    el.events.push_back("seeked".into());
                    if player.is_end_of_stream() {
                        el.events.push_back("timeupdate".into());
                    }
                }
            }
            if el.fired_metadata && has_frame && el.ready_state < HAVE_FUTURE_DATA {
                el.ready_state = HAVE_FUTURE_DATA;
                if el.duration.is_finite() && el.duration > 0.0 && el.buffered.iter().any(|r| r.1 >= el.duration - 0.05) {
                    el.ready_state = HAVE_ENOUGH_DATA;
                }
                if !el.fired_canplay {
                    el.fired_canplay = true;
                    el.events.push_back("canplay".into());
                    el.events.push_back("canplaythrough".into());
                }
            }
            if !el.autoplay_checked && el.fired_metadata && el.ready_state >= HAVE_FUTURE_DATA {
                el.autoplay_checked = true;
                if el.autoplay_attr && el.paused {
                    if el.muted || el.default_muted_attr || allowed {
                        el.muted = el.muted || el.default_muted_attr;
                        el.paused = false;
                        el.last_tick_ms = now;
                    }
                }
            }
            if !el.paused && !el.seeking && el.ready_state >= HAVE_CURRENT_DATA {
                let dt = ((now - el.last_tick_ms) / 1000.0).max(0.0) * el.playback_rate;
                el.last_tick_ms = now;
                el.current_time += dt;
                let dur = el.duration;
                if dur.is_finite() && dur > 0.0 && el.current_time >= dur {
                    if el.loop_attr {
                        el.current_time = 0.0;
                        loop_restart = true;
                    } else {
                        el.current_time = dur;
                        el.paused = true;
                        el.ended = true;
                        if !el.fired_ended {
                            el.fired_ended = true;
                            el.events.push_back("ended".into());
                        }
                    }
                }
                if !el.fired_play {
                    el.fired_play = true;
                    el.events.push_back("play".into());
                }
                if !el.fired_playing && !loop_restart {
                    el.fired_playing = true;
                    el.events.push_back("playing".into());
                }
                if (now - el.last_timeupdate_emit) >= 100.0 {
                    el.last_timeupdate_emit = now;
                    el.events.push_back("timeupdate".into());
                }
            } else {
                el.last_tick_ms = now;
            }
        }
        self.frame_dirty |= frame_dirty;
        if loop_restart {
            self.seek(node, 0.0);
        }
    }

    /// Pending `play()` promises that settled: (resolved, rejected).
    pub fn take_settled_plays(
        &mut self,
    ) -> (Vec<Rc<RefCell<PromiseData>>>, Vec<(Rc<RefCell<PromiseData>>, (u16, String))>) {
        let mut ok = Vec::new();
        let mut bad = Vec::new();
        for el in self.elements.values_mut() {
            if let Some(err) = el.error.clone() {
                while let Some(p) = el.pending_play.pop_front() {
                    bad.push((p, err.clone()));
                }
            } else if el.ready_state >= HAVE_CURRENT_DATA {
                while let Some(p) = el.pending_play.pop_front() {
                    ok.push(p);
                }
            }
        }
        (ok, bad)
    }

    pub fn take_element_events(&mut self) -> Vec<(NodeId, String)> {
        let mut out = Vec::new();
        for (&node, el) in self.elements.iter_mut() {
            while let Some(kind) = el.events.pop_front() {
                out.push((node, kind));
            }
        }
        out
    }

    pub fn take_mse_events(&mut self) -> Vec<String> {
        self.mse_pending.drain(..).collect()
    }

    // ---- MSE -------------------------------------------------------------

    pub fn mse_create(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.mse.insert(
            id,
            MseState {
                id,
                ready_state: "closed",
                duration: f64::NAN,
                attached_to: None,
                sbs: Vec::new(),
                end_of_stream: false,
            },
        );
        id
    }

    pub fn mse_register_url(&mut self, id: u64, url: &str) {
        self.url_to_mse.insert(url.to_string(), id);
    }

    pub fn mse_add_source_buffer(&mut self, ms_id: u64, mime: &str) -> Result<u64, (&'static str, String)> {
        trace(format!("addSourceBuffer ms={ms_id} mime={mime}"));
        if !supported_mime(mime) {
            trace(format!("addSourceBuffer rejected mime={mime}"));
            return Err(("NotSupportedError", format!("Unsupported MIME type: {mime}")));
        }
        let Some(ms) = self.mse.get(&ms_id) else {
            return Err(("InvalidStateError", "Unknown MediaSource".into()));
        };
        if ms.ready_state != "open" {
            return Err(("InvalidStateError", "The MediaSource is not open.".into()));
        }
        let sb_id = self.next_id;
        self.next_id += 1;
        self.sbs.insert(
            sb_id,
            SbState {
                id: sb_id,
                ms_id,
                mime: mime.to_string(),
                demuxer: Fmp4Demuxer::new(),
                updating: false,
                buffered: Vec::new(),
                timestamp_offset: 0.0,
                mode: "segments".into(),
                append_window_start: 0.0,
                append_window_end: f64::INFINITY,
                aborted: false,
            },
        );
        if let Some(ms) = self.mse.get_mut(&ms_id) {
            ms.sbs.push(sb_id);
        }
        Ok(sb_id)
    }

    pub fn sb_append(&mut self, sb_id: u64, bytes: &[u8]) -> Result<(), (&'static str, String)> {
        trace(format!("appendBuffer sb={sb_id} bytes={}", bytes.len()));
        let Some(sb) = self.sbs.get(&sb_id) else {
            return Err(("InvalidStateError", "Unknown SourceBuffer".into()));
        };
        if sb.updating {
            return Err(("InvalidStateError", "The SourceBuffer is updating.".into()));
        }
        let ms_id = sb.ms_id;
        let offset = sb.timestamp_offset;
        let sb = self.sbs.get_mut(&sb_id).unwrap();
        sb.updating = true;
        sb.aborted = false;
        let samples = sb.demuxer.append(bytes);
        let init_changed = sb.demuxer.init_changed;
        if init_changed {
            sb.demuxer.init_changed = false;
        }
        let init = sb.demuxer.init.clone();
        // Buffered ranges from the samples' presentation time.
        let mut ranges: Vec<(f64, f64)> = Vec::new();
        if let Some(init) = &init {
            for s in &samples {
                if let Some(t) = init.track(s.track_id) {
                    let pts = s.pts_secs(t.timescale) + offset;
                    let dur = s.duration_secs(t.timescale);
                    ranges.push((pts, pts + dur));
                }
            }
            if samples.is_empty() && init_changed {
                if let Some(d) = init.duration_secs {
                    if d > 0.0 {
                        // Init segment without media: no buffered range yet.
                        let _ = d;
                    }
                }
            }
        }
        let sb = self.sbs.get_mut(&sb_id).unwrap();
        sb.buffered.extend(ranges.iter().copied());
        merge_ranges(&mut sb.buffered);
        let sb_buffered = sb.buffered.clone();
        sb.updating = false;
        self.mse_pending.push_back(format!("{sb_id}|updateend"));

        let node = self.mse.get(&ms_id).and_then(|ms| ms.attached_to);
        let Some(node) = node else { return Ok(()) };
        let timed = init.as_ref().map(|init| prepare_mse_samples(init, &samples, offset)).unwrap_or_default();
        let mut max_end = 0.0f64;
        for s in &timed {
            max_end = max_end.max(s.pts + s.duration);
        }
        let Some(el) = self.elements.get_mut(&node) else { return Ok(()) };
        if el.mse_id != Some(ms_id) {
            return Ok(());
        }
        if init_changed {
            if let Some(init) = &init {
                // A new init segment can carry different codec parameters
                // (adaptive quality switch). The decoder must then be rebuilt
                // with the new avcC/ESDS, otherwise later samples reference
                // frames the old parameter sets cannot decode (dsRefLost).
                let codec_key = |tracks: &[veyra_media::InitTrack], video: bool| -> Option<(Vec<u8>, usize)> {
                    tracks.iter().find(|t| (t.kind == TrackKind::Video) == video).and_then(|t| match &t.codec {
                        Codec::Avc { avcc, nal_len } => Some((avcc.clone(), *nal_len)),
                        Codec::Aac { asc, .. } => Some((asc.clone(), 0)),
                        _ => None,
                    })
                };
                if codec_key(&el.tracks, true) != codec_key(&init.tracks, true) {
                    el.inited_video = false;
                }
                if codec_key(&el.tracks, false) != codec_key(&init.tracks, false) {
                    el.inited_audio = false;
                }
                el.tracks = init.tracks.clone();
                if let Some(d) = init.duration_secs {
                    if d.is_finite() && d > 0.0 && !el.duration.is_finite() {
                        el.duration = d;
                    }
                }
            }
        }
        el.buffered.extend(ranges.iter().copied());
        merge_ranges(&mut el.buffered);
        if !el.buffered.is_empty() && (!el.duration.is_finite() || el.duration <= 0.0) {
            let end = el.buffered.iter().map(|r| r.1).fold(0.0, f64::max);
            if end > 0.0 {
                el.duration = end;
            }
        }
        let _ = sb_buffered;
        el.samples.extend(timed);
        // Keep samples in presentation order so pushes and seeks are simple.
        if !el.pushed_max.is_finite() {
            el.pushed_max = -1.0;
        }
        self.push_pending_samples(node, false);
        Ok(())
    }

    pub fn sb_abort(&mut self, sb_id: u64) {
        if let Some(sb) = self.sbs.get_mut(&sb_id) {
            sb.demuxer.reset();
            sb.updating = false;
            sb.aborted = true;
        }
        self.mse_pending.push_back(format!("{sb_id}|abort"));
        self.mse_pending.push_back(format!("{sb_id}|updateend"));
    }

    pub fn sb_remove(&mut self, sb_id: u64, start: f64, end: f64) {
        let mut ranges = Vec::new();
        if let Some(sb) = self.sbs.get_mut(&sb_id) {
            sb.buffered.retain_mut(|(s, e)| {
                if *e <= start || *s >= end {
                    true
                } else {
                    if *s < start {
                        ranges.push((*s, start));
                    }
                    if *e > end {
                        ranges.push((end, *e));
                    }
                    false
                }
            });
            sb.buffered.extend(ranges);
            merge_ranges(&mut sb.buffered);
        }
        let ms_id = self.sbs.get(&sb_id).map(|s| s.ms_id);
        if let Some(node) = ms_id.and_then(|m| self.mse.get(&m).and_then(|ms| ms.attached_to)) {
            if let Some(el) = self.elements.get_mut(&node) {
                el.samples.retain(|s| s.pts < start || s.pts >= end);
                let mut all: Vec<(f64, f64)> = Vec::new();
                for id in self.mse.get(&ms_id.unwrap()).map(|m| m.sbs.clone()).unwrap_or_default() {
                    if let Some(sb) = self.sbs.get(&id) {
                        all.extend(sb.buffered.iter().copied());
                    }
                }
                merge_ranges(&mut all);
                el.buffered = all;
            }
        }
        self.mse_pending.push_back(format!("{sb_id}|updateend"));
    }

    pub fn sb_change_type(&mut self, sb_id: u64, mime: &str) -> Result<(), (&'static str, String)> {
        trace(format!("changeType sb={sb_id} mime={mime}"));
        if !supported_mime(mime) {
            return Err(("NotSupportedError", format!("Unsupported MIME type: {mime}")));
        }
        if let Some(sb) = self.sbs.get_mut(&sb_id) {
            if sb.updating {
                return Err(("InvalidStateError", "The SourceBuffer is updating.".into()));
            }
            sb.mime = mime.to_string();
            sb.demuxer.reset();
        }
        Ok(())
    }

    pub fn ms_end_of_stream(&mut self, ms_id: u64, _error: &str) -> Result<(), (&'static str, String)> {
        trace(format!("endOfStream ms={ms_id} error={_error}"));
        let Some(ms) = self.mse.get_mut(&ms_id) else {
            return Err(("InvalidStateError", "Unknown MediaSource".into()));
        };
        if ms.ready_state != "open" {
            return Err(("InvalidStateError", "The MediaSource is not open.".into()));
        }
        ms.ready_state = "ended";
        ms.end_of_stream = true;
        let node = ms.attached_to;
        self.mse_pending.push_back(format!("{ms_id}|sourceended"));
        if let Some(node) = node {
            let dur = {
                let end = self.elements.get(&node).map(|el| {
                    el.buffered.iter().map(|r| r.1).fold(0.0f64, f64::max)
                });
                if let Some(ms) = self.mse.get(&ms_id) {
                    if ms.duration.is_finite() && ms.duration > 0.0 {
                        Some(ms.duration)
                    } else {
                        end
                    }
                } else {
                    end
                }
            };
            if let Some(el) = self.elements.get_mut(&node) {
                if let Some(d) = dur {
                    if d > 0.0 {
                        el.duration = d;
                    }
                }
                if let Some(p) = el.player.as_ref() {
                    p.end_of_stream();
                }
            }
        }
        Ok(())
    }

    /// Refreshes `canvas_images` with the decoded video frame for each
    /// element. Returns true when any frame changed.
    pub fn update_frames(&mut self, canvas_images: &mut HashMap<NodeId, Arc<Image>>) -> bool {
        let mut changed = false;
        let mut remove = Vec::new();
        for (&node, el) in self.elements.iter_mut() {
            if !el.is_video {
                continue;
            }
            let Some(player) = el.player.as_ref() else { continue };
            match player.frame_at(el.current_time) {
                Some(frame) => {
                    let key = (node, player.frame_seq());
                    let fresh = el.last_img_key != Some(key);
                    if fresh {
                        let img = Arc::new(Image::from_rgba(
                            frame.width as usize,
                            frame.height as usize,
                            frame.pixels.clone(),
                        ));
                        el.last_img_key = Some(key);
                        canvas_images.insert(node, img);
                        changed = true;
                    }
                }
                None => {
                    if el.last_img_key.take().is_some() {
                        remove.push(node);
                    }
                }
            }
        }
        for n in remove {
            if canvas_images.remove(&n).is_some() {
                changed = true;
            }
        }
        if changed {
            self.frame_dirty = false;
        }
        changed
    }
}

fn prepare_samples(init: &InitSegment, samples: &[veyra_media::Sample], bytes: &[u8]) -> Vec<StoredSample> {
    let mut out = Vec::with_capacity(samples.len());
    for s in samples {
        let Some(t) = init.track(s.track_id) else { continue };
        if t.kind == TrackKind::Other {
            continue;
        }
        let data = s.data.bytes(bytes);
        if data.is_empty() {
            continue;
        }
        out.push(StoredSample {
            track_id: s.track_id,
            is_video: t.kind == TrackKind::Video,
            pts: s.pts_secs(t.timescale),
            duration: s.duration_secs(t.timescale),
            keyframe: s.keyframe,
            data: Arc::new(data.to_vec()),
        });
    }
    out
}

fn prepare_mse_samples(init: &InitSegment, samples: &[veyra_media::Sample], offset: f64) -> Vec<StoredSample> {
    let mut out = Vec::with_capacity(samples.len());
    for s in samples {
        let Some(t) = init.track(s.track_id) else { continue };
        if t.kind == TrackKind::Other {
            continue;
        }
        let data = match &s.data {
            SampleData::Owned(v) => v.clone(),
            SampleData::Range(_, _) => Vec::new(),
        };
        if data.is_empty() {
            continue;
        }
        out.push(StoredSample {
            track_id: s.track_id,
            is_video: t.kind == TrackKind::Video,
            pts: s.pts_secs(t.timescale) + offset,
            duration: s.duration_secs(t.timescale),
            keyframe: s.keyframe,
            data: Arc::new(data),
        });
    }
    out
}
