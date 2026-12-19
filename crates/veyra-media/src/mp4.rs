//! ISO BMFF (MP4) demuxing: progressive files and fragmented MP4 streams as
//! fed to a MediaSource SourceBuffer.
//!
//! Only what playback needs is parsed: movie and track headers, the sample
//! table of a progressive file, and `moof`/`trun` fragments. H.264 (`avc1`)
//! and AAC in `mp4a` are understood; other codecs are reported by name so the
//! engine can reject them with a clear error.

use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackKind {
    Video,
    Audio,
    Other,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Codec {
    /// `avcC` payload (SPS/PPS), plus the NAL length field size in bytes.
    Avc { avcc: Vec<u8>, nal_len: usize },
    /// Raw AudioSpecificConfig from the `esds` DecoderSpecificInfo.
    Aac { asc: Vec<u8> },
    Other(String),
}

impl Codec {
    pub fn mime(&self) -> &'static str {
        match self {
            Codec::Avc { .. } => "video/mp4; codecs=\"avc1\"",
            Codec::Aac { .. } => "audio/mp4; codecs=\"mp4a.40.2\"",
            Codec::Other(_) => "",
        }
    }
}

#[derive(Clone, Debug)]
pub struct InitTrack {
    pub id: u32,
    pub kind: TrackKind,
    pub codec: Codec,
    pub timescale: u32,
    /// Track duration in timescale units, when the header declares one.
    pub duration_ticks: u64,
    pub width: u16,
    pub height: u16,
    pub sample_rate: u32,
    pub channels: u16,
    /// 'vide' / 'soun' handler type.
    pub handler: [u8; 4],
}

#[derive(Clone, Debug, Default)]
pub struct InitSegment {
    pub tracks: Vec<InitTrack>,
    pub duration_secs: Option<f64>,
    pub movie_timescale: u32,
    /// Defaults from `mvex/trex`, keyed by track id.
    pub trex: HashMap<u32, Trex>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Trex {
    pub default_duration: u32,
    pub default_size: u32,
    pub default_flags: u32,
}

impl InitSegment {
    pub fn track(&self, id: u32) -> Option<&InitTrack> {
        self.tracks.iter().find(|t| t.id == id)
    }

    pub fn video(&self) -> Option<&InitTrack> {
        self.tracks.iter().find(|t| t.kind == TrackKind::Video)
    }

