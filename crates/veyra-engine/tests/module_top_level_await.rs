//! ES module top-level `await`: resumable evaluation across real suspensions,
//! nested control flow, `import()`, static dependency ordering, rejections and
//! errors. Modules are served over a real loopback HTTP server.

use veyra_engine::Page;
use veyra_engine::LoadOptions;
use veyra_net::testserver::{Route, TestServer};

fn js_route(path: &str, body: &str) -> Route {
    Route::new(path, 200, "text/javascript", body)
}

fn html_route(html: &str) -> Route {
    Route::new("/", 200, "text/html", html)
}

fn eval(page: &mut Page, script: &str) -> String {
    match page.js.eval_script(script) {
        Ok(v) => page.js.to_string(&v).unwrap_or_else(|e| format!("<{e}>")),
        Err(e) => format!("<JS error: {e}>"),
    }
}

#[test]
fn top_level_await_resumes_in_blocks_loops_try_and_expressions() {
    let html = r#"<!doctype html><body>
<script>window.log = [];</script>
<script type="module">
window.log.push('start');
if (true) {
  const a = await new Promise(r => window.res1 = r);
  window.log.push('if:' + a);
}
let total = 0;
for (const n of [1, 2]) {
  total += await new Promise(r => window['loop' + n] = r);
  window.log.push('loop:' + total);
}
try {
  await new Promise((_, reject) => window.rej = reject);
  window.log.push('never');
} catch (e) {
  window.log.push('caught:' + e);
}
const two = await Promise.resolve('x') + ':' + await new Promise(r => window.res2 = r);
window.log.push('two:' + two);
window.log.push('end');
</script>
<script type="module">
setTimeout(() => window.res1('A'), 0);
setTimeout(() => window.loop1(1), 10);
setTimeout(() => window.loop2(2), 20);
setTimeout(() => window.rej('boom'), 30);
setTimeout(() => window.res2('B'), 40);
</script>
</body>"#;
    let server = TestServer::start(vec![html_route(html)]);
    let mut page = Page::load(&server.url("/"), LoadOptions::default());
    page.run_event_loop_for(200);
    assert_eq!(
        eval(&mut page, "window.log.join(',')"),
        "start,if:A,loop:1,loop:3,caught:boom,two:x:B,end"
    );
    assert!(page.errors.is_empty(), "{:?}", page.errors);
}

#[test]
fn static_import_waits_for_dependency_top_level_await() {
    let html = r#"<!doctype html><body>
<script>window.log = [];</script>
<script type="module">
import * as ns from './dep.js';
import { first, second, after } from './dep.js';
window.log.push('entry:' + first + ':' + second + ':' + after);
window.log.push('ns:' + ns.first + ':' + ns.second + ':' + ns.after);
</script>
<script type="module">window.resolveDep('ready');</script>
</body>"#;
    let dep = r#"
window.log.push('dep:start');
export const first = 'sync';
export let second = await new Promise(r => window.resolveDep = r);
export const after = 'after';
window.log.push('dep:resumed:' + second);
"#;
    let server = TestServer::start(vec![html_route(html), js_route("/dep.js", dep)]);
    let mut page = Page::load(&server.url("/"), LoadOptions::default());
    page.run_event_loop_for(200);
    assert_eq!(
        eval(&mut page, "window.log.join(',')"),
        "dep:start,dep:resumed:ready,entry:sync:ready:after,ns:sync:ready:after"
    );
    assert!(page.errors.is_empty(), "{:?}", page.errors);
}

