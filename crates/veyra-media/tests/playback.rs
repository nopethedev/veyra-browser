use veyra_media::{Codec, Fmp4Demuxer, MediaPlayer, TrackKind, parse_progressive};

const CLIP: &[u8] = include_bytes!("../../../tests/fixtures/media/clip.mp4");
const CLIP_FRAG: &[u8] = include_bytes!("../../../tests/fixtures/media/clip_frag.mp4");

fn wait_frames(p: &MediaPlayer, want: u64) -> u64 {
    for _ in 0..400 {
        let (frames, _, _) = p.stats();
        if frames >= want {
            return frames;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    p.stats().0
}

#[test]
fn progressive_mp4_demuxes_and_decodes() {
    let (init, samples) = parse_progressive(CLIP).expect("parse progressive");
    let v = init.video().expect("video track");
    let a = init.audio().expect("audio track");
    assert_eq!(v.kind, TrackKind::Video);
    assert_eq!((v.width, v.height), (160, 120));
    assert!(matches!(v.codec, Codec::Avc { .. }));
    assert!(matches!(a.codec, Codec::Aac { .. }));
    assert!(init.duration_secs.unwrap_or(0.0) > 1.5);
    let vs: Vec<_> = samples.iter().filter(|s| s.track_id == v.id).collect();
    let as_: Vec<_> = samples.iter().filter(|s| s.track_id == a.id).collect();
    assert!(vs.len() >= 20, "video samples {}", vs.len());
    assert!(as_.len() >= 30, "audio samples {}", as_.len());

    let mut p = MediaPlayer::new();
    if let Codec::Avc { avcc, nal_len } = &v.codec {
        p.push_init_video(avcc.clone(), *nal_len);
    }
    if let Codec::Aac { asc } = &a.codec {
        p.push_init_audio(asc.clone(), a.sample_rate, a.channels);
    }
    let epoch = p.epoch();
    for s in &samples {
        let bytes = s.data.bytes(CLIP).to_vec();
        if s.track_id == v.id {
            p.push_video(epoch, s.pts_secs(v.timescale), s.keyframe, bytes);
        } else if s.track_id == a.id {
            p.push_audio(epoch, bytes);
        }
    }
    p.end_of_stream();
    let frames = wait_frames(&p, 10);
    assert!(frames >= 10, "decoded {frames} frames, errors {:?}", p.errors());
    std::thread::sleep(std::time::Duration::from_millis(120));
    let (_, aframes, asamples) = p.stats();
    assert!(aframes > 0, "no audio decoded: {:?}", p.errors());
    assert!(asamples > 1000, "audio samples {asamples}");
    let f = p.frame_at(0.5).expect("frame at 0.5s");
    assert_eq!((f.width, f.height), (160, 120));
    assert_eq!(f.pixels.len(), 160 * 120 * 4);
    // Test pattern has more than one colour.
    let first = &f.pixels[0..4];
    assert!(f.pixels.chunks(4).any(|px| px != first), "frame is blank");
    let f2 = p.frame_at(1.0).expect("frame at 1.0s");
    assert!(f2.pixels != f.pixels, "frame did not change over time");
    assert!(p.errors().is_empty() || p.errors().iter().all(|e| e.contains("aac decode")), "{:?}", p.errors());
    assert!(p.video_size() == Some((160, 120)));
}

#[test]
fn fragmented_mp4_across_split_appends() {
    let mut d = Fmp4Demuxer::new();
    let mut samples = Vec::new();
    // Feed in small chunks so boxes and moof/mdat pairs cross append borders.
    for chunk in CLIP_FRAG.chunks(97) {
        samples.extend(d.append(chunk));
    }
    let init = d.init.as_ref().expect("init parsed");
    let v = init.video().expect("video");
    let a = init.audio().expect("audio");
    let vs = samples.iter().filter(|s| s.track_id == v.id).count();
    let as_ = samples.iter().filter(|s| s.track_id == a.id).count();
    assert!(vs >= 20, "video samples {vs}");
    assert!(as_ >= 30, "audio samples {as_}");
    let first_v = samples.iter().find(|s| s.track_id == v.id).unwrap();
    assert!(first_v.keyframe, "first video sample must be a keyframe");

    let mut p = MediaPlayer::new();
    if let Codec::Avc { avcc, nal_len } = &v.codec {
        p.push_init_video(avcc.clone(), *nal_len);
    }
    if let Codec::Aac { asc } = &a.codec {
        p.push_init_audio(asc.clone(), a.sample_rate, a.channels);
    }
    let epoch = p.epoch();
    for s in &samples {
        let Some(data) = (match &s.data {
            veyra_media::SampleData::Owned(v) => Some(v.clone()),
            _ => None,
        }) else { continue };
        let tr = init.track(s.track_id).unwrap();
        if s.track_id == v.id {
            p.push_video(epoch, s.pts_secs(tr.timescale), s.keyframe, data);
        } else {
            p.push_audio(epoch, data);
        }
    }
    p.end_of_stream();
    let frames = wait_frames(&p, 10);
    assert!(frames >= 10, "decoded {frames}, errors {:?}", p.errors());
    assert!(p.frame_at(0.2).is_some());
}