    pub fn audio(&self) -> Option<&InitTrack> {
        self.tracks.iter().find(|t| t.kind == TrackKind::Audio)
    }
}

/// Sample payload either owned (fragmented segments) or a byte range in a
/// loaded progressive file.
#[derive(Clone, Debug)]
pub enum SampleData {
    Owned(Vec<u8>),
    Range(usize, usize),
}

impl SampleData {
    pub fn len(&self) -> usize {
        match self {
            SampleData::Owned(v) => v.len(),
            SampleData::Range(a, b) => b.saturating_sub(*a),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn bytes<'a>(&'a self, file: &'a [u8]) -> &'a [u8] {
        match self {
            SampleData::Owned(v) => v,
            SampleData::Range(s, e) => file.get(*s..*e).unwrap_or(&[]),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Sample {
    pub track_id: u32,
    /// Decode and presentation time in track timescale units.
    pub dts: i64,
    pub pts: i64,
    pub duration: u32,
    pub keyframe: bool,
    pub data: SampleData,
}

impl Sample {
    pub fn pts_secs(&self, timescale: u32) -> f64 {
        self.pts as f64 / timescale.max(1) as f64
    }
    pub fn dts_secs(&self, timescale: u32) -> f64 {
        self.dts as f64 / timescale.max(1) as f64
    }
    pub fn duration_secs(&self, timescale: u32) -> f64 {
        self.duration as f64 / timescale.max(1) as f64
    }
}

fn be16(d: &[u8], o: usize) -> u16 {
    if o + 2 > d.len() {
        return 0;
    }
    u16::from_be_bytes([d[o], d[o + 1]])
}
fn be32(d: &[u8], o: usize) -> u32 {
    if o + 4 > d.len() {
        return 0;
    }
    u32::from_be_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]])
}
fn be64(d: &[u8], o: usize) -> u64 {
    if o + 8 > d.len() {
        return 0;
    }
    let mut b = [0u8; 8];
    b.copy_from_slice(&d[o..o + 8]);
    u64::from_be_bytes(b)
}
fn tag(d: &[u8], o: usize) -> [u8; 4] {
    if o + 4 > d.len() {
        return *b"????";
    }
    [d[o], d[o + 1], d[o + 2], d[o + 3]]
}

/// Walks the boxes in `d`, calling `f(fourcc, body_start, box_end)`. Offsets
/// are relative to `d`.
fn each_box(d: &[u8], mut f: impl FnMut([u8; 4], usize, usize)) {
    let mut pos = 0usize;
    while pos + 8 <= d.len() {
        let mut size = be32(d, pos) as usize;
        let kind = tag(d, pos + 4);
        let mut header = 8usize;
        if size == 1 {
            size = be64(d, pos + 8) as usize;
            header = 16;
        } else if size == 0 {
            size = d.len() - pos;
        }
        if size < header || pos + size > d.len() {
            break;
        }
        f(kind, pos + header, pos + size);
        pos += size;
    }
}

fn read_var_len(d: &[u8], pos: &mut usize) -> Option<usize> {
    let mut len = 0usize;
    for _ in 0..4 {
        let b = *d.get(*pos)?;
        *pos += 1;
        len = (len << 7) | (b & 0x7f) as usize;
        if b & 0x80 == 0 {
            break;
        }
    }
    Some(len)
}

fn parse_avcc(d: &[u8]) -> Option<(Vec<u8>, usize)> {
    if d.len() < 7 {
        return None;
    }
    let nal_len = ((d[4] & 3) + 1) as usize;
    Some((d.to_vec(), nal_len.clamp(1, 4)))
}

fn parse_esds_asc(d: &[u8]) -> Option<Vec<u8>> {
    let mut pos = 4usize; // version + flags
    while pos < d.len() {
        let tag = d[pos];
        pos += 1;
        let len = read_var_len(d, &mut pos)?;
        let end = (pos + len).min(d.len());
        if tag == 0x03 {
            // ES_Descriptor: ES_ID (2) and flags (1), then nested descriptors.
            let mut p = pos + 3;
            if d.get(pos + 2).copied().unwrap_or(0) & 0x80 != 0 {
                p += 2;
            }
            if d.get(pos + 2).copied().unwrap_or(0) & 0x40 != 0 {
                let ulen = d.get(p).copied().unwrap_or(0) as usize;
                p += 1 + ulen;
            }
            if d.get(pos + 2).copied().unwrap_or(0) & 0x20 != 0 {
                p += 2;
            }
            return parse_esds_inner(d, p, end);
        }
        pos = end;
    }
    None
}

fn parse_esds_inner(d: &[u8], mut pos: usize, end: usize) -> Option<Vec<u8>> {
    while pos < end {
        let tag = d[pos];
        pos += 1;
        let len = read_var_len(d, &mut pos)?;
        let dend = (pos + len).min(end);
        if tag == 0x04 {
            // DecoderConfigDescriptor: objectType, streamType, bufferSize (3),
            // maxBitrate (4), avgBitrate (4).
            let p = pos + 13;
            return parse_esds_inner(d, p, dend);
        }
        if tag == 0x05 {
            return Some(d[pos..dend].to_vec());
        }
        pos = dend;
    }
    None
}

fn parse_stsd(d: &[u8], body: usize) -> Option<(u16, u16, [u8; 4], Codec, u32, u16)> {
    let mut pos = body + 4 + 4; // version/flags + entry count
    let end = d.len();
    if pos + 8 > end {
        return None;
    }
    let size = be32(d, pos) as usize;
    let format = tag(d, pos + 4);
    let entry_end = (pos + size.max(8)).min(end);
    let is_video = format == *b"avc1" || format == *b"avc3" || format == *b"hvc1" || format == *b"hev1" || format == *b"vp09";
    let is_audio = format == *b"mp4a" || format == *b"Opus" || format == *b"opus";
    let mut width = 0u16;
    let mut height = 0u16;
    let mut sample_rate = 0u32;
    let mut channels = 0u16;
    let mut codec = Codec::Other(format.iter().map(|&b| b as char).collect());
    if is_video {
        // VisualSampleEntry: 78-byte header before child boxes.
        width = be16(d, pos + 8 + 24);
        height = be16(d, pos + 8 + 26);
        let child_start = pos + 8 + 78;
        if child_start < entry_end {
            each_box(&d[child_start..entry_end], |kind, b, e| {
                if kind == *b"avcC" {
                    let inner = &d[child_start + b..child_start + e];
                    if let Some((avcc, nal_len)) = parse_avcc(inner) {
                        codec = Codec::Avc { avcc, nal_len };
                    }
                }
            });
        }
    } else if is_audio {
        // AudioSampleEntry: 28-byte header before child boxes.
        channels = be16(d, pos + 8 + 16);
        sample_rate = be32(d, pos + 8 + 24) >> 16;
        let child_start = pos + 8 + 28;
        if child_start < entry_end {
            each_box(&d[child_start..entry_end], |kind, b, e| {
                if kind == *b"esds" {
                    if let Some(asc) = parse_esds_asc(&d[child_start + b..child_start + e]) {
                        codec = Codec::Aac { asc };
                    }
                } else if kind == *b"dOps" {
                    codec = Codec::Other("opus".into());
                }
            });
        }
        if format == *b"Opus" || format == *b"opus" {
            codec = Codec::Other("opus".into());
        }
    }
    pos += size.max(8);
    let _ = pos;
    Some((width, height, format, codec, sample_rate, channels))
}

fn parse_trak(d: &[u8], body: usize, end: usize) -> Option<InitTrack> {
    let mut id = 0u32;
    let mut timescale = 0u32;
    let mut duration = 0u64;
    let mut width = 0u16;
    let mut height = 0u16;
    let mut handler = [0u8; 4];
    let mut kind = TrackKind::Other;
    let mut codec = Codec::Other(String::new());
    let mut sample_rate = 0u32;
    let mut channels = 0u16;
    let trak = &d[body..end];
    each_box(trak, |k, b, e| match &k {
        b"tkhd" => {
            let v = trak.get(b).copied().unwrap_or(0);
            if v == 1 {
                id = be32(trak, b + 4 + 16);
                width = (be32(trak, b + 4 + 76) >> 16) as u16;
                height = (be32(trak, b + 4 + 80) >> 16) as u16;
            } else {
                id = be32(trak, b + 4 + 8);
                width = (be32(trak, b + 4 + 72) >> 16) as u16;
                height = (be32(trak, b + 4 + 76) >> 16) as u16;
            }
            let _ = e;
        }
        b"mdia" => {
            each_box(&trak[b..e], |mk, mb, me| match &mk {
                b"mdhd" => {
                    let v = trak.get(b + mb).copied().unwrap_or(0);
                    if v == 1 {
                        timescale = be32(trak, b + mb + 4 + 16);
                        duration = be64(trak, b + mb + 4 + 20);
                    } else {
                        timescale = be32(trak, b + mb + 4 + 8);
                        duration = be32(trak, b + mb + 4 + 12) as u64;
                    }
                }
                b"hdlr" => {
                    let p = b + mb + 4 + 4;
                    if p + 4 <= b + me {
                        handler = tag(trak, p);
                        kind = match &handler {
                            b"vide" => TrackKind::Video,
                            b"soun" => TrackKind::Audio,
                            _ => TrackKind::Other,
                        };
                    }
                }
                b"minf" => {
                    each_box(&trak[b + mb..b + me], |nk, nb, ne| {
                        if &nk == b"stbl" {
                            each_box(&trak[b + mb + nb..b + mb + ne], |sk, sb, se| {
                                if &sk == b"stsd" {
                                    if let Some((w, h, _fmt, c, sr, ch)) =
                                        parse_stsd(&trak[b + mb + nb..b + mb + nb + se], sb)
                                    {
                                        if w > 0 && h > 0 {
                                            width = w;
                                            height = h;
                                        }
                                        codec = c;
                                        sample_rate = sr;
                                        channels = ch;
                                    }
                                }
                            });
                        }
                    });
                }
                _ => {}
            });
        }
        _ => {}
    });
    if id == 0 && handler == [0; 4] {
        return None;
    }
    Some(InitTrack {
        id,
        kind,
        codec,
        timescale: timescale.max(1),
        duration_ticks: duration,
        width,
        height,
        sample_rate,
        channels,
        handler,
    })
}

fn parse_mvhd(d: &[u8], body: usize) -> (u32, Option<f64>) {
    let v = d.get(body).copied().unwrap_or(0);
    if v == 1 {
        let ts = be32(d, body + 4 + 16);
        let dur = be64(d, body + 4 + 20);
        (ts, if ts > 0 && dur > 0 && dur != u64::MAX { Some(dur as f64 / ts as f64) } else { None })
    } else {
        let ts = be32(d, body + 4 + 8);
        let dur = be32(d, body + 4 + 12) as u64;
        (ts, if ts > 0 && dur > 0 && dur != u32::MAX as u64 { Some(dur as f64 / ts as f64) } else { None })
    }
}

fn parse_trex(d: &[u8], body: usize) -> (u32, Trex) {
    (
        be32(d, body + 4),
        Trex {
            default_duration: be32(d, body + 12),
            default_size: be32(d, body + 16),
            default_flags: be32(d, body + 20),
        },
    )
}

/// Parses a `moov` box (or a whole file that starts with one) into an init
/// segment.
pub fn parse_moov(d: &[u8]) -> InitSegment {
    // Locate the moov box: either `d` starts with it or with an ftyp before it.
    let mut moov: Option<(usize, usize)> = None;
    if d.len() >= 8 && tag(d, 4) == *b"moov" {
        let mut size = be32(d, 0) as usize;
        let mut header = 8usize;
        if size == 1 {
            size = be64(d, 8) as usize;
            header = 16;
        } else if size == 0 {
            size = d.len();
        }
        moov = Some((header, size.min(d.len())));
    } else {
        each_box(d, |k, b, e| {
            if &k == b"moov" && moov.is_none() {
                moov = Some((b, e));
            }
        });
    }
    let Some((body, end)) = moov else {
        return InitSegment::default();
    };
    let moov_d = &d[body..end];
    let mut init = InitSegment { movie_timescale: 0, ..Default::default() };
    each_box(moov_d, |k, b, e| match &k {
        b"mvhd" => {
            let (ts, dur) = parse_mvhd(moov_d, b);
            init.movie_timescale = ts;
            init.duration_secs = dur;
        }
        b"trak" => {
            if let Some(t) = parse_trak(moov_d, b, e) {
                init.tracks.push(t);
            }
        }
        b"mvex" => {
            each_box(&moov_d[b..e], |mk, mb, _| {
                if &mk == b"trex" {
                    let (id, t) = parse_trex(&moov_d[b..e], mb);
                    init.trex.insert(id, t);
                }
            });
        }
        _ => {}
    });
    init
}

/// Reads the initialization segment from an appended chunk: looks for `ftyp`
/// followed by `moov` (and optionally `styp`/`sidx`).
pub fn parse_init_from_chunk(data: &[u8]) -> Option<InitSegment> {
    let mut found = None;
    each_box(data, |k, b, e| {
        if &k == b"moov" && found.is_none() {
            let seg = parse_moov(&data[..e]);
            let _ = b;
            found = Some(seg);
        }
    });
    found
}

// ---------------------------------------------------------------------------
// Progressive files
// ---------------------------------------------------------------------------

struct Stbl {
    stts: Vec<(u32, u32)>,
    ctts: Vec<(u32, i32)>,
    stsc: Vec<(u32, u32, u32)>,
    stsz: Vec<u32>,
    uniform_size: u32,
    stco: Vec<u64>,
    stss: Option<Vec<u32>>,
}

fn parse_stbl(trak: &[u8]) -> Stbl {
    let mut t = Stbl {
        stts: Vec::new(),
        ctts: Vec::new(),
        stsc: Vec::new(),
        stsz: Vec::new(),
        uniform_size: 0,
        stco: Vec::new(),
        stss: None,
    };
    each_box(trak, |k, b, e| match &k {
        b"stts" => {
            let n = be32(trak, b + 4) as usize;
            for i in 0..n {
                let p = b + 8 + i * 8;
                if p + 8 <= e {
                    t.stts.push((be32(trak, p), be32(trak, p + 4)));
                }
            }
        }
        b"ctts" => {
            let n = be32(trak, b + 4) as usize;
            for i in 0..n {
                let p = b + 8 + i * 8;
                if p + 8 <= e {
                    t.ctts.push((be32(trak, p), be32(trak, p + 4) as i32));
                }
            }
        }
        b"stsc" => {
            let n = be32(trak, b + 4) as usize;
            for i in 0..n {
                let p = b + 8 + i * 12;
                if p + 12 <= e {
                    t.stsc.push((be32(trak, p), be32(trak, p + 4), be32(trak, p + 8)));
                }
            }
        }
        b"stsz" => {
            t.uniform_size = be32(trak, b + 4);
            let n = be32(trak, b + 8) as usize;
            if t.uniform_size == 0 {
                for i in 0..n {
                    let p = b + 12 + i * 4;
                    if p + 4 <= e {
                        t.stsz.push(be32(trak, p));
                    }
                }
            } else {
                t.stsz = vec![t.uniform_size; n];
            }
        }
        b"stco" => {
            let n = be32(trak, b + 4) as usize;
            for i in 0..n {
                let p = b + 8 + i * 4;
                if p + 4 <= e {
                    t.stco.push(be32(trak, p) as u64);
                }
            }
        }
        b"co64" => {
            let n = be32(trak, b + 4) as usize;
            for i in 0..n {
                let p = b + 8 + i * 8;
                if p + 8 <= e {
                    t.stco.push(be64(trak, p));
                }
            }
        }
        b"stss" => {
            let n = be32(trak, b + 4) as usize;
            let mut v = Vec::with_capacity(n);
            for i in 0..n {
                let p = b + 8 + i * 4;
                if p + 4 <= e {
                    v.push(be32(trak, p));
                }
            }
            t.stss = Some(v);
        }
        _ => {}
    });
    t
}

fn build_samples(track_id: u32, s: &Stbl) -> Vec<Sample> {
    let sample_count = s.stsz.len();
    if sample_count == 0 || s.stco.is_empty() {
        return Vec::new();
    }
    let mut offsets = Vec::with_capacity(sample_count);
    let mut idx = 0usize;
    for (ci, &chunk_off) in s.stco.iter().enumerate() {
        let chunk_no = ci as u32 + 1;
        // Find the stsc entry covering this chunk.
        let mut per_chunk = 0u32;
        for (j, &(first, count, _)) in s.stsc.iter().enumerate() {
            let next = s.stsc.get(j + 1).map(|x| x.0).unwrap_or(u32::MAX);
            if chunk_no >= first && chunk_no < next {
                per_chunk = count;
                break;
            }
        }
        let mut off = chunk_off;
        for _ in 0..per_chunk {
            if idx >= sample_count {
                break;
            }
            offsets.push(off);
            off += s.stsz[idx] as u64;
            idx += 1;
        }
        if idx >= sample_count {
            break;
        }
    }
    let sync: Option<std::collections::HashSet<u32>> =
        s.stss.as_ref().map(|v| v.iter().copied().collect());
    // Expand stts.
    let mut dts_ticks: Vec<i64> = Vec::with_capacity(idx);
    let mut durs: Vec<u32> = Vec::with_capacity(idx);
    let mut t = 0i64;
    'outer: for &(count, delta) in &s.stts {
        for _ in 0..count {
            if dts_ticks.len() >= idx {
                break 'outer;
            }
            dts_ticks.push(t);
            durs.push(delta);
            t += delta as i64;
        }
    }
    while dts_ticks.len() < idx {
        dts_ticks.push(t);
        durs.push(1);
        t += 1;
    }
    // Expand ctts.
    let mut cto: Vec<i64> = Vec::with_capacity(idx);
    for &(count, delta) in &s.ctts {
        for _ in 0..count {
            if cto.len() >= idx {
                break;
            }
            cto.push(delta as i64);
        }
    }
    while cto.len() < idx {
        cto.push(0);
    }
    let mut out = Vec::with_capacity(idx);
    for i in 0..idx {
        let n = i as u32 + 1;
        let keyframe = match &sync {
            Some(set) => set.contains(&n),
            None => true,
        };
        let start = offsets[i] as usize;
        let size = s.stsz[i] as usize;
        out.push(Sample {
            track_id,
            dts: dts_ticks[i],
            pts: dts_ticks[i] + cto[i],
            duration: durs[i],
            keyframe,
            data: SampleData::Range(start, start + size),
        });
    }
    out
}

/// Demuxes a progressive MP4 file (one with `moov` sample tables). Returns the
/// init segment and per-track samples whose data are byte ranges into `file`.
pub fn parse_progressive(file: &[u8]) -> Result<(InitSegment, Vec<Sample>), String> {
    let mut init = None;
    each_box(file, |k, b, e| {
        if &k == b"moov" && init.is_none() {
            init = Some((b, e));
        }
    });
    let (mb, me) = init.ok_or_else(|| "no moov box".to_string())?;
    let init = parse_moov(&file[..me]);
    if init.tracks.is_empty() {
        return Err("moov has no tracks".into());
    }
    // Second pass: find each trak's stbl and build samples.
    let mut samples = Vec::new();
    let trak_slice = &file[mb..me];
    each_box(trak_slice, |k, b, e| {
        if &k != b"trak" {
            return;
        }
        let trak = &trak_slice[b..e];
        let mut track_id = 0u32;
        let mut stbl: Option<(usize, usize)> = None;
        each_box(trak, |k2, b2, e2| match &k2 {
            b"tkhd" => {
                let v = trak.get(b2).copied().unwrap_or(0);
                track_id = if v == 1 { be32(trak, b2 + 4 + 16) } else { be32(trak, b2 + 4 + 8) };
            }
            b"mdia" => {
                each_box(&trak[b2..e2], |k3, b3, e3| {
                    if &k3 == b"minf" {
                        each_box(&trak[b2 + b3..b2 + e3], |k4, b4, e4| {
                            if &k4 == b"stbl" {
                                stbl = Some((b2 + b3 + b4, b2 + b3 + e4));
                            }
                        });
                    }
                });
            }
            _ => {}
        });
        if let Some((sb, se)) = stbl {
            let s = parse_stbl(&trak[sb..se]);
            samples.extend(build_samples(track_id, &s));
        }
    });
    Ok((init, samples))
}

// ---------------------------------------------------------------------------
// Fragmented MP4 (MSE appendBuffer)
// ---------------------------------------------------------------------------

/// Incremental fMP4 demuxer: feed it appended chunks, it emits complete
/// samples as boxes arrive. Handles `ftyp`/`styp`/`moov`/`sidx`/`moof`/`mdat`
/// boxes, including boxes split across appends.
pub struct Fmp4Demuxer {
    buf: Vec<u8>,
    /// Global stream offset of `buf[0]`, so trun data offsets stay absolute.
    buf_offset: u64,
    pub init: Option<InitSegment>,
    /// Pending samples from a `moof` waiting for their `mdat` bytes.
    pending: Vec<PendingSample>,
    trex: HashMap<u32, Trex>,
    pub init_changed: bool,
}

struct PendingSample {
    track_id: u32,
    /// Global byte offset of the sample payload.
    offset: u64,
    size: usize,
    dts: i64,
    pts: i64,
    duration: u32,
    keyframe: bool,
}

impl Default for Fmp4Demuxer {
    fn default() -> Self {
        Self::new()
    }
}

impl Fmp4Demuxer {
    pub fn new() -> Self {
        Fmp4Demuxer {
            buf: Vec::new(),
            buf_offset: 0,
            init: None,
            pending: Vec::new(),
            trex: HashMap::new(),
            init_changed: false,
        }
    }