#[test]
fn dynamic_import_waits_for_target_top_level_await_and_rejects_on_error() {
    let html = r#"<!doctype html><body>
<script>window.log = [];</script>
<script type="module">
window.log.push('entry');
const p = import('./tla.js');
window.log.push('import-requested');
let caught = '';
try {
  await import('./bad.js');
  window.log.push('bad-did-not-reject');
} catch (e) {
  caught = e.name + ':' + String(e.message).indexOf('bad-await');
}
const m = await p;
window.log.push('entry:got:' + m.value + ':' + m.extra);
window.log.push('entry:caught:' + caught);
</script>
<script type="module">window.resolveTarget('T');</script>
</body>"#;
    let tla = r#"
window.log.push('target:start');
export const value = await new Promise(r => window.resolveTarget = r);
export const extra = 'E';
window.log.push('target:done');
"#;
    let bad = r#"
window.log.push('bad:start');
await Promise.reject(new Error('bad-await'));
window.log.push('bad-never');
"#;
    let server = TestServer::start(vec![
        html_route(html),
        js_route("/tla.js", tla),
        js_route("/bad.js", bad),
    ]);
    let mut page = Page::load(&server.url("/"), LoadOptions::default());
    page.run_event_loop_for(200);
    let log = eval(&mut page, "window.log.join(',')");
    assert_eq!(
        log,
        "entry,import-requested,target:start,bad:start,target:done,entry:got:T:E,entry:caught:TypeError:54"
    );
    assert!(page.errors.is_empty(), "{:?}", page.errors);
}

#[test]
fn dynamic_import_from_classic_script_resolves_after_target_await() {
    let html = r#"<!doctype html><body>
<script>
window.log = [];
window.status = 'pending';
import('./classic-target.js').then(function (m) {
  window.status = 'resolved:' + m.value;
}, function (e) {
  window.status = 'rejected:' + e.name;
});
window.log.push('classic');
</script>
<script type="module">setTimeout(() => window.resolveTarget('C'), 0);</script>
</body>"#;
    let target = r#"
window.log.push('target:start');
export const value = await new Promise(r => window.resolveTarget = r);
window.log.push('target:done:' + value);
"#;
    let server = TestServer::start(vec![
        html_route(html),
        js_route("/classic-target.js", target),
    ]);
    let mut page = Page::load(&server.url("/"), LoadOptions::default());
    page.run_event_loop_for(200);
    assert_eq!(eval(&mut page, "window.status"), "resolved:C");
    assert_eq!(
        eval(&mut page, "window.log.join(',')"),
        "classic,target:start,target:done:C"
    );
    assert!(page.errors.is_empty(), "{:?}", page.errors);
}

#[test]
fn top_level_await_module_evaluates_once() {
    let html = r#"<!doctype html><body>
<script>
window.log = [];
window.sharedRuns = 0;
</script>
<script type="module">
import { value } from './shared.js';
window.log.push('entry:' + value);
import('./shared.js').then(function (m) {
  window.log.push('dynamic:' + m.value);
});
</script>
<script type="module">window.gate('G');</script>
</body>"#;
    let shared = r#"
window.sharedRuns++;
window.log.push('shared:start');
export const value = await new Promise(r => window.gate = r);
window.log.push('shared:done:' + value);
"#;
    let server = TestServer::start(vec![html_route(html), js_route("/shared.js", shared)]);
    let mut page = Page::load(&server.url("/"), LoadOptions::default());
    page.run_event_loop_for(200);
    assert_eq!(eval(&mut page, "String(window.sharedRuns)"), "1");
    assert_eq!(
        eval(&mut page, "window.log.join(',')"),
        "shared:start,shared:done:G,entry:G,dynamic:G"
    );
    assert!(page.errors.is_empty(), "{:?}", page.errors);
}

#[test]
fn uncaught_top_level_await_rejection_is_a_module_error() {
    let html = r#"<!doctype html><body>
<script>window.log = [];</script>
<script type="module">
window.log.push('fail-start');
await new Promise((_, reject) => { window.failReject = reject; });
window.log.push('fail-never');
</script>
<script type="module">setTimeout(() => window.failReject(new Error('await-failed')), 0);</script>
</body>"#;
    let server = TestServer::start(vec![html_route(html)]);
    let mut page = Page::load(&server.url("/"), LoadOptions::default());
    page.run_event_loop_for(200);
    assert_eq!(eval(&mut page, "window.log.join(',')"), "fail-start");
    assert!(
        page.errors.iter().any(|e| e.contains("module error [") && e.contains("await-failed")),
        "{:?}",
        page.errors
    );
    assert!(
        !page.errors.iter().any(|e| e.contains("__Suspend")),
        "{:?}",
        page.errors
    );
}

