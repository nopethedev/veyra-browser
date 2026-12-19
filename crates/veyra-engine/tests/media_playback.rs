//! End-to-end media playback checks against a loopback server that serves
//! the generated test clips in `tests/fixtures/media`.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use veyra_engine::{LoadOptions, Page};

const PLAY_HTML: &[u8] = include_bytes!("../../../tests/fixtures/media/play.html");
const PLAY_MSE_HTML: &[u8] = include_bytes!("../../../tests/fixtures/media/play_mse.html");
const AUTOPLAY_HTML: &[u8] = include_bytes!("../../../tests/fixtures/media/autoplay.html");
const CLIP_MP4: &[u8] = include_bytes!("../../../tests/fixtures/media/clip.mp4");
const CLIP_FRAG_MP4: &[u8] = include_bytes!("../../../tests/fixtures/media/clip_frag.mp4");

fn serve() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = handle(stream);
        }
    });
    port
}

fn handle(mut s: TcpStream) -> std::io::Result<()> {
    s.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        let n = s.read(&mut chunk)?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let path = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap_or("/");
    let (mime, body): (&str, &[u8]) = match path.split('?').next().unwrap_or(path) {
        "/play.html" => ("text/html; charset=utf-8", PLAY_HTML),
        "/play_mse.html" => ("text/html; charset=utf-8", PLAY_MSE_HTML),
        "/autoplay.html" => ("text/html; charset=utf-8", AUTOPLAY_HTML),
        "/clip.mp4" => ("video/mp4", CLIP_MP4),
        "/clip_frag.mp4" => ("video/mp4", CLIP_FRAG_MP4),
        _ => ("text/plain", b"not found"),
    };
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    s.write_all(head.as_bytes())?;
    s.write_all(body)?;
    s.flush()
}

fn json(page: &mut Page, script: &str) -> String {
    let value = page.js.eval_script(script).expect("script failed");
    page.js.to_string(&value).expect("result is a string")
}