    pub fn reset(&mut self) {
        self.buf.clear();
        self.buf_offset = 0;
        self.pending.clear();
        self.init = None;
        self.trex.clear();
        self.init_changed = false;
    }

    pub fn has_init(&self) -> bool {
        self.init.is_some()
    }

    /// Appends bytes and returns every sample that is now complete.
    pub fn append(&mut self, data: &[u8]) -> Vec<Sample> {
        self.buf.extend_from_slice(data);
        let mut out = Vec::new();
        let mut pos = 0usize;
        loop {
            if self.buf.len() - pos < 8 {
                break;
            }
            let mut size = be32(&self.buf, pos) as u64;
            let kind = tag(&self.buf, pos + 4);
            let mut header = 8usize;
            if size == 1 {
                if self.buf.len() - pos < 16 {
                    break;
                }
                size = be64(&self.buf, pos + 8);
                header = 16;
            } else if size == 0 {
                // Extends to the end of the appended bytes; wait for more is
                // not useful for a live MSE stream, take what is here.
                size = (self.buf.len() - pos) as u64;
            }
            if size < header as u64 {
                // Corrupt box: drop what we have and hope the next append is a
                // clean segment (MSE abort/reinit path).
                pos = self.buf.len();
                break;
            }
            if ((self.buf.len() - pos) as u64) < size {
                break;
            }
            let body = pos + header;
            let end = pos + size as usize;
            let global = self.buf_offset + pos as u64;
            match &kind {
                b"moov" => {
                    let init = parse_moov(&self.buf[..end]);
                    self.trex = init.trex.clone();
                    self.init = Some(init);
                    self.init_changed = true;
                }
                b"moof" => {
                    let Fmp4Demuxer { buf, trex, pending, .. } = self;
                    parse_moof(buf, body, end, global, trex, pending);
                }
                b"mdat" => {
                    let payload_global = global + header as u64;
                    let payload_end = global + size;
                    let base = body as isize;
                    let mut remaining = Vec::new();
                    let _ = base;
                    for p in self.pending.drain(..) {
                        let s_end = p.offset + p.size as u64;
                        if p.offset >= payload_global && s_end <= payload_end {
                            let local = (p.offset - self.buf_offset) as usize;
                            let bytes = self.buf.get(local..local + p.size).unwrap_or(&[]).to_vec();
                            out.push(Sample {
                                track_id: p.track_id,
                                dts: p.dts,
                                pts: p.pts,
                                duration: p.duration,
                                keyframe: p.keyframe,
                                data: SampleData::Owned(bytes),
                            });
                        } else {
                            // A later mdat, or data split across appends.
                            remaining.push(p);
                        }
                    }
                    self.pending = remaining;
                }
                _ => {}
            }
            pos = end;
        }
        if pos > 0 {
            self.buf.drain(..pos);
            self.buf_offset += pos as u64;
        }
        // A sample whose bytes were already dropped (corrupt stream) cannot be
        // emitted; drop only those, keep samples still waiting for their mdat.
        let keep_from = self.buf_offset;
        self.pending.retain(|p| p.offset + p.size as u64 > keep_from);
        out
    }

}

fn parse_moof(
    buf: &[u8],
    body: usize,
    end: usize,
    moof_global: u64,
    trex: &HashMap<u32, Trex>,
    pending: &mut Vec<PendingSample>,
) {
    let slice = &buf[..end];
    each_box(&slice[body..end], |k, b, e| {
        if &k == b"traf" {
            parse_traf(&slice[body + b..body + e], moof_global, trex, pending);
        }
    });
}

fn parse_traf(
    traf: &[u8],
    moof_global: u64,
    trex_map: &HashMap<u32, Trex>,
    pending: &mut Vec<PendingSample>,
) {
    let mut track_id = 0u32;
    let mut base_data_offset = moof_global;
    let mut default_duration = 0u32;
    let mut default_size = 0u32;
    let mut default_flags = 0u32;
    let mut default_base_is_moof = false;
    let mut tfdt: Option<i64> = None;
    let mut truns: Vec<(usize, usize)> = Vec::new();
    each_box(traf, |k, b, e| match &k {
        b"tfhd" => {
            let flags = be32(traf, b) & 0x00ff_ffff;
            track_id = be32(traf, b + 4);
            let mut p = b + 8;
            if flags & 0x000001 != 0 {
                base_data_offset = be64(traf, p);
                p += 8;
            }
            if flags & 0x000002 != 0 {
                p += 4;
            }
            if flags & 0x000008 != 0 {
                default_duration = be32(traf, p);
                p += 4;
            }
            if flags & 0x000010 != 0 {
                default_size = be32(traf, p);
                p += 4;
            }
            if flags & 0x000020 != 0 {
                default_flags = be32(traf, p);
            }
            if flags & 0x020000 != 0 {
                default_base_is_moof = true;
            }
        }
        b"tfdt" => {
            let v = traf.get(b).copied().unwrap_or(0);
            tfdt = Some(if v == 1 { be64(traf, b + 4) as i64 } else { be32(traf, b + 4) as i64 });
        }
        b"trun" => truns.push((b, e)),
        _ => {}
    });
    if track_id == 0 {
        return;
    }
    if default_base_is_moof {
        base_data_offset = moof_global;
    }
    let _ = default_flags;
    let trex = trex_map.get(&track_id).copied().unwrap_or_default();
    let mut dts = tfdt.unwrap_or(0);
    for (b, e) in truns {
        let flags = be32(traf, b) & 0x00ff_ffff;
        let count = be32(traf, b + 4) as usize;
        let mut p = b + 8;
        let mut data_offset = 0i64;
        if flags & 0x000001 != 0 {
            data_offset = be32(traf, p) as i32 as i64;
            p += 4;
        }
        let mut first_flags = 0u32;
        if flags & 0x000004 != 0 {
            first_flags = be32(traf, p);
            p += 4;
        }
        let mut cursor: u64 = ((base_data_offset as i64) + data_offset) as u64;
        for i in 0..count {
            let duration = if flags & 0x000100 != 0 {
                let v = be32(traf, p);
                p += 4;
                v
            } else {
                trex.default_duration.max(default_duration)
            };
            let size = if flags & 0x000200 != 0 {
                let v = be32(traf, p);
                p += 4;
                v
            } else {
                trex.default_size.max(default_size)
            };
            let sflags = if flags & 0x000400 != 0 {
                let v = be32(traf, p);
                p += 4;
                v
            } else if i == 0 && flags & 0x000004 != 0 {
                first_flags
            } else {
                trex.default_flags
            };
            let cto = if flags & 0x000800 != 0 {
                let v = be32(traf, p);
                p += 4;
                v as i32 as i64
            } else {
                0
            };
            if p > e {
                break;
            }
            // Sample flags: sample_depends_on (bits 25-24) == 2 means
            // "does not depend on others", i.e. a sync sample.
            let depends = (sflags >> 24) & 3;
            let is_non_sync = sflags & 0x0001_0000 != 0;
            let keyframe = depends != 1 && !is_non_sync;
            pending.push(PendingSample {
                track_id,
                offset: cursor,
                size: size as usize,
                dts,
                pts: dts + cto,
                duration: duration.max(1),
                keyframe,
            });
            cursor += size as u64;
            dts += duration.max(1) as i64;
        }
    }
}

/// Whether `MediaSource.isTypeSupported` accepts this MIME type.
pub fn supported_mime(mime: &str) -> bool {
    let lower = mime.trim().to_ascii_lowercase();
    if !(lower.starts_with("video/mp4") || lower.starts_with("audio/mp4")) {
        return false;
    }
    if !lower.contains("codecs=") {
        return true;
    }
    let mut video_ok = true;
    let mut audio_ok = true;
    let mut saw_any = false;
    for part in lower.split('"').nth(1).unwrap_or("").split(',') {
        let c = part.trim();
        if c.is_empty() {
            continue;
        }
        saw_any = true;
        if c.starts_with("avc1") {
            video_ok = true;
        } else if c.starts_with("mp4a") {
            audio_ok = true;
        } else {
            // hvc1/hev1/vp09/av01/opus/flac are not decoded here.
            return false;
        }
    }
    saw_any && video_ok && audio_ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mime_support_is_limited_to_avc_and_aac() {
        assert!(supported_mime("video/mp4; codecs=\"avc1.64001f,mp4a.40.2\""));
        assert!(supported_mime("video/mp4"));
        assert!(supported_mime("audio/mp4; codecs=\"mp4a.40.2\""));
        assert!(!supported_mime("video/webm; codecs=\"vp9,opus\""));
        assert!(!supported_mime("video/mp4; codecs=\"hvc1.1.6.L93.B0\""));
        assert!(!supported_mime("video/mp4; codecs=\"av01.0.04M.08\""));
    }
}
