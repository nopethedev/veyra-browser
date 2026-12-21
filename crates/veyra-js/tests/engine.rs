use std::rc::Rc;

use veyra_js::{Interp, NullHost, Value};

fn eval(src: &str) -> String {
    let mut it = Interp::new(Box::new(NullHost::default()));
    it.eval_script(src).unwrap_or_else(|e| panic!("eval failed: {e}\nstack: {:?}", e.stack));
    it.run_microtasks().unwrap();
    it.get_global("result")
        .map(|v| it.to_string(&v).unwrap())
        .unwrap_or_default()
}

#[test]
fn functions_closures_arrays() {
    let out = eval(r#"
        const add = (a, b = 10) => a + b;
        const xs = [1, 2, 3].map(x => x * 2);
        function make(n) { return function () { return n++; }; }
        const next = make(5);
        const o = { x: 7, f() { return this.x; } };
        result = add(2) + ':' + xs.join(',') + ':' + next() + next() + ':' + o.f();
    "#);
    assert_eq!(out, "12:2,4,6:56:7");
}

#[test]
fn classes_inheritance_getters() {
    let out = eval(r#"
        class A {
            constructor(x) { this.x = x; }
            get v() { return this.x * 2; }
            inc() { return ++this.x; }
        }
        class B extends A {
            constructor(x) { super(x); this.y = x + 1; }
            sum() { return this.v + this.y; }
            who() { return 'B'; }
        }
        const b = new B(3);
        result = b.sum() + ':' + (b instanceof A) + ':' + (b instanceof B) + ':' + b.who();
    "#);
    assert_eq!(out, "10:true:true:B");
}

#[test]
fn let_and_var_loop_capture() {
    let out = eval(r#"
        const lets = [];
        for (let i = 0; i < 3; i++) lets.push(() => i);
        const vars = [];
        for (var j = 0; j < 3; j++) vars.push(() => j);
        result = lets.map(f => f()).join('') + ':' + vars.map(f => f()).join('');
    "#);
    assert_eq!(out, "012:333");
}

fn run_mode(src: &str, bytecode: bool) -> (String, u64) {
    run_mode_with_cache(src, bytecode, true)
}

fn run_mode_with_cache(src: &str, bytecode: bool, cache: bool) -> (String, u64) {
    let mut it = Interp::new(Box::new(NullHost::default()));
    it.bytecode_enabled = bytecode;
    it.member_cache_enabled = cache;
    it.eval_script(src)
        .unwrap_or_else(|e| panic!("eval failed: {e}\nstack: {:?}", e.stack));
    it.run_microtasks().unwrap();
    let out = it
        .get_global("result")
        .map(|v| it.to_string(&v).unwrap())
        .unwrap_or_default();
    (out, it.bytecode_runs)
}

#[test]
fn bytecode_matches_the_tree_walker() {
    let src = r#"
        function fib(n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); }
        function total(n) { var t = 0; for (var i = 0; i < n; i++) { t += i * 2; } return t; }
        var o = { a: 2, b: 3 };
        function add(x) { return x + o.a + o.b; }
        var arr = [1, 2, 3];
        var msg = 'v' + arr[1] + ':' + typeof nope;
        var n = 0;
        while (n < 3) { n++; }
        result = fib(10) + ':' + total(50) + ':' + add(4) + ':' + msg + ':' + n + ':' + (o.a > 1 ? 'y' : 'n');
    "#;
    let (interpreted, _) = run_mode(src, false);
    let (compiled, runs) = run_mode(src, true);
    assert_eq!(compiled, interpreted);
    assert_eq!(compiled, "55:2450:9:v2:undefined:3:y");
    assert!(runs > 0, "the bytecode path was never entered");
}

#[test]
fn bytecode_direct_slots_match_tree_walker_for_nested_vars() {
    let src = r#"
        function f(a, b) {
            var out = a;
            if (a > 0) { var inner = b + a; out += inner; }
            for (var i = 0; i < 2; i++) { out += i; }
            return out + ':' + inner;
        }
        function zero(u, v) { var x; { var y = u + v; } return [x, y, arguments.length].join(','); }
        function withArgs(a) { return arguments[0] + a; }
        function shadow(a) { { var a = a + 1; } return a; }
        function recur(n) { var t = 0; for (var k = n; k > 0; k--) { t += k; } return n <= 1 ? t : t + recur(n - 1); }
        function hoisted() { return [late, count].join('-'); var late = 5; var count = 2; }
        result = [f(2, 3), zero(4, 5), withArgs(7), shadow(10), recur(4), hoisted()].join('|');
    "#;
    let (interpreted, _) = run_mode(src, false);
    let (compiled, _) = run_mode(src, true);
    assert_eq!(compiled, interpreted);
    assert_eq!(compiled, "8:5|,9,2|14|11|20|-");

    let mut it = Interp::new(Box::new(NullHost::default()));
    it.eval_script(r#"
        function f(a) { if (a) { var x = a * 2; } return x + 1; }
        result = f(5) + f(0);
    "#).unwrap();
    assert_eq!(it.bytecode_fast_calls, 2, "both calls should take the direct-slot path");
    assert_eq!(it.get_global("result").map(|v| it.to_string(&v).unwrap()).as_deref(), Some("NaN"));
}

#[test]
fn bytecode_direct_slots_odd_cases_match_tree_walker() {
    let src = r#"
        function args(a, b) { return [a, b, a + b].join(','); }
        function thisRead() { return (this.tag === undefined ? 'global' : this.tag) + ':' + (typeof this); }
        function globalRead(a) { return a + GLOBAL; }
        function lexical(a) { let x = a + 1; const y = x * 2; return y; }
        function mutate(a) { var x = a; { var y = x + 1; for (var i = 0; i < 2; i++) { x += i; } } return x + y; }
        function closure(start) { var n = start; return function () { return ++n; }; }
        function props(o, v) { var old = o.a; o.a = v; o.b = old + v; return o.a + o.b; }
        GLOBAL = 10;
        var obj = { tag: 't', a: 1, b: 2 };
        var c = closure(5);
        result = [
            args(7), args(7, 8, 9), args(),
            thisRead.call(obj), thisRead(),
            globalRead(2), lexical(4), mutate(3),
            c(), c(),
            props(obj, 4), obj.a, obj.b
        ].join('|');
    "#;
    let (interpreted, _) = run_mode(src, false);
    let (compiled, _) = run_mode(src, true);
    assert_eq!(compiled, interpreted);
    assert_eq!(compiled, "7,,NaN|7,8,15|,,NaN|t:object|global:object|12|10|8|6|7|9|4|5");

    let mut it = Interp::new(Box::new(NullHost::default()));
    it.eval_script(r#"
        GLOBAL = 10;
        function args(a, b) { return [a, b, a + b].join(','); }
        function thisRead() { return this.tag === undefined ? 'global' : this.tag; }
        function globalRead(a) { return a + GLOBAL; }
        function lexical(a) { let x = a + 1; return x; }
        function closure(start) { var n = start; return function () { return ++n; }; }
        var obj = { tag: 't' };
        result = [args(1), thisRead.call(obj), thisRead(), globalRead(2), lexical(4), closure(5)()].join('|');
    "#).unwrap();
    assert!(it.bytecode_fast_calls >= 3, "direct-slot path should run the leaf calls, got {}", it.bytecode_fast_calls);
    let out = it.get_global("result").map(|v| it.to_string(&v).unwrap()).unwrap_or_default();
    assert_eq!(out, "1,,NaN|t|global|12|5|6");
}

#[test]
fn loop_scope_reuse_preserves_captured_bindings() {
    let src = r#"
        function noCapture(n) {
            var s = 0;
            for (let i = 0; i < n; i++) { let t = i + 1; s += t; }
            var j = 0;
            while (j < n) { let u = j * 2; s += u; j++; }
            var k = 0;
            while (k < 3) {
                let v = k;
                if (v === 1) { k++; continue; }
                s += v;
                k++;
            }
            return s;
        }
        var out = [];
        for (let i = 0; i < 3; i++) {
            let t = i * 10;
            out.push(function () { return i + ':' + t; });
        }
        var j = 0;
        while (j < 3) {
            let u = j + 100;
            out.push(function () { return u; });
            j++;
        }
        result = noCapture(4) + '|' + out.map(function (f) { return f(); }).join(',');
    "#;
    let (interpreted, _) = run_mode(src, false);
    let (compiled, _) = run_mode(src, true);
    assert_eq!(compiled, interpreted);
    assert_eq!(compiled, "24|0:0,1:10,2:20,100,101,102");
}

#[test]
fn bytecode_slot_superinstructions_match_tree_walker() {
    let src = r#"
        function calc(a, b) {
            var x = a;
            var y = b;
            var z = x + y;
            if (0 < x) z += 1;
            if (x < b) z += 2; else z -= 1;
            while (z > 20) z -= 3;
            var o = { v: x + 1 };
            for (var i = 0; i < 5; i++) {
                z += o.v;
                o.v = z & 7;
                z = y;
            }
            return [z, o.v, x, y].join(',');
        }
        function loops(n) {
            var s = 0;
            var t = 0;
            for (var i = 0; i < n; i++) {
                s += i * 2 + t;
                t = s - i;
            }
            return s + ':' + t;
        }
        function mixed(a, b) {
            var out = 0;
            if (a < b) out += 1;
            if (a <= b) out += 2;
            if (a > b) out += 4;
            if (0 >= b) out += 8;
            while (out < 20) out += 9;
            return out;
        }
        result = calc(3, 4) + '|' + calc(10, 2) + '|' + loops(7) + '|' + mixed(2, 5);
    "#;
    let (interpreted, _) = run_mode(src, false);
    let (compiled, runs) = run_mode(src, true);
    assert_eq!(compiled, interpreted);
    assert!(runs > 0, "the bytecode path was never entered");
}

#[test]
fn member_cache_matches_uncached_lookup() {
    let src = r#"
        var out = [];
        var proto = { inherited: 7 };
        var o = Object.create(proto);
        var total = 0;
        for (var i = 0; i < 10; i++) { total += o.inherited; o.count = (o.count || 0) + 1; }
        out.push(total, o.count);
        o.inherited = 9; out.push(o.inherited);
        delete o.inherited; out.push(o.inherited);

        var calls = 0;
        var accessors = { get value() { calls++; return calls; }, set value(v) { calls += v; } };
        var a = Object.create(accessors);
        out.push(a.value, a.value);
        a.value = 3; out.push(calls, a.value);

        var missing = 0;
        var m = Object.create(proto);
        for (var j = 0; j < 5; j++) { missing += (m.nope || 0); }
        proto.nope = 5; out.push(m.nope, missing);

        var target = { x: 1 };
        var p = new Proxy(target, {
            get: function (t, k) { return k === 'x' ? t[k] * 2 : t[k]; },
            set: function (t, k, v) { t[k] = v + 1; return true; }
        });
        out.push(p.x); p.x = 4; out.push(target.x, p.x);

        var q = { a: 1 };
        var sum = 0;
        for (var k = 0; k < 4; k++) {
            sum += q.a;
            if (k === 1) { q.a = 10; }
            if (k === 3) { q.b = 2; delete q.a; }
        }
        out.push(sum, q.a, q.b);

        var d = {};
        Object.defineProperty(d, 'z', { get: function () { return 4; }, configurable: true });
        out.push(d.z);
        Object.defineProperty(d, 'z', { value: 8, writable: true, configurable: true });
        out.push(d.z); d.z = 9; out.push(d.z);

        var s = {};
        var p1 = { v: 'one' }, p2 = { v: 'two' };
        Object.setPrototypeOf(s, p1); out.push(s.v);
        Object.setPrototypeOf(s, p2); out.push(s.v);

        // Each dynamically compiled function gets its own site namespace;
        // otherwise two `new Function` bodies reusing an offset can share a
        // cache entry for the same receiver and return each other's property.
        var shared = { a: 1, b: 2 };
        var g1 = new Function('return shared.a');
        var g2 = new Function('return shared.b');
        out.push(g1(), g2());
        result = out.join('|');
    "#;
    let (tree_cached, _) = run_mode_with_cache(src, false, true);
    let (tree_plain, _) = run_mode_with_cache(src, false, false);
    let (vm_cached, vm_runs) = run_mode_with_cache(src, true, true);
    let (vm_plain, _) = run_mode_with_cache(src, true, false);
    assert_eq!(tree_cached, tree_plain, "load/store cache changed tree-walker results");
    assert_eq!(vm_cached, vm_plain, "load/store cache changed VM results");
    assert_eq!(tree_cached, vm_cached, "VM and tree-walker disagree");
    assert!(vm_runs > 0, "the cached VM parity case never entered bytecode");
    assert_eq!(
        tree_cached,
        "70|10|9|7|1|2|5|6|5|0|2|5|10|22||2|4|8|9|one|two|1|2"
    );
}

#[test]
fn idle_callback_gets_a_deadline() {
    let mut it = Interp::new(Box::new(NullHost::default()));
    it.eval_script(
        "requestIdleCallback(function (d) { result = d && typeof d.timeRemaining === 'function' ? 'ok' : 'missing'; });",
    )
    .unwrap();
    it.run_due_timers(1000.0).expect("idle timer runs");
    let out = it
        .get_global("result")
        .map(|v| it.to_string(&v).unwrap())
        .unwrap_or_default();
    assert_eq!(out, "ok");
}

#[test]
fn unsupported_syntax_falls_back_to_the_tree_walker() {
    let out = eval(r#"
        var log = [];
        try { throw new Error('boom'); } catch (e) { log.push(e.message); }
        var m = new Map(); m.set('a', 1);
        for (var pair of m) { log.push(pair[0]); }
        result = log.join(':');
    "#);
    assert_eq!(out, "boom:a");
}

#[test]
fn declaration_free_blocks_keep_their_scope_rules() {
    // Loop bodies are blocks. One that declares nothing must still see the
    // enclosing bindings, and a sibling block's `let` must not leak out.
    let out = eval(r#"
        var sum = 0;
        for (var i = 0; i < 4; i++) { sum += i; }
        function throughBlock() { { var seen = 5; } return seen; }
        var hidden = (function () {
            { let secret = 1; }
            try { secret; return 'leaked'; } catch (e) { return 'blocked'; }
        })();
        result = sum + ':' + throughBlock() + ':' + hidden;
    "#);
    assert_eq!(out, "6:5:blocked");
}

#[test]
fn loop_body_declarations_stay_per_iteration() {
    let out = eval(r#"
        var fns = [];
        for (var i = 0; i < 3; i++) { let copy = i; fns.push(function () { return copy; }); }
        result = fns.map(function (f) { return f(); }).join('');
    "#);
    assert_eq!(out, "012");
}

#[test]
fn destructuring_spread_templates() {
    let out = eval(r#"
        const { a, b: { c = 5 } = {} } = { a: 1, b: {} };
        const [x, ...rest] = [1, 2, 3];
        const merged = { ...{ p: 1 }, q: 2 };
        result = `${a}${c}:${x}${rest.length}:${merged.p}${merged.q}`;
    "#);
    assert_eq!(out, "15:12:12");
}

#[test]
fn last_index_of_honours_from_index() {
    let out = eval(r#"
        const s = 'a.b.c.d';
        result = [
            s.lastIndexOf('.'),
            s.lastIndexOf('.', 3),
            s.lastIndexOf('.', -2),
            s.lastIndexOf('', 2),
            s.lastIndexOf('z')
        ].join(',');
    "#);
    assert_eq!(out, "5,3,5,2,-1");
}

#[test]
fn bigint_arithmetic() {
    let out = eval(r#"
        const big = 9007199254740993n;
        result = String(big + 1n) + ':' + (big > 9007199254740992n) + ':' + typeof big;
    "#);
    assert_eq!(out, "9007199254740994:true:bigint");
}

#[test]
fn optional_call_keeps_receiver() {
    let out = eval(r#"
        const o = { x: 7, f() { return this.x; }, n: null };
        result = [o.f?.(), o.n?.(), o.missing?.()].join(',');
    "#);
    assert_eq!(out, "7,,");
}

#[test]
fn super_calls_and_async_class_methods() {
    let out = eval(r#"
        class A {
            constructor() { this.v = 1; }
            m() { return this.v; }
            async am() { return this.v + 1; }
        }
        class B extends A {
            m() { return super.m() + 1; }
            async am() { return (await super.am()) + 1; }
        }
        const b = new B();
        b.am().then(v => { result = b.m() + ':' + v; });
    "#);
    assert_eq!(out, "2:3");
}

#[test]
fn await_adopts_thenables() {
    let out = eval(r#"
        var out = '';
        (async function () {
            var v = await { then(resolve) { resolve(41); } };
            out = v + 1;
        })();
        result = out;
    "#);
    assert_eq!(out, "42");
}

#[test]
fn own_property_descriptors_include_non_enumerable_and_accessors() {
    let out = eval(r#"
        class K { constructor() {} m() {} get g() { return 7; } }
        const d = Object.getOwnPropertyDescriptors(K.prototype);
        const names = Object.getOwnPropertyNames(K.prototype).sort().join(',');
        const keys = Object.keys(d).sort().join(',');
        result = [
            keys === names,
            typeof d.m.value,
            d.m.writable + ':' + d.m.enumerable + ':' + d.m.configurable,
            typeof d.g.get,
            typeof d.g.value,
            d.constructor.value === K
        ].join('|');
    "#);
    assert_eq!(out, "true|function|true:false:true|function|undefined|true");
}

#[test]
fn async_throw_rejects_with_the_error_object() {
    let out = eval(r#"
        var seen = 'pending';
        (async function () {
            try {
                await (async function () { throw new TypeError('boom'); })();
            } catch (e) {
                seen = e.name + ':' + e.message;
            }
        })();
        result = seen;
    "#);
    assert_eq!(out, "TypeError:boom");
}

#[test]
fn structured_clone_deep_copies_and_rejects_functions() {
    let out = eval(r#"
        const src = { list: [1, { n: 2 }], when: new Date(1234) };
        const copy = structuredClone(src);
        copy.list[1].n = 99;
        copy.list.push(4);
        let err = '';
        try { structuredClone(() => 1); } catch (e) { err = e.name; }
        result = src.list[1].n + ':' + copy.list[1].n + ':' + src.list.length + ':' +
                 copy.when.getTime() + ':' + err;
    "#);
    assert_eq!(out, "2:99:2:1234:TypeError");
}

#[test]
fn new_target_tracks_the_active_construction() {
    let out = eval(r#"
        function Plain() { return new.target; }
        function Klass(arg) { this.target = new.target; this.argTarget = arg; }
        function Arguments() { return new.target; }

        class Base {
            constructor() {
                this.fromBase = new.target;
                this.nested = (function inner() { return new.target; })();
            }
        }
        class Derived extends Base {
            constructor() {
                super();
                this.fromArrow = (() => new.target)();
            }
        }

        const plainCall = Plain();
        const fromNew = new Plain();
        const k = new Klass(Arguments());
        const d = new Derived();
        const other = function Other() {};
        const borrowed = Reflect.construct(Base, [], other);
        const afterConstruction = Plain();

        result = [
            plainCall,
            fromNew === Plain,
            k instanceof Klass,
            k.target === Klass,
            k.argTarget === undefined,
            d.fromBase === Derived,
            d.fromArrow === Derived,
            d.nested,
            d instanceof Base && d instanceof Derived,
            borrowed.fromBase === other,
            borrowed instanceof other,
            borrowed instanceof Base,
            afterConstruction
        ].join(',');
    "#);
    assert_eq!(
        out,
        ",true,true,true,true,true,true,,true,true,true,false,"
    );
}

#[test]
fn accessors_keep_receiver_on_every_path() {
    let out = eval(r#"
        const seen = [];
        const proto = { get g() { return this.x; } };

        const direct = Object.create(proto);
        direct.x = 42;
        seen.push(direct.g);

        const target = Object.create(proto);
        target.x = 7;
        const proxy = new Proxy(target, {
            get(t, k, r) { return Reflect.get(t, k, r); }
        });
        seen.push(proxy.g);

        const defined = { x: 9 };
        Object.defineProperty(defined, 'g', {
            get() { return this.x; },
            configurable: true
        });
        seen.push(defined.g);

        const wrapped = Object.create(proto);
        wrapped.x = 11;
        seen.push(wrapped.g);

        result = seen.join(',');
    "#);
    assert_eq!(out, "42,7,9,11");
}

#[test]
fn an_uncompilable_body_is_not_recompiled_on_every_call() {
    // A body with one unsupported node (here a `try`) runs on the tree-walker.
    // It must be remembered as such: GTM's hot functions live in such bodies
    // and re-walking the whole AST on every call was pure waste.
    let mut it = Interp::new(Box::new(NullHost::default()));
    it.eval_script(
        r#"
        function f(n) { try { return n + 1; } catch (e) { return 0; } }
        let total = 0;
        for (let i = 0; i < 50; i++) total = f(total);
        result = total;
    "#,
    )
    .unwrap();
    let out = it.get_global("result").and_then(|v| it.to_string(&v).ok()).unwrap_or_default();
    assert_eq!(out, "50");
    assert_eq!(it.bytecode_compile_attempts, 1, "the body was re-walked per call");
    assert_eq!(it.bytecode_compile_failures, 1);
}

fn eval_with_timers(src: &str) -> String {
    let mut it = Interp::new(Box::new(NullHost::default()));
    it.eval_script(src)
        .unwrap_or_else(|e| panic!("eval failed: {e}\nstack: {:?}", e.stack));
    it.run_microtasks().unwrap();
    // Run the timer queue the way the event loop does: each timer fires at
    // its own deadline, and awaits that were suspended on a timer resume
    // between timers instead of blocking the script that is evaluating.
    for _ in 0..10_000 {
        let next = it
            .timers
            .iter()
            .map(|t| t.due)
            .fold(f64::INFINITY, f64::min);
        if !next.is_finite() {
            break;
        }
        it.run_due_timers(next).unwrap();
        it.run_microtasks().unwrap();
    }
    it.get_global("result")
        .map(|v| it.to_string(&v).unwrap())
        .unwrap_or_default()
}

#[test]
fn await_on_a_thenable_uses_its_value_and_runs_the_prefix_once() {
    let out = eval_with_timers(
        r#"
        var started = 0;
        var trace = [];
        var task = { then: function (resolve) { setTimeout(function () { resolve(41); }, 20); } };
        (async function () {
            started++;
            var v = await task;
            trace.push('v:' + (v + 1));
        })();
        setTimeout(function () { result = started + ':' + trace.join(','); }, 100);
    "#,
    );
    assert_eq!(out, "1:v:42");
}

#[test]
fn pending_thenable_suspends_and_resumes_with_its_value() {
    let out = eval_with_timers(
        r#"
        var started = 0;
        var trace = [];
        var release = null;
        var slow = { then: function (resolve) { release = resolve; } };
        (async function () {
            started++;
            var v = await slow;
            trace.push('got:' + v);
        })();
        setTimeout(function () { release('late'); }, 1000);
        // `result` is read after the pending thenable resumes; reading it
        // synchronously would snapshot the trace before the timer fires.
        setTimeout(function () { result = started + ':' + trace.join(','); }, 2000);
    "#,
    );
    assert_eq!(out, "1:got:late");
}

#[test]
fn await_on_a_timer_runs_the_prefix_exactly_once() {
    let out = eval_with_timers(
        r#"
        var started = 0;
        var trace = [];
        (async function () {
            started++;
            trace.push('start');
            var v = await new Promise(function (r) { setTimeout(function () { r('t'); }, 20); });
            trace.push('resumed:' + v);
        })();
        setTimeout(function () { result = started + ':' + trace.join(','); }, 100);
    "#,
    );
    assert_eq!(out, "1:start,resumed:t");
}

#[test]
fn locals_are_intact_after_a_timer_await() {
    let out = eval_with_timers(
        r#"
        var out = 'pending';
        (async function () {
            var a = 41;
            var box = { v: 'kept' };
            await new Promise(function (r) { setTimeout(r, 5); });
            out = String(a + 1) + ':' + box.v;
        })();
        setTimeout(function () { result = out; }, 100);
    "#,
    );
    assert_eq!(out, "42:kept");
}

#[test]
fn await_in_a_loop_iterates_the_whole_sequence_in_order() {
    let out = eval_with_timers(
        r#"
        var seq = [];
        (async function () {
            for (var i = 0; i < 3; i++) {
                await new Promise(function (r) { setTimeout(r, 1); });
                seq.push(i);
            }
            for (const item of ['a', 'b']) {
                await new Promise(function (r) { setTimeout(r, 1); });
                seq.push(item);
            }
        })();
        setTimeout(function () { result = seq.join(',') + ':' + seq.length; }, 100);
    "#,
    );
    assert_eq!(out, "0,1,2,a,b:5");
}

#[test]
fn await_inside_try_runs_finally_exactly_once() {
    let out = eval_with_timers(
        r#"
        var fin = 0;
        var after = '';
        (async function () {
            try {
                await new Promise(function (r) { setTimeout(r, 1); });
                after = 'body';
            } finally {
                fin++;
            }
            after += ':finally';
        })();
        (async function () {
            try {
                await new Promise(function (r, j) { setTimeout(function () { r(); }, 1); });
                throw new Error('boom');
            } catch (e) {
                after += ':caught:' + e.message;
            } finally {
                fin++;
            }
        })();
        setTimeout(function () { result = after + ':' + fin; }, 100);
    "#,
    );
    assert_eq!(out, "body:finally:caught:boom:2");
}

#[test]
fn await_in_a_class_method_and_callback_keeps_state() {
    let out = eval_with_timers(
        r#"
        var log = [];
        class Loader {
            constructor() { this.n = 0; }
            async step() { this.n++; await new Promise(r => setTimeout(r, 1)); this.n++; return this.n; }
        }
        (async function () {
            const l = new Loader();
            log.push(await l.step());
            await new Promise(function (r) { setTimeout(function () {
                (async function () { log.push('cb'); await Promise.resolve(); log.push('cb2'); })();
                r();
            }, 2); });
            log.push(await l.step());
        })();
        setTimeout(function () { result = log.join(',') + ':' + JSON.stringify(log.length === 4); }, 100);
    "#,
    );
    assert_eq!(out, "2,cb,cb2,4:true");
}

#[test]
fn labeled_break_exits_the_labeled_block() {
    let out = eval(r#"
        let value = null;
        outer: {
            for (let q = 3; q >= 0; q--) {
                for (let k = 0; k < 1; k++) {
                    if (q === 2) {
                        value = "HIT";
                        break outer;
                    }
                }
            }
            value = "MISS";
        }
        result = value;
    "#);
    assert_eq!(out, "HIT");
}

#[test]
fn labeled_continue_targets_the_outer_loop() {
    let out = eval(r#"
        const log = [];
        outer: for (let i = 0; i < 3; i++) {
            for (let j = 0; j < 3; j++) {
                if (j === 1) continue outer;
                log.push(i + ":" + j);
            }
        }
        result = log.join(",");
    "#);
    assert_eq!(out, "0:0,1:0,2:0");
}

#[test]
fn labeled_break_unwinds_out_of_a_switch() {
    let out = eval(r#"
        const log = [];
        outer: {
            switch (1) {
                case 1:
                    log.push("a");
                    break outer;
            }
            log.push("b");
        }
        log.push("c");
        result = log.join(",");
    "#);
    assert_eq!(out, "a,c");
}

#[test]
fn labeled_break_runs_finally_and_keeps_unlabeled_breaks_local() {
    let out = eval(r#"
        const log = [];
        outer: {
            try {
                for (let i = 0; i < 3; i++) {
                    switch (i) {
                        case 1:
                            break;
                        default:
                            log.push(i);
                    }
                    if (i === 2) break outer;
                }
            } finally {
                log.push("finally");
            }
        }
        result = log.join(",");
    "#);
    assert_eq!(out, "0,2,finally");
}

#[test]
fn var_declared_in_for_in_belongs_to_its_function() {
    let out = eval(r#"
        function helper() {
            var fn = function () { for (var fn in { a: 1, b: 2 }) {} return typeof fn; };
            var first = fn();
            return first + ':' + typeof fn;
        }
        result = helper();
    "#);
    assert_eq!(out, "string:function");
}

#[test]
fn url_objects_stringify_to_their_href() {
    let out = eval(r#"
        const u = new URL('https://example.com/a?b=1');
        const resolved = String(new URL('./c.js', u));
        result = String(u) + '|' + resolved + '|' + JSON.stringify({ u });
    "#);
    assert_eq!(
        out,
        "https://example.com/a?b=1|https://example.com/c.js|{\"u\":\"https://example.com/a?b=1\"}"
    );
}

#[test]
fn to_string_honours_page_overrides() {
    // MDN's l10n helper returns a function with an own `toString`; lit
    // renders it through `String(value)`.
    let out = eval(r#"
        const f = function () {};
        f.toString = () => 'Ad';
        const tp = { [Symbol.toPrimitive](hint) { return 'tp:' + hint; } };
        class Custom extends Error { toString() { return 'custom'; } }
        result = [String(f), `${f}`, [f].join(), String(tp), tp + '', String(new Custom('m')),
                  String(function g() {}).startsWith('function g')].join('|');
    "#);
    assert_eq!(out, "Ad|Ad|Ad|tp:string|tp:default|custom|true");
}

#[test]
fn subclasses_of_builtins_keep_their_prototype() {
    let out = eval(r#"
        class E extends Error { constructor(m) { super(m); this.name = 'E'; } extra() { return 1; } }
        class Implicit extends Error {}
        class A extends Array { sum() { return this.reduce((a, b) => a + b, 0); } }
        class P extends Promise {}
        const a = new A(); a.push(2, 3);
        const e = new E('boom');
        result = [e instanceof E, e instanceof Error, e.extra(), e.message,
                  new Implicit('q') instanceof Implicit, a instanceof A, a.sum(), Array.isArray(a),
                  new P(() => {}) instanceof P].join(',');
    "#);
    assert_eq!(out, "true,true,1,boom,true,true,5,true,true");
}

#[test]
fn typed_arrays_share_their_buffer() {
    let out = eval(r#"
        const b = new ArrayBuffer(8);
        const u = new Uint8Array(b);
        new Float64Array(b)[0] = 1.5;
        const dv = new DataView(b);
        dv.setUint16(0, 0x1234);
        const x = new Uint8Array(3); x[0] = 300; x[1] = -1; x[2] = 1.7;
        const c = new Uint8ClampedArray([300, -5, 2.5]);
        const s = new Uint8Array([1, 2, 3, 4, 5]);
        s.subarray(1, 4)[0] = 99;
        result = [u[7], u[0], u.buffer === b, new Int16Array(b).length, x.join(), c.join(),
                  new Int8Array([127, 128, 255]).join(), s[1], s.slice(-2).join(),
                  dv.getUint16(0, true), Object.prototype.toString.call(s),
                  new TextDecoder().decode(new TextEncoder().encode('héllo')),
                  String(new BigInt64Array([-5n])[0]), Array.isArray(s)].join('|');
    "#);
    assert_eq!(out, "63|18|true|4|44,255,1|255,0,2|127,-128,-1|99|4,5|13330|[object Uint8Array]|héllo|-5|false");
}

#[test]
fn error_constructor_accepts_a_cause_option() {
    // ES2022 `new Error(msg, { cause })`. Libraries (Node polyfills, fetch
    // wrappers) read `err.cause`, and the property is non-enumerable.
    let out = eval(r#"
        const inner = new Error('disk full');
        const outer = new Error('upload failed', { cause: inner });
        const typed = new TypeError('bad value', { cause: 7 });
        const plain = new Error('plain');
        const inherited = new Error('wrapper', Object.create({ cause: 'from proto' }));
        result = [outer.cause === inner, typed.cause, 'cause' in plain,
                  Object.keys(outer).indexOf('cause'), 'cause' in outer,
                  Object.getOwnPropertyDescriptor(outer, 'cause').enumerable,
                  inherited.cause, new Error('x', { cause: undefined }).cause === undefined].join('|');
    "#);
    assert_eq!(out, "true|7|false|-1|true|false|from proto|true");
}

#[test]
fn shutdown_frees_unreachable_object_cycles() {
    // A discarded object that points at itself is unreachable, but `Rc` cannot
    // free it. Page teardown must sweep it so navigations do not keep growing.
    let mut it = Interp::new(Box::new(NullHost::default()));
    let value = it
        .eval_script(
            "(function () { function leaked() {}; const o = { self: null }; o.self = o; o.fn = leaked; return o; })()",
        )
        .unwrap();
    let weak = match &value {
        Value::Object(o) => Rc::downgrade(o),
        _ => panic!("expected an object"),
    };
    drop(value);
    it.shutdown();
    drop(it);
    assert!(weak.upgrade().is_none(), "self-referential object survived shutdown");
}

#[test]
fn shutdown_frees_a_function_prototype_cycle() {
    let mut it = Interp::new(Box::new(NullHost::default()));
    let value = it.eval_script("(function () { return function temp() {}; })()").unwrap();
    let weak = match &value {
        Value::Object(o) => Rc::downgrade(o),
        _ => panic!("expected a function object"),
    };
    drop(value);
    it.shutdown();
    drop(it);
    assert!(weak.upgrade().is_none(), "function/prototype cycle survived shutdown");
}

#[test]
fn json_stringify_handles_replacer_indent_and_cycles() {
    let out = eval(r#"
        var a = { x: 1 }; a.self = a;
        var cyc; try { JSON.stringify(a); } catch (e) { cyc = e instanceof TypeError; }
        result = [
            JSON.stringify({ a: [1, { b: 'x' }], d: undefined, e: [] }, null, 2),
            JSON.stringify({ a: 1, b: 2, c: { a: 3, z: 4 } }, ['a', 'c']),
            JSON.stringify({ n: 5, s: 'x' }, function (k, v) { return typeof v === 'number' ? v * 2 : v; }),
            JSON.stringify([undefined, function () {}]),
            String(JSON.stringify(undefined)),
            JSON.stringify(new Number(3)),
            JSON.stringify({ k: 1 }, null, '--'),
            cyc
        ].join('|');
    "#);
    assert_eq!(
        out,
        "{\n  \"a\": [\n    1,\n    {\n      \"b\": \"x\"\n    }\n  ],\n  \"e\": []\n}|{\"a\":1,\"c\":{\"a\":3}}|{\"n\":10,\"s\":\"x\"}|[null,null]|undefined|3|{\n--\"k\": 1\n}|true"
    );
}

#[test]
fn tagged_templates_see_raw_strings_and_private_brand_checks_work() {
    let out = eval(r#"
        function tag(s) { return s.raw.join('#') + '/' + s.join('#'); }
        class C { #x = 1; static has(o) { return #x in o; } }
        result = [tag`a\n${1}b\t`, String.raw`x\ty${2}z`, String.raw({ raw: ['p', 'q'] }, 9),
                  C.has(new C()), C.has({})].join('|');
    "#);
    assert_eq!(out, "a\\n#b\\t/a\n#b\t|x\\ty2z|p9q|true|false");
}

#[test]
fn error_names_come_from_the_prototype_chain() {
    let out = eval(r#"
        class V extends Error {}
        V.prototype.name = 'V';
        var t; try { null.x; } catch (e) { t = e.name; }
        result = [String(new V('m')), new V('m').name, String(new TypeError('t')), t,
                  Object.prototype.hasOwnProperty.call(new Error('x'), 'name'),
                  new Error('').toString(), JSON.stringify(new Error('q'))].join('|');
    "#);
    assert_eq!(out, "V: m|V|TypeError: t|TypeError|false|Error|{}");
}

#[test]
fn long_string_concatenation_builds_ropes() {
    // `+=` in a loop links strings instead of copying them; reading the
    // result flattens it once. Mixed sides, comparison and slicing still
    // see ordinary string values.
    let out = eval(r#"
        let s = '';
        for (let i = 0; i < 300000; i++) s += 'ab' + (i % 10);
        let t = 'x'.repeat(300) + 1 + 'y'.repeat(300);
        result = [s.length, s.slice(0, 6), s.slice(-3), s === s + '', t.length, t[300],
                  ('a'.repeat(300) + 'b') < ('a'.repeat(300) + 'c'), typeof s].join(',');
    "#);
    assert_eq!(out, "900000,ab0ab1,ab9,true,601,1,true,string");
}

#[test]
fn async_function_exports_parse() {
    let m = veyra_js::parser::parse_module(
        "export async function mount() { await 1 }\nexport default async function () {}\nawait 0;",
    )
    .expect("module parses");
    let names: Vec<_> = m.exports.iter().map(|(e, _)| e.as_str()).collect();
    assert!(names.contains(&"mount") && names.contains(&"default"), "{names:?}");
}

#[test]
fn block_function_declarations_close_over_the_block() {
    // A function declared in a block sees the block's let/const (three.js's
    // examples declare their animation loop that way inside `try`), and
    // Annex B also gives it a function-scope binding once the block runs.
    let out = eval(r#"
        const a = (function(){ try { const k = 5; function f(){ return k; } return f(); } catch (e) { return 'ERR ' + e.message; } })();
        const b = (function(){ var before = typeof g; { let n = 7; function g(){ return n; } } return before + ',' + g(); })();
        const c = (function(){ var out = []; for (let i = 0; i < 3; i++) { function m(){ return i; } out.push(m); } return out.map(f => f()).join(''); })();
        result = a + '|' + b + '|' + c;
    "#);
    assert_eq!(out, "5|undefined,7|012");
}

/// `Function.prototype.toString` and `String(fn)` return the exact source text
/// a user function was parsed from, which is how Chromium answers too. Every
/// expected string below was read from Chromium 1255 (the browser this project
/// diffs against) for the same source, so a change here is a real drift.
#[test]
fn function_to_string_matches_chromium() {
    let out = eval(r#"
        function decl(a, b) { return a + b; }
        var fexpr = function namedExpr(x) { return x; };
        var anon = function (y) { return y; };
        var arrow = (x) => x * 2;
        var arrowBody = x => { return x; };
        var asyncFn = async function af() { return 1; };
        var gen = function* g() { yield 1; };
        var obj = { m(a) { return a; }, get p() { return 1; }, set p(v) {}, async am() {}, *gm() {} };
        class C { foo() { return 1; } static bar() {} get baz() { return 1; } constructor() {} }
        result = [
            String(decl),
            String(fexpr),
            String(anon),
            String(arrow),
            String(arrowBody),
            String(asyncFn),
            String(gen),
            String(obj.m),
            String(obj.gm),
            String(obj.am),
            String(Array.prototype.push),
            String(decl.bind(null)),
            decl.bind(null).name,
            String(C.prototype.foo),
            Function.prototype.toString.call(decl)
        ].join('\n');
    "#);
    assert_eq!(
        out,
        "function decl(a, b) { return a + b; }\n\
         function namedExpr(x) { return x; }\n\
         function (y) { return y; }\n\
         (x) => x * 2\n\
         x => { return x; }\n\
         async function af() { return 1; }\n\
         function* g() { yield 1; }\n\
         m(a) { return a; }\n\
         *gm() {}\n\
         async am() {}\n\
         function push() { [native code] }\n\
         function () { [native code] }\n\
         bound decl\n\
         foo() { return 1; }\n\
         function decl(a, b) { return a + b; }"
    );
}

/// A span is an offset into the text the function was parsed from, so a body
/// that contains the text of another function must print its own copy of it
/// and not the inner function's slice.
#[test]
fn function_source_span_keeps_nested_text() {
    let out = eval(r#"
        var outer = function out() {
            var inner = function inn() { return 'inner-text'; };
            return String(inner);
        };
        result = String(outer) + '\n---\n' + outer();
    "#);
    assert_eq!(
        out,
        "function out() {\n            var inner = function inn() { return 'inner-text'; };\n            return String(inner);\n        }\n---\nfunction inn() { return 'inner-text'; }"
    );
}

/// A class constructor prints its constructor method's text; Chromium prints
/// the whole class. Recorded here so the difference is deliberate, not a
/// surprise (see round 27 in `docs/HANDOFF.md`).
#[test]
fn class_constructor_to_string_is_documented_difference() {
    let out = eval(r#"
        class C { constructor(x) { this.x = x; } }
        result = String(C);
    "#);
    assert_eq!(out, "constructor(x) { this.x = x; }");
}

/// A closure takes the name it is assigned to, the way engines infer it, and
/// stack frames print that name: a trace of a chain reads `outer`, `middle`,
/// `inner` instead of `anonymous` for every frame.
#[test]
fn trace_names_each_function_in_a_chain() {
    let out = eval(r#"
        var outer = function () {
            var middle = () => inner();
            var inner = function () { throw new Error('boom'); };
            return middle();
        };
        var names = [outer.name, outer.__middle || ''];
        var order = [];
        try {
            (function first() { (function second() { (function third() { throw new Error('deep'); })(); })(); })();
        } catch (e) {
            order = e.stack.split('\n').slice(1, 4);
        }
        var assigned = {};
        assigned.handler = function () {};
        var obj = { method: () => 1 };
        var field = class { run = () => 1; };
        var stack = [];
        try { outer(); } catch (e) { stack = e.stack.split('\n').slice(1, 3); }
        result = [
            assigned.handler.name,
            obj.method.name,
            new field().run.name,
            order[0].replace(/\s+at |[@:]\d+.*$/g, ''),
            order[1].replace(/\s+at |[@:]\d+.*$/g, ''),
            order[2].replace(/\s+at |[@:]\d+.*$/g, ''),
            stack[0].replace(/\s+at |[@:]\d+.*$/g, '')
        ].join(',');
    "#);
    assert_eq!(out, "handler,method,run,third,second,first,inner");
}