#[test]
fn promise_resolved_by_page_script_resumes_suspended_module() {
    let html = r#"<!doctype html><body>
<script>window.log = []; window.external = new Promise(r => window.release = r);</script>
<script type="module">
window.log.push('before');
const v = await window.external;
window.log.push('after:' + v);
</script>
</body>"#;
    let server = TestServer::start(vec![html_route(html)]);
    let mut page = Page::load(&server.url("/"), LoadOptions::default());
    assert_eq!(eval(&mut page, "window.log.join(',')"), "before");
    eval(&mut page, "window.release('later')");
    page.run_event_loop_for(100);
    assert_eq!(eval(&mut page, "window.log.join(',')"), "before,after:later");
    assert!(page.errors.is_empty(), "{:?}", page.errors);
}

#[test]
fn top_level_await_resumes_switch_labeled_loops_and_multi_declarator() {
    let html = r#"<!doctype html><body>
<script>window.log = [];</script>
<script type="module">
let first = await new Promise(r => window.res1 = r), second = await new Promise(r => window.res2 = r);
window.log.push('decls:' + first + ':' + second);
switch (await new Promise(r => window.sw = r)) {
  case 'x':
    window.log.push('x');
    break;
  case 'go':
    window.log.push('before');
    const v = await new Promise(r => window.inside = r);
    window.log.push('case:' + v);
    break;
  default:
    window.log.push('default');
}
outer: for (const n of [1, 2]) {
  for (let i = 0; i < 3; i++) {
    const got = await new Promise(r => window['lp' + n + '_' + i] = r);
    if (i === 1) continue outer;
    window.log.push('lp:' + n + ':' + i + ':' + got);
  }
}
let sum = 0;
switch (await new Promise(r => window.disc = r)) {
  default:
    for (const q of [1, 2]) {
      sum += await new Promise(r => window['sum' + q] = r);
      window.log.push('sum:' + sum);
    }
}
blockLabel: {
  const b = await new Promise(r => window.blk = r);
  window.log.push('blk:' + b);
  if (b === 'stop') break blockLabel;
  window.log.push('blk-after');
}
swLabel: switch (await new Promise(r => window.sw2 = r)) {
  case 's':
    await new Promise(r => window.sw2b = r);
    window.log.push('sw2');
    break swLabel;
  default:
    window.log.push('sw2-default');
}
window.log.push('done');
</script>
<script type="module">
setTimeout(() => window.res1('one'), 0);
setTimeout(() => window.res2('two'), 10);
setTimeout(() => window.sw('go'), 20);
setTimeout(() => window.inside('IN'), 30);
setTimeout(() => window.lp1_0('a'), 40);
setTimeout(() => window.lp1_1('b'), 50);
setTimeout(() => window.lp2_0('c'), 60);
setTimeout(() => window.lp2_1('d'), 70);
setTimeout(() => window.disc('D'), 80);
setTimeout(() => window.sum1(3), 90);
setTimeout(() => window.sum2(4), 100);
setTimeout(() => window.blk('stop'), 110);
setTimeout(() => window.sw2('s'), 120);
setTimeout(() => window.sw2b('B'), 130);
</script>
</body>"#;
    let server = TestServer::start(vec![html_route(html)]);
    let mut page = Page::load(&server.url("/"), LoadOptions::default());
    page.run_event_loop_for(250);
    assert_eq!(
        eval(&mut page, "window.log.join(',')"),
        "decls:one:two,before,case:IN,lp:1:0:a,lp:2:0:c,sum:3,sum:7,blk:stop,sw2,done"
    );
    assert!(page.errors.is_empty(), "{:?}", page.errors);
}