#[test]
fn direct_src_plays_seeks_and_paints() {
    let port = serve();
    let mut page = Page::load(&format!("http://127.0.0.1:{port}/play.html"), LoadOptions::default());
    page.run_event_loop_for(700);
    let out = json(
        &mut page,
        r#"(function(){var v=document.getElementById('v');return JSON.stringify({rs:v.readyState,ns:v.networkState,dur:v.duration,ct:v.currentTime,paused:v.paused,muted:v.muted,vw:v.videoWidth,vh:v.videoHeight,pr:window.__playResult,ev:window.__events.slice()});})()"#,
    );
    assert!(out.contains(r#""rs":4"#), "{out}");
    assert!(out.contains(r#""vw":160"#), "{out}");
    assert!(out.contains(r#""vh":120"#), "{out}");
    assert!(out.contains(r#""paused":false"#), "{out}");
    assert!(out.contains(r#""muted":true"#), "{out}");
    assert!(out.contains("loadedmetadata"), "{out}");
    assert!(out.contains("canplay"), "{out}");
    let ct: f64 = out
        .split(r#""ct":"#)
        .nth(1)
        .and_then(|s| s.split([',', '}']).next())
        .and_then(|s| s.parse().ok())
        .unwrap_or(0.0);
    assert!(ct > 0.2, "clock did not advance: {out}");

    // Pause freezes the clock, seeking moves it, play resumes at double rate.
    let out = json(
        &mut page,
        r#"(function(){var v=document.getElementById('v');
            v.pause(); var pa=v.paused; var a=v.currentTime;
            v.currentTime=1.2; var b=v.currentTime; var sk=v.seeking;
            v.playbackRate=2; v.play();
            return JSON.stringify({paused:pa,a:a,b:b,seeking:sk});})()"#,
    );
    assert!(out.contains(r#""paused":true"#), "{out}");
    assert!(out.contains(r#""b":1.2"#), "{out}");
    assert!(out.contains(r#""seeking":true"#), "seeking must read true during the seek: {out}");
    page.run_event_loop_for(300);
    let out = json(
        &mut page,
        r#"(function(){var v=document.getElementById('v');return JSON.stringify({seeking:v.seeking,ev:window.__events.slice()});})()"#,
    );
    assert!(out.contains(r#""seeking":false"#), "seek did not finish: {out}");
    assert!(out.contains("seeking") && out.contains("seeked"), "{out}");
    let out = json(
        &mut page,
        r#"(function(){var v=document.getElementById('v');return JSON.stringify({ct:v.currentTime,paused:v.paused,rate:v.playbackRate});})()"#,
    );
    assert!(out.contains(r#""paused":false"#), "{out}");
    let ct: f64 = out
        .split(r#""ct":"#)
        .nth(1)
        .and_then(|s| s.split([',', '}']).next())
        .and_then(|s| s.parse().ok())
        .unwrap_or(0.0);
    assert!(ct > 1.4, "seek/playbackRate did not take effect: {out}");
    assert!(page.screenshot_png().len() > 1000);
    // The page must stay responsive while decoding in the background: the
    // work done over a 50 ms wait stays well below the freeze threshold.
    let work_ms = page.run_event_loop_for_timed(50).0;
    assert!(work_ms < 250.0, "event loop work {work_ms} ms");
}

#[test]
fn mse_fmp4_appends_and_plays_to_end() {
    let port = serve();
    let mut page = Page::load(&format!("http://127.0.0.1:{port}/play_mse.html"), LoadOptions::default());
    page.run_event_loop_for(900);
    let out = json(
        &mut page,
        r#"(function(){var v=document.getElementById('v');return JSON.stringify({rs:v.readyState,dur:v.duration,ct:v.currentTime,vw:v.videoWidth,pr:window.__pr,log:window.__log.slice(),ms:window.__ms.readyState});})()"#,
    );
    for needle in [
        "sourceopen:open",
        "sb:1",
        "loadedmetadata",
        "updateend:buf=1:2.02",
        "sourceended:ended",
        "canplay",
        "playing",
        r#""pr":"resolved""#,
        r#""rs":4"#,
        r#""vw":160"#,
        r#""ms":"ended""#,
    ] {
        assert!(out.contains(needle), "missing {needle}: {out}");
    }
    page.run_event_loop_for(1800);
    let out = json(
        &mut page,
        r#"(function(){var v=document.getElementById('v');return JSON.stringify({ended:v.ended,paused:v.paused,ct:v.currentTime,log:window.__log.slice()});})()"#,
    );
    assert!(out.contains(r#""ended":true"#), "{out}");
    assert!(out.contains(r#""paused":true"#), "{out}");
    assert!(out.contains("ended"), "{out}");
}

#[test]
fn autoplay_requires_muted_or_user_gesture() {
    let port = serve();
    let mut page = Page::load(&format!("http://127.0.0.1:{port}/autoplay.html"), LoadOptions::default());
    let _ = json(
        &mut page,
        r#"(function(){var v=document.getElementById('v');window.__r={};
            v.play().then(function(){window.__r.unmuted='resolved';},function(e){window.__r.unmuted='rejected:'+e.name;});
            setTimeout(function(){v.muted=true;v.play().then(function(){window.__r.muted='resolved';},function(e){window.__r.muted='rejected:'+e.name;});},100);
            return 'ok';})()"#,
    );
    page.run_event_loop_for(600);
    let out = json(
        &mut page,
        r#"(function(){var v=document.getElementById('v');return JSON.stringify({r:window.__r,ct:v.currentTime,paused:v.paused});})()"#,
    );
    assert!(out.contains(r#""unmuted":"rejected:NotAllowedError""#), "{out}");
    assert!(out.contains(r#""muted":"resolved""#), "{out}");
    assert!(out.contains(r#""paused":false"#), "{out}");
}


#[test]
fn trusted_click_unmutes_playing_video_without_second_click() {
    let port = serve();
    let mut page = Page::load(&format!("http://127.0.0.1:{port}/autoplay.html"), LoadOptions::default());
    page.run_event_loop_for(200);
    let pos = json(
        &mut page,
        r#"(function(){var v=document.getElementById('v');window.__g={};
            v.muted=true;
            v.play().then(function(){window.__g.start='resolved';},function(e){window.__g.start='rejected:'+e.name;});
            document.getElementById('b').addEventListener('click',function(e){
                window.__g.trusted=e.isTrusted;
                window.__g.active=!!(navigator.userActivation&&navigator.userActivation.isActive);
                window.__g.has=!!(navigator.userActivation&&navigator.userActivation.hasBeenActive);
                v.muted=false;
            });
            var r=document.getElementById('b').getBoundingClientRect();
            return JSON.stringify([r.left+r.width/2,r.top+r.height/2]);})()"#,
    );
    let coords: Vec<f32> = pos
        .trim_matches(|c| c == '[' || c == ']')
        .split(',')
        .filter_map(|s| s.trim().parse().ok())
        .collect();
    assert_eq!(coords.len(), 2, "button rect: {pos}");
    page.run_event_loop_for(300);
    page.handle_pointer_down(coords[0], coords[1], 0, false);
    page.handle_pointer_up(coords[0], coords[1]);
    page.run_event_loop_for(600);
    let out = json(
        &mut page,
        r#"(function(){var v=document.getElementById('v');return JSON.stringify({g:window.__g,muted:v.muted,paused:v.paused,ct:v.currentTime});})()"#,
    );
    assert!(out.contains(r#""start":"resolved""#), "{out}");
    assert!(out.contains(r#""trusted":true"#), "{out}");
    assert!(out.contains(r#""active":true"#), "{out}");
    assert!(out.contains(r#""has":true"#), "{out}");
    assert!(out.contains(r#""muted":false"#), "{out}");
    assert!(out.contains(r#""paused":false"#), "{out}");
    let ct: f64 = out
        .split(r#""ct":"#)
        .nth(1)
        .and_then(|s| s.split([',', '}']).next())
        .and_then(|s| s.parse().ok())
        .unwrap_or(0.0);
    assert!(ct > 0.2, "playback did not continue after the click: {out}");
}
