//! Microbenchmarks for the interpreter's hot paths.
//!
//! Runs each snippet several times in a warm interpreter and reports the best
//! run, which removes process startup, page loading and scheduler noise from
//! the number. Used to judge changes to property access, calls and loops.
//!
//! ```text
//! cargo run --release -p veyra-js --example bench_members
//! ```

use std::time::Instant;

use veyra_js::{Interp, NullHost};

const ITERS: usize = 1_000_000;

fn case(name: &str, body: &str) -> (String, String) {
    let src = format!("var t=0; {body} t");
    (name.to_string(), src)
}

fn main() {
    let cases = vec![
        case("arith", &format!("for(var i=0;i<{ITERS};i++){{ t+=i; }}")),
        case(
            "get",
            &format!("var o={{a:1}}; for(var i=0;i<{ITERS};i++){{ t+=o.a; }}"),
        ),
        case(
            "get2",
            &format!("var o={{a:1,b:2}}; for(var i=0;i<{ITERS};i++){{ t+=o.a+o.b; }}"),
        ),
        case(
            "miss",
            &format!("var o={{a:1}}; for(var i=0;i<{ITERS};i++){{ t+=o.nope; }}"),
        ),
        case(
            "method",
            &format!(
                "function C(){{this.x=1}} C.prototype.get=function(){{return this.x}}; \
                 var c=new C(); for(var i=0;i<{ITERS};i++){{ t+=c.get(); }}"
            ),
        ),
        case(
            "call",
            &format!("function f(x){{return x+1}} for(var i=0;i<{ITERS};i++){{ t=f(t); }}"),
        ),
        case(
            "array",
            &format!("var a=[1,2,3]; for(var i=0;i<{ITERS};i++){{ t+=a[1]; }}"),
        ),
    ];

    for (name, src) in cases {
        let mut best = f64::MAX;
        for _ in 0..5 {
            let mut js = Interp::new(Box::new(NullHost::default()));
            let started = Instant::now();
            js.eval_script(&src).expect("benchmark snippet must run");
            let ms = started.elapsed().as_secs_f64() * 1000.0;
            if ms < best {
                best = ms;
            }
        }
        println!(
            "{name:8} {best:8.1} ms / {ITERS} iterations  ({:.0} ns/iter)",
            best * 1_000_000.0 / ITERS as f64
        );
    }
}
