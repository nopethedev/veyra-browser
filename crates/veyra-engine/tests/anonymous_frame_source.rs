//! While the recursion trace is on, a frame with no inferable name carries the
//! first line of its own source text, so a minified bundle (everything on line
//! 1) still says what the frame is. With tracing off the stack is unchanged.
//!
//! The trace flag is a process-wide latch, so this test sets it before any
//! other page runs in this binary.

use veyra_engine::{LoadOptions, Page};

#[test]
fn anonymous_frames_carry_their_source_text_while_tracing() {
    std::env::set_var("VEYRA_TRACE_RECURSION", "1");
    std::env::set_var("VEYRA_TRACE_FROM", "1000");
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let result = page
        .js
        .eval_script(
            r#"
            (function () {
                var frames = [];
                try {
                    [1].map(function (x) { throw new Error('boom' + x); });
                } catch (e) {
                    frames = e.stack.split('\n');
                }
                var hit = frames.filter(function (line) { return line.indexOf('anonymous') >= 0; });
                return hit.length > 0 && hit.join(' ').indexOf('throw new Error') >= 0
                    ? 'snippet-in-frame' : 'missing: ' + frames.slice(0, 3).join(' / ');
            })()
            "#,
        )
        .expect("eval");
    let text = page.js.to_string(&result).unwrap();
    assert_eq!(text, "snippet-in-frame");
}
