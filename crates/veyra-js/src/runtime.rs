//! The interpreter: environments, expressions, statements, calls, classes,
//! promises, timers and the microtask queue.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

use std::hash::Hasher;

use veyra_common::json;

use crate::ast::*;
use crate::builtins;
use crate::host::Host;
use crate::value::*;

/// Deepest JavaScript call nesting before `RangeError: maximum call stack
/// size exceeded`. The tree-walking interpreter spends roughly 8-30 KB of
/// native stack per JS call, so the safe depth depends on the thread running
/// it: 500 fits the 2 MB of a test thread or an embedder's default, and the
/// browser raises it (to Chromium's order of 10k frames) once it runs the
/// engine on a large stack. Too low a limit breaks deep-but-legitimate
/// recursion (parsers, tree renderers); too high a one overflows the native
/// stack and kills the process, which on Windows' 1 MB main thread was what
/// visiting heavy pages did.
pub static MAX_CALL_DEPTH: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(500);

/// Depth at which the runaway-recursion safety net starts counting. Below it
/// the check costs one compare, and no page reaches it except a real loop.
const REENTRY_GATE: usize = 200;
/// How many frames of the *same* function are allowed above the gate. The
/// browser's frame limit is `MAX_CALL_DEPTH` (500), so this always trips first
/// and turns a stack death into a cut.
const REENTRY_CAP: usize = 400;

/// `VEYRA_RECURSION_CAP=0` disables the cut.
fn recursion_cap_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| match std::env::var("VEYRA_RECURSION_CAP") {
        Ok(v) => !(v == "0" || v.eq_ignore_ascii_case("false")),
        Err(_) => true,
    })
}

pub type Job = Box<dyn FnOnce(&mut Interp) -> Result<(), JsError>>;

pub struct Timer {
    pub id: f64,
    pub due: f64,
    pub repeat: Option<f64>,
    pub callback: Value,
    pub args: Vec<Value>,
}

/// Lifecycle of a resumable module evaluation.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ModuleRunState {
    Running,
    Done,
    Failed,
}

/// A module body evaluated through the generator state machine so top-level
/// `await` can suspend and continue, including across event-loop turns.
pub struct ModuleRun {
    pub gen: Rc<RefCell<GenState>>,
    pub state: ModuleRunState,
    pub error: Option<JsError>,
    pub result: Value,
    pub exports: HashMap<String, Value>,
    pub export_names: Vec<(String, String)>,
    pub namespace: Option<Value>,
}

enum ModuleAwaitAction {
    Next(Value),
    Throw(Value),
    Waiting,
    Failed(JsError),
}

pub struct Intrinsics {
    pub object_proto: ObjRef,
    pub function_proto: ObjRef,
    pub array_proto: ObjRef,
    pub string_proto: ObjRef,
    pub number_proto: ObjRef,
    pub boolean_proto: ObjRef,
    pub error_proto: ObjRef,
    pub type_error_proto: ObjRef,
    pub range_error_proto: ObjRef,
    pub syntax_error_proto: ObjRef,
    pub reference_error_proto: ObjRef,
    pub date_proto: ObjRef,
    pub regexp_proto: ObjRef,
    pub map_proto: ObjRef,
    pub set_proto: ObjRef,
    pub promise_proto: ObjRef,
    /// `Symbol.prototype` and `BigInt.prototype`: what member access on a
    /// symbol or bigint primitive reads (`sym.description`, `n.toString(2)`).
    pub symbol_proto: ObjRef,
    pub bigint_proto: ObjRef,
}

impl Intrinsics {
    /// Every built-in prototype, for teardown.
    pub fn protos(&self) -> [&ObjRef; 18] {
        [
            &self.object_proto,
            &self.function_proto,
            &self.array_proto,
            &self.string_proto,
            &self.number_proto,
            &self.boolean_proto,
            &self.error_proto,
            &self.type_error_proto,
            &self.range_error_proto,
            &self.syntax_error_proto,
            &self.reference_error_proto,
            &self.date_proto,
            &self.regexp_proto,
            &self.map_proto,
            &self.set_proto,
            &self.promise_proto,
            &self.symbol_proto,
            &self.bigint_proto,
        ]
    }
}

enum Ref {
    Env(EnvRef, String),
    Member(Value, String, u64),
}

#[derive(Clone, PartialEq, Eq)]
enum Completion {
    Normal,
    Return,
    Break(Option<String>),
    Continue(Option<String>),
}

impl Completion {
    /// A `break`/`continue` targets this loop when it carries no label or the
    /// label of the loop itself. Anything else must keep unwinding outward.
    fn targets(&self, label: Option<&str>) -> bool {
        match self {
            Completion::Break(l) | Completion::Continue(l) => {
                l.is_none() || l.as_deref() == label
            }
            _ => false,
        }
    }
}

static LAST_SAMPLE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Direct-mapped property caches. A slot is keyed by the property name and the
/// receiver's shape; a hit validates the whole shape chain, so a prototype
/// change or a property added anywhere along it falls back to the normal walk.
/// Accessors and proxies are deliberately never cached.
const MEMBER_CACHE_SIZE: usize = 2048;

#[derive(Clone)]
struct MemberGetCacheEntry {
    site: u64,
    /// Safety net for a site-id collision (two separately compiled functions
    /// whose offsets coincide): a cache entry may only serve its own name.
    key: Box<str>,
    receiver_shape: u64,
    /// Every object from the receiver to the owner, with the structural shape
    /// it had when this entry was made. Comparing each shape catches shadowing
    /// and property addition/deletion anywhere in the chain.
    chain: Vec<(ObjRef, u64)>,
    owner: Option<ObjRef>,
    owner_version: u64,
    value: Value,
}

struct MemberSetCacheEntry {
    site: u64,
    key: Box<str>,
    shape: u64,
}

/// Hands every interpreter a distinct world id, so a listener list shared by
/// the page and its content worlds can tell whose callback is whose.
static NEXT_WORLD_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub struct Interp {
    pub global: ObjRef,
    pub global_env: EnvRef,
    /// Identity of this interpreter's JavaScript world. DOM listeners are
    /// registered per world: a content script's callback must run in the
    /// content world's heap, not the page's.
    pub world_id: u64,
    /// Every object/environment this interpreter allocated, so shutdown can
    /// detach cycles that are no longer reachable from any root.
    pub registry: Rc<ObjectRegistry>,
    pub intrinsics: Intrinsics,
    pub host: Box<dyn Host>,
    pub microtasks: VecDeque<Job>,
    /// Called when the microtask queue drains; returns true when it ran
    /// script (the embedder's mutation observer delivery), in which case the
    /// queue is drained again.
    pub checkpoint_hook: Option<Rc<dyn Fn(&mut Interp) -> Result<bool, JsError>>>,
    pub timers: Vec<Timer>,
    pub next_timer: f64,
    pub depth: usize,
    /// Name of the most recent native (host) call, kept only for
    /// `VEYRA_TRACE_RECURSION` so a trace line can say which API the engine
    /// was inside just before it re-entered JavaScript.
    pub trace_last_native: String,
    /// Set by `VEYRA_TRACE_NATIVES=1`: print every native call and its arguments
    /// once the recursion trace is active. Off by default; one flag test per
    /// native call while tracing.
    pub trace_natives: bool,
    /// True once the recursion safety net has logged its one line.
    pub reentry_logged: bool,
    pub constructing: bool,
    /// Custom-element upgrades invoke a class constructor with an existing
    /// wrapper as `this`; ordinary calls must not be able to do that.
    pub allow_class_call: bool,
    pub now: f64,
    /// Nesting depth of timer callbacks; an `await` inside a timer must
    /// suspend instead of synchronously driving the timer queue again.
    pub timer_depth: usize,
    /// Work counters for the phase profile: checkpoint/timer batches and
    /// the time they took. Each loop already takes a clock reading for its
    /// trace line, so this adds only an add and a store per batch.
    pub microtask_batches: u64,
    pub microtask_batch_ns: u64,
    pub microtask_jobs: u64,
    pub microtask_job_ns: u64,
    pub timer_batches: u64,
    pub timer_batch_ns: u64,
    pub timer_callbacks: u64,
    pub timer_callback_ns: u64,
    pub timer_micro_ns: u64,
    /// Sum of elapsed time of native calls nested inside another native call,
    /// used only when the opt-in profiler is on to compute self time.
    prof_native_children_ns: u64,
    /// Nesting depth of microtasks/host callbacks; an `await` in a task must
    /// suspend so the page event loop can resume it when the promise settles.
    pub task_depth: usize,
    /// Nesting depth of synchronous await settling; reactions that run while
    /// settling must suspend rather than start another timer drain.
    pub settle_depth: usize,
    pub steps: u64,
    /// Source line of the statement currently executing, used in error stacks.
    pub current_line: u32,
    pub step_limit: u64,
    /// Answers a global name nothing defines: the host's window named
    /// properties (`<div id=foo>` is `window.foo` and the bare `foo`).
    pub named_global: Option<Rc<dyn Fn(&mut Interp, &str) -> Option<Value>>>,
    pub step_log: bool,
    /// Label of the loop statement currently being entered, set by a labeled
    /// statement so `break`/`continue` can tell whether they target it.
    loop_label: Option<String>,
    pub started: std::time::Instant,
    turn_started: std::time::Instant,
    turn_limit_ms: u64,
    pub regex_cache: HashMap<String, regress::Regex>,
    /// Compiled function bodies, keyed by the function node's address. The
    /// weak reference means a reused address is only trusted while that exact
    /// node is still alive, and the cache never keeps an AST alive.
    pub(crate) bytecode_cache: HashMap<usize, (std::rc::Weak<crate::ast::FnNode>, Rc<crate::bytecode::Chunk>)>,
    /// Per function node: does its body read `arguments`? Decided once by
    /// `crate::scan`, because building the binding on every call cost 60 % of
    /// a call (see `bind_env`).
    arguments_needed_cache: HashMap<usize, (std::rc::Weak<crate::ast::FnNode>, bool)>,
    /// Bodies the VM refused once, so a hot function that uses `try`, a
    /// computed key or `for…of` is not re-walked on every call. Same weak
    /// guard as the chunk cache: a reused address is only trusted while that
    /// exact node is alive.
    pub(crate) bytecode_failed: HashMap<usize, std::rc::Weak<crate::ast::FnNode>>,
    /// How many `compile_function` calls ran, and how many returned nothing.
    /// A failing body used to be re-compiled on every call; these two numbers
    /// are the measurement for that fix.
    pub bytecode_compile_attempts: u64,
    pub bytecode_compile_failures: u64,
    /// Whether scripts and function bodies may run as bytecode. The VM is the
    /// default path now that it wins the member, call and method benchmarks;
    /// `VEYRA_NO_BYTECODE=1` turns it off without a rebuild, for bisecting a
    /// behaviour change against the tree-walker.
    pub bytecode_enabled: bool,
    /// How many chunks have run, for tests and diagnostics.
    pub bytecode_runs: u64,
    /// Calls that took the direct-slot compiled fast path.
    pub bytecode_fast_calls: u64,
    pub stack: Vec<Rc<str>>,
    /// The user functions being executed, innermost last: `import()` in a
    /// function resolves against the script that defined it.
    running_functions: Vec<Rc<UserFunction>>,
    /// `VEYRA_DEBUG_THROWS`, read once. Property access consulted the
    /// environment on every single access, and the process-wide lock behind
    /// `env::var_os` made the interpreter's hottest path several times slower
    /// than the work it was guarding.
    debug_throws: bool,
    /// `VEYRA_DEBUG_GEN`, read once: the generator step loop checked it on
    /// every step, which put an environment lookup in async code's hot path.
    debug_gen: bool,
    /// `new.target` for each active non-arrow function frame. Arrow frames
    /// inherit the value from their enclosing function.
    new_targets: Vec<Option<Value>>,
    /// The target consumed by the next user-function call started by `new` or
    /// `super`.
    pending_new_target: Option<Value>,
    pub current_source: Option<String>,
    /// Optional kill switch for a worker thread: checked by the interpreter's
    /// periodic turn check so `terminate()` can stop a busy loop.
    pub abort_flag: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    pub output: Vec<String>,
    pub symbol_seq: u64,
    /// Prototypes of ArrayBuffer, DataView and the typed arrays.
    pub typed: Option<crate::typed::TypedProtos>,
    pub symbol_registry: HashMap<String, String>,
    yield_stack: Vec<Vec<Value>>,
    /// The promise an async body suspended on at its last pending `await`.
    async_suspend: Option<Value>,
    /// Frame captured when an async body suspends: the live environment and
    /// the index of the statement containing the pending `await`. Resuming
    /// from here avoids re-running statements before the await.
    async_frame: Option<(EnvRef, usize)>,
    /// Settled value (or rejection) delivered to the first `await` executed
    /// after a continuation resume.
    async_override: Option<Result<Value, Value>>,
    /// The generator whose body is currently executing, if any. `yield`
    /// consults it to route a value out and to record where it suspended.
    gen_current: Option<Rc<RefCell<GenState>>>,
    /// How many `await`s suspended and how many times a suspended async body
    /// was replayed. Exposed for `VEYRA_DEBUG_ASYNC` diagnostics.
    pub async_suspends: u64,
    pub async_resumes: u64,
    rng: u64,
    /// Dynamic `import()` requests for the host to resolve after a turn.
    pending_imports: Vec<(String, String, Value, Value)>,
    throw_traces: usize,
    /// Byte offset (within `current_source`) of the member access currently
    /// being evaluated, so runtime errors can name their call site.
    member_offset: u32,
    /// Ring buffer of the most recent member accesses (offset, key), kept for
    /// diagnosing a failure that happens inside a native caller.
    member_log: std::collections::VecDeque<(u32, String)>,
    /// Under `VEYRA_DEBUG_THROWS`, script texts keyed by source name, so a
    /// failed member access can print the code around its offset.
    debug_sources: std::collections::HashMap<String, String>,
    /// Inline property caches for named loads and stores. `VEYRA_NO_MEMBER_CACHE`
    /// disables them for parity checks and for diagnosing a stale lookup. They
    /// live at the end so their presence does not move the hot interpreter
    /// fields that the call benchmark measures.
    pub member_cache_enabled: bool,
    /// Extension contexts run under a strict CSP: dynamic code generation is
    /// disabled rather than being allowed and merely documented.
    pub extension_csp: bool,
    member_get_cache: Vec<Option<MemberGetCacheEntry>>,
    member_set_cache: Vec<Option<MemberSetCacheEntry>>,
    /// Unique namespace for the top-level script currently executing. Each
    /// function stores the namespace of the source it was parsed from, which
    /// makes `(site_base, source offset)` unique across inline scripts.
    current_site_base: u64,
}

impl Interp {
    pub fn new(host: Box<dyn Host>) -> Interp {
        let registry = ObjectRegistry::new();
        let _registry_guard = RegistryGuard::enter(registry.clone());
        let object_proto = new_object(None);
        let function_proto_value = make_native_value(
            "Function.prototype",
            0,
            Some(object_proto.clone()),
            Rc::new(|_, _, _| Ok(Value::Undefined)),
        );
        let function_proto = function_proto_value.as_object().unwrap().clone();

        let plain = |p: &ObjRef| new_object(Some(p.clone()));
        let array_proto = plain(&object_proto);
        let string_proto = plain(&object_proto);
        let number_proto = plain(&object_proto);
        let boolean_proto = plain(&object_proto);
        let error_proto = plain(&object_proto);
        let type_error_proto = new_object(Some(error_proto.clone()));
        let range_error_proto = new_object(Some(error_proto.clone()));
        let syntax_error_proto = new_object(Some(error_proto.clone()));
        let reference_error_proto = new_object(Some(error_proto.clone()));
        let date_proto = plain(&object_proto);
        let regexp_proto = plain(&object_proto);
        let map_proto = plain(&object_proto);
        let set_proto = plain(&object_proto);
        let promise_proto = plain(&object_proto);
        let symbol_proto = plain(&object_proto);
        let bigint_proto = plain(&object_proto);

        let intrinsics = Intrinsics {
            object_proto: object_proto.clone(),
            function_proto,
            array_proto,
            string_proto,
            number_proto,
            boolean_proto,
            error_proto,
            type_error_proto,
            range_error_proto,
            syntax_error_proto,
            reference_error_proto,
            date_proto,
            regexp_proto,
            map_proto,
            set_proto,
            promise_proto,
            symbol_proto,
            bigint_proto,
        };
        let global = new_object(Some(object_proto));
        let global_env = Rc::new(RefCell::new(Env {
            vars: crate::fasthash::FastMap::default(),
            parent: None,
            this: Value::Object(global.clone()),
            is_function: true,
            global: Some(global.clone()),
            home: None,
            with_object: None,
            has_with: false,
        }));
        let mut interp = Interp {
            global,
            global_env,
            world_id: NEXT_WORLD_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            registry,
            intrinsics,
            host,
            microtasks: VecDeque::new(),
            timer_depth: 0,
            microtask_batches: 0,
            microtask_batch_ns: 0,
            microtask_jobs: 0,
            microtask_job_ns: 0,
            timer_batches: 0,
            timer_batch_ns: 0,
            timer_callbacks: 0,
            timer_callback_ns: 0,
            timer_micro_ns: 0,
            prof_native_children_ns: 0,
            task_depth: 0,
            settle_depth: 0,
            checkpoint_hook: None,
            timers: Vec::new(),
            next_timer: 1.0,
            depth: 0,
            trace_last_native: String::new(),
            trace_natives: std::env::var_os("VEYRA_TRACE_NATIVES")
                .map(|v| v != "0" && !v.eq_ignore_ascii_case("false"))
                .unwrap_or(false),
            reentry_logged: false,
            constructing: false,
            allow_class_call: false,
            now: 0.0,
            steps: 0,
            current_line: 0,
            named_global: None,
            step_limit: std::env::var("VEYRA_MAX_STEPS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(50_000_000),
            step_log: std::env::var("VEYRA_STEP_LOG").is_ok(),
            debug_throws: std::env::var_os("VEYRA_DEBUG_THROWS").is_some(),
            debug_gen: std::env::var_os("VEYRA_DEBUG_GEN").is_some(),
            loop_label: None,
            started: std::time::Instant::now(),
            turn_started: std::time::Instant::now(),
            // A browser does not stop a script that takes longer than a few
            // seconds: React's scheduler can run for tens of seconds in this
            // interpreter on a bundle like GitHub's, and killing it at 5s left
            // the page server-rendered with its fade-in never cleared. The cap
            // only exists so a runaway loop cannot wedge the process, so it is
            // far above any real hydration: GitHub's landing-page bundle runs
            // one 190s turn here and React aborts the render (minified error
            // #327) if that turn is cut short. The step limit is what actually
            // stops a spinning loop quickly.
            turn_limit_ms: std::env::var("VEYRA_JS_TIME_LIMIT_MS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(300_000),
            regex_cache: HashMap::new(),
            bytecode_cache: HashMap::new(),
            arguments_needed_cache: HashMap::new(),
            bytecode_failed: HashMap::new(),
            bytecode_compile_attempts: 0,
            bytecode_compile_failures: 0,
            // Default on: the VM now beats the tree-walker on method and call
            // as well as arithmetic and member reads. A script or function it
            // cannot compile falls back to the tree-walker automatically.
            bytecode_enabled: std::env::var_os("VEYRA_NO_BYTECODE").is_none(),
            bytecode_runs: 0,
            bytecode_fast_calls: 0,
            member_cache_enabled: std::env::var_os("VEYRA_NO_MEMBER_CACHE").is_none(),
            extension_csp: false,
            member_get_cache: (0..MEMBER_CACHE_SIZE).map(|_| None).collect(),
            member_set_cache: (0..MEMBER_CACHE_SIZE).map(|_| None).collect(),
            stack: Vec::new(),
            running_functions: Vec::new(),
            new_targets: Vec::new(),
            pending_new_target: None,
            current_source: None,
            abort_flag: None,
            output: Vec::new(),
            symbol_seq: 1,
            typed: None,
            symbol_registry: HashMap::new(),
            yield_stack: Vec::new(),
            async_suspend: None,
            async_frame: None,
            async_override: None,
            gen_current: None,
            async_suspends: 0,
            async_resumes: 0,
            rng: 0x2545_f491_4f6c_dd1d,
            pending_imports: Vec::new(),
            throw_traces: 0,
            member_offset: 0,
            member_log: std::collections::VecDeque::new(),
            debug_sources: std::collections::HashMap::new(),
            current_site_base: 0,
        };
        builtins::install(&mut interp);
        interp
    }

    // ------------------------------------------------------------------
    // Public API
    // ------------------------------------------------------------------

    /// Starts a new event-loop turn. Each turn gets a wall-clock budget so a
    /// runaway script or handler cannot freeze the browser indefinitely, and
    /// the interpreter step budget is restored: a page that keeps running
    /// callbacks, timers and frames would otherwise spend one shared allowance
    /// over its lifetime and then fail a perfectly ordinary turn with a
    /// spurious "script exceeded its step limit".
    pub fn begin_turn(&mut self) {
        self.turn_started = std::time::Instant::now();
        self.steps = 0;
    }

    /// Caps how long one script turn may run before it is aborted. The window
    /// sets a short cap so a page bootstrap cannot freeze input handling for
    /// minutes; batch callers keep the generous default.
    pub fn set_turn_limit_ms(&mut self, ms: u64) {
        self.turn_limit_ms = ms;
    }

    pub fn turn_limit_ms(&self) -> u64 {
        self.turn_limit_ms
    }

    /// Releases everything a finished page's interpreter owns.
    ///
    /// The object graph is full of `Rc` cycles: every object points at its
    /// prototype, every constructor's `prototype` points back at it, and the
    /// global object reaches the global environment that reaches the global
    /// object again. Dropping an `Interp` on its own therefore frees almost
    /// nothing, so a closed tab or a navigation kept its whole JS heap alive —
    /// and, through native bindings that capture the engine state, the DOM,
    /// layout tree, decoded images and font system with it. Clearing the roots
    /// while the pieces are still reachable breaks the cycles.
    pub fn shutdown(&mut self) {
        self.shutdown_with_roots(&[]);
    }

    /// Points object/environment allocation at this interpreter's registry
    /// while the guard lives. The embedder uses it around code that creates
    /// bindings directly on the interpreter.
    pub fn enter_registry(&self) -> RegistryGuard {
        RegistryGuard::enter(self.registry.clone())
    }

    /// Like `shutdown`, but also treats `roots` as live graph entries. The
    /// embedder passes its DOM wrappers and listener callbacks so the page's
    /// object graph is walked before those maps are cleared.
    pub fn shutdown_with_roots(&mut self, roots: &[Value]) {
        let _registry_guard = self.enter_registry();
        self.detach_graph(roots);
        // Anything still alive now is an unreachable cycle; detach it too.
        self.registry.sweep();
        self.microtasks.clear();
        self.timers.clear();
        self.pending_imports.clear();
        self.stack.clear();
        self.new_targets.clear();
        self.yield_stack.clear();
        self.regex_cache.clear();
        self.debug_sources.clear();
        self.member_log.clear();
        self.async_suspend = None;
        self.async_frame = None;
        self.async_override = None;
        self.gen_current = None;
        self.pending_new_target = None;
        self.current_source = None;
        self.global.borrow_mut().props.clear();
        if let Ok(mut env) = self.global_env.try_borrow_mut() {
            env.vars.clear();
            env.this = Value::Undefined;
            env.global = None;
            env.home = None;
            env.parent = None;
        }
        for proto in self.intrinsics.protos() {
            proto.borrow_mut().props.clear();
        }
        if let Some(t) = self.typed.take() {
            for proto in t.all() {
                proto.borrow_mut().props.clear();
            }
        }
    }

    /// Detaches every object and environment reachable from this
    /// interpreter's roots before they are dropped.
    ///
    /// The object graph is full of cycles that clearing `global` and the
    /// built-in prototypes does not break: a user function points at its
    /// `prototype` object, whose `constructor` points back at the function;
    /// a class points at its base; a closure environment points at functions
    /// that close over it. Those cycles kept each page's parsed scripts — the
    /// whole prelude plus every page script — alive for the rest of the
    /// process. Walking the graph while it is still reachable and clearing
    /// every node releases the ASTs, environments and wrapper objects.
    fn detach_graph(&self, extra_roots: &[Value]) {
        let mut objects = Vec::new();
        let mut envs = Vec::new();
        let mut seen_objects = HashSet::new();
        let mut seen_envs = HashSet::new();
        let mut seen_promises = HashSet::new();
        let mut seen_generators = HashSet::new();
        for value in extra_roots {
            graph_value(
                value,
                &mut objects,
                &mut envs,
                &mut seen_objects,
                &mut seen_envs,
                &mut seen_promises,
                &mut seen_generators,
            );
        }
        graph_object(
            &self.global,
            &mut objects,
            &mut envs,
            &mut seen_objects,
            &mut seen_envs,
            &mut seen_promises,
            &mut seen_generators,
        );
        graph_env(
            &self.global_env,
            &mut objects,
            &mut envs,
            &mut seen_objects,
            &mut seen_envs,
            &mut seen_promises,
            &mut seen_generators,
        );
        for proto in self.intrinsics.protos() {
            graph_object(
                proto,
                &mut objects,
                &mut envs,
                &mut seen_objects,
                &mut seen_envs,
                &mut seen_promises,
                &mut seen_generators,
            );
        }
        if let Some(typed) = &self.typed {
            for proto in typed.all() {
                graph_object(
                    &proto,
                    &mut objects,
                    &mut envs,
                    &mut seen_objects,
                    &mut seen_envs,
                    &mut seen_promises,
                    &mut seen_generators,
                );
            }
        }
        for timer in &self.timers {
            graph_value(
                &timer.callback,
                &mut objects,
                &mut envs,
                &mut seen_objects,
                &mut seen_envs,
                &mut seen_promises,
                &mut seen_generators,
            );
            for arg in &timer.args {
                graph_value(
                    arg,
                    &mut objects,
                    &mut envs,
                    &mut seen_objects,
                    &mut seen_envs,
                    &mut seen_promises,
                    &mut seen_generators,
                );
            }
        }
        if let Some(v) = &self.async_suspend {
            graph_value(
                v,
                &mut objects,
                &mut envs,
                &mut seen_objects,
                &mut seen_envs,
                &mut seen_promises,
                &mut seen_generators,
            );
        }
        if let Some((env, _)) = &self.async_frame {
            graph_env(
                env,
                &mut objects,
                &mut envs,
                &mut seen_objects,
                &mut seen_envs,
                &mut seen_promises,
                &mut seen_generators,
            );
        }
        if let Some(v) = &self.async_override {
            let v = match v {
                Ok(v) => v,
                Err(v) => v,
            };
            graph_value(
                v,
                &mut objects,
                &mut envs,
                &mut seen_objects,
                &mut seen_envs,
                &mut seen_promises,
                &mut seen_generators,
            );
        }
        if let Some(gen) = &self.gen_current {
            graph_generator(
                gen,
                &mut objects,
                &mut envs,
                &mut seen_objects,
                &mut seen_envs,
                &mut seen_promises,
                &mut seen_generators,
            );
        }
        for (_, _, resolve, reject) in &self.pending_imports {
            for v in [resolve, reject] {
                graph_value(
                    v,
                    &mut objects,
                    &mut envs,
                    &mut seen_objects,
                    &mut seen_envs,
                    &mut seen_promises,
                    &mut seen_generators,
                );
            }
        }
        for frame in &self.new_targets {
            if let Some(v) = frame {
                graph_value(
                    v,
                    &mut objects,
                    &mut envs,
                    &mut seen_objects,
                    &mut seen_envs,
                    &mut seen_promises,
                    &mut seen_generators,
                );
            }
        }
        for stack in &self.yield_stack {
            for v in stack {
                graph_value(
                    v,
                    &mut objects,
                    &mut envs,
                    &mut seen_objects,
                    &mut seen_envs,
                    &mut seen_promises,
                    &mut seen_generators,
                );
            }
        }
        for f in &self.running_functions {
            graph_function_rc(
                f,
                &mut objects,
                &mut envs,
                &mut seen_objects,
                &mut seen_envs,
                &mut seen_promises,
                &mut seen_generators,
            );
        }
        // Break every node: properties, prototype links, proxies, array and
        // map contents, function ASTs/environments and generator state.
        for obj in &objects {
            if let Ok(mut o) = obj.try_borrow_mut() {
                o.props.clear();
                o.proto = None;
                o.proxy = None;
                o.array_holes = None;
                o.kind = ObjKind::Ordinary;
            }
        }
        for env in &envs {
            if let Ok(mut e) = env.try_borrow_mut() {
                e.vars.clear();
                e.parent = None;
                e.this = Value::Undefined;
                e.global = None;
                e.home = None;
                e.with_object = None;
            }
        }
    }

    pub(crate) fn check_turn(&self) -> Result<(), JsError> {
        if let Some(flag) = &self.abort_flag {
            if flag.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(JsError::range_error("worker terminated"));
            }
        }
        if std::env::var_os("VEYRA_DEBUG_SAMPLE").is_some() {
            let ms = self.started.elapsed().as_millis() as u64;
            let thresh = std::env::var("VEYRA_DEBUG_SAMPLE_MS")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(1500);
            if self.turn_started.elapsed().as_millis() as u64 > thresh
                && ms > LAST_SAMPLE.load(std::sync::atomic::Ordering::Relaxed) + thresh.min(1000) / 2
            {
                LAST_SAMPLE.store(ms, std::sync::atomic::Ordering::Relaxed);
                let frames: Vec<&str> =
                    self.stack.iter().rev().take(6).map(|s| &**s).collect();
                eprintln!(
                    "[sample] turn={ms}ms steps={} depth={} offset={} frames={frames:?}",
                    self.steps,
                    self.stack.len(),
                    self.member_offset
                );
            }
        }
        if self.turn_limit_ms > 0
            && self.turn_started.elapsed().as_millis() as u64 > self.turn_limit_ms
        {
            return Err(JsError::range_error("script exceeded its time limit"));
        }
        Ok(())
    }

    #[inline]
    fn active_site_base(&self) -> u64 {
        if let Some(f) = self.running_functions.last() {
            f.site_base
        } else {
            // No script or function owns this access (a native host callback,
            // for instance). A zero base disables caching for it rather than
            // inventing a new site on every lookup.
            self.current_site_base
        }
    }

    #[inline]
    fn member_site(&self, offset: u32) -> u64 {
        let base = self.active_site_base();
        if base == 0 {
            0
        } else {
            (base << 32) | offset as u64
        }
    }

    pub fn eval_script(&mut self, src: &str) -> Result<Value, JsError> {
        let previous = self.current_site_base;
        self.current_site_base = next_shape_id();
        let result = self.eval_script_inner(src);
        self.current_site_base = previous;
        result
    }

    fn eval_script_inner(&mut self, src: &str) -> Result<Value, JsError> {
        let parse_start = std::time::Instant::now();
        let stmts = crate::parser::parse_program(src).map_err(|e| {
            let mut err = JsError::syntax_error(e.message);
            err.stack.push(format!("at line {}", e.line));
            err.stack.push(format!("at offset {}", e.offset));
            err
        })?;
        if std::env::var_os("VEYRA_DEBUG_PARSE").is_some() {
            eprintln!(
                "PARSE bytes={} stmts={} ms={}",
                src.len(),
                stmts.len(),
                parse_start.elapsed().as_millis()
            );
        }
        self.eval_stmts_inner(&stmts)
    }

    /// Runs statements that were parsed earlier. The prelude is the same
    /// 175 KB of source on every page, so the embedder parses it once and
    /// replays the statements into each new global scope.
    pub fn eval_parsed(&mut self, stmts: &[Stmt]) -> Result<Value, JsError> {
        let previous = self.current_site_base;
        self.current_site_base = next_shape_id();
        let result = self.eval_stmts_inner(stmts);
        self.current_site_base = previous;
        result
    }

    fn eval_stmts_inner(&mut self, stmts: &[Stmt]) -> Result<Value, JsError> {
        let _registry_guard = self.enter_registry();
        // Every script is its own turn, so `begin_turn` hands it a fresh step
        // budget as well as a fresh wall-clock budget.
        self.begin_turn();
        let env = self.global_env.clone();
        self.hoist(stmts, &env);
        if self.bytecode_enabled {
            if let Some(chunk) = crate::bytecode::compile_program(stmts) {
                if let Some(value) = crate::bytecode::run(self, &chunk, &env, true)? {
                    return Ok(value);
                }
            }
        }
        let mut last = Value::Undefined;
        for stmt in stmts {
            // A statement wrapped with its line number still has to produce a
            // completion value for `eval`.
            let inner = match stmt {
                Stmt::Located { stmt, .. } => stmt.as_ref(),
                other => other,
            };
            if let Stmt::Expr(e) = inner {
                last = self.eval_expr(e, &env)?;
            } else {
                let c = self.exec_stmt(stmt, &env)?;
                if c == Completion::Return {
                    break;
                }
            }
        }
        Ok(last)
    }

    /// Direct-eval entry used by the global `eval` binding. Source runs in
    /// the global environment, so functions and vars it defines are visible to
    /// subsequent scripts, matching classic-script eval semantics closely
    /// enough for page loaders and instrumentation shims.
    pub fn eval_source(&mut self, src: &str) -> Result<Value, JsError> {
        if self.extension_csp {
            return Err(JsError::type_error(
                "EvalError: eval is disabled in an extension context (extension CSP)",
            ));
        }
        let _registry_guard = self.enter_registry();
        let stmts = crate::parser::parse_program(src).map_err(|e| {
            let mut err = JsError::syntax_error(e.message);
            err.stack.push(format!("at line {}", e.line));
            err
        })?;
        let env = self.global_env.clone();
        self.hoist(&stmts, &env);
        if self.bytecode_enabled {
            if let Some(chunk) = crate::bytecode::compile_program(&stmts) {
                if let Some(value) = crate::bytecode::run(self, &chunk, &env, true)? {
                    return Ok(value);
                }
            }
        }
        let mut last = Value::Undefined;
        for stmt in &stmts {
            // A statement wrapped with its line number still has to produce a
            // completion value for `eval`.
            let inner = match stmt {
                Stmt::Located { stmt, .. } => stmt.as_ref(),
                other => other,
            };
            if let Stmt::Expr(e) = inner {
                last = self.eval_expr(e, &env)?;
            } else {
                let c = self.exec_stmt(stmt, &env)?;
                if c == Completion::Return {
                    break;
                }
            }
        }
        Ok(last)
    }

    /// Evaluates a parsed module body in a fresh module scope. The host passes
    /// resolved import bindings and receives the module's exported values.
    pub fn eval_module(
        &mut self,
        module: &crate::ast::ModuleAst,
        imports: &HashMap<String, Value>,
        url: &str,
    ) -> Result<HashMap<String, Value>, JsError> {
        let _registry_guard = self.enter_registry();
        self.eval_module_into(module, imports, url, None)
    }

    /// Module evaluation with a shared namespace object. Exported bindings are
    /// written into `namespace` after every top-level statement, so a module
    /// that imports itself (rspack bundles do: `import * as c from "./core.js"`
    /// inside core.js) sees the exports defined so far instead of an empty
    /// object. This is the live-binding behaviour real module graphs rely on.
    pub fn eval_module_into(
        &mut self,
        module: &crate::ast::ModuleAst,
        imports: &HashMap<String, Value>,
        url: &str,
        namespace: Option<&Value>,
    ) -> Result<HashMap<String, Value>, JsError> {
        let _registry_guard = self.enter_registry();
        self.begin_turn();
        let env = Env::new(Some(self.global_env.clone()), Value::Object(self.global.clone()), true);
        env.borrow_mut().vars.insert(
            "__module_url__".into(),
            Binding { value: Value::string(url.to_string()), mutable: false },
        );
        for (name, value) in imports {
            env.borrow_mut().vars.insert(
                name.clone(),
                Binding { value: value.clone(), mutable: false },
            );
        }
        // Functions and classes created by module code record their module URL
        // as their source, so a thrown error's stack names the file it came
        // from instead of an empty `[]`. Hoisting creates function objects, so
        // the source must be in place before it runs.
        let prev_source = std::mem::replace(&mut self.current_source, Some(url.to_string()));
        self.hoist(&module.body, &env);
        self.flush_module_exports(module, &env, namespace);
        let mut failure = None;
        self.async_suspend = None;
        self.async_override = None;
        for (i, stmt) in module.body.iter().enumerate() {
            match self.exec_stmt(stmt, &env) {
                Ok(completion) => {
                    self.flush_module_exports(module, &env, namespace);
                    if completion == Completion::Return {
                        break;
                    }
                }
                Err(e) if e.kind == "__Suspend" && self.async_suspend.is_some() => {
                    // Top-level `await`: the rest of the module runs when the
                    // awaited promise settles. The exports defined so far are
                    // returned now and the namespace keeps filling in.
                    let module = Rc::new(module.clone());
                    self.suspend_module(module, env.clone(), url.to_string(), namespace.cloned(), i);
                    break;
                }
                Err(e) => {
                    failure = Some(e);
                    break;
                }
            }
        }
        self.current_source = prev_source;
        if let Some(e) = failure {
            return Err(e);
        }
        let mut out = HashMap::new();
        for (export, local) in &module.exports {
            if let Some(value) = lookup(&env, local) {
                out.insert(export.clone(), value);
            }
        }
        Ok(out)
    }

    /// Waits for the promise a module's top-level `await` suspended on, then
    /// re-runs statement `at` with its value and continues the module.
    fn suspend_module(
        &mut self,
        module: Rc<crate::ast::ModuleAst>,
        env: EnvRef,
        url: String,
        namespace: Option<Value>,
        at: usize,
    ) {
        let Some(awaited) = self.async_suspend.take() else { return };
        self.async_override = None;
        let Some(pd) = awaited.as_object().and_then(|o| match &o.borrow().kind {
            ObjKind::Promise(p) => Some(p.clone()),
            _ => None,
        }) else {
            return;
        };
        let make = |it: &mut Interp, fulfilled: bool| {
            let module = module.clone();
            let env = env.clone();
            let url = url.clone();
            let namespace = namespace.clone();
            it.native("moduleResume", 1, move |it: &mut Interp, _this, args| {
                let value = args.first().cloned().unwrap_or(Value::Undefined);
                let settled = if fulfilled { Ok(value) } else { Err(value) };
                it.resume_module(module.clone(), env.clone(), url.clone(), namespace.clone(), at, settled)
            })
        };
        let on_ok = make(self, true);
        let on_err = make(self, false);
        self.promise_then(&pd, on_ok, on_err);
    }

    fn resume_module(
        &mut self,
        module: Rc<crate::ast::ModuleAst>,
        env: EnvRef,
        url: String,
        namespace: Option<Value>,
        start: usize,
        settled: Result<Value, Value>,
    ) -> Result<Value, JsError> {
        let _registry_guard = self.enter_registry();
        let prev_source = std::mem::replace(&mut self.current_source, Some(url.clone()));
        self.async_suspend = None;
        self.async_override = Some(settled);
        let mut result = Ok(Value::Undefined);
        for (i, stmt) in module.body.iter().enumerate().skip(start) {
            let step = self.exec_stmt(stmt, &env);
            if i == start {
                self.async_override = None;
            }
            match step {
                Ok(completion) => {
                    self.flush_module_exports(&module, &env, namespace.as_ref());
                    if completion == Completion::Return {
                        break;
                    }
                }
                Err(e) if e.kind == "__Suspend" && self.async_suspend.is_some() => {
                    self.suspend_module(module.clone(), env.clone(), url.clone(), namespace.clone(), i);
                    break;
                }
                Err(e) => {
                    result = Err(e);
                    break;
                }
            }
        }
        self.async_override = None;
        self.current_source = prev_source;
        result
    }

    fn flush_module_exports(
        &mut self,
        module: &crate::ast::ModuleAst,
        env: &EnvRef,
        namespace: Option<&Value>,
    ) {
        let Some(ns) = namespace.and_then(|n| n.as_object()) else {
            return;
        };
        for (export, local) in &module.exports {
            if let Some(value) = lookup(env, local) {
                define(&ns, export, value);
            }
        }
    }

    pub fn take_pending_imports(&mut self) -> Vec<(String, String, Value, Value)> {
        std::mem::take(&mut self.pending_imports)
    }

    /// Starts evaluating a module body with the generator state machine, so
    /// top-level `await` can suspend anywhere (including nested blocks, loops
    /// and `try`/`catch`) and continue from the exact point later. The returned
    /// run is live: `pump_module_run` runs synchronous work and attaches
    /// reactions for pending awaits; callers poll its state for completion.
    pub fn start_module_run(
        &mut self,
        module: &crate::ast::ModuleAst,
        imports: &HashMap<String, Value>,
        url: &str,
        namespace: Option<Value>,
    ) -> Rc<RefCell<ModuleRun>> {
        let _registry_guard = self.enter_registry();
        let env = Env::new(Some(self.global_env.clone()), Value::Object(self.global.clone()), true);
        env.borrow_mut().vars.insert(
            "__module_url__".into(),
            Binding { value: Value::string(url.to_string()), mutable: false },
        );
        for (name, value) in imports {
            env.borrow_mut().vars.insert(
                name.clone(),
                Binding { value: value.clone(), mutable: false },
            );
        }
        let node = Rc::new(FnNode {
            name: Some("module".into()),
            span: None,
            params: Vec::new(),
            body: FnBody::Block(module.body.clone()),
            is_arrow: true,
            is_async: false,
            is_generator: true,
            self_bind: false,
            is_method: false,
            line: 1,
        });
        let prev_source = self.current_source.replace(url.to_string());
        let func_val = self.make_user_function(node, env, true, None);
        self.current_source = prev_source;
        let func = match func_val.as_object().and_then(|o| match &o.borrow().kind {
            ObjKind::Function(Func::User(u)) => Some(u.clone()),
            _ => None,
        }) {
            Some(u) => u,
            None => {
                let node = Rc::new(FnNode {
                    name: Some("module".into()),
                    span: None,
                    params: Vec::new(),
                    body: FnBody::Block(Vec::new()),
                    is_arrow: true,
                    is_async: false,
                    is_generator: true,
                    self_bind: false,
                    is_method: false,
                    line: 1,
                });
                let val = self.make_user_function(node, self.global_env.clone(), true, None);
                match val.as_object().and_then(|o| match &o.borrow().kind {
                    ObjKind::Function(Func::User(u)) => Some(u.clone()),
                    _ => None,
                }) {
                    Some(u) => u,
                    None => unreachable!(),
                }
            }
        };
        let this = env_this(&func.closure);
        let gen = Rc::new(RefCell::new(GenState {
            func,
            this,
            self_value: Value::Undefined,
            args: Vec::new(),
            env: None,
            started: false,
            done: false,
            path: vec![0],
            sent: HashMap::new(),
            delegates: HashMap::new(),
            loops: Vec::new(),
            envs: Vec::new(),
            branch: Vec::new(),
            stmt_state: Vec::new(),
            pending: None,
            suspend_depth: 0,
            steps: 0,
            frame: 0,
            delivery: None,
            result: Value::Undefined,
        }));
        let run = Rc::new(RefCell::new(ModuleRun {
            gen,
            state: ModuleRunState::Running,
            error: None,
            result: Value::Undefined,
            exports: HashMap::new(),
            export_names: module.exports.clone(),
            namespace,
        }));
        self.flush_module_run_exports(&run);
        self.pump_module_run(&run, GenStep::Next, Value::Undefined);
        run
    }

    fn flush_module_run_exports(&mut self, run: &Rc<RefCell<ModuleRun>>) {
        let (gen, names, namespace) = {
            let r = run.borrow();
            (r.gen.clone(), r.export_names.clone(), r.namespace.clone())
        };
        let Some(env) = gen.borrow().env.clone() else { return };
        let mut exports = HashMap::new();
        for (export, local) in names {
            if let Some(value) = lookup(&env, &local) {
                exports.insert(export.clone(), value.clone());
                if let Some(ns) = namespace.as_ref().and_then(|n| n.as_object()) {
                    define(&ns, &export, value);
                }
            }
        }
        if let Some(ns) = namespace.as_ref().and_then(|n| n.as_object()) {
            define(&ns, "__esModule", Value::Bool(true));
        }
        run.borrow_mut().exports = exports;
    }

    fn pump_module_run(
        &mut self,
        run: &Rc<RefCell<ModuleRun>>,
        mut step: GenStep,
        mut arg: Value,
    ) {
        loop {
            if run.borrow().state != ModuleRunState::Running {
                return;
            }
            let gen = run.borrow().gen.clone();
            let res = match self.generator_step(&gen, step, arg) {
                Ok(v) => v,
                Err(e) => {
                    let mut r = run.borrow_mut();
                    r.state = ModuleRunState::Failed;
                    r.error = Some(e);
                    return;
                }
            };
            let done = match self.get_member(res.clone(), "done") {
                Ok(v) => v.truthy(),
                Err(e) => {
                    let mut r = run.borrow_mut();
                    r.state = ModuleRunState::Failed;
                    r.error = Some(e);
                    return;
                }
            };
            let value = match self.get_member(res, "value") {
                Ok(v) => v,
                Err(e) => {
                    let mut r = run.borrow_mut();
                    r.state = ModuleRunState::Failed;
                    r.error = Some(e);
                    return;
                }
            };
            self.flush_module_run_exports(run);
            if done {
                let mut r = run.borrow_mut();
                r.state = ModuleRunState::Done;
                r.result = value;
                return;
            }
            match self.classify_module_await(run, value) {
                ModuleAwaitAction::Next(v) => {
                    step = GenStep::Next;
                    arg = v;
                }
                ModuleAwaitAction::Throw(v) => {
                    step = GenStep::Throw;
                    arg = v;
                }
                ModuleAwaitAction::Waiting => return,
                ModuleAwaitAction::Failed(e) => {
                    let mut r = run.borrow_mut();
                    r.state = ModuleRunState::Failed;
                    r.error = Some(e);
                    return;
                }
            }
        }
    }

    fn classify_module_await(
        &mut self,
        run: &Rc<RefCell<ModuleRun>>,
        value: Value,
    ) -> ModuleAwaitAction {
        if let Some(obj) = value.as_object() {
            let promise = match &obj.borrow().kind {
                ObjKind::Promise(p) => Some(p.clone()),
                _ => None,
            };
            if let Some(pd) = promise {
                return self.module_await_promise(run, pd);
            }
            let then = match self.get_from_object(&obj, "then", &value) {
                Ok(t) => t,
                Err(e) => {
                    let v = self.error_value(&e);
                    return ModuleAwaitAction::Throw(v);
                }
            };
            if then.is_callable() {
                let (adapted, data) = self.new_promise();
                let resolve = self.native("await.resolve", 1, {
                    let data = data.clone();
                    move |it: &mut Interp, _, args: Vec<Value>| {
                        it.resolve_promise(&data, args.first().cloned().unwrap_or(Value::Undefined));
                        Ok(Value::Undefined)
                    }
                });
                let reject = self.native("await.reject", 1, {
                    let data = data.clone();
                    move |it: &mut Interp, _, args: Vec<Value>| {
                        it.reject_promise(&data, args.first().cloned().unwrap_or(Value::Undefined));
                        Ok(Value::Undefined)
                    }
                });
                if let Err(e) = self.call_value(&then, value, vec![resolve, reject]) {
                    let v = self.error_value(&e);
                    return ModuleAwaitAction::Throw(v);
                }
                return self.module_await_promise(run, data);
            }
        }
        ModuleAwaitAction::Next(value)
    }

    fn module_await_promise(
        &mut self,
        run: &Rc<RefCell<ModuleRun>>,
        pd: Rc<RefCell<PromiseData>>,
    ) -> ModuleAwaitAction {
        let state = pd.borrow().state;
        let value = pd.borrow().value.clone();
        match state {
            PromiseState::Fulfilled => ModuleAwaitAction::Next(value),
            PromiseState::Rejected => ModuleAwaitAction::Throw(value),
            PromiseState::Pending => {
                let ok_run = run.clone();
                let on_ok = self.native("moduleAwaitResume", 1, move |it: &mut Interp, _, args: Vec<Value>| {
                    let v = args.first().cloned().unwrap_or(Value::Undefined);
                    it.pump_module_run(&ok_run, GenStep::Next, v);
                    Ok(Value::Undefined)
                });
                let err_run = run.clone();
                let on_err = self.native("moduleAwaitReject", 1, move |it: &mut Interp, _, args: Vec<Value>| {
                    let v = args.first().cloned().unwrap_or(Value::Undefined);
                    it.pump_module_run(&err_run, GenStep::Throw, v);
                    Ok(Value::Undefined)
                });
                self.promise_then(&pd, on_ok, on_err);
                ModuleAwaitAction::Waiting
            }
        }
    }

    pub fn eval_expression(&mut self, src: &str) -> Result<Value, JsError> {
        let previous = self.current_site_base;
        self.current_site_base = next_shape_id();
        let result = self.eval_expression_inner(src);
        self.current_site_base = previous;
        result
    }

    fn eval_expression_inner(&mut self, src: &str) -> Result<Value, JsError> {
        let _registry_guard = self.enter_registry();
        self.begin_turn();
        let expr = crate::parser::parse_expression(src)
            .map_err(|e| JsError::syntax_error(e.message))?;
        let env = self.global_env.clone();
        self.eval_expr(&expr, &env)
    }

    pub fn set_global(&mut self, name: &str, value: Value) {
        define(&self.global, name, value.clone());
        self.global_env
            .borrow_mut()
            .vars
            .insert(name.to_string(), Binding { value, mutable: true });
    }

    pub fn get_global(&mut self, name: &str) -> Option<Value> {
        lookup(&self.global_env, name).or_else(|| data_prop(&self.global, name))
    }

    pub fn global_object(&self) -> ObjRef {
        self.global.clone()
    }

    pub fn set_now(&mut self, now_ms: f64) {
        self.now = now_ms;
    }

    pub fn native<F>(&self, name: &str, length: usize, f: F) -> Value
    where
        F: Fn(&mut Interp, Value, Vec<Value>) -> Result<Value, JsError> + 'static,
    {
        let func: Rc<NativeImpl> = Rc::new(f);
        make_native_value(name, length, Some(self.intrinsics.function_proto.clone()), func)
    }

    pub fn array_from(&self, values: Vec<Value>) -> Value {
        Value::Object(new_array(values, self.intrinsics.array_proto.clone()))
    }

    pub fn array_with_holes(&self, values: Vec<Value>, holes: Vec<bool>) -> Value {
        Value::Object(new_array_with_holes(values, holes, self.intrinsics.array_proto.clone()))
    }

    pub fn object(&self) -> Value {
        Value::Object(new_object(Some(self.intrinsics.object_proto.clone())))
    }

    pub fn make_error(&self, kind: &str, message: &str) -> Value {
        let proto = match kind {
            "TypeError" => self.intrinsics.type_error_proto.clone(),
            "RangeError" => self.intrinsics.range_error_proto.clone(),
            "SyntaxError" => self.intrinsics.syntax_error_proto.clone(),
            "ReferenceError" => self.intrinsics.reference_error_proto.clone(),
            _ => self.intrinsics.error_proto.clone(),
        };
        let obj = new_object(Some(proto));
        {
            let mut o = obj.borrow_mut();
            o.kind = ObjKind::Error { name: kind.to_string() };
            bump_shape(&mut o);
        }
        // Own but not enumerable: JSON.stringify(error) is "{}".
        define_with(&obj, "message", Value::string(message.to_string()), true, false, true);
        // Standard errors inherit `name` from their prototype as in browsers,
        // so `class E extends Error {}` with `E.prototype.name = "E"` reports
        // "E". Engine-made errors of other kinds carry it as an own property.
        if !matches!(kind, "Error" | "TypeError" | "RangeError" | "SyntaxError" | "ReferenceError") {
            define_with(&obj, "name", Value::string(kind.to_string()), true, false, true);
        }
        let mut frames: Vec<String> = self.stack.iter().rev().map(|n| format!("    at {n}")).collect();
        if self.current_line > 0 {
            frames.push(format!("    at line {}", self.current_line));
        }
        define_with(
            &obj,
            "stack",
            Value::string(format!("{kind}: {message}\n{}", frames.join("\n"))),
            true,
            false,
            true,
        );
        Value::Object(obj)
    }

    pub fn error_value(&mut self, err: &JsError) -> Value {
        if let Some(v) = &err.value {
            return v.clone();
        }
        let previous = self.current_line;
        if err.line > 0 {
            self.current_line = err.line;
        }
        let value = self.make_error(err.kind, &err.message);
        self.current_line = previous;
        value
    }

    pub fn run_microtasks(&mut self) -> Result<(), JsError> {
        let _registry_guard = self.enter_registry();
        self.begin_turn();
        let trace_t0 = std::time::Instant::now();
        let mut count = 0;
        let mut job_count = 0u64;
        let mut job_ns = 0u128;
        let mut hook_count = 0u64;
        let mut hook_true = 0u64;
        let mut hook_ns = 0u128;
        loop {
            while let Some(job) = self.microtasks.pop_front() {
                // Each microtask job gets a fresh step allowance, just like a
                // timer callback, so a hydration chain of many small promise
                // reactions cannot pool its steps into a spurious "script
                // exceeded its step limit". The wall-clock cap stays anchored
                // to the start of the checkpoint (not reset here), and the
                // checkpoint count cap below still bounds a runaway chain.
                self.steps = 0;
                self.task_depth += 1;
                let jt = std::time::Instant::now();
                let job_result = job(self);
                job_ns += jt.elapsed().as_nanos();
                job_count += 1;
                self.task_depth -= 1;
                job_result?;
                self.check_turn()?;
                count += 1;
                if count > 100_000 {
                    return Err(JsError::range_error("microtask loop exceeded limit"));
                }
            }
            // Mutation observers are notified at the microtask checkpoint,
            // before the next task (Polymer and ShadyDOM schedule their
            // work through exactly this).
            let Some(hook) = self.checkpoint_hook.clone() else { break };
            self.steps = 0;
            self.task_depth += 1;
            let ht = std::time::Instant::now();
            let hooked_result = hook(self);
            hook_ns += ht.elapsed().as_nanos();
            hook_count += 1;
            self.task_depth -= 1;
            let hooked = hooked_result?;
            if hooked {
                hook_true += 1;
            }
            if !hooked {
                break;
            }
            count += 1;
            if count > 100_000 {
                return Err(JsError::range_error("microtask loop exceeded limit"));
            }
        }
        if count > 0 {
            self.microtask_batches += 1;
            self.microtask_batch_ns += trace_t0.elapsed().as_nanos() as u64;
            self.microtask_jobs += count;
            self.microtask_job_ns += job_ns as u64;
        }
        if count > 0 && trace_t0.elapsed().as_millis() > 30 {
            eprintln!(
                "[tasks] microtasks count={count} elapsed={:?} jobs={job_count} job_ms={:.1} hooks={hook_count} hook_true={hook_true} hook_ms={:.1}",
                trace_t0.elapsed(),
                job_ns as f64 / 1e6,
                hook_ns as f64 / 1e6
            );
        }
        Ok(())
    }

    /// Drives the timer queue until the awaited promise settles, so an async
    /// function resumes at its `await` on the frame that suspended instead of
    /// replaying its body (which would re-run every statement before it).
    /// Bounded by virtual time and callback count; an await that depends on a
    /// later top-level turn still suspends and is resumed by the event loop.
    fn pump_until_settled(&mut self, data: &Rc<RefCell<PromiseData>>) -> Result<(), JsError> {
        // Driving the timer queue inside an await advances the virtual clock.
        // Timers the page schedules afterwards must still be measured against
        // real time, otherwise every inline settle pushes idle and animation
        // work further into the future.
        let wall = self.host.now_ms();
        self.settle_depth += 1;
        let result = self.pump_until_settled_inner(data);
        self.settle_depth -= 1;
        self.now = wall;
        result
    }

    fn pump_until_settled_inner(&mut self, data: &Rc<RefCell<PromiseData>>) -> Result<(), JsError> {
        self.run_microtasks()?;
        if data.borrow().state != PromiseState::Pending {
            return Ok(());
        }
        // Only work that is already due at the real wall clock may run inside
        // an await. This used to advance a virtual clock and fire timers up to
        // five seconds into the future, up to 2,000 callbacks per pending
        // await. A page that awaits a network answer while a 25 ms polling
        // timer (YouTube's player ticker) is armed got 2,001 ticks per await:
        // the timer queue ran for tens of seconds inside one `await` and the
        // player's own scheduler never got to real I/O. A promise that needs
        // a later timer stays pending and resumes from the event loop.
        let now = self.now_ms();
        if self.timers.iter().any(|t| t.due <= now) {
            if let Err(e) = self.run_due_timers_within(now, None) {
                if e.kind != "__Suspend" {
                    self.host.log("error", &e.to_string());
                }
            }
            if let Err(e) = self.run_microtasks() {
                if e.kind != "__Suspend" {
                    self.host.log("error", &e.to_string());
                }
            }
        }
        Ok(())
    }

    pub fn pending_tasks(&self) -> usize {
        self.microtasks.len() + self.timers.len()
    }

    pub fn run_due_timers(&mut self, now_ms: f64) -> Result<usize, JsError> {
        self.run_due_timers_within(now_ms, None)
    }

    /// Runs due timers until none are left, the count cap is reached, or the
    /// wall-clock deadline passes. Timers that miss their turn stay due and run
    /// on a later frame, which is how a browser keeps a page with a busy timer
    /// loop painting instead of stalling one call for minutes.
    pub fn run_due_timers_within(
        &mut self,
        now_ms: f64,
        deadline: Option<std::time::Instant>,
    ) -> Result<usize, JsError> {
        self.begin_turn();
        self.now = now_ms;
        let mut ran = 0;
        let trace_tasks = std::env::var_os("VEYRA_TRACE_TASKS").is_some();
        let t0 = std::time::Instant::now();
        loop {
            // The first due timer always runs, even when the pump arrived late
            // (heavy microtask work in the same slice can exhaust the budget
            // before this point). Skipping it starved the page's timers forever
            // while promise work kept each pump over budget.
            if ran > 0 {
                if let Some(deadline) = deadline {
                    if std::time::Instant::now() >= deadline {
                        break;
                    }
                }
            }
            let mut due: Vec<(usize, f64)> = self
                .timers
                .iter()
                .enumerate()
                .filter(|(_, t)| t.due <= now_ms)
                .map(|(i, t)| (i, t.due))
                .collect();
            if due.is_empty() {
                break;
            }
            if trace_tasks && ran > 0 && ran % 200 == 1 {
                let label = match &self.timers[due[0].0].callback {
                    Value::String(src) => format!("code:{}", src.chars().take(80).collect::<String>()),
                    Value::Object(o) => {
                        let b = o.borrow();
                        match &b.kind {
                            ObjKind::Function(f) => format!("fn:{}", f.name()),
                            _ => "object".to_string(),
                        }
                    }
                    _ => "other".to_string(),
                };
                eprintln!("[tasks] timers ran={ran} visible_due={} pending={} call_elapsed={:?} due={:?} label={label}", due.len(), self.timers.len(), t0.elapsed(), due[0].1);
            }
            due.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            let timer = self.timers.remove(due[0].0);
            if let Some(period) = timer.repeat {
                self.timers.push(Timer {
                    id: timer.id,
                    due: now_ms + period.max(1.0),
                    repeat: timer.repeat,
                    callback: timer.callback.clone(),
                    args: timer.args.clone(),
                });
            }
            // Each timer callback is its own turn, exactly like a fresh
            // script or event dispatch. Sharing one step budget across up to
            // 1,000 callbacks made ordinary tag managers (GTM's queue drains)
            // exhaust 50M steps across many small calls and abort with
            // "script exceeded its step limit", even though no callback was
            // anywhere near it.
            self.begin_turn();
            self.timer_depth += 1;
            self.task_depth += 1;
            let cb_t = std::time::Instant::now();
            let timer_result = match &timer.callback {
                Value::String(src) => self.eval_script(src),
                cb => self.call_value(cb, Value::Undefined, timer.args),
            };
            self.timer_callback_ns += cb_t.elapsed().as_nanos() as u64;
            self.task_depth -= 1;
            self.timer_depth -= 1;
            timer_result?;
            let micro_t = std::time::Instant::now();
            self.run_microtasks()?;
            self.timer_micro_ns += micro_t.elapsed().as_nanos() as u64;
            ran += 1;
            if ran > 1000 {
                break;
            }
        }
        if ran > 0 {
            self.timer_batches += 1;
            self.timer_batch_ns += t0.elapsed().as_nanos() as u64;
            self.timer_callbacks += ran as u64;
        }
        if trace_tasks && ran > 0 {
            eprintln!("[tasks] timers done ran={ran} pending={} elapsed={:?}", self.timers.len(), t0.elapsed());
        }
        Ok(ran)
    }

    pub fn run_timers_until_idle(&mut self, step_ms: f64, max_ms: f64) -> Result<(), JsError> {
        let _registry_guard = self.enter_registry();
        let mut t = self.now;
        let end = t + max_ms;
        while !self.timers.is_empty() && t < end {
            t += step_ms;
            self.run_due_timers(t)?;
        }
        Ok(())
    }

    // ------------------------------------------------------------------
    // Functions and calls
    // ------------------------------------------------------------------

    fn function_object(&self, f: Func) -> Value {
        let obj = new_object(Some(self.intrinsics.function_proto.clone()));
        {
            let mut o = obj.borrow_mut();
            o.kind = ObjKind::Function(f);
            bump_shape(&mut o);
        }
        Value::Object(obj)
    }

    /// The compiled chunk for `node`, or `None` when its body uses anything
    /// the VM does not implement. Compilation happens once per function; the
    /// cache holds the AST only weakly.
    pub(crate) fn compiled_for(
        &mut self,
        node: &Rc<crate::ast::FnNode>,
    ) -> Option<Rc<crate::bytecode::Chunk>> {
        let key = Rc::as_ptr(node) as usize;
        if let Some((weak, chunk)) = self.bytecode_cache.get(&key) {
            if weak.strong_count() > 0 && std::ptr::eq(weak.as_ptr(), Rc::as_ptr(node)) {
                return Some(chunk.clone());
            }
        }
        // A body the VM cannot compile is remembered too. Without this, a
        // function with one `try` block (every GTM/gtag bundle entry is full
        // of them) walked its whole AST again on every call, which is pure
        // work: the answer never changes while the node lives.
        if let Some(weak) = self.bytecode_failed.get(&key) {
            if weak.strong_count() > 0 && std::ptr::eq(weak.as_ptr(), Rc::as_ptr(node)) {
                return None;
            }
        }
        self.bytecode_compile_attempts += 1;
        let chunk = match crate::bytecode::compile_function(node) {
            Some(chunk) => chunk,
            None => {
                self.bytecode_compile_failures += 1;
                if self.bytecode_failed.len() >= 2048 {
                    self.bytecode_failed.clear();
                }
                self.bytecode_failed.insert(key, Rc::downgrade(node));
                return None;
            }
        };
        if self.bytecode_cache.len() >= 2048 {
            self.bytecode_cache.clear();
        }
        self.bytecode_cache.insert(key, (Rc::downgrade(node), chunk.clone()));
        Some(chunk)
    }

    pub fn make_user_function(
        &self,
        node: Rc<FnNode>,
        closure: EnvRef,
        is_arrow: bool,
        home: Option<ObjRef>,
    ) -> Value {
        let source = self.current_source.clone();
        // The debug frame is constant for a closure, so build it once here
        // instead of formatting it on every call.
        let name = node.name.clone().unwrap_or_else(|| "anonymous".to_string());
        // While tracing is on, a frame with no name carries the first line of
        // its own source text: a minified bundle puts everything on line 1, so
        // the text is what names the frame. With tracing off this costs one
        // flag test per closure, and the stack a page sees stays as before.
        let extra = if node.name.is_none() && crate::trace::on() {
            let text = crate::trace::snippet(&node, 48);
            if text.is_empty() { String::new() } else { format!(" {text:?}") }
        } else {
            String::new()
        };
        let frame: Rc<str> = match &source {
            Some(src) => format!("{name}@{}[{src}]{extra}", node.line).into(),
            None => format!("{name}@{}{extra}", node.line).into(),
        };
        let uf = Rc::new(UserFunction {
            node,
            source,
            site_base: self.active_site_base(),
            frame,
            closure,
            home,
            parent_ctor: None,
            super_proto: None,
            fields: Vec::new(),
            is_class_ctor: false,
            derived: false,
        });
        let value = self.function_object(Func::User(uf.clone()));
        // Only a constructable function owns a `prototype`: a plain function
        // declaration or expression, or a generator (Chromium keeps a
        // generator's `prototype` even though `new` rejects it). Arrows, async
        // functions and methods (`{ m() {} }`, `class { m() {} }`, getters and
        // setters) have none, so `Object.getOwnPropertyNames` on them lists
        // only `length,name`, as it does in Chromium.
        let constructable = !is_arrow && !uf.node.is_async && !uf.node.is_method;
        if constructable {
            // Neither is enumerable: `Object.keys(fn)` is empty (webpack's
            // runtime calls every key of `__webpack_require__.O`).
            let proto = new_object(Some(self.intrinsics.object_proto.clone()));
            define_with(&proto, "constructor", value.clone(), true, false, true);
            if let Some(obj) = value.as_object() {
                define_with(obj, "prototype", Value::Object(proto), true, false, false);
            }
        }
        value
    }

    pub fn call_value(&mut self, f: &Value, this: Value, args: Vec<Value>) -> Result<Value, JsError> {
        let _registry_guard = self.enter_registry();
        let func = match f.as_object() {
            Some(o) => match &o.borrow().kind {
                ObjKind::Function(func) => func.clone(),
                _ => return Err(JsError::type_error("value is not a function")),
            },
            None => return Err(JsError::type_error("value is not a function")),
        };
        self.steps += 1;
        if self.steps & 1023 == 0 {
            self.check_turn()?;
        }
        if self.steps > 3_000_000_000 {
            if std::env::var("VEYRA_DEBUG_STEPS").is_ok() {
                eprintln!("STEP-LIMIT stack={:?}", self.stack);
            }
            return Err(JsError::range_error("script exceeded its step limit"));
        }
        let max_depth = MAX_CALL_DEPTH.load(std::sync::atomic::Ordering::Relaxed);
        if self.depth > max_depth {
            if self.depth == max_depth + 1 && std::env::var("VEYRA_DEBUG_DEPTH").is_ok() {
                let tail: Vec<&str> = self.stack.iter().rev().take(14).map(|s| &**s).collect();
                eprintln!("[veyra] depth limit stack={:?} tail={:?}", self.stack.len(), tail);
            }
            return Err(JsError::range_error("maximum call stack size exceeded"));
        }
        if let Func::User(u) = &func {
            if u.is_class_ctor && !self.constructing && !self.allow_class_call {
                let name = u.node.name.clone().unwrap_or_else(|| "class".into());
                return Err(JsError::type_error(format!(
                    "class constructor {name} cannot be invoked without 'new' (decl line {} call {:?})",
                    u.node.line,
                    self.stack.last().map(|s| s.to_string()).unwrap_or_default()
                )));
            }
        }
        match func {
            Func::Native(n) => {
                if crate::trace::on() {
                    self.trace_last_native = n.name.clone();
                    if self.trace_natives {
                        crate::trace::native(&n.name, &this, &args);
                    }
                }
                let prof = crate::bytecode::native_profile_on();
                let nt = prof.then(std::time::Instant::now);
                let child_before = self.prof_native_children_ns;
                self.depth += 1;
                let result = (n.f)(self, this, args);
                self.depth -= 1;
                if let Some(nt) = nt {
                    let elapsed = nt.elapsed().as_nanos() as u64;
                    let children = self.prof_native_children_ns.saturating_sub(child_before);
                    self.prof_native_children_ns = self.prof_native_children_ns.saturating_add(elapsed);
                    crate::bytecode::native_profile_add(
                        &n.name,
                        std::time::Duration::from_nanos(elapsed.saturating_sub(children)),
                    );
                }
                result
            }
            Func::User(u) => {
                // Safety net for a runaway wrapper chain (a library that keeps
                // re-wrapping the same method because it cannot tell that it
                // already did). Past this depth, a function already on the
                // stack this many times can only be looping: cut it and keep
                // the page alive instead of letting the process run out of
                // stack. `VEYRA_RECURSION_CAP=0` turns the cut off.
                if self.depth > REENTRY_GATE && recursion_cap_on() {
                    let id = Rc::as_ptr(&u.node);
                    let mut same = 0usize;
                    for running in &self.running_functions {
                        if Rc::as_ptr(&running.node) == id {
                            same += 1;
                            if same > REENTRY_CAP {
                                if !self.reentry_logged {
                                    self.reentry_logged = true;
                                    let after = if self.trace_last_native.is_empty() {
                                        "-".to_string()
                                    } else {
                                        self.trace_last_native.clone()
                                    };
                                    eprintln!(
                                        "[veyra] recursion cut: {} is {same} frames deep (after {after}); returning undefined",
                                        u.node.name.clone().unwrap_or_else(|| "(anonymous)".into())
                                    );
                                }
                                return Ok(Value::Undefined);
                            }
                        }
                    }
                }
                self.depth += 1;
                self.stack.push(u.frame.clone());
                let new_target = if u.node.is_arrow {
                    self.new_targets.last().cloned().flatten()
                } else {
                    self.pending_new_target.take()
                };
                self.new_targets.push(new_target);
                self.running_functions.push(u.clone());
                let mut result = self.call_user(&u, this, args, f.clone());
                self.running_functions.pop();
                self.new_targets.pop();
                self.stack.pop();
                self.depth -= 1;
                if let Err(e) = &mut result {
                    let frame_name = u.node.name.clone().unwrap_or_else(|| "anonymous".to_string());
                    if e.stack.is_empty() {
                        // Debug hook: report where an error was first raised. A
                        // page that swallows an exception (React's error
                        // boundary, a try/catch) otherwise leaves no trace of
                        // what actually failed.
                        if let Some(limit) = std::env::var("VEYRA_DEBUG_THROWS").ok().and_then(|v| v.parse::<usize>().ok()) {
                            if self.throw_traces < limit {
                                self.throw_traces += 1;
                                eprintln!(
                                    "[throw] #{} {}: {} at {frame_name}:{}[{}] member_offset={} source={} frames={:?}",
                                    self.throw_traces,
                                    e.kind,
                                    e.message,
                                    u.node.line,
                                    u.source.clone().unwrap_or_default(),
                                    self.member_offset,
                                    self.current_source.clone().unwrap_or_default(),
                                    self.stack.iter().rev().take(5).collect::<Vec<_>>()
                                );
                            }
                        }
                    }
                    if e.stack.len() < 32 {
                        e.stack.push(format!("at {frame_name}:{}[{}]", u.node.line, u.source.clone().unwrap_or_default()));
                    }
                }
                result
            }
        }
    }

    /// Starts an async function. The body runs synchronously up to its first
    /// pending `await`, exactly as JavaScript requires. Suspension unwinds the
    /// Rust stack with a `__Suspend` marker; when the awaited promise settles,
    /// the body is resumed from its start with that promise now already
    /// fulfilled. Resolved awaits therefore return their value and later
    /// pending awaits suspend again, preserving bootstrap ordering without a
    /// separate coroutine stack.
    fn call_user(
        &mut self,
        f: &Rc<UserFunction>,
        this_arg: Value,
        args: Vec<Value>,
        self_value: Value,
    ) -> Result<Value, JsError> {
        if f.node.is_generator {
            return Ok(self.make_generator(f.clone(), this_arg, args, self_value));
        }
        if !f.node.is_async {
            return self.run_user_body(f, this_arg, args, self_value);
        }
        let (promise, data) = self.new_promise();
        let this = if f.node.is_arrow {
            env_this(&f.closure)
        } else if this_arg.is_nullish() {
            Value::Object(self.global.clone())
        } else {
            this_arg
        };
        let gen = Rc::new(RefCell::new(GenState {
            func: f.clone(),
            this,
            self_value,
            args,
            env: None,
            started: false,
            done: false,
            path: vec![0],
            sent: HashMap::new(),
            delegates: HashMap::new(),
            loops: Vec::new(),
            envs: Vec::new(),
            branch: Vec::new(),
            stmt_state: Vec::new(),
            pending: None,
            suspend_depth: 0,
            steps: 0,
            frame: 0,
            delivery: None,
            result: Value::Undefined,
        }));
        self.drive_async_gen(&gen, &data, GenStep::Next, Value::Undefined);
        Ok(promise)
    }

    /// Drives an async function's generator state: a plain `await` value
    /// resumes immediately, a promise or thenable is adopted and the generator
    /// resumes when it settles. Suspension and replay now follow the generator
    /// path state, so an await inside a loop or `try` resumes where it stopped.
    fn drive_async_gen(
        &mut self,
        gen: &Rc<RefCell<GenState>>,
        data: &Rc<RefCell<PromiseData>>,
        mut step: GenStep,
        mut arg: Value,
    ) {
        loop {
            let res = match self.generator_step(gen, step, arg) {
                Ok(v) => v,
                Err(e) => {
                    let value = self.error_value(&e);
                    self.reject_promise(data, value);
                    return;
                }
            };
            let done = self.get_member(res.clone(), "done").map(|v| v.truthy()).unwrap_or(false);
            let value = self.get_member(res, "value").unwrap_or(Value::Undefined);
            if done {
                self.resolve_promise(data, value);
                return;
            }
            match self.classify_async_await(gen, data, value) {
                ModuleAwaitAction::Next(v) => {
                    step = GenStep::Next;
                    arg = v;
                }
                ModuleAwaitAction::Throw(v) => {
                    step = GenStep::Throw;
                    arg = v;
                }
                ModuleAwaitAction::Waiting => return,
                ModuleAwaitAction::Failed(e) => {
                    let value = self.error_value(&e);
                    self.reject_promise(data, value);
                    return;
                }
            }
        }
    }

    fn classify_async_await(
        &mut self,
        gen: &Rc<RefCell<GenState>>,
        data: &Rc<RefCell<PromiseData>>,
        value: Value,
    ) -> ModuleAwaitAction {
        if let Some(obj) = value.as_object() {
            let promise = match &obj.borrow().kind {
                ObjKind::Promise(p) => Some(p.clone()),
                _ => None,
            };
            if let Some(pd) = promise {
                return self.async_await_promise(gen, data, pd);
            }
            let then = match self.get_from_object(&obj, "then", &value) {
                Ok(t) => t,
                Err(e) => return ModuleAwaitAction::Throw(self.error_value(&e)),
            };
            if then.is_callable() {
                let (adapted, adata) = self.new_promise();
                let resolve = self.native("await.resolve", 1, {
                    let adata = adata.clone();
                    move |it: &mut Interp, _, args: Vec<Value>| {
                        it.resolve_promise(&adata, args.first().cloned().unwrap_or(Value::Undefined));
                        Ok(Value::Undefined)
                    }
                });
                let reject = self.native("await.reject", 1, {
                    let adata = adata.clone();
                    move |it: &mut Interp, _, args: Vec<Value>| {
                        it.reject_promise(&adata, args.first().cloned().unwrap_or(Value::Undefined));
                        Ok(Value::Undefined)
                    }
                });
                if let Err(e) = self.call_value(&then, value, vec![resolve, reject]) {
                    return ModuleAwaitAction::Throw(self.error_value(&e));
                }
                return self.async_await_promise(gen, data, adata);
            }
        }
        ModuleAwaitAction::Next(value)
    }

    fn async_await_promise(
        &mut self,
        gen: &Rc<RefCell<GenState>>,
        data: &Rc<RefCell<PromiseData>>,
        pd: Rc<RefCell<PromiseData>>,
    ) -> ModuleAwaitAction {
        // The await consumes the promise, so a rejection that happened before
        // the await is handled and must not be reported as uncaught.
        pd.borrow_mut().handled = true;
        let (state, value) = {
            let d = pd.borrow();
            (d.state, d.value.clone())
        };
        if state == PromiseState::Pending
            && self.timer_depth == 0
            && self.task_depth == 0
            && self.settle_depth == 0
        {
            if let Err(e) = self.pump_until_settled(&pd) {
                return ModuleAwaitAction::Throw(self.error_value(&e));
            }
            let (state, value) = {
                let d = pd.borrow();
                (d.state, d.value.clone())
            };
            match state {
                PromiseState::Fulfilled => return ModuleAwaitAction::Next(value),
                PromiseState::Rejected => return ModuleAwaitAction::Throw(value),
                PromiseState::Pending => {}
            }
        }
        match state {
            PromiseState::Fulfilled => ModuleAwaitAction::Next(value),
            PromiseState::Rejected => ModuleAwaitAction::Throw(value),
            PromiseState::Pending => {
                let ok_gen = gen.clone();
                let ok_data = data.clone();
                let on_ok = self.native("asyncAwaitResume", 1, move |it: &mut Interp, _, args: Vec<Value>| {
                    let v = args.first().cloned().unwrap_or(Value::Undefined);
                    it.drive_async_gen(&ok_gen, &ok_data, GenStep::Next, v);
                    Ok(Value::Undefined)
                });
                let err_gen = gen.clone();
                let err_data = data.clone();
                let on_err = self.native("asyncAwaitReject", 1, move |it: &mut Interp, _, args: Vec<Value>| {
                    let v = args.first().cloned().unwrap_or(Value::Undefined);
                    it.drive_async_gen(&err_gen, &err_data, GenStep::Throw, v);
                    Ok(Value::Undefined)
                });
                self.promise_then(&pd, on_ok, on_err);
                ModuleAwaitAction::Waiting
            }
        }
    }

    fn resume_async(
        &mut self,
        f: Rc<UserFunction>,
        this_arg: Value,
        args: Vec<Value>,
        self_value: Value,
        data: Rc<RefCell<PromiseData>>,
        replay: bool,
        resume: Option<(EnvRef, usize)>,
        settled: Option<Result<Value, Value>>,
    ) {
        if replay {
            self.async_resumes += 1;
            if std::env::var_os("VEYRA_DEBUG_ASYNC").is_some() {
                let name = f.node.name.clone().unwrap_or_else(|| "<anonymous>".into());
                let kind = if resume.is_some() { "resume" } else { "replay" };
                eprintln!("[veyra] async {kind} #{} {name}@{} args={}", self.async_resumes, f.node.line, args.len());
            }
        }
        self.async_suspend = None;
        self.async_override = settled;
        self.async_frame = None;
        let result = match &resume {
            Some((env, start)) if matches!(&f.node.body, FnBody::Block(_)) => {
                self.resume_user_body(&f, env.clone(), *start)
            }
            _ => self.run_user_body(&f, this_arg.clone(), args.clone(), self_value.clone()),
        };
        match result {
            Ok(v) => {
                self.async_suspend = None;
                self.async_override = None;
                self.resolve_promise(&data, v);
            }
            Err(e) => {
                let awaited = self.async_suspend.take();
                                    let Some(awaited) = awaited else {
                    // A thrown error rejects the async function's promise with
                    // the error object itself, as in JavaScript. Runtime errors
                    // carry no value until materialized, so build one here
                    // instead of rejecting with `undefined`.
                    let value = match &e.value {
                        Some(v) => v.clone(),
                        None if e.kind == "__Suspend" => Value::Undefined,
                        None => self.error_value(&e),
                    };
                    self.reject_promise(&data, value);
                    return;
                };
                self.async_suspends += 1;
                if std::env::var_os("VEYRA_DEBUG_ASYNC").is_some() {
                    let name = f.node.name.clone().unwrap_or_else(|| "<anonymous>".into());
                    eprintln!("[veyra] async suspend #{} {name}@{} args={}", self.async_suspends, f.node.line, args.len());
                }
                let Some(pd) = awaited.as_object().and_then(|o| match &o.borrow().kind {
                    ObjKind::Promise(p) => Some(p.clone()),
                    _ => None,
                }) else {
                    self.reject_promise(&data, Value::Undefined);
                    return;
                };
                let frame = self.async_frame.take();
                let cb = self.native("asyncResume", 0, {
                    let f = f.clone();
                    let this_arg = this_arg.clone();
                    let args = args.clone();
                    let self_value = self_value.clone();
                    let data = data.clone();
                    let frame = frame.clone();
                    move |it: &mut Interp, _this, cb_args| {
                        let value = cb_args.first().cloned().unwrap_or(Value::Undefined);
                        it.resume_async(f.clone(), this_arg.clone(), args.clone(), self_value.clone(), data.clone(), true, frame.clone(), Some(Ok(value)));
                        Ok(Value::Undefined)
                    }
                });
                let reject_cb = self.native("asyncResumeRejected", 0, {
                    let f = f.clone();
                    let this_arg = this_arg.clone();
                    let args = args.clone();
                    let self_value = self_value.clone();
                    let data = data.clone();
                    let frame = frame.clone();
                    move |it: &mut Interp, _this, cb_args| {
                        let value = cb_args.first().cloned().unwrap_or(Value::Undefined);
                        it.resume_async(f.clone(), this_arg.clone(), args.clone(), self_value.clone(), data.clone(), true, frame.clone(), Some(Err(value)));
                        Ok(Value::Undefined)
                    }
                });
                self.promise_then(&pd, cb, reject_cb);
            }
        }
    }

    /// Continues a suspended async body at the statement that contained its
    /// pending `await`, reusing the live environment so locals and closures
    /// from before the await stay intact.
    fn resume_user_body(
        &mut self,
        f: &Rc<UserFunction>,
        env: EnvRef,
        start: usize,
    ) -> Result<Value, JsError> {
        let previous = self.current_site_base;
        self.current_site_base = f.site_base;
        let result = self.resume_user_body_inner(f, env, start);
        self.current_site_base = previous;
        result
    }

    fn resume_user_body_inner(
        &mut self,
        f: &Rc<UserFunction>,
        env: EnvRef,
        start: usize,
    ) -> Result<Value, JsError> {
        // Clone the `Rc<FnNode>`, never the body: `f` is borrowed from the
        // caller's stack while `exec_stmt` needs `&mut self`, and cloning the
        // AST per resume was a deep copy of the whole function.
        let node = f.node.clone();
        let FnBody::Block(body) = &node.body else {
            return Ok(Value::Undefined);
        };
        let mut returned = None;
        for (i, stmt) in body.iter().enumerate() {
            if i < start {
                continue;
            }
            match self.exec_stmt(stmt, &env) {
                Ok(Completion::Normal) => {}
                Ok(Completion::Return) => {
                    returned = Some(lookup(&env, "__return__").unwrap_or(Value::Undefined));
                    break;
                }
                Ok(Completion::Break(_)) | Ok(Completion::Continue(_)) => {}
                Err(e) => {
                    if e.kind == "__Suspend" {
                        self.async_frame = Some((env.clone(), i));
                    }
                    return Err(e);
                }
            }
            if i == start {
                // The resumed await has been satisfied; any later await in this
                // frame must suspend normally again.
                self.async_override = None;
            }
        }
        Ok(returned.unwrap_or(Value::Undefined))
    }

    /// A built-in parent constructor (`Error`, `Array`, `Promise`, ...) builds
    /// a fresh object on its own prototype. `new.target` decides the prototype
    /// of what `new` returns, so the object is re-parented onto the derived
    /// class's prototype: without this `class E extends Error` lost every
    /// method and `instanceof E` was false.
    fn adopt_derived_proto(parent: &Value, this: &Value, result: &Value) {
        let parent_native = parent
            .as_object()
            .map(|p| matches!(p.borrow().kind, ObjKind::Function(Func::Native(_))))
            .unwrap_or(false);
        if !parent_native {
            return;
        }
        if let (Some(r), Some(t)) = (result.as_object(), this.as_object()) {
            if !Rc::ptr_eq(r, t) {
                let proto = t.borrow().proto.clone();
                if proto.is_some() {
                    {
                        let mut o = r.borrow_mut();
                        o.proto = proto;
                        bump_shape(&mut o);
                    }
                }
            }
        }
    }

    /// `true` when the body of `node` can read its own `arguments`. Decided
    /// once per function node and cached; a weak reference guards the cache
    /// against a freed node whose address a later node reuses.
    fn arguments_needed(&mut self, node: &Rc<crate::ast::FnNode>) -> bool {
        let key = Rc::as_ptr(node) as usize;
        if let Some((weak, decided)) = self.arguments_needed_cache.get(&key) {
            if weak.as_ptr() as usize == key {
                return *decided;
            }
        }
        let decided = crate::scan::needs_arguments(node);
        if self.arguments_needed_cache.len() < 8192 {
            self.arguments_needed_cache
                .insert(key, (Rc::downgrade(node), decided));
        }
        decided
    }

    fn bind_env(
        &mut self,
        f: &Rc<UserFunction>,
        this_arg: Value,
        args: Vec<Value>,
        self_value: Value,
    ) -> Result<EnvRef, JsError> {
        let this = if f.node.is_arrow {
            env_this(&f.closure)
        } else if this_arg.is_nullish() {
            Value::Object(self.global.clone())
        } else {
            this_arg
        };
        let env = Env::new(Some(f.closure.clone()), this.clone(), true);
        if f.node.self_bind {
            if let Some(name) = &f.node.name {
                env.borrow_mut().vars.insert(
                    name.clone(),
                    Binding { value: self_value, mutable: false },
                );
            }
        }
        if let Some(home) = &f.home {
            env.borrow_mut().home = Some(home.clone());
            env.borrow_mut()
                .vars
                .insert("__home__".into(), Binding { value: Value::Object(home.clone()), mutable: false });
        }
        if let Some(parent) = &f.parent_ctor {
            env.borrow_mut().vars.insert(
                "__super_ctor__".into(),
                Binding { value: parent.clone(), mutable: false },
            );
        }
        // Bind parameters.
        let mut arg_i = 0usize;
        for p in &f.node.params {
            if let Pattern::Rest(inner) = p {
                let rest = self.array_from(args.iter().skip(arg_i).cloned().collect());
                self.bind_pattern(inner, rest, &env, true)?;
                arg_i = args.len();
                continue;
            }
            let val = args.get(arg_i).cloned().unwrap_or(Value::Undefined);
            arg_i += 1;
            self.bind_pattern(p, val, &env, true)?;
        }
        // Most functions never read `arguments`. Building the array-like object
        // (two `define`s plus an iterator property) was 60 % of the cost of a
        // call, so it is only built when `crate::scan` finds the identifier in
        // the body (or a direct `eval`/`Function` that could reach it).
        if self.arguments_needed(&f.node) {
            let arguments = new_array_like(args.clone(), self.intrinsics.object_proto.clone());
            define(&arguments, "callee", Value::Undefined);
            // `arguments` is iterable (`[...arguments]`, `Array.from(arguments)`).
            if let Some(values) = own_prop(&self.intrinsics.array_proto, "values") {
                define_with(&arguments, "@@symbol:Symbol.iterator", values.value, true, false, true);
            }
            env.borrow_mut()
                .vars
                .insert("arguments".into(), Binding { value: Value::Object(arguments), mutable: false });
        }

        // Class fields and implicit parent construction.
        if f.is_class_ctor {
            // A derived class without an explicit constructor always forwards
            // to its parent, whether or not it declares fields of its own. The
            // parent must run first so its fields exist before the child's
            // initializers (a subclass field initializer may read them).
            if f.derived {
                if let Some(parent) = &f.parent_ctor {
                    let implicit = matches!(&f.node.body, FnBody::Block(b) if b.is_empty());
                    if implicit {
                        let saved_pending = self.pending_new_target.take();
                        self.pending_new_target = self.new_targets.last().cloned().flatten();
                        let parent_result = self.call_value(parent, this.clone(), args.clone());
                        self.pending_new_target = saved_pending;
                        let parent_result = parent_result?;
                        if parent_result.is_object() {
                            Self::adopt_derived_proto(parent, &this, &parent_result);
                            env.borrow_mut().this = parent_result;
                        }
                    }
                }
            }
            let this_now = env_this(&env);
            if let Some(obj) = this_now.as_object() {
                for (name, init) in &f.fields {
                    let value = match init {
                        Some(e) => self.eval_expr(e, &env)?,
                        None => Value::Undefined,
                    };
                    // Private fields are engine-internal storage: they must not
                    // show up in `Object.keys`, `for…in` or JSON output.
                    if name.starts_with('#') {
                        define_with(obj, name, value, true, false, false);
                    } else {
                        define(obj, name, value);
                    }
                }
            }
        }

        let node = f.node.clone();
        if let FnBody::Block(body) = &node.body {
            self.hoist(body, &env);
        }
        Ok(env)
    }

    fn run_user_body(
        &mut self,
        f: &Rc<UserFunction>,
        this_arg: Value,
        args: Vec<Value>,
        self_value: Value,
    ) -> Result<Value, JsError> {
        // `VEYRA_TRACE_RECURSION=1` prints one line per frame for the first
        // frames of the outermost call, to make a runaway cycle visible.
        let traced = crate::trace::on()
            && crate::trace::enter(
                &f.node,
                self.current_line,
                args.len(),
                args.first(),
                &self.trace_last_native,
            );
        let result = self.run_user_body_impl(f, this_arg, args, self_value);
        if traced {
            crate::trace::exit();
        }
        result
    }

    fn run_user_body_impl(
        &mut self,
        f: &Rc<UserFunction>,
        this_arg: Value,
        args: Vec<Value>,
        self_value: Value,
    ) -> Result<Value, JsError> {
        if self.bytecode_enabled {
            if let Some(chunk) = self.compiled_for(&f.node) {
                // Direct-slot call path: a leaf function whose parameters and
                // `var`s are all VM slots cannot expose its environment, so
                // skip binding parameters, hoisting the body and looking the
                // slots back up on every call. A body that never touches the
                // environment also skips allocating the child `Env` entirely.
                if chunk.slot_plan_ok
                    && !chunk.slot_names.is_empty()
                    && !f.node.self_bind
                    && !f.is_class_ctor
                    && !f.derived
                    && f.home.is_none()
                    && f.parent_ctor.is_none()
                    && f.super_proto.is_none()
                    && f.fields.is_empty()
                {
                    let mut locals = Vec::with_capacity(chunk.slot_names.len());
                    for i in 0..chunk.slot_names.len() {
                        let value = if i < chunk.param_count {
                            args.get(i).cloned().unwrap_or(Value::Undefined)
                        } else {
                            Value::Undefined
                        };
                        locals.push(value);
                    }
                    let call_this = |arrow: bool, this_arg: Value, global: &ObjRef| {
                        if arrow {
                            env_this(&f.closure)
                        } else if this_arg.is_nullish() {
                            Value::Object(global.clone())
                        } else {
                            this_arg
                        }
                    };
                    if !chunk.uses_env {
                        let this = if chunk.uses_this {
                            call_this(f.node.is_arrow, this_arg, &self.global)
                        } else {
                            Value::Undefined
                        };
                        self.bytecode_fast_calls += 1;
                        return match crate::bytecode::run_with_locals_no_env(
                            self, &chunk, &this, false, locals,
                        )? {
                            Some(value) => Ok(value),
                            None => Ok(Value::Undefined),
                        };
                    }
                    let this = call_this(f.node.is_arrow, this_arg, &self.global);
                    let env = Env::new(Some(f.closure.clone()), this, true);
                    self.bytecode_fast_calls += 1;
                    return match crate::bytecode::run_with_locals(self, &chunk, &env, false, locals)? {
                        Some(value) => Ok(value),
                        None => Ok(Value::Undefined),
                    };
                }
                let env = self.bind_env(f, this_arg, args, self_value)?;
                // A compiled body runs once, start to finish. Falling off its
                // end is not a `return`: a constructor still needs `this`.
                return match crate::bytecode::run(self, &chunk, &env, false)? {
                    Some(value) => Ok(value),
                    None if f.is_class_ctor => Ok(env_this(&env)),
                    None => Ok(Value::Undefined),
                };
            }
        }
        let env = self.bind_env(f, this_arg, args, self_value)?;
        // Hold the node behind its `Rc` so the body can be borrowed while
        // `exec_stmt` takes `&mut self`; cloning the statement list here copied
        // the function's whole AST on every single call.
        let node = f.node.clone();
        let mut returned: Option<Value> = None;
        if let FnBody::Block(body) = &node.body {
            for (i, stmt) in body.iter().enumerate() {
                match self.exec_stmt(stmt, &env) {
                    Ok(Completion::Normal) => {}
                    Ok(Completion::Return) => {
                        returned = Some(lookup(&env, "__return__").unwrap_or(Value::Undefined));
                        break;
                    }
                    Ok(Completion::Break(_)) | Ok(Completion::Continue(_)) => {}
                    Err(e) => {
                        // Remember exactly where the body stopped so a resume
                        // can continue at this statement instead of replaying.
                        if e.kind == "__Suspend" {
                            self.async_frame = Some((env.clone(), i));
                        }
                        return Err(e);
                    }
                }
            }
        } else if let FnBody::Expr(e) = &node.body {
            returned = Some(self.eval_expr(e, &env)?);
        }
        let value = match returned {
            Some(v) => v,
            None if f.is_class_ctor => env_this(&env),
            None => Value::Undefined,
        };
        Ok(value)
    }

    // ---- generators ------------------------------------------------------
    //
    // A generator must stop at a `yield` and later continue exactly there. The
    // tree-walking interpreter cannot keep Rust stack frames across the
    // caller's turn, so a suspension unwinds the stack with a `__Yield` marker
    // after recording the *path* into the body: the statement index at every
    // nesting level (body block, nested block, branch, loop body, try section).
    // Resuming re-enters that path, keeps live loop and `yield*` iterators in
    // the state, and replays a partially evaluated statement from the values
    // already sent into its yields.

    pub fn make_generator(
        &mut self,
        f: Rc<UserFunction>,
        this_arg: Value,
        args: Vec<Value>,
        self_value: Value,
    ) -> Value {
        let this = if f.node.is_arrow {
            env_this(&f.closure)
        } else if this_arg.is_nullish() {
            Value::Object(self.global.clone())
        } else {
            this_arg
        };
        let state = Rc::new(RefCell::new(GenState {
            func: f,
            this,
            self_value,
            args,
            env: None,
            started: false,
            done: false,
            path: vec![0],
            sent: HashMap::new(),
            delegates: HashMap::new(),
            loops: Vec::new(),
            envs: Vec::new(),
            branch: Vec::new(),
            stmt_state: Vec::new(),
            pending: None,
            suspend_depth: 0,
            steps: 0,
            frame: 0,
            delivery: None,
            result: Value::Undefined,
        }));
        let obj = self.object();
        let o = obj.as_object().expect("object");
        let next = {
            let state = state.clone();
            self.native("next", 1, move |it, _, args| {
                let arg = args.first().cloned().unwrap_or(Value::Undefined);
                it.generator_step(&state, GenStep::Next, arg)
            })
        };
        let throw = {
            let state = state.clone();
            self.native("throw", 1, move |it, _, args| {
                let arg = args.first().cloned().unwrap_or(Value::Undefined);
                it.generator_step(&state, GenStep::Throw, arg)
            })
        };
        let ret = {
            let state = state.clone();
            self.native("return", 1, move |it, _, args| {
                let arg = args.first().cloned().unwrap_or(Value::Undefined);
                it.generator_step(&state, GenStep::Return, arg)
            })
        };
        define(o, "next", next);
        define(o, "throw", throw);
        define(o, "return", ret);
        let iter_self = self.native("@@iterator", 0, |_, this, _| Ok(this));
        define(o, "@@symbol:Symbol.iterator", iter_self);
        obj
    }

    /// `next()`, `throw()` and `return()` on a generator.
    pub fn generator_step(
        &mut self,
        gen: &Rc<RefCell<GenState>>,
        step: GenStep,
        arg: Value,
    ) -> Result<Value, JsError> {
        let (done, started, pending) = {
            let st = gen.borrow();
            (st.done, st.started, st.pending)
        };
        if done {
            return match step {
                GenStep::Next => Ok(self.iterator_result(Value::Undefined, true)),
                GenStep::Return => Ok(self.iterator_result(arg, true)),
                GenStep::Throw => Err(JsError::throw(arg)),
            };
        }
        if !started {
            if step != GenStep::Next {
                let mut st = gen.borrow_mut();
                st.done = true;
                st.result = arg.clone();
                drop(st);
                return if step == GenStep::Throw {
                    Err(JsError::throw(arg))
                } else {
                    Ok(self.iterator_result(arg, true))
                };
            }
            let (f, this, self_value, args) = {
                let st = gen.borrow();
                (st.func.clone(), st.this.clone(), st.self_value.clone(), st.args.clone())
            };
            let env = self.bind_env(&f, this, args, self_value)?;
            {
                let mut st = gen.borrow_mut();
                st.env = Some(env);
                st.started = true;
            }
        } else {
            match step {
                GenStep::Next => {
                    if let Some(p) = pending {
                        gen.borrow_mut().sent.insert(p, arg);
                    }
                }
                GenStep::Throw | GenStep::Return => {
                    if let Some(_p) = pending {
                        gen.borrow_mut().delivery = Some((step, arg));
                    } else {
                        let mut st = gen.borrow_mut();
                        st.done = true;
                        drop(st);
                        return if step == GenStep::Throw {
                            Err(JsError::throw(arg))
                        } else {
                            Ok(self.iterator_result(arg, true))
                        };
                    }
                }
            }
        }
        let steps = {
            let mut st = gen.borrow_mut();
            st.steps += 1;
            st.steps
        };
        if self.debug_gen && steps % 20000 == 0 {
            let name = {
                let st = gen.borrow();
                st.func
                    .node
                    .name
                    .clone()
                    .unwrap_or_else(|| format!("<anonymous@{}>", st.func.node.line))
            };
            eprintln!("[veyra] generator {name} resumed {steps} times");
        }
        match self.gen_run(gen)? {
            GenOutcome::Yielded(v) => Ok(self.iterator_result(v, false)),
            GenOutcome::Done(v) => {
                let mut st = gen.borrow_mut();
                st.done = true;
                st.result = v.clone();
                st.pending = None;
                st.delivery = None;
                st.sent.clear();
                drop(st);
                Ok(self.iterator_result(v, true))
            }
        }
    }

    fn gen_state(&self) -> Option<Rc<RefCell<GenState>>> {
        self.gen_current.clone()
    }

    fn gen_run(&mut self, gen: &Rc<RefCell<GenState>>) -> Result<GenOutcome, JsError> {
        if self.debug_gen {
            let st = gen.borrow();
            let name = st
                .func
                .node
                .name
                .clone()
                .unwrap_or_else(|| "<anonymous>".into());
            eprintln!(
                "[veyra] gen run {name}@{} start={} path={:?}",
                st.func.node.line,
                st.path.first().copied().unwrap_or(0),
                st.path
            );
        }
        let prev = self.gen_current.replace(gen.clone());
        let (f, env, resume) = {
            let st = gen.borrow();
            // A run that follows a suspension re-enters the recorded path; a
            // fresh run starts at the first statement with no resume at all.
            let resume = if st.pending.is_some() {
                Some(GenResume {
                    index: st.path.first().copied().unwrap_or(0),
                    tail: st.path.get(1..).map(|s| s.to_vec()).unwrap_or_default(),
                })
            } else {
                None
            };
            (st.func.clone(), st.env.clone(), resume)
        };
        let Some(env) = env else {
            self.gen_current = prev;
            return Ok(GenOutcome::Done(Value::Undefined));
        };
        gen.borrow_mut().suspend_depth = 0;
        let body = match &f.node.body {
            FnBody::Block(b) => b.clone(),
            FnBody::Expr(e) => {
                let v = self.eval_expr(e, &env)?;
                self.gen_current = prev;
                return Ok(GenOutcome::Done(v));
            }
        };
        let result = self.gen_exec_stmts(&body, &env, 0, resume);
        self.gen_current = prev;
        match result {
            Ok(Completion::Return) => Ok(GenOutcome::Done(
                lookup(&env, "__return__").unwrap_or(Value::Undefined),
            )),
            Ok(_) => Ok(GenOutcome::Done(Value::Undefined)),
            Err(e) if e.kind == "__Yield" => {
                let id = e.message.parse::<u32>().ok();
                let mut st = gen.borrow_mut();
                st.pending = id;
                let len = st.suspend_depth + 1;
                st.path.truncate(len.max(1));
                drop(st);
                Ok(GenOutcome::Yielded(e.value.clone().unwrap_or(Value::Undefined)))
            }
            Err(e) if e.kind == "__GenReturn" => {
                Ok(GenOutcome::Done(e.value.clone().unwrap_or(Value::Undefined)))
            }
            Err(e) => Err(e),
        }
    }

    fn gen_record(&mut self, depth: usize, index: usize) {
        if let Some(g) = self.gen_state() {
            let mut st = g.borrow_mut();
            if st.path.len() <= depth {
                st.path.resize(depth + 1, 0);
            }
            st.path[depth] = index;
            st.suspend_depth = st.suspend_depth.max(depth);
        }
    }

    fn gen_clear_sent(&mut self) {
        if let Some(g) = self.gen_state() {
            let mut st = g.borrow_mut();
            st.sent.clear();
            // Delegations belong to a statement instance; once a statement has
            // finished, older instances can never be resumed again.
            let frame = st.frame;
            st.delegates.retain(|(_, f), _| *f >= frame);
        }
    }

    fn gen_env_at(&self, depth: usize) -> Option<EnvRef> {
        self.gen_state()?
            .borrow()
            .envs
            .get(depth)
            .cloned()
            .flatten()
    }

    fn gen_set_env(&mut self, depth: usize, env: EnvRef) {
        if let Some(g) = self.gen_state() {
            let mut st = g.borrow_mut();
            if st.envs.len() <= depth {
                st.envs.resize(depth + 1, None);
            }
            st.envs[depth] = Some(env);
        }
    }

    fn gen_branch_at(&self, depth: usize) -> u8 {
        self.gen_state()
            .map(|g| *g.borrow().branch.get(depth).unwrap_or(&0))
            .unwrap_or(0)
    }

    fn gen_set_branch(&mut self, depth: usize, value: u8) {
        if let Some(g) = self.gen_state() {
            let mut st = g.borrow_mut();
            if st.branch.len() <= depth {
                st.branch.resize(depth + 1, 0);
            }
            st.branch[depth] = value;
        }
    }

    fn gen_stmt_state(&self, depth: usize) -> u32 {
        self.gen_state()
            .map(|g| g.borrow().stmt_state.get(depth).copied().unwrap_or(0))
            .unwrap_or(0)
    }

    fn gen_set_stmt_state(&mut self, depth: usize, value: u32) {
        if let Some(g) = self.gen_state() {
            let mut st = g.borrow_mut();
            if st.stmt_state.len() <= depth {
                st.stmt_state.resize(depth + 1, 0);
            }
            st.stmt_state[depth] = value;
        }
    }

    fn gen_loop_at(&self, depth: usize) -> Option<Value> {
        self.gen_state()?
            .borrow()
            .loops
            .get(depth)
            .cloned()
            .flatten()
    }

    fn gen_set_loop(&mut self, depth: usize, iter: Value) {
        if let Some(g) = self.gen_state() {
            let mut st = g.borrow_mut();
            if st.loops.len() <= depth {
                st.loops.resize(depth + 1, None);
            }
            st.loops[depth] = Some(iter);
        }
    }

    fn gen_clear_loop(&mut self, depth: usize) {
        if let Some(g) = self.gen_state() {
            let mut st = g.borrow_mut();
            if depth < st.loops.len() {
                st.loops[depth] = None;
            }
        }
    }

    fn gen_set_delegate(&mut self, key: (u32, u64), del: Delegate) {
        if let Some(g) = self.gen_state() {
            g.borrow_mut().delegates.insert(key, del);
        }
    }

    fn gen_frame(&self) -> u64 {
        self.gen_state().map(|g| g.borrow().frame).unwrap_or(0)
    }

    fn gen_yield_marker(&mut self, id: u32, value: Value) -> JsError {
        let mut err = JsError::throw(value.clone());
        err.kind = "__Yield".into();
        err.message = id.to_string();
        err.value = Some(value);
        err
    }

    fn gen_return_marker(&mut self, value: Value) -> JsError {
        let mut err = JsError::throw(value.clone());
        err.kind = "__GenReturn".into();
        err.message = "return".into();
        err.value = Some(value);
        err
    }

    /// A pending `throw()`/`return()` for this yield site, if it suspended there.
    fn gen_delivery(&mut self, id: u32) -> Option<(GenStep, Value)> {
        let g = self.gen_state()?;
        let mut st = g.borrow_mut();
        if st.pending == Some(id) {
            st.delivery.take()
        } else {
            None
        }
    }

    fn gen_sent(&self, id: u32) -> Option<Value> {
        self.gen_state()?
            .borrow()
            .sent
            .get(&id)
            .cloned()
    }

    /// The bytes a `fetch`/`XMLHttpRequest` body must send. Typed arrays and
    /// buffers in Veyra are ordinary arrays of byte values, so they are packed
    /// into real bytes instead of being stringified as "31,139,8,…".
    pub fn request_body_bytes(&mut self, value: &Value) -> Result<Vec<u8>, JsError> {
        if let Some(s) = value.as_str() {
            return Ok(s.as_bytes().to_vec());
        }
        if let Some(bytes) = crate::typed::buffer_source_bytes(value) {
            return Ok(bytes);
        }
        if let Some(o) = value.as_object() {
            let is_array = matches!(&o.borrow().kind, ObjKind::Array(_));
            if is_array {
                let items = array_values(value).unwrap_or_default();
                let all_bytes = !items.is_empty()
                    && items.iter().all(|v| {
                        matches!(v, Value::Number(n) if *n >= 0.0 && *n <= 255.0 && n.fract() == 0.0)
                    });
                if all_bytes {
                    return Ok(items.iter().map(|v| v.to_index() as u8).collect());
                }
            }
        }
        if let Ok(bytes) = self.get_member(value.clone(), "__bytes") {
            if !bytes.is_undefined() {
                let items = array_values(&bytes).unwrap_or_default();
                return Ok(items.iter().map(|v| v.to_index() as u8).collect());
            }
        }
        Ok(self.to_string(value)?.into_bytes())
    }

    pub fn iterator_result(&mut self, value: Value, done: bool) -> Value {
        let obj = self.object();
        if let Some(o) = obj.as_object() {
            define(o, "value", value);
            define(o, "done", Value::Bool(done));
        }
        obj
    }

    fn gen_yield_expr(
        &mut self,
        id: u32,
        delegate: bool,
        value: Option<&Expr>,
        env: &EnvRef,
    ) -> Result<Value, JsError> {
        if !delegate {
            if let Some((step, v)) = self.gen_delivery(id) {
                return match step {
                    GenStep::Throw => Err(JsError::throw(v)),
                    GenStep::Return => Err(self.gen_return_marker(v)),
                    GenStep::Next => Ok(v),
                };
            }
            // A yield already answered while replaying this statement returns
            // the value it was given instead of suspending again.
            if let Some(v) = self.gen_sent(id) {
                return Ok(v);
            }
            let v = match value {
                Some(e) => self.eval_expr(e, env)?,
                None => Value::Undefined,
            };
            return Err(self.gen_yield_marker(id, v));
        }

        let key = (id, self.gen_frame());
        let running = self
            .gen_state()
            .and_then(|g| g.borrow().delegates.get(&key).cloned());
        let iter = match running {
            Some(Delegate::Done(v)) => return Ok(v),
            Some(Delegate::Running(it)) => it,
            None => {
                let subject = match value {
                    Some(e) => self.eval_expr(e, env)?,
                    None => Value::Undefined,
                };
                let it = self.gen_iterator(&subject)?;
                self.gen_set_delegate(key, Delegate::Running(it.clone()));
                it
            }
        };
        if let Some((step, v)) = self.gen_delivery(id) {
            match step {
                GenStep::Throw => {
                    let thr = self.get_member(iter.clone(), "throw")?;
                    self.gen_set_delegate(key, Delegate::Done(Value::Undefined));
                    if thr.is_callable() {
                        return self.call_value(&thr, iter, vec![v]);
                    }
                    return Err(JsError::throw(v));
                }
                GenStep::Return => {
                    let ret = self.get_member(iter.clone(), "return")?;
                    if ret.is_callable() {
                        self.call_value(&ret, iter.clone(), vec![v.clone()])?;
                    }
                    self.gen_set_delegate(key, Delegate::Done(v.clone()));
                    return Ok(v);
                }
                GenStep::Next => {}
            }
        }
        let sent = self.gen_sent(id).unwrap_or(Value::Undefined);
        let next_fn = self.get_member(iter.clone(), "next")?;
        if !next_fn.is_callable() {
            self.gen_set_delegate(key, Delegate::Done(Value::Undefined));
            return Err(JsError::type_error("value is not a function: next"));
        }
        let step = self.call_value(&next_fn, iter, vec![sent])?;
        let done = self.get_member(step.clone(), "done")?.truthy();
        let out = self.get_member(step, "value")?;
        if done {
            self.gen_set_delegate(key, Delegate::Done(out.clone()));
            return Ok(out);
        }
        Err(self.gen_yield_marker(id, out))
    }

    /// An index-based iterator over a snapshot of values, used for `for…of`,
    /// `for…in` and `yield*` over arrays, strings and generators.
    fn gen_array_iterator(&mut self, items: Vec<Value>) -> Value {
        let obj = self.object();
        let o = obj.as_object().expect("object");
        let holder = self.array_from(items);
        let idx = Rc::new(RefCell::new(0usize));
        let next = {
            let idx = idx.clone();
            let holder = holder.clone();
            self.native("next", 0, move |it, _, _| {
                let i = { *idx.borrow() };
                *idx.borrow_mut() += 1;
                let items = array_values(&holder).unwrap_or_default();
                let done = i >= items.len();
                let value = items.get(i).cloned().unwrap_or(Value::Undefined);
                Ok(it.iterator_result(value, done))
            })
        };
        define(o, "next", next);
        obj
    }

    fn gen_iterator(&mut self, value: &Value) -> Result<Value, JsError> {
        if let Value::String(s) = value {
            let items = s.chars().map(|c| Value::string(c.to_string())).collect();
            return Ok(self.gen_array_iterator(items));
        }
        if let Some(o) = value.as_object() {
            let is_array = matches!(&o.borrow().kind, ObjKind::Array(_));
            let is_generator = matches!(&o.borrow().kind, ObjKind::Generator(_));
            if is_array {
                let items = array_values(value).unwrap_or_default();
                return Ok(self.gen_array_iterator(items));
            }
            if is_generator {
                return Ok(value.clone());
            }
        }
        let sym = self.get_member(value.clone(), "@@symbol:Symbol.iterator")?;
        if sym.is_nullish() {
            return Err(JsError::type_error("value is not iterable"));
        }
        let iter = self.call_value(&sym, value.clone(), Vec::new())?;
        if let Some(items) = array_values(&iter) {
            return Ok(self.gen_array_iterator(items));
        }
        Ok(iter)
    }

    fn gen_keys_iterator(&mut self, value: &Value) -> Value {
        let items = self.enumerable_keys(value).into_iter().map(Value::string).collect();
        self.gen_array_iterator(items)
    }

    fn gen_exec_stmts(
        &mut self,
        stmts: &[Stmt],
        env: &EnvRef,
        depth: usize,
        resume: Option<GenResume>,
    ) -> Result<Completion, JsError> {
        let start = resume.as_ref().map(|r| r.index).unwrap_or(0);
        for i in start..stmts.len() {
            // Only the statement the generator actually stopped in is resumed;
            // everything else runs fresh. Resuming a loop body keeps that
            // iteration going instead of repeating its first `yield` forever.
            let child = match &resume {
                Some(r) if r.index == i => Some(r.child()),
                _ => None,
            };
            // A statement about to run from its start is a new execution of its
            // yield sites; the statement a generator resumes in keeps its
            // instance so its `yield*` continues the same delegation.
            if child.is_none() {
                if let Some(g) = self.gen_state() {
                    g.borrow_mut().frame += 1;
                }
            }
            match self.gen_exec_stmt(&stmts[i], env, child, depth) {
                Ok(Completion::Normal) => self.gen_clear_sent(),
                Ok(other) => return Ok(other),
                Err(e) => {
                    if e.kind == "__Yield" {
                        self.gen_record(depth, i);
                    }
                    return Err(e);
                }
            }
        }
        Ok(Completion::Normal)
    }

    /// A loop body inside a generator. A body without braces runs like a
    /// one-statement block: each iteration is a fresh statement instance,
    /// so its `yield` suspends again instead of replaying the value sent to
    /// the previous iteration's (`while (true) yield i++` looped forever).
    fn gen_exec_body(
        &mut self,
        body: &Stmt,
        env: &EnvRef,
        resume: Option<GenResume>,
        depth: usize,
    ) -> Result<Completion, JsError> {
        let is_block = match body {
            Stmt::Block(_) => true,
            Stmt::Located { stmt, .. } => matches!(**stmt, Stmt::Block(_)),
            _ => false,
        };
        if is_block {
            self.gen_exec_stmt(body, env, resume, depth)
        } else {
            self.gen_exec_stmts(std::slice::from_ref(body), env, depth + 1, resume)
        }
    }

    fn gen_exec_stmt(
        &mut self,
        stmt: &Stmt,
        env: &EnvRef,
        resume: Option<GenResume>,
        depth: usize,
    ) -> Result<Completion, JsError> {
        let child = resume.as_ref().map(|r| r.child());
        if resume.is_none() {
            // A fresh statement at this depth must not see the branch choice
            // left by a completed sibling `if`/`try`; resuming the new
            // statement would otherwise jump into the wrong section.
            self.gen_set_branch(depth, 0);
        }
        if self.debug_gen {
            let tag = match stmt {
                Stmt::Expr(_) => "expr",
                Stmt::Block(_) => "block",
                Stmt::If { .. } => "if",
                Stmt::Try { .. } => "try",
                Stmt::For { .. } => "for",
                Stmt::ForIn { .. } => "forin",
                Stmt::While { .. } => "while",
                Stmt::DoWhile { .. } => "dowhile",
                Stmt::Return(_) => "return",
                Stmt::Throw(_) => "throw",
                Stmt::Var { .. } => "var",
                Stmt::Switch { .. } => "switch",
                Stmt::Break(_) => "break",
                Stmt::Continue(_) => "continue",
                _ => "other",
            };
            let line = match stmt {
                Stmt::Located { line, .. } => *line,
                _ => 0,
            };
            eprintln!(
                "[veyra] gen stmt depth={depth} {tag} line={line} resume={}",
                resume.is_some()
            );
        }
        match stmt {
            Stmt::Located { stmt, .. } => self.gen_exec_stmt(stmt, env, resume, depth),
            Stmt::Block(stmts) => {
                let block_env = match (resume.is_some(), self.gen_env_at(depth)) {
                    (true, Some(e)) => e,
                    _ => {
                        let e = Env::new_block(env.clone());
                        self.bind_block_functions(stmts, &e);
                        self.gen_set_env(depth, e.clone());
                        e
                    }
                };
                self.gen_exec_stmts(stmts, &block_env, depth + 1, resume)
            }
            Stmt::If { test, cons, alt } => {
                let take_then = match &resume {
                    Some(_) => self.gen_branch_at(depth) != 2,
                    None => {
                        let t = self.eval_expr(test, env)?.truthy();
                        self.gen_set_branch(depth, if t { 1 } else { 2 });
                        t
                    }
                };
                if take_then {
                    self.gen_exec_stmt(cons, env, child, depth + 1)
                } else if let Some(alt) = alt {
                    self.gen_exec_stmt(alt, env, child, depth + 1)
                } else {
                    Ok(Completion::Normal)
                }
            }
            Stmt::Try { body, catch, finally } => {
                let section = if resume.is_some() { self.gen_branch_at(depth) } else { 0 };
                let mut completion = None;
                let mut failure: Option<JsError> = None;
                if section == 0 {
                    match self.gen_exec_body(body, env, child.clone(), depth + 1) {
                        Ok(c) => completion = Some(c),
                        Err(e) => failure = Some(e),
                    }
                } else if section == 1 {
                    if let Some((_, handler)) = catch {
                        let catch_env = self
                            .gen_env_at(depth)
                            .unwrap_or_else(|| Env::new_block(env.clone()));
                        match self.gen_exec_stmt(handler, &catch_env, child.clone(), depth + 1) {
                            Ok(c) => completion = Some(c),
                            Err(e) => failure = Some(e),
                        }
                    }
                }
                // A suspension is not a completion: leave the handler and the
                // `finally` block for the resumed execution.
                if let Some(err) = failure.as_ref() {
                    if err.kind == "__Yield" {
                        return Err(failure.unwrap());
                    }
                }
                // `return()` unwinds like an exception but must not be caught;
                // `finally` still runs, so only the handler is skipped.
                let forced_return = failure
                    .as_ref()
                    .map(|e| e.kind == "__GenReturn")
                    .unwrap_or(false);
                if section == 0 && !forced_return {
                    if let Some(err) = failure.take() {
                        match catch {
                            Some((pat, handler)) => {
                                let catch_env = Env::new_block(env.clone());
                                if let Some(p) = pat {
                                    let arg = err.value.clone().unwrap_or(Value::Undefined);
                                    self.bind_pattern(p, arg, &catch_env, true)?;
                                }
                                self.gen_set_branch(depth, 1);
                                self.gen_set_env(depth, catch_env.clone());
                                match self.gen_exec_stmt(handler, &catch_env, None, depth + 1) {
                                    Ok(c) => completion = Some(c),
                                    Err(e) => failure = Some(e),
                                }
                            }
                            None => failure = Some(err),
                        }
                    }
                }
                if let Some(err) = failure.as_ref() {
                    if err.kind == "__Yield" {
                        return Err(failure.unwrap());
                    }
                }
                if let Some(fin) = finally {
                    let fin_child = if section == 2 { child } else { None };
                    match self.gen_exec_stmt(fin, env, fin_child, depth + 1) {
                        Ok(Completion::Normal) => {}
                        Ok(other) => return Ok(other),
                        Err(e) => return Err(e),
                    }
                }
                if let Some(err) = failure {
                    return Err(err);
                }
                Ok(completion.unwrap_or(Completion::Normal))
            }
            Stmt::ForIn { left, right, body, of } => {
                let label = self.loop_label.take();
                let resuming = resume.is_some();
                let mut cur_env;
                let iter = if resuming {
                    cur_env = self
                        .gen_env_at(depth)
                        .unwrap_or_else(|| Env::new_block(env.clone()));
                    self.gen_loop_at(depth).unwrap_or(Value::Undefined)
                } else {
                    let subject = self.eval_expr(right, env)?;
                    let iter = if *of {
                        self.gen_iterator(&subject)?
                    } else {
                        self.gen_keys_iterator(&subject)
                    };
                    self.gen_set_loop(depth, iter.clone());
                    cur_env = Env::new_block(env.clone());
                    iter
                };
                let next_fn = self.get_member(iter.clone(), "next")?;
                let mut first = resuming;
                let mut resume_child = child.clone();
                loop {
                    if first {
                        first = false;
                    } else {
                        let step = self.call_value(&next_fn, iter.clone(), Vec::new())?;
                        if self.get_member(step.clone(), "done")?.truthy() {
                            break;
                        }
                        let item = self.get_member(step, "value")?;
                        let iter_env = Env::new_block(env.clone());
                        self.gen_set_env(depth, iter_env.clone());
                        match left {
                            ForLeft::Var(kind, pat) => match kind {
                                VarKind::Var => self.bind_pattern(pat, item, &iter_env, false)?,
                                VarKind::Let => self.bind_pattern(pat, item, &iter_env, true)?,
                                VarKind::Const => self.bind_pattern(pat, item, &iter_env, false)?,
                            },
                            ForLeft::Pat(pat) => self.bind_pattern(pat, item, &iter_env, false)?,
                        }
                        cur_env = iter_env;
                    }
                    match self.gen_exec_body(body, &cur_env, resume_child.take(), depth + 1)? {
                        Completion::Normal => {}
                        Completion::Break(l) if l.is_none() || l.as_deref() == label.as_deref() => {
                            break
                        }
                        Completion::Continue(l) if l.is_none() || l.as_deref() == label.as_deref() => {}
                        other => return Ok(other),
                    }
                }
                self.gen_clear_loop(depth);
                Ok(Completion::Normal)
            }
            Stmt::For { init, test, update, body } => {
                let label = self.loop_label.take();
                let resuming = resume.is_some();
                let scoped = matches!(
                    init.as_deref(),
                    Some(Stmt::Var { kind: VarKind::Let | VarKind::Const, .. })
                );
                let use_env = if resuming {
                    self.gen_env_at(depth).unwrap_or_else(|| env.clone())
                } else {
                    let use_env = if scoped { Env::new_block(env.clone()) } else { env.clone() };
                    if let Some(i) = init {
                        self.exec_stmt(i, &use_env)?;
                    }
                    self.gen_set_env(depth, use_env.clone());
                    use_env
                };
                let mut first = resuming;
                let mut resume_child = child.clone();
                loop {
                    if first {
                        first = false;
                    } else if let Some(t) = test {
                        if !self.eval_expr(t, &use_env)?.truthy() {
                            break;
                        }
                    }
                    match self.gen_exec_body(body, &use_env, resume_child.take(), depth + 1)? {
                        Completion::Normal => {}
                        Completion::Break(l) if l.is_none() || l.as_deref() == label.as_deref() => {
                            break
                        }
                        Completion::Continue(l) if l.is_none() || l.as_deref() == label.as_deref() => {}
                        other => return Ok(other),
                    }
                    if let Some(u) = update {
                        self.eval_expr(u, &use_env)?;
                    }
                }
                Ok(Completion::Normal)
            }
            Stmt::While { test, body } => {
                let label = self.loop_label.take();
                let mut first = resume.is_some();
                let mut resume_child = child.clone();
                let mut guard = 0u64;
                loop {
                    if first {
                        first = false;
                    } else if !self.eval_expr(test, env)?.truthy() {
                        break;
                    }
                    match self.gen_exec_body(body, env, resume_child.take(), depth + 1)? {
                        Completion::Normal => {}
                        Completion::Break(l) if l.is_none() || l.as_deref() == label.as_deref() => {
                            break
                        }
                        Completion::Continue(l) if l.is_none() || l.as_deref() == label.as_deref() => {}
                        other => return Ok(other),
                    }
                    guard += 1;
                    if guard > 100_000_000 {
                        return Err(JsError::range_error("loop exceeded limit"));
                    }
                }
                Ok(Completion::Normal)
            }
            Stmt::DoWhile { body, test } => {
                let label = self.loop_label.take();
                let mut first = resume.is_some();
                loop {
                    match self.gen_exec_body(body, env, if first { child.clone() } else { None }, depth + 1)? {
                        Completion::Normal => {}
                        Completion::Break(l) if l.is_none() || l.as_deref() == label.as_deref() => {
                            break
                        }
                        Completion::Continue(l) if l.is_none() || l.as_deref() == label.as_deref() => {}
                        other => return Ok(other),
                    }
                    first = false;
                    if !self.eval_expr(test, env)?.truthy() {
                        break;
                    }
                }
                Ok(Completion::Normal)
            }
            Stmt::Var { kind, decls } => {
                let start_decl = if resume.is_some() && self.gen_branch_at(depth) == 1 {
                    self.gen_stmt_state(depth) as usize
                } else {
                    0
                };
                for j in start_decl..decls.len() {
                    self.gen_set_branch(depth, 1);
                    self.gen_set_stmt_state(depth, j as u32);
                    let (pat, init) = &decls[j];
                    let value = match init {
                        Some(e) => self.eval_expr(e, env)?,
                        None => Value::Undefined,
                    };
                    if matches!(kind, VarKind::Var) && init.is_none() {
                        continue;
                    }
                    match kind {
                        VarKind::Var => self.bind_pattern(pat, value, env, false)?,
                        VarKind::Let => self.bind_declare(pat, value, env, true)?,
                        VarKind::Const => self.bind_declare(pat, value, env, false)?,
                    }
                    self.gen_set_stmt_state(depth, (j + 1) as u32);
                }
                self.gen_set_branch(depth, 0);
                Ok(Completion::Normal)
            }
            Stmt::Switch { disc, cases } => {
                let label = self.loop_label.take();
                let active = resume.is_some() && self.gen_branch_at(depth) == 1;
                let start = if active {
                    self.gen_stmt_state(depth) as usize
                } else {
                    let d = self.eval_expr(disc, env)?;
                    let mut selected = None;
                    for (i, (test, _)) in cases.iter().enumerate() {
                        if let Some(t) = test {
                            let v = self.eval_expr(t, env)?;
                            if strict_eq(&d, &v) {
                                selected = Some(i);
                                break;
                            }
                        }
                    }
                    if selected.is_none() {
                        selected = cases.iter().position(|(t, _)| t.is_none());
                    }
                    selected.unwrap_or(cases.len())
                };
                self.gen_set_branch(depth, 1);
                self.gen_set_stmt_state(depth, start as u32);
                let switch_env = if active {
                    self.gen_env_at(depth)
                        .unwrap_or_else(|| Env::new_block(env.clone()))
                } else {
                    let e = Env::new_block(env.clone());
                    self.gen_set_env(depth, e.clone());
                    e
                };
                if start < cases.len() {
                    for ci in start..cases.len() {
                        let stmts = &cases[ci].1;
                        let case_resume = if ci == start && active { resume.clone() } else { None };
                        match self.gen_exec_stmts(stmts, &switch_env, depth + 1, case_resume) {
                            Ok(Completion::Normal) => {}
                            Ok(Completion::Break(l))
                                if l.is_none() || l.as_deref() == label.as_deref() =>
                            {
                                self.gen_set_branch(depth, 0);
                                return Ok(Completion::Normal);
                            }
                            Ok(other) => return Ok(other),
                            Err(e) => {
                                if e.kind == "__Yield" {
                                    self.gen_set_stmt_state(depth, ci as u32);
                                }
                                return Err(e);
                            }
                        }
                        self.gen_set_stmt_state(depth, (ci + 1) as u32);
                    }
                }
                self.gen_set_branch(depth, 0);
                Ok(Completion::Normal)
            }
            Stmt::Labeled { label, body } => {
                let is_loop = matches!(
                    body.as_ref(),
                    Stmt::For { .. }
                        | Stmt::ForIn { .. }
                        | Stmt::While { .. }
                        | Stmt::DoWhile { .. }
                        | Stmt::Switch { .. }
                );
                if is_loop {
                    let previous = self.loop_label.replace(label.clone());
                    let result = self.gen_exec_stmt(body, env, resume, depth);
                    self.loop_label = previous;
                    result
                } else {
                    match self.gen_exec_stmt(body, env, resume, depth) {
                        Ok(Completion::Break(l)) if l.as_deref() == Some(label.as_str()) => {
                            Ok(Completion::Normal)
                        }
                        other => other,
                    }
                }
            }
            Stmt::With { object, body } => {
                let active = resume.is_some() && self.gen_branch_at(depth) == 1;
                let scope = if active {
                    self.gen_env_at(depth)
                        .unwrap_or_else(|| Env::new_block(env.clone()))
                } else {
                    let value = self.eval_expr(object, env)?;
                    if value.is_nullish() {
                        return Err(JsError::type_error(
                            "Cannot convert undefined or null to object",
                        ));
                    }
                    let obj = match value.as_object() {
                        Some(o) => o.clone(),
                        None => {
                            let ctor = match &value {
                                Value::String(_) => "String",
                                Value::Number(_) => "Number",
                                Value::Bool(_) => "Boolean",
                                _ => "Object",
                            };
                            let c = self.get_member(
                                Value::Object(self.global.clone()),
                                ctor,
                            )?;
                            self.construct(&c, vec![value])?
                                .as_object()
                                .cloned()
                                .unwrap_or_else(|| new_object(None))
                        }
                    };
                    let e = Env::new_with(env.clone(), obj);
                    self.gen_set_env(depth, e.clone());
                    self.gen_set_branch(depth, 1);
                    e
                };
                let result = self.gen_exec_stmt(body, &scope, child.clone(), depth + 1);
                if !matches!(&result, Err(e) if e.kind == "__Yield") {
                    self.gen_set_branch(depth, 0);
                }
                result
            }
            other => self.exec_stmt(other, env),
        }
    }

    pub fn construct(&mut self, ctor: &Value, args: Vec<Value>) -> Result<Value, JsError> {
        self.construct_with_new_target(ctor, args, None)
    }

    /// `Reflect.construct` can construct with a different `new.target`; the
    /// resulting object inherits from that target's `prototype`, not from the
    /// constructor's own prototype. Polymer's fast-init path relies on this to
    /// borrow another element's prototype while running its constructor.
    pub fn construct_with_new_target(
        &mut self,
        ctor: &Value,
        args: Vec<Value>,
        new_target: Option<Value>,
    ) -> Result<Value, JsError> {
        let obj = ctor.as_object().ok_or_else(|| JsError::type_error("not a constructor"))?;
        let func = match &obj.borrow().kind {
            ObjKind::Function(f) => f.clone(),
            _ => return Err(JsError::type_error("not a constructor")),
        };
        let proto = new_target
            .as_ref()
            .and_then(|v| v.as_object().cloned())
            .and_then(|o| data_prop(&o, "prototype"))
            .and_then(|v| v.as_object().cloned())
            .or_else(|| data_prop(obj, "prototype").and_then(|v| v.as_object().cloned()))
            .unwrap_or_else(|| self.intrinsics.object_proto.clone());
        match func {
            Func::User(u) => {
                if u.node.is_arrow {
                    return Err(JsError::type_error("arrow functions are not constructors"));
                }
                // A method and an async function are not constructors either.
                // "not a constructor" is rewritten by the `new` expression with
                // the callee's own text, giving Chromium's message
                // (`obj.m is not a constructor`).
                if u.node.is_method || u.node.is_async || u.node.is_generator {
                    return Err(JsError::type_error("not a constructor"));
                }
                let instance = new_object(Some(proto.clone()));
                if find_prop(&proto, "__data").is_some() && data_prop(&instance, "__data").is_none() {
                    define(&instance, "__data", Value::Object(new_object(None)));
                }
                let this = Value::Object(instance.clone());
                let saved = self.constructing;
                self.constructing = true;
                self.pending_new_target = Some(new_target.clone().unwrap_or_else(|| ctor.clone()));
                let result = self.call_value(ctor, this, args);
                self.pending_new_target = None;
                self.constructing = saved;
                let result = result?;
                if result.is_object() {
                    Ok(result)
                } else {
                    Ok(Value::Object(instance))
                }
            }
            Func::Native(_) => {
                let instance = new_object(Some(proto.clone()));
                if find_prop(&proto, "__data").is_some() && data_prop(&instance, "__data").is_none() {
                    define(&instance, "__data", Value::Object(new_object(None)));
                }
                let this = Value::Object(instance.clone());
                let saved = self.constructing;
                self.constructing = true;
                let result = self.call_value(ctor, this, args);
                self.constructing = saved;
                let result = result?;
                if let Value::Object(made) = &result {
                    // A native that builds a fresh plain object (`new URL()`,
                    // `new MutationObserver()`) still makes an instance of
                    // its constructor: `instanceof` and patches to
                    // `X.prototype` must see it.
                    let object_proto = &self.intrinsics.object_proto;
                    if !Rc::ptr_eq(&proto, object_proto) {
                        let mut m = made.borrow_mut();
                        let plain = matches!(m.kind, ObjKind::Ordinary)
                            && m.proto.as_ref().map(|p| Rc::ptr_eq(p, object_proto)).unwrap_or(false);
                        if plain {
                            m.proto = Some(proto.clone());
                            bump_shape(&mut m);
                        }
                    }
                    Ok(result)
                } else {
                    Ok(Value::Object(instance))
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // Property access
    // ------------------------------------------------------------------

    /// Records a script's text so debug trace output can quote the failing
    /// line. Does nothing unless `VEYRA_DEBUG_THROWS` is set.
    pub fn note_source(&mut self, name: &str, text: &str) {
        if self.debug_throws {
            self.debug_sources.insert(name.to_string(), text.to_string());
        }
    }

    fn debug_snippet(&self, offset: u32) -> String {
        let Some(name) = self.current_source.as_ref() else {
            return String::new();
        };
        let Some(text) = self.debug_sources.get(name) else {
            return String::new();
        };
        let o = (offset as usize).min(text.len());
        let mut start = o.saturating_sub(90);
        let mut end = (o + 60).min(text.len());
        while start < text.len() && !text.is_char_boundary(start) {
            start += 1;
        }
        while end < text.len() && !text.is_char_boundary(end) {
            end += 1;
        }
        format!("\n    {}", &text[start..end].replace('\n', " "))
    }

    /// Debug aid: prints every recorded script that has `key` at the current
    /// member offset, which locates a failing call when the stack's own source
    /// name is wrong or missing.
    fn debug_locate(&self, key: &str) {
        if !self.debug_throws {
            return;
        }
        let o = self.member_offset as usize;
        for (name, text) in &self.debug_sources {
            if text.get(o..).map_or(false, |t| t.starts_with(key)) {
                let start = o.saturating_sub(140);
                eprintln!("[locate] {name} @{o}: {}", &text[start..(o + key.len() + 30).min(text.len())]);
            }
        }
    }

    pub fn get_member(&mut self, base: Value, key: &str) -> Result<Value, JsError> {
        if self.debug_throws {
            if self.member_log.len() >= 8 {
                self.member_log.pop_front();
            }
            self.member_log.push_back((self.member_offset, key.to_string()));
        }
        match &base {
            Value::Undefined | Value::Null => {
                if self.debug_throws {
                    let recent: Vec<String> = self
                        .member_log
                        .iter()
                        .map(|(o, k)| format!("{k}@{o}"))
                        .collect();
                    if key == "replace" {
                        for (name, text) in &self.debug_sources {
                            if text.get(self.member_offset as usize..).map_or(false, |t| t.starts_with("replace")) {
                                let o = self.member_offset as usize;
                                let st = o.saturating_sub(120);
                                eprintln!("[match] {name} @{o}: {}", &text[st..(o + 40).min(text.len())]);
                            }
                        }
                    }
                    eprintln!(
                        "[nullish] key={key} offset={} recent={:?} frames={:?}{}",
                        self.member_offset,
                        recent,
                        self.stack.iter().rev().take(6).collect::<Vec<_>>(),
                        self.debug_snippet(self.member_offset)
                    );
                }
                Err(JsError::type_error(format!(
                    "cannot read properties of {} (reading '{key}'){}",
                    if base.is_null() { "null" } else { "undefined" },
                    if self.member_offset > 0 {
                        format!(" at offset {}", self.member_offset)
                    } else {
                        String::new()
                    }
                )))
            }
            Value::Object(o) => self.get_from_object(o, key, &base),
            Value::String(s) if s.starts_with("@@symbol:") => {
                self.get_from_object(&self.intrinsics.symbol_proto.clone(), key, &base)
            }
            Value::String(s) => {
                if key == "length" {
                    return Ok(Value::Number(s.chars().count() as f64));
                }
                if let Some(i) = parse_index(key) {
                    if let Some(c) = s.chars().nth(i) {
                        return Ok(Value::string(c.to_string()));
                    }
                }
                self.get_from_object(&self.intrinsics.string_proto.clone(), key, &base)
            }
            Value::Number(_) => {
                self.get_from_object(&self.intrinsics.number_proto.clone(), key, &base)
            }
            Value::Bool(_) => {
                self.get_from_object(&self.intrinsics.boolean_proto.clone(), key, &base)
            }
            Value::BigInt(_) => {
                self.get_from_object(&self.intrinsics.bigint_proto.clone(), key, &base)
            }
        }
    }

    #[inline]
    /// Named member load from a known source/bytecode site. The site is the
    /// inline cache key: a site's property name and computedness are fixed, so
    /// a hit only has to match the receiver's shape (and the owner's value
    /// version) instead of rehashing the name.
    pub fn get_member_site(&mut self, base: Value, key: &str, site: u64) -> Result<Value, JsError> {
        if site == 0 {
            return self.get_member(base, key);
        }
        if let Value::Object(o) = &base {
            if self.member_cache_enabled && !Rc::ptr_eq(o, &self.global) {
                if let Some(value) = self.cached_get(o, key, site) {
                    return Ok(value);
                }
            }
            let value = self.get_from_object(o, key, &base)?;
            if self.member_cache_enabled && !Rc::ptr_eq(o, &self.global) {
                self.remember_get(o, key, site);
            }
            return Ok(value);
        }
        self.get_member(base, key)
    }

    #[inline]
    fn member_cache_slot(site: u64, shape: u64) -> usize {
        let mut hasher = crate::fasthash::FastHasher::default();
        hasher.write_u64(shape);
        hasher.write_u64(site);
        hasher.finish() as usize & (MEMBER_CACHE_SIZE - 1)
    }

    /// Look up a named property through the inline cache. Every object in the
    /// saved chain is checked by structural shape, and the owner's value
    /// version is checked before its cached value is used. A failed check
    /// leaves the slot empty so the next access repopulates it.
    fn cached_get(&mut self, obj: &ObjRef, key: &str, site: u64) -> Option<Value> {
        let (shape, receiver_version) = {
            let o = obj.borrow();
            (o.shape, o.version)
        };
        let slot = Self::member_cache_slot(site, shape);
        let entry = self.member_get_cache[slot].take()?;
        if entry.site != site || entry.receiver_shape != shape || &*entry.key != key {
            return None;
        }
        // The overwhelmingly common case: the receiver owns the property, so
        // its shape and value version are the only checks needed. This must
        // not pay for walking a chain that has one link.
        if let Some(owner) = &entry.owner {
            if Rc::ptr_eq(owner, obj)
                && entry.chain.len() == 1
                && entry.owner_version == receiver_version
            {
                let value = entry.value.clone();
                self.member_get_cache[slot] = Some(entry);
                return Some(value);
            }
        }
        // The chain is validated in order; comparing the proto links as well
        // as the shapes catches a prototype replacement even if a mutation
        // site forgot to bump a shape.
        for (i, (chain_obj, chain_shape)) in entry.chain.iter().enumerate() {
            let current = chain_obj.borrow();
            if current.shape != *chain_shape
                || !matches!(current.kind, ObjKind::Ordinary)
                || current.proxy.is_some()
            {
                return None;
            }
            if let Some((next, _)) = entry.chain.get(i + 1) {
                match &current.proto {
                    Some(proto) if Rc::ptr_eq(proto, next) => {}
                    _ => return None,
                }
            }
        }
        let hit = if let Some(owner) = &entry.owner {
            let current = owner.borrow();
            if current.version != entry.owner_version {
                None
            } else if let Some(prop) = current.props.get(key) {
                if prop.get.is_some() || prop.set.is_some() {
                    None
                } else {
                    Some(entry.value.clone())
                }
            } else {
                None
            }
        } else {
            Some(Value::Undefined)
        };
        if hit.is_some() {
            self.member_get_cache[slot] = Some(entry);
        }
        hit
    }

    /// Populate the load cache after a normal lookup. Only an all-ordinary,
    /// proxy-free chain with data properties is eligible: getters and setters
    /// stay on the slow path so their side effects are never skipped.
    fn remember_get(&mut self, obj: &ObjRef, key: &str, site: u64) {
        if key == "__data" {
            return;
        }
        let mut chain: Vec<(ObjRef, u64)> = Vec::new();
        let mut cur = obj.clone();
        for _ in 0..200 {
            let (shape, proto, proxy, kind) = {
                let o = cur.borrow();
                (o.shape, o.proto.clone(), o.proxy.is_some(), matches!(o.kind, ObjKind::Ordinary))
            };
            if proxy || !kind {
                return;
            }
            chain.push((cur.clone(), shape));
            let prop = cur.borrow().props.get(key).cloned();
            if let Some(prop) = prop {
                if prop.get.is_some() || prop.set.is_some() {
                    return;
                }
                let owner_version = cur.borrow().version;
                let slot = Self::member_cache_slot(site, obj.borrow().shape);
                self.member_get_cache[slot] = Some(MemberGetCacheEntry {
                    site,
                    key: key.into(),
                    receiver_shape: obj.borrow().shape,
                    chain,
                    owner: Some(cur),
                    owner_version,
                    value: prop.value,
                });
                return;
            }
            match proto {
                Some(next) => cur = next,
                None => {
                    let slot = Self::member_cache_slot(site, obj.borrow().shape);
                    self.member_get_cache[slot] = Some(MemberGetCacheEntry {
                        site,
                        key: key.into(),
                        receiver_shape: obj.borrow().shape,
                        chain,
                        owner: None,
                        owner_version: 0,
                        value: Value::Undefined,
                    });
                    return;
                }
            }
        }
    }

    /// Write an own data property through the store cache. The shape check is
    /// enough here: attributes cannot change without changing the shape, and a
    /// value change does not change the ability to write the same slot again.
    fn cached_store(&mut self, obj: &ObjRef, key: &str, value: &Value, site: u64) -> bool {
        let shape = obj.borrow().shape;
        let slot = Self::member_cache_slot(site, shape);
        let Some(entry) = self.member_set_cache[slot].take() else { return false };
        if entry.site != site || entry.shape != shape || &*entry.key != key {
            return false;
        }
        let mut o = obj.borrow_mut();
        if !matches!(o.kind, ObjKind::Ordinary) || o.proxy.is_some() {
            return false;
        }
        let Some(prop) = o.props.get_mut(key) else { return false };
        if prop.get.is_some() || prop.set.is_some() || !prop.writable {
            return false;
        }
        prop.value = value.clone();
        bump_version(&mut o);
        drop(o);
        self.member_set_cache[slot] = Some(entry);
        true
    }

    fn remember_store(&mut self, obj: &ObjRef, key: &str, site: u64) {
        let o = obj.borrow();
        if !matches!(o.kind, ObjKind::Ordinary) || o.proxy.is_some() {
            return;
        }
        let Some(prop) = o.props.get(key) else { return };
        if prop.get.is_some() || prop.set.is_some() || !prop.writable {
            return;
        }
        let shape = o.shape;
        drop(o);
        let slot = Self::member_cache_slot(site, shape);
        self.member_set_cache[slot] = Some(MemberSetCacheEntry { site, key: key.into(), shape });
    }

    /// Element access with a known integer index. This is the hottest member
    /// access in real code (`a[i]`, `a.length`, tuple pairs), and going through
    /// `to_property_key` would allocate a `String` and then parse it straight
    /// back to a `usize`. Array reads also skip the prototype walk, which they
    /// can never reach for an in-bounds index.
    pub fn get_member_index(&mut self, base: &Value, index: usize) -> Result<Value, JsError> {
        if let Value::Object(o) = base {
            let o = o.clone();
            let borrowed = o.borrow();
            if borrowed.proxy.is_none() {
                if let ObjKind::Array(values) = &borrowed.kind {
                    if let Some(v) = values.get(index) {
                        return Ok(v.clone());
                    }
                }
                if let ObjKind::TypedArray(view) = &borrowed.kind {
                    return Ok(view.get(index).unwrap_or(Value::Undefined));
                }
            }
            drop(borrowed);
        }
        let key = index.to_string();
        self.get_member(base.clone(), &key)
    }

    /// `true` when a computed key is a plain array index, so the caller can use
    /// `get_member_index` instead of formatting the key.
    fn as_index_key(value: &Value) -> Option<usize> {
        if let Value::Number(n) = value {
            if *n >= 0.0 && n.fract() == 0.0 && *n <= u32::MAX as f64 {
                return Some(*n as usize);
            }
        }
        None
    }

    pub fn get_from_object(&mut self, obj: &ObjRef, key: &str, receiver: &Value) -> Result<Value, JsError> {
        // Fast path: a plain object with no proxy answers out of its own
        // property map. Component fields (`this.props.x`), array-ish bags and
        // almost every read in a bundle land here, so the object is borrowed
        // once and nothing but the `Prop` is cloned.
        let own = {
            let o = obj.borrow();
            if o.proxy.is_none() {
                match &o.kind {
                    ObjKind::Ordinary => o.props.get(key).cloned(),
                    _ => None,
                }
            } else {
                None
            }
        };
        if let Some(prop) = own {
            if let Some(getter) = prop.get {
                return self.call_value(&getter, receiver.clone(), vec![]);
            }
            return Ok(prop.value);
        }
        let proxy = obj.borrow().proxy.clone();
        if let Some((target, handler)) = proxy {
            let trap = self.get_from_object(&handler, "get", &Value::Object(handler.clone()))?;
            if trap.is_callable() {
                return self.call_value(
                    &trap,
                    Value::Object(handler),
                    vec![Value::Object(target), Value::string(key), receiver.clone()],
                );
            }
            let receiver = Value::Object(target.clone());
            return self.get_from_object(&target, key, &receiver);
        }
        if let Some(prop) = own_prop(obj, key) {
            if let Some(getter) = prop.get {
                return self.call_value(&getter, receiver.clone(), vec![]);
            }
            return Ok(prop.value);
        }
        // Polymer's property accessors read `this.__data`. When one is invoked
        // on the class prototype during finalisation there is no instance data
        // store yet; expose an empty one rather than failing on the prototype.
        if key == "__data" {
            if let Some(Value::Object(ctor)) = own_prop(obj, "constructor").map(|p| p.value) {
                if let Some(prototype) = data_prop(&ctor, "prototype").and_then(|v| v.as_object().cloned()) {
                    if Rc::ptr_eq(&prototype, obj) {
                        return Ok(Value::Object(new_object(None)));
                    }
                }
            }
        }
        let mut cur = obj.borrow().proto.clone();
        let mut depth = 0;
        while let Some(proto) = cur {
            // One borrow per level: the own-property lookup, the proxy link and
            // the next prototype all come from the same read of the object, so
            // a method lookup costs one borrow instead of three.
            let (proxy, next, own) = {
                let o = proto.borrow();
                (o.proxy.clone(), o.proto.clone(), own_prop_in(&o, key))
            };
            if let Some((target, handler)) = proxy {
                let trap = self.get_from_object(&handler, "get", &Value::Object(handler.clone()))?;
                if trap.is_callable() {
                    return self.call_value(
                        &trap,
                        Value::Object(handler),
                        vec![Value::Object(target), Value::string(key), receiver.clone()],
                    );
                }
                cur = Some(target);
                depth += 1;
                if depth > 200 {
                    break;
                }
                continue;
            }
            if let Some(prop) = own {
                if let Some(getter) = prop.get {
                    return self.call_value(&getter, receiver.clone(), vec![]);
                }
                return Ok(prop.value);
            }
            cur = next;
            depth += 1;
            if depth > 200 {
                break;
            }
        }
        if Rc::ptr_eq(obj, &self.global) {
            if let Some(v) = self.named_global_value(key) {
                return Ok(v);
            }
        }
        Ok(Value::Undefined)
    }

    /// The host's named property for a global `name` nothing else defines.
    fn named_global_value(&mut self, name: &str) -> Option<Value> {
        let hook = self.named_global.clone()?;
        hook(self, name)
    }

    pub fn set_member(&mut self, base: Value, key: &str, value: Value) -> Result<(), JsError> {
        self.set_member_at(base, key, value, None)
    }

    pub fn set_member_at(
        &mut self,
        base: Value,
        key: &str,
        value: Value,
        site: Option<u64>,
    ) -> Result<(), JsError> {
        let obj = match &base {
            Value::Object(o) => o.clone(),
            Value::Undefined | Value::Null => {
                return Err(JsError::type_error(format!("cannot set properties of {} (setting '{key}')", if base.is_null() { "null" } else { "undefined" })))
            }
            _ => return Ok(()),
        };
        // Assignments to `window.foo` are global variable assignments. Keep the
        // environment binding in sync so a later unqualified `foo` observes the
        // value (ShadyDOM relies on this when it replaces ShadowRoot).
        if Rc::ptr_eq(&obj, &self.global) {
            self.global_env
                .borrow_mut()
                .vars
                .insert(key.to_string(), Binding { value: value.clone(), mutable: true });
        }
        let proxy = obj.borrow().proxy.clone();
        if let Some((target, handler)) = proxy {
            let trap = self.get_from_object(&handler, "set", &Value::Object(handler.clone()))?;
            if trap.is_callable() {
                self.call_value(
                    &trap,
                    Value::Object(handler),
                    vec![Value::Object(target), Value::string(key), value, base.clone()],
                )?;
                return Ok(());
            }
            return self.set_member(Value::Object(target), key, value);
        }
        if let Some(site) = site.filter(|site| *site != 0) {
            if self.member_cache_enabled
                && !Rc::ptr_eq(&obj, &self.global)
                && self.cached_store(&obj, key, &value, site)
            {
                return Ok(());
            }
        }
        // Accessor or non-writable inherited property?
        let mut cur = Some(obj.clone());
        let mut depth = 0;
        while let Some(o) = cur {
            // A Proxy in the prototype chain receives [[Set]] with the original
            // receiver. Polymer's fast-init constructs controllers with a proxy
            // new.target precisely so constructor field writes land on the
            // controller; without this the writes stay on the temporary object.
            let inherited_proxy = o.borrow().proxy.clone();
            if let Some((target, handler)) = inherited_proxy {
                let trap = self.get_from_object(&handler, "set", &Value::Object(handler.clone()))?;
                if trap.is_callable() {
                    self.call_value(
                        &trap,
                        Value::Object(handler),
                        vec![
                            Value::Object(target),
                            Value::string(key),
                            value,
                            base.clone(),
                        ],
                    )?;
                    return Ok(());
                }
            }
            if let Some(p) = own_prop(&o, key) {
                if let Some(setter) = p.set {
                    self.call_value(&setter, base.clone(), vec![value])?;
                    return Ok(());
                }
                if Rc::ptr_eq(&o, &obj) {
                    if p.writable || p.get.is_some() {
                        define_with(&obj, key, value, true, p.enumerable, p.configurable);
                        return Ok(());
                    }
                    return Ok(());
                }
                if !p.writable && p.get.is_none() {
                    return Ok(());
                }
                break;
            }
            let next = o.borrow().proto.clone();
            cur = next;
            depth += 1;
            if depth > 100 {
                break;
            }
        }
        if !obj.borrow().extensible {
            return Ok(());
        }
        define(&obj, key, value);
        if let Some(site) = site.filter(|site| *site != 0) {
            if self.member_cache_enabled && !Rc::ptr_eq(&obj, &self.global) {
                self.remember_store(&obj, key, site);
            }
        }
        Ok(())
    }

    pub fn delete_member(&mut self, base: &Value, key: &str) -> bool {
        match base.as_object() {
            Some(o) => {
                let proxy = o.borrow().proxy.clone();
                if let Some((target, handler)) = proxy {
                    return match self.proxy_trap(&handler, "deleteProperty") {
                        Ok(Some(trap)) => self
                            .call_value(&trap, Value::Object(handler), vec![Value::Object(target), Value::string(key)])
                            .map(|v| v.truthy())
                            .unwrap_or(false),
                        _ => {
                            // Keep the proxy's own snapshot in step.
                            delete_prop(o, key);
                            delete_prop(&target, key)
                        }
                    };
                }
                delete_prop(o, key)
            }
            None => true,
        }
    }

    /// A handler's trap, when it defines one.
    pub fn proxy_trap(&mut self, handler: &ObjRef, name: &str) -> Result<Option<Value>, JsError> {
        let trap = self.get_from_object(handler, name, &Value::Object(handler.clone()))?;
        Ok(trap.is_callable().then_some(trap))
    }

    /// The own enumerable string keys of `obj` (Object.keys, for-in, JSON,
    /// spread). A proxy answers through its `ownKeys` and
    /// `getOwnPropertyDescriptor` traps, else from its target as it is now.
    pub fn enumerable_own_keys(&mut self, obj: &ObjRef) -> Result<Vec<String>, JsError> {
        let proxy = obj.borrow().proxy.clone();
        let Some((target, handler)) = proxy else {
            // Symbol-keyed properties are not string keys, and a function's
            // virtual `length`/`name` are non-enumerable in Chromium, so
            // `Object.keys` and `for...in` must not list them.
            return Ok(own_keys(obj)
                .into_iter()
                .filter(|k| !k.starts_with("@@symbol:"))
                .filter(|k| own_prop(obj, k).map(|p| p.enumerable).unwrap_or(false))
                .collect());
        };
        let Some(trap) = self.proxy_trap(&handler, "ownKeys")? else {
            return self.enumerable_own_keys(&target);
        };
        let listed = self.call_value(&trap, Value::Object(handler.clone()), vec![Value::Object(target.clone())])?;
        let keys: Vec<String> = array_values(&listed)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .filter(|k| !k.starts_with("@@symbol:"))
            .collect();
        let describe = self.proxy_trap(&handler, "getOwnPropertyDescriptor")?;
        let mut out = Vec::with_capacity(keys.len());
        for k in keys {
            let enumerable = match &describe {
                Some(trap) => {
                    let d = self.call_value(
                        trap,
                        Value::Object(handler.clone()),
                        vec![Value::Object(target.clone()), Value::string(k.clone())],
                    )?;
                    d.is_object() && self.get_member(d, "enumerable")?.truthy()
                }
                None => own_prop(&target, &k).map(|p| p.enumerable).unwrap_or(false),
            };
            if enumerable {
                out.push(k);
            }
        }
        Ok(out)
    }

    /// Own enumerable keys with their values; a proxy's values come
    /// through its `get` trap.
    pub fn enumerable_own_entries(&mut self, obj: &ObjRef) -> Result<Vec<(String, Value)>, JsError> {
        if obj.borrow().proxy.is_none() {
            return Ok(own_key_values(obj).into_iter().filter(|(k, _)| !k.starts_with("@@symbol:")).collect());
        }
        let keys = self.enumerable_own_keys(obj)?;
        let mut out = Vec::with_capacity(keys.len());
        for k in keys {
            let v = self.get_member(Value::Object(obj.clone()), &k)?;
            out.push((k, v));
        }
        Ok(out)
    }

    /// `key in obj`, through a proxy's `has` trap.
    pub fn has_property_of(&mut self, obj: &ObjRef, key: &str) -> Result<bool, JsError> {
        let proxy = obj.borrow().proxy.clone();
        match proxy {
            Some((target, handler)) => match self.proxy_trap(&handler, "has")? {
                Some(trap) => Ok(self
                    .call_value(&trap, Value::Object(handler), vec![Value::Object(target), Value::string(key)])?
                    .truthy()),
                None => self.has_property_of(&target, key),
            },
            None => Ok(has_property(obj, key)),
        }
    }

    /// [[GetOwnProperty]] as a descriptor object (or undefined), through a
    /// proxy's `getOwnPropertyDescriptor` trap.
    pub fn proxy_own_descriptor(&mut self, obj: &ObjRef, key: &str) -> Result<Option<Value>, JsError> {
        let proxy = obj.borrow().proxy.clone();
        let Some((target, handler)) = proxy else { return Ok(None) };
        match self.proxy_trap(&handler, "getOwnPropertyDescriptor")? {
            Some(trap) => Ok(Some(self.call_value(
                &trap,
                Value::Object(handler),
                vec![Value::Object(target), Value::string(key)],
            )?)),
            None => Ok(Some(match own_prop(&target, key) {
                Some(p) => {
                    let d = self.object();
                    if let Some(o) = d.as_object() {
                        match (&p.get, &p.set) {
                            (None, None) => {
                                define(o, "value", p.value.clone());
                                define(o, "writable", Value::Bool(p.writable));
                            }
                            _ => {
                                define(o, "get", p.get.clone().unwrap_or(Value::Undefined));
                                define(o, "set", p.set.clone().unwrap_or(Value::Undefined));
                            }
                        }
                        define(o, "enumerable", Value::Bool(p.enumerable));
                        define(o, "configurable", Value::Bool(p.configurable));
                    }
                    d
                }
                None => Value::Undefined,
            })),
        }
    }

    // ------------------------------------------------------------------
    // Conversions
    // ------------------------------------------------------------------

    pub fn to_primitive(&mut self, value: &Value, hint_string: bool) -> Result<Value, JsError> {
        if !value.is_object() {
            return Ok(value.clone());
        }
        let exotic = self.get_member(value.clone(), "@@symbol:Symbol.toPrimitive")?;
        if exotic.is_callable() {
            let hint = Value::string(if hint_string { "string" } else { "default" });
            let r = self.call_value(&exotic, value.clone(), vec![hint])?;
            if r.is_object() {
                return Err(JsError::type_error("Cannot convert object to primitive value"));
            }
            return Ok(r);
        }
        let order: [&str; 2] = if hint_string {
            ["toString", "valueOf"]
        } else {
            ["valueOf", "toString"]
        };
        for name in order {
            let method = self.get_member(value.clone(), name)?;
            if method.is_callable() {
                let r = self.call_value(&method, value.clone(), vec![])?;
                if !r.is_object() {
                    return Ok(r);
                }
            }
        }
        Err(JsError::type_error("cannot convert object to primitive value"))
    }

    pub fn to_string(&mut self, value: &Value) -> Result<String, JsError> {
        match value {
            Value::Undefined
            | Value::Null
            | Value::Bool(_)
            | Value::Number(_)
            | Value::BigInt(_)
            | Value::String(_) => {
                Ok(value.to_string_primitive())
            }
            Value::Object(o) => {
                // ToString(object) is ToPrimitive(object, string): a page's own
                // `Symbol.toPrimitive` or `toString` wins over the built-in
                // conversions below. MDN's l10n helper returns a function with
                // an own `toString`, and lit renders it with `String(value)`;
                // printing the function source left its "Ad" label as
                // "function () { [native code] }".
                let exotic = self.get_member(value.clone(), "@@symbol:Symbol.toPrimitive")?;
                if exotic.is_callable() {
                    let r = self.call_value(&exotic, value.clone(), vec![Value::string("string")])?;
                    if r.is_object() {
                        return Err(JsError::type_error("Cannot convert object to primitive value"));
                    }
                    return self.to_string(&r);
                }
                let method = self.get_member(value.clone(), "toString")?;
                let builtin = match &method {
                    Value::Object(m) => {
                        matches!(&m.borrow().kind, ObjKind::Function(Func::Native(f)) if f.name == "toString")
                    }
                    _ => false,
                };
                if method.is_callable() && !builtin {
                    let r = self.call_value(&method, value.clone(), vec![])?;
                    if !r.is_object() {
                        return self.to_string(&r);
                    }
                    let value_of = self.get_member(value.clone(), "valueOf")?;
                    if value_of.is_callable() {
                        let r = self.call_value(&value_of, value.clone(), vec![])?;
                        if !r.is_object() {
                            return self.to_string(&r);
                        }
                    }
                    return Err(JsError::type_error("Cannot convert object to primitive value"));
                }
                let kind_tag = {
                    let o = o.borrow();
                    match &o.kind {
                        ObjKind::Array(_) => "array",
                        ObjKind::Error { .. } => "error",
                        ObjKind::Date(_) => "date",
                        ObjKind::RegExp { .. } => "regexp",
                        ObjKind::Function(_) => "function",
                        ObjKind::Map(_) => "map",
                        ObjKind::Set(_) => "set",
                        _ => "object",
                    }
                };
                match kind_tag {
                    "array" => {
                        let values = array_values(value).unwrap_or_default();
                        let mut parts = Vec::new();
                        for v in values {
                            if v.is_nullish() {
                                parts.push(String::new());
                            } else {
                                parts.push(self.to_string(&v)?);
                            }
                        }
                        return Ok(parts.join(","));
                    }
                    "date" => {
                        let ms = match &o.borrow().kind {
                            ObjKind::Date(ms) => *ms,
                            _ => 0.0,
                        };
                        return Ok(format_date(ms));
                    }
                    "error" => {
                        // Read name and message through the prototype chain, so
                        // subclasses that set `prototype.name` print it.
                        let v = Value::Object(o.clone());
                        let name = self.get_member(v.clone(), "name")?;
                        let name = if name.is_undefined() { "Error".to_string() } else { self.to_string(&name)?.to_string() };
                        let msg = self.get_member(v, "message")?;
                        let msg = if msg.is_undefined() { String::new() } else { self.to_string(&msg)?.to_string() };
                        return Ok(match (name.is_empty(), msg.is_empty()) {
                            (true, _) => msg,
                            (_, true) => name,
                            _ => format!("{name}: {msg}"),
                        });
                    }
                    "regexp" => {
                        let o = o.borrow();
                        if let ObjKind::RegExp { source, flags, .. } = &o.kind {
                            return Ok(format!("/{source}/{flags}"));
                        }
                    }
                    "function" => {
                        // `String(fn)` answers with the function's source text,
                        // as it does in Chromium; only a function without
                        // source text falls back to the native form.
                        let borrowed = o.borrow();
                        if let ObjKind::Function(Func::User(u)) = &borrowed.kind {
                            if let Some(span) = &u.node.span {
                                return Ok(span.text().to_string());
                            }
                        }
                        let name = match &borrowed.kind {
                            ObjKind::Function(f) => f.name(),
                            _ => String::new(),
                        };
                        // Chromium prints a bound function with no name; only
                        // its `.name` property says `bound target`.
                        if name.starts_with("bound ") {
                            return Ok("function () { [native code] }".to_string());
                        }
                        return Ok(format!("function {name}() {{ [native code] }}"));
                    }
                    "map" => return Ok("[object Map]".into()),
                    "set" => return Ok("[object Set]".into()),
                    _ => {}
                }
                let method = self.get_member(value.clone(), "toString")?;
                if method.is_callable() {
                    let r = self.call_value(&method, value.clone(), vec![])?;
                    if !r.is_object() {
                        return self.to_string(&r);
                    }
                }
                Ok("[object Object]".into())
            }
        }
    }

    pub fn to_number_value(&mut self, value: &Value) -> Result<f64, JsError> {
        if value.is_object() {
            let p = self.to_primitive(value, false)?;
            Ok(p.to_number())
        } else {
            Ok(value.to_number())
        }
    }

    pub fn to_property_key(&mut self, value: &Value) -> Result<String, JsError> {
        match value {
            Value::Number(n) => Ok(number_to_string(*n)),
            Value::BigInt(n) => Ok(n.to_string()),
            Value::String(s) => Ok(s.to_string()),
            Value::Bool(b) => Ok(b.to_string()),
            Value::Null => Ok("null".into()),
            Value::Undefined => Ok("undefined".into()),
            Value::Object(_) => self.to_string(value),
        }
    }

    pub fn truthy(&mut self, value: &Value) -> bool {
        value.truthy()
    }

    // ------------------------------------------------------------------
    // Iteration
    // ------------------------------------------------------------------

    pub fn iterate(&mut self, value: &Value) -> Result<Vec<Value>, JsError> {
        match value {
            Value::String(s) => Ok(s.chars().map(|c| Value::string(c.to_string())).collect()),
            Value::Object(o) => {
                let o = o.borrow();
                match &o.kind {
                    ObjKind::Array(values) => Ok(values.clone()),
                    ObjKind::TypedArray(view) => Ok(view.values()),
                    ObjKind::Set(values) => Ok(values.clone()),
                    ObjKind::Map(entries) => Ok(entries
                        .iter()
                        .map(|(k, v)| self.array_from(vec![k.clone(), v.clone()]))
                        .collect()),
                    ObjKind::Arguments => {
                        let len = o
                            .props
                            .get("length")
                            .map(|p| p.value.to_index())
                            .unwrap_or(0);
                        let mut out = Vec::new();
                        for i in 0..len {
                            out.push(o.props.get(&i.to_string()).map(|p| p.value.clone()).unwrap_or(Value::Undefined));
                        }
                        Ok(out)
                    }
                    _ => {
                        drop(o);
                        let sym = self.get_member(value.clone(), "@@symbol:Symbol.iterator")?;
                        if !sym.is_nullish() {
                            let iter = self.call_value(&sym, value.clone(), Vec::new())?;
                            if let Some(values) = array_values(&iter) {
                                return Ok(values);
                            }
                            if iter.is_object() {
                                let next = self.get_member(iter.clone(), "next")?;
                                if next.is_callable() {
                                    let mut out = Vec::new();
                                    for _ in 0..10_000_000 {
                                        let step = self.call_value(&next, iter.clone(), Vec::new())?;
                                        let done = self.get_member(step.clone(), "done")?.truthy();
                                        if done {
                                            return Ok(out);
                                        }
                                        out.push(self.get_member(step, "value")?);
                                    }
                                }
                            }
                        }
                        Err(JsError::type_error("value is not iterable"))
                    }
                }
            }
            _ => Err(JsError::type_error("value is not iterable")),
        }
    }

    pub fn enumerable_keys(&mut self, value: &Value) -> Vec<String> {
        let obj = match value.as_object() {
            Some(o) => o.clone(),
            None => return Vec::new(),
        };
        if obj.borrow().proxy.is_some() {
            return self.enumerable_own_keys(&obj).unwrap_or_default();
        }
        // for-in visits inherited enumerable keys too (`P.prototype.x = 1`
        // shows up on instances), skipping names an object nearer the start
        // already had, enumerable or not.
        let enumerable = |o: &ObjRef, k: &str| own_prop(o, k).map(|p| p.enumerable).unwrap_or(false);
        let mut keys: Vec<String> = own_keys(&obj)
            .into_iter()
            .filter(|k| !k.starts_with("@@symbol:") && enumerable(&obj, k))
            .collect();
        let mut seen: std::collections::HashSet<String> = obj.borrow().props.keys().cloned().collect();
        seen.extend(keys.iter().cloned());
        let mut cur = obj.borrow().proto.clone();
        let mut depth = 0;
        while let Some(p) = cur {
            if p.borrow().proxy.is_some() {
                break;
            }
            for k in own_keys(&p) {
                if !seen.contains(&k) && !k.starts_with("@@symbol:") && enumerable(&p, &k) {
                    keys.push(k);
                }
            }
            seen.extend(p.borrow().props.keys().cloned());
            cur = p.borrow().proto.clone();
            depth += 1;
            if depth > 64 {
                break;
            }
        }
        if !keys.is_empty() || obj.borrow().proto.is_some() {
            return keys;
        }
        // Built-in prototype methods are represented with enumerable flags
        // that differ from ECMAScript's non-enumerable defaults, so for-in
        // over own enumerable properties only avoids leaking methods such as
        // `toLocaleString` into application data.
        own_keys(&obj)
    }

    // ------------------------------------------------------------------
    // Promises
    // ------------------------------------------------------------------

    pub fn new_promise(&self) -> (Value, Rc<RefCell<PromiseData>>) {
        let data = Rc::new(RefCell::new(PromiseData {
            state: PromiseState::Pending,
            value: Value::Undefined,
            reactions: Vec::new(),
            handled: false,
        }));
        let obj = new_object(Some(self.intrinsics.promise_proto.clone()));
        {
            let mut o = obj.borrow_mut();
            o.kind = ObjKind::Promise(data.clone());
            bump_shape(&mut o);
        }
        (Value::Object(obj), data)
    }

    pub fn resolve_promise(&mut self, data: &Rc<RefCell<PromiseData>>, value: Value) {
        // Adopt another promise.
        if let Some(obj) = value.as_object() {
            let adopted = match &obj.borrow().kind {
                ObjKind::Promise(p) => Some(p.clone()),
                _ => None,
            };
            if let Some(p) = adopted {
                let on_f = self.native("", 1, {
                    let data = data.clone();
                    move |interp, _this, args| {
                        interp.resolve_promise(&data, args.first().cloned().unwrap_or(Value::Undefined));
                        Ok(Value::Undefined)
                    }
                });
                let on_r = self.native("", 1, {
                    let data = data.clone();
                    move |interp, _this, args| {
                        interp.reject_promise(&data, args.first().cloned().unwrap_or(Value::Undefined));
                        Ok(Value::Undefined)
                    }
                });
                let _ = self.promise_then(&p, on_f, on_r);
                return;
            }
        }
        // Adopt any other thenable (Promise Resolve Functions step 9-12): a
        // promise resolved with a duck-typed `{ then }` object takes on its
        // eventual state, which is what `Promise.resolve(thenable)` and async
        // functions returning thenables rely on.
        if value.as_object().is_some() {
            let then = self
                .get_member(value.clone(), "then")
                .unwrap_or(Value::Undefined);
            if then.is_callable() {
                let resolve = self.native("", 1, {
                    let d = data.clone();
                    move |it, _, args| {
                        it.resolve_promise(&d, args.first().cloned().unwrap_or(Value::Undefined));
                        Ok(Value::Undefined)
                    }
                });
                let reject = self.native("", 1, {
                    let d = data.clone();
                    move |it, _, args| {
                        it.reject_promise(&d, args.first().cloned().unwrap_or(Value::Undefined));
                        Ok(Value::Undefined)
                    }
                });
                let target = value.clone();
                let reject_data = data.clone();
                self.microtasks.push_back(Box::new(move |interp: &mut Interp| {
                    if let Err(e) = interp.call_value(&then, target.clone(), vec![resolve, reject]) {
                        let err = interp.error_value(&e);
                        interp.reject_promise(&reject_data, err);
                    }
                    Ok(())
                }));
                return;
            }
        }
        self.settle_promise(data, PromiseState::Fulfilled, value);
    }

    pub fn reject_promise(&mut self, data: &Rc<RefCell<PromiseData>>, reason: Value) {
        self.settle_promise(data, PromiseState::Rejected, reason);
    }

    fn settle_promise(&mut self, data: &Rc<RefCell<PromiseData>>, state: PromiseState, value: Value) {
        {
            let mut d = data.borrow_mut();
            if d.state != PromiseState::Pending {
                return;
            }
            d.state = state;
            d.value = value.clone();
        }
        let reactions = {
            let mut d = data.borrow_mut();
            std::mem::take(&mut d.reactions)
        };
        let unhandled = state == PromiseState::Rejected && reactions.is_empty();
        if state == PromiseState::Rejected && std::env::var_os("VEYRA_DEBUG_PROMISES").is_some() {
            // Even a handled rejection can hide a bootstrap failure: apps catch
            // and then bail out of an async chain, leaving the page stalled.
            let mut text = self
                .to_string(&value)
                .unwrap_or_else(|_| "[unstringifiable rejection]".to_string());
            if let Ok(stack) = self.get_member(value.clone(), "stack") {
                if let Ok(stack) = self.to_string(&stack) {
                    if !stack.is_empty() && stack != "undefined" && stack != "null" {
                        text.push('\n');
                        text.push_str(&stack);
                    }
                }
            }
            self.host
                .log("error", &format!("promise rejected (handlers={}): {text}", !unhandled));
        }
        if unhandled {
            // Browsers report an unhandled rejection only after the current
            // turn's microtasks finish, and only when no handler attached. In
            // `f().catch(...)` the promise rejects inside `f()` before the
            // `catch` call runs: reporting right here flagged every handled
            // rejection as uncaught. Queue the check instead and let
            // `promise_then` mark the promise handled.
            let data = data.clone();
            self.microtasks.push_back(Box::new(move |interp: &mut Interp| {
                let reason = {
                    let d = data.borrow();
                    if d.handled || d.state != PromiseState::Rejected {
                        return Ok(());
                    }
                    d.value.clone()
                };
                let mut text = interp
                    .to_string(&reason)
                    .unwrap_or_else(|_| "[unstringifiable rejection]".to_string());
                if let Ok(stack) = interp.get_member(reason.clone(), "stack") {
                    if let Ok(stack) = interp.to_string(&stack) {
                        if !stack.is_empty() && stack != "undefined" && stack != "null" {
                            text.push_str("\n");
                            text.push_str(&stack);
                        }
                    }
                }
                interp.host.log("error", &format!("Uncaught (in promise) {text}"));
                // The embedding installs this hook to dispatch
                // `unhandledrejection` on the window.
                if let Some(hook) = interp.get_global("__veyraUnhandledRejection") {
                    if hook.is_callable() {
                        let _ = interp.call_value(&hook, Value::Undefined, vec![reason]);
                    }
                }
                Ok(())
            }));
        }
        for r in reactions {
            self.schedule_reaction(state, value.clone(), r);
        }
    }

    fn schedule_reaction(&mut self, state: PromiseState, value: Value, r: PromiseReaction) {
        let handler = if state == PromiseState::Fulfilled {
            r.on_fulfilled.clone()
        } else {
            r.on_rejected.clone()
        };
        let result = r.result.clone();
        self.microtasks.push_back(Box::new(move |interp: &mut Interp| {
            match handler {
                Some(h) if h.is_callable() => match interp.call_value(&h, Value::Undefined, vec![value]) {
                    Ok(v) => {
                        interp.resolve_promise(&result, v);
                    }
                    Err(e) => {
                        let err_value = interp.error_value(&e);
                        interp.reject_promise(&result, err_value);
                    }
                },
                _ => {
                    if state == PromiseState::Fulfilled {
                        interp.resolve_promise(&result, value);
                    } else {
                        interp.reject_promise(&result, value);
                    }
                }
            }
            Ok(())
        }));
    }

    pub fn promise_then(
        &mut self,
        data: &Rc<RefCell<PromiseData>>,
        on_fulfilled: Value,
        on_rejected: Value,
    ) -> Value {
        let (result_value, result_data) = self.new_promise();
        data.borrow_mut().handled = true;
        let reaction = PromiseReaction {
            on_fulfilled: if on_fulfilled.is_callable() { Some(on_fulfilled) } else { None },
            on_rejected: if on_rejected.is_callable() { Some(on_rejected) } else { None },
            result: result_data,
        };
        let (state, value) = {
            let d = data.borrow();
            (d.state, d.value.clone())
        };
        if state == PromiseState::Pending {
            data.borrow_mut().reactions.push(reaction);
        } else {
            self.schedule_reaction(state, value, reaction);
        }
        result_value
    }

    // ------------------------------------------------------------------
    // Classes
    // ------------------------------------------------------------------

    fn eval_class(&mut self, node: &Rc<ClassNode>, env: &EnvRef) -> Result<Value, JsError> {
        let parent = match &node.super_class {
            Some(e) => Some(self.eval_expr(e, env)?),
            None => None,
        };
        let parent_proto = parent
            .as_ref()
            .and_then(|p| p.as_object())
            .and_then(|o| data_prop(o, "prototype"))
            .and_then(|v| v.as_object().cloned());
        let proto = new_object(Some(
            parent_proto.clone().unwrap_or_else(|| self.intrinsics.object_proto.clone()),
        ));

        let ctor_method = node.members.iter().find(|m| {
            !m.is_static
                && matches!(m.kind, MemberKind::Method)
                && matches!(&m.key, PropKey::Static(k) if k == "constructor")
        });
        let ctor_node = match ctor_method.and_then(|m| m.value.as_ref()) {
            Some(Expr::Function(f)) => f.clone(),
            _ => Rc::new(empty_fn(node.name.clone())),
        };
        let mut fields = Vec::new();
        for m in &node.members {
            if matches!(m.kind, MemberKind::Field) && !m.is_static {
                if let PropKey::Static(name) = &m.key {
                    fields.push((name.clone(), m.value.clone()));
                }
            }
        }
        // A named class expression binds its own name inside the class body
        // (`let C = class Inner { static make() { return new Inner() } }`).
        // Without that inner scope the name leaks out to whatever same-named
        // binding the surrounding code has — in a minified bundle that is the
        // module object, so GSAP's `SplitText.create` constructed `{}` instead
        // of a splitter.
        let class_env = Env::new_block(env.clone());
        let class_source = self.current_source.clone();
        let class_name = ctor_node.name.clone().unwrap_or_else(|| "class".to_string());
        let class_frame: Rc<str> = match &class_source {
            Some(src) => format!("{class_name}@{}[{src}]", ctor_node.line).into(),
            None => format!("{class_name}@{}", ctor_node.line).into(),
        };
        let uf = Rc::new(UserFunction {
            node: ctor_node,
            source: class_source,
            site_base: self.active_site_base(),
            frame: class_frame,
            closure: class_env.clone(),
            home: Some(proto.clone()),
            parent_ctor: parent.clone(),
            super_proto: parent_proto,
            fields,
            is_class_ctor: true,
            derived: parent.is_some(),
        });
        let value = self.function_object(Func::User(uf));
        if let Some(name) = node.name.as_ref().filter(|n| !n.is_empty()) {
            class_env.borrow_mut().vars.insert(
                name.clone(),
                Binding { value: value.clone(), mutable: false },
            );
        }
        if let Some(obj) = value.as_object() {
            define_with(obj, "prototype", Value::Object(proto.clone()), false, false, false);
            if let Some(p) = &parent {
                if let Some(po) = p.as_object() {
                    {
                        let mut o = obj.borrow_mut();
                        o.proto = Some(po.clone());
                        bump_shape(&mut o);
                    }
                }
            }
            if let Some(name) = &node.name {
                define_with(obj, "name", Value::string(name.clone()), false, false, true);
            }
        }
        define_with(&proto, "constructor", value.clone(), true, false, true);
        self.install_members(node, &class_env, &proto, &value)?;
        Ok(value)
    }

    fn install_members(
        &mut self,
        node: &Rc<ClassNode>,
        env: &EnvRef,
        proto: &ObjRef,
        ctor: &Value,
    ) -> Result<(), JsError> {
        for m in &node.members {
            if matches!(m.kind, MemberKind::StaticBlock) {
                if let Some(Expr::Function(f)) = &m.value {
                    let target = ctor.as_object().cloned().unwrap();
                    let func = self.make_user_function(f.clone(), env.clone(), false, Some(target));
                    self.call_value(&func, ctor.clone(), Vec::new())?;
                }
                continue;
            }
            if matches!(m.kind, MemberKind::Field) {
                if m.is_static {
                    let target = ctor.as_object().cloned().unwrap();
                    if let PropKey::Static(name) = &m.key {
                        let value = match &m.value {
                            Some(e) => self.eval_expr(e, env)?,
                            None => Value::Undefined,
                        };
                        define(&target, name, value);
                    }
                }
                continue;
            }
            if matches!(&m.key, PropKey::Static(k) if k == "constructor") && !m.is_static {
                continue;
            }
            let key = match &m.key {
                PropKey::Static(s) => s.clone(),
                PropKey::Computed(e) => {
                    let v = self.eval_expr(e, env)?;
                    self.to_property_key(&v)?
                }
            };
            let target = if m.is_static {
                ctor.as_object().cloned().unwrap()
            } else {
                proto.clone()
            };
            let home = if m.is_static { ctor.as_object().cloned() } else { Some(proto.clone()) };
            if let Some(Expr::Function(f)) = &m.value {
                let value = self.make_user_function(f.clone(), env.clone(), false, home);
                match m.kind {
                    MemberKind::Get => {
                        let setter = own_prop(&target, &key).and_then(|p| p.set);
                        define_accessor(&target, &key, Some(value), setter, false);
                    }
                    MemberKind::Set => {
                        let getter = own_prop(&target, &key).and_then(|p| p.get);
                        define_accessor(&target, &key, getter, Some(value), false);
                    }
                    _ => define_with(&target, &key, value, true, false, true),
                }
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------------
    // Statements
    // ------------------------------------------------------------------

    pub fn hoist(&mut self, stmts: &[Stmt], env: &EnvRef) {
        self.hoist_scoped(stmts, env, false)
    }

    /// `nested` is true inside a block: a function declared there belongs to
    /// the block (it closes over the block's `let`/`const`) and is created
    /// when the block runs. Here it only gets the function-scope `var`
    /// binding Annex B gives it, `undefined` until then.
    fn hoist_scoped(&mut self, stmts: &[Stmt], env: &EnvRef, nested: bool) {
        for stmt in stmts {
            match stmt {
                Stmt::Var { kind: VarKind::Var, decls } => {
                    let mut names = Vec::new();
                    for (p, _) in decls {
                        pattern_names(p, &mut names);
                    }
                    for n in names {
                        let mut cur = Some(env.clone());
                        while let Some(e) = cur {
                            let is_fn = {
                                let b = e.borrow();
                                b.is_function || b.global.is_some()
                            };
                            if is_fn {
                                let mut frame = e.borrow_mut();
                                frame.vars.entry(n.clone()).or_insert(Binding {
                                    value: Value::Undefined,
                                    mutable: true,
                                });
                                // A global `var` is also a property of the global
                                // object (window.ytcfg etc.), not only a binding
                                // in the global environment record.
                                if let Some(global) = frame.global.clone() {
                                    let mut g = global.borrow_mut();
                                    if !g.props.contains_key(&n) {
                                        g.props.insert(n.clone(), Prop::data(Value::Undefined, true));
                                        bump_shape(&mut g);
                                    }
                                }
                                break;
                            }
                            let p = e.borrow().parent.clone();
                            cur = p;
                        }
                    }
                }
                Stmt::Located { stmt, .. } => self.hoist_scoped(std::slice::from_ref(stmt), env, nested),
                Stmt::FuncDecl(node) if nested => {
                    let name = node.name.clone().unwrap_or_default();
                    let global = env.borrow().global.clone();
                    let exists = env.borrow().vars.contains_key(&name);
                    if !exists {
                        env.borrow_mut().vars.insert(name.clone(), Binding { value: Value::Undefined, mutable: true });
                        if let Some(g) = global {
                            if !g.borrow().props.contains_key(&name) {
                                define(&g, &name, Value::Undefined);
                            }
                        }
                    }
                }
                Stmt::FuncDecl(node) => {
                    let value = self.make_user_function(node.clone(), env.clone(), false, None);
                    let name = node.name.clone().unwrap_or_default();
                    let global = env.borrow().global.clone();
                    env.borrow_mut()
                        .vars
                        .insert(name.clone(), Binding { value: value.clone(), mutable: true });
                    if let Some(g) = global {
                        define(&g, &name, value);
                    }
                }
                Stmt::Block(body) => self.hoist_scoped(body, env, true),
                Stmt::If { cons, alt, .. } => {
                    self.hoist_scoped(std::slice::from_ref(cons), env, true);
                    if let Some(a) = alt {
                        self.hoist_scoped(std::slice::from_ref(a), env, true);
                    }
                }
                Stmt::For { init, body, .. } => {
                    if let Some(i) = init {
                        self.hoist_scoped(std::slice::from_ref(i), env, true);
                    }
                    self.hoist_scoped(std::slice::from_ref(body), env, true);
                }
                Stmt::ForIn { left, body, .. } => {
                    // `for (var x in ...)` declares `x` in the current function
                    // scope. Without this the loop assigned to a same-named
                    // binding further up (rspack's runtime declares `var d`
                    // inside a loop of a helper named `d`, clobbering it).
                    if let ForLeft::Var(VarKind::Var, pat) = left {
                        let mut names = Vec::new();
                        pattern_names(pat, &mut names);
                        let mut var_stmt = Stmt::Var {
                            kind: VarKind::Var,
                            decls: names
                                .iter()
                                .map(|n| (Pattern::Ident(n.clone()), None))
                                .collect(),
                        };
                        self.hoist_scoped(std::slice::from_ref(&mut var_stmt), env, nested);
                    }
                    self.hoist_scoped(std::slice::from_ref(body), env, true)
                }
                Stmt::While { body, .. } | Stmt::DoWhile { body, .. } => {
                    self.hoist_scoped(std::slice::from_ref(body), env, true)
                }
                Stmt::Try { body, catch, finally } => {
                    self.hoist_scoped(std::slice::from_ref(body), env, true);
                    if let Some((_, c)) = catch {
                        self.hoist_scoped(std::slice::from_ref(c), env, true);
                    }
                    if let Some(f) = finally {
                        self.hoist_scoped(std::slice::from_ref(f), env, true);
                    }
                }
                Stmt::Switch { cases, .. } => {
                    for (_, body) in cases {
                        self.hoist(body, env);
                    }
                }
                Stmt::Labeled { body, .. } => self.hoist_scoped(std::slice::from_ref(body), env, nested),
                Stmt::With { body, .. } => self.hoist_scoped(std::slice::from_ref(body), env, true),
                _ => {}
            }
        }
    }

    fn trace_steps(&self) {
        let frames: Vec<&str> = self.stack.iter().rev().take(8).map(|s| &**s).collect();
        eprintln!(
            "steps={} elapsed={:.1}s stack={:?}",
            self.steps,
            self.started.elapsed().as_secs_f64(),
            frames
        );
    }

    /// Whether a block needs an environment of its own. Only a direct lexical
    /// declaration (`let`, `const`, `class` or a block-scoped function)
    /// introduces a binding that must not leak past the block; `var` is
    /// function-scoped and a block of expressions declares nothing.
    /// Creates a block's own function declarations in the block scope and
    /// copies each to the enclosing function's `var` binding (Annex B).
    pub(crate) fn bind_block_functions(&mut self, body: &[Stmt], block: &EnvRef) {
        for stmt in body {
            let stmt = match stmt {
                Stmt::Located { stmt, .. } => stmt.as_ref(),
                other => other,
            };
            let Stmt::FuncDecl(node) = stmt else { continue };
            let name = node.name.clone().unwrap_or_default();
            let value = self.make_user_function(node.clone(), block.clone(), false, None);
            block.borrow_mut().vars.insert(name.clone(), Binding { value: value.clone(), mutable: true });
            let mut cur = block.borrow().parent.clone();
            while let Some(e) = cur {
                let (is_fn, global) = {
                    let b = e.borrow();
                    (b.is_function || b.global.is_some(), b.global.clone())
                };
                if is_fn {
                    if let Some(binding) = e.borrow_mut().vars.get_mut(&name) {
                        binding.value = value.clone();
                    }
                    if let Some(g) = global {
                        define(&g, &name, value.clone());
                    }
                    break;
                }
                let p = e.borrow().parent.clone();
                cur = p;
            }
        }
    }

    /// True when the expression contains a closure, class or direct `eval`
    /// shape that could keep a per-iteration lexical binding alive.
    fn expr_has_capture(expr: &Expr) -> bool {
        match expr {
            Expr::Function(_) | Expr::Class(_) => true,
            Expr::Ident(name) => name == "eval" || name == "Function",
            Expr::Number(_) | Expr::BigInt(_) | Expr::String(_) | Expr::Bool(_)
            | Expr::Null | Expr::Undefined | Expr::This | Expr::NewTarget | Expr::Super
            | Expr::Regex { .. } | Expr::ImportMeta => false,
            Expr::Array(items) => items.iter().flatten().any(Self::expr_has_capture),
            Expr::Object(props) => props.iter().any(|p| {
                matches!(&p.key, PropKey::Computed(e) if Self::expr_has_capture(e))
                    || p.value.as_ref().map(Self::expr_has_capture).unwrap_or(false)
            }),
            Expr::Template { exprs, .. } => exprs.iter().any(Self::expr_has_capture),
            Expr::TaggedTemplate { tag, exprs, .. } => {
                Self::expr_has_capture(tag) || exprs.iter().any(Self::expr_has_capture)
            }
            Expr::Unary(_, inner) => Self::expr_has_capture(inner),
            Expr::Update { target, .. } => Self::expr_has_capture(target),
            Expr::Binary(_, a, b) | Expr::Logical(_, a, b) | Expr::Assign(_, a, b) => {
                Self::expr_has_capture(a) || Self::expr_has_capture(b)
            }
            Expr::Conditional(a, b, c) => {
                Self::expr_has_capture(a) || Self::expr_has_capture(b) || Self::expr_has_capture(c)
            }
            Expr::Member { object, property, .. } => {
                Self::expr_has_capture(object) || Self::expr_has_capture(property)
            }
            Expr::Chain { base, ops } => {
                Self::expr_has_capture(base)
                    || ops.iter().any(|op| match op {
                        ChainOp::Member { property, .. } => Self::expr_has_capture(property),
                        ChainOp::Call { args, .. } => args.iter().any(Self::expr_has_capture),
                    })
            }
            Expr::Call { callee, args, .. } | Expr::New { callee, args } => {
                Self::expr_has_capture(callee) || args.iter().any(Self::expr_has_capture)
            }
            Expr::Seq(items) => items.iter().any(Self::expr_has_capture),
            Expr::Spread(inner) => Self::expr_has_capture(inner),
            Expr::Await(inner, _) => Self::expr_has_capture(inner),
            Expr::Yield { value, .. } => value.as_ref().map(|v| Self::expr_has_capture(v)).unwrap_or(false),
            Expr::DynamicImport(inner) => Self::expr_has_capture(inner),
            Expr::SuperCall(args) => args.iter().any(Self::expr_has_capture),
        }
    }

    fn pattern_has_capture(pat: &Pattern) -> bool {
        match pat {
            Pattern::Ident(_) => false,
            Pattern::Array { items, rest } => {
                items.iter().flatten().any(Self::pattern_has_capture)
                    || rest.as_ref().map(|r| Self::pattern_has_capture(r)).unwrap_or(false)
            }
            Pattern::Object { props, rest } => {
                props.iter().any(|(key, p, default)| {
                    matches!(key, PropKey::Computed(e) if Self::expr_has_capture(e))
                        || p.as_ref().map(Self::pattern_has_capture).unwrap_or(false)
                        || default.as_ref().map(Self::expr_has_capture).unwrap_or(false)
                }) || rest.as_ref().map(|r| Self::pattern_has_capture(r)).unwrap_or(false)
            }
            Pattern::Default(inner, default) => {
                Self::pattern_has_capture(inner) || Self::expr_has_capture(default)
            }
            Pattern::Rest(inner) => Self::pattern_has_capture(inner),
        }
    }

    fn stmt_has_capture(stmt: &Stmt) -> bool {
        match stmt {
            Stmt::Located { stmt, .. } => Self::stmt_has_capture(stmt),
            Stmt::Expr(e) | Stmt::Throw(e) => Self::expr_has_capture(e),
            Stmt::Block(body) => body.iter().any(Self::stmt_has_capture),
            Stmt::Empty | Stmt::Debugger | Stmt::Break(_) | Stmt::Continue(_) => false,
            Stmt::Var { decls, .. } => decls.iter().any(|(pat, init)| {
                Self::pattern_has_capture(pat)
                    || init.as_ref().map(Self::expr_has_capture).unwrap_or(false)
            }),
            Stmt::FuncDecl(_) | Stmt::ClassDecl(_) => true,
            Stmt::If { test, cons, alt } => {
                Self::expr_has_capture(test)
                    || Self::stmt_has_capture(cons)
                    || alt.as_ref().map(|a| Self::stmt_has_capture(a)).unwrap_or(false)
            }
            Stmt::For { init, test, update, body } => {
                init.as_ref().map(|i| Self::stmt_has_capture(i)).unwrap_or(false)
                    || test.as_ref().map(Self::expr_has_capture).unwrap_or(false)
                    || update.as_ref().map(Self::expr_has_capture).unwrap_or(false)
                    || Self::stmt_has_capture(body)
            }
            Stmt::ForIn { left, right, body, .. } => {
                (match left {
                    ForLeft::Var(_, pat) | ForLeft::Pat(pat) => Self::pattern_has_capture(pat),
                }) || Self::expr_has_capture(right)
                    || Self::stmt_has_capture(body)
            }
            Stmt::While { test, body } | Stmt::DoWhile { body, test } => {
                Self::expr_has_capture(test) || Self::stmt_has_capture(body)
            }
            Stmt::Return(value) => value.as_ref().map(Self::expr_has_capture).unwrap_or(false),
            Stmt::Try { body, catch, finally } => {
                Self::stmt_has_capture(body)
                    || catch
                        .as_ref()
                        .map(|(pat, stmt)| {
                            pat.as_ref().map(Self::pattern_has_capture).unwrap_or(false)
                                || Self::stmt_has_capture(stmt)
                        })
                        .unwrap_or(false)
                    || finally.as_ref().map(|f| Self::stmt_has_capture(f)).unwrap_or(false)
            }
            Stmt::Switch { disc, cases } => {
                Self::expr_has_capture(disc)
                    || cases.iter().any(|(test, body)| {
                        test.as_ref().map(Self::expr_has_capture).unwrap_or(false)
                            || body.iter().any(Self::stmt_has_capture)
                    })
            }
            Stmt::Labeled { body, .. } => Self::stmt_has_capture(body),
            Stmt::With { object, body } => {
                Self::expr_has_capture(object) || Self::stmt_has_capture(body)
            }
        }
    }

    fn unwrap_stmt(mut stmt: &Stmt) -> &Stmt {
        while let Stmt::Located { stmt: inner, .. } = stmt {
            stmt = inner;
        }
        stmt
    }

    /// A block whose own lexical declarations are not captured can reuse one
    /// block environment across loop iterations instead of allocating a new
    /// one each time. Function and class declarations keep the normal path.
    fn block_reusable_scope(body: &[Stmt]) -> bool {
        let mut has_let = false;
        for stmt in body {
            match Self::unwrap_stmt(stmt) {
                Stmt::Var { kind: VarKind::Let | VarKind::Const, .. } => has_let = true,
                Stmt::FuncDecl(_) | Stmt::ClassDecl(_) => return false,
                _ => {}
            }
        }
        has_let
    }

    fn exec_reusable_block(&mut self, body: &[Stmt], env: &EnvRef) -> Result<Completion, JsError> {
        env.borrow_mut().vars.clear();
        for s in body {
            match self.exec_stmt(s, env)? {
                Completion::Normal => {}
                other => return Ok(other),
            }
        }
        Ok(Completion::Normal)
    }

    pub(crate) fn block_needs_scope(body: &[Stmt]) -> bool {
        body.iter().any(|stmt| {
            let stmt = match stmt {
                Stmt::Located { stmt, .. } => stmt.as_ref(),
                other => other,
            };
            matches!(
                stmt,
                Stmt::Var { kind: VarKind::Let | VarKind::Const, .. }
                    | Stmt::ClassDecl(_)
                    | Stmt::FuncDecl(_)
            )
        })
    }

    fn exec_stmt(&mut self, stmt: &Stmt, env: &EnvRef) -> Result<Completion, JsError> {
        self.steps += 1;
        if self.steps & 1023 == 0 {
            self.check_turn()?;
        }
        if self.step_log && self.steps % 100_000_000 == 0 {
            self.trace_steps();
        }
        if self.steps > self.step_limit {
            if std::env::var("VEYRA_DEBUG_STEPS").is_ok() {
                eprintln!("STEP-LIMIT-CALL stack={:?}", self.stack);
            }
            return Err(JsError::range_error("script exceeded its step limit"));
        }
        match stmt {
            Stmt::Located { line, stmt } => {
                let previous = self.current_line;
                self.current_line = *line;
                let result = self.exec_stmt(stmt, env);
                self.current_line = previous;
                match result {
                    Err(mut err) => {
                        if err.line == 0 {
                            err.line = *line;
                        }
                        Err(err)
                    }
                    ok => ok,
                }
            }
            Stmt::Expr(e) => {
                self.eval_expr(e, env)?;
                Ok(Completion::Normal)
            }
            Stmt::Empty | Stmt::Debugger => Ok(Completion::Normal),
            Stmt::Block(body) => {
                // A block that declares nothing cannot introduce a binding
                // (`var` is function-scoped), so it runs in the enclosing
                // environment. Loop bodies are blocks, and allocating an `Env`
                // per iteration used to be the interpreter's largest fixed
                // cost on `for (...) { total += x; }`.
                let block = if Self::block_needs_scope(body) {
                    let b = Env::new_block(env.clone());
                    self.bind_block_functions(body, &b);
                    b
                } else {
                    env.clone()
                };
                for s in body {
                    match self.exec_stmt(s, &block)? {
                        Completion::Normal => {}
                        other => return Ok(other),
                    }
                }
                Ok(Completion::Normal)
            }
            Stmt::Var { kind, decls } => {
                for (pat, init) in decls {
                    let value = match init {
                        Some(e) => self.eval_expr(e, env)?,
                        None => Value::Undefined,
                    };
                    if matches!(kind, VarKind::Var) && init.is_none() {
                        continue;
                    }
                    match kind {
                        VarKind::Var => self.bind_pattern(pat, value, env, false)?,
                        VarKind::Let => self.bind_declare(pat, value, env, true)?,
                        VarKind::Const => self.bind_declare(pat, value, env, false)?,
                    }
                }
                Ok(Completion::Normal)
            }
            Stmt::FuncDecl(_) => Ok(Completion::Normal),
            Stmt::ClassDecl(node) => {
                let name = node.name.clone().unwrap_or_default();
                let value = self.eval_class(node, env)?;
                if let Some(obj) = value.as_object() {
                    define_with(obj, "name", Value::string(name.clone()), false, false, true);
                }
                declare_lexical(env, &name, value, true);
                Ok(Completion::Normal)
            }
            Stmt::If { test, cons, alt } => {
                if self.eval_expr(test, env)?.truthy() {
                    self.exec_stmt(cons, env)
                } else if let Some(a) = alt {
                    self.exec_stmt(a, env)
                } else {
                    Ok(Completion::Normal)
                }
            }
            Stmt::For { init, test, update, body } => {
                let label = self.loop_label.take();
                let scoped = matches!(init.as_deref(), Some(Stmt::Var { kind: VarKind::Let | VarKind::Const, .. }));
                let captures = test.as_ref().map(Self::expr_has_capture).unwrap_or(false)
                    || update.as_ref().map(Self::expr_has_capture).unwrap_or(false)
                    || Self::stmt_has_capture(body);
                // No closure/eval in the loop can observe per-iteration
                // binding identity, so one loop scope can serve every
                // iteration. A captured loop keeps the fresh env per update.
                let reuse = scoped && !captures;
                let mut use_env = if scoped { Env::new_block(env.clone()) } else { env.clone() };
                if let Some(i) = init {
                    self.exec_stmt(i, &use_env)?;
                }
                let reusable: Option<(&[Stmt], EnvRef)> = if reuse {
                    if let Stmt::Block(stmts) = Self::unwrap_stmt(body) {
                        if Self::block_reusable_scope(stmts) {
                            Some((stmts.as_slice(), Env::new_block(use_env.clone())))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };
                loop {
                    if let Some(t) = test {
                        if !self.eval_expr(t, &use_env)?.truthy() {
                            break;
                        }
                    }
                    let completion = match &reusable {
                        Some((stmts, benv)) => self.exec_reusable_block(stmts, benv)?,
                        None => self.exec_stmt(body, &use_env)?,
                    };
                    match completion {
                        Completion::Normal => {}
                        Completion::Break(l) if l.is_none() || l.as_deref() == label.as_deref() => break,
                        Completion::Continue(l) if l.is_none() || l.as_deref() == label.as_deref() => {}
                        other => return Ok(other),
                    }
                    if let Some(u) = update {
                        if scoped && !reuse {
                            // A `let`/`const` loop variable is bound afresh
                            // before the update, so closures created in the
                            // body keep that iteration's value.
                            let iter_env = Env::new_block(env.clone());
                            iter_env.borrow_mut().vars = use_env.borrow().vars.clone();
                            use_env = iter_env;
                        }
                        self.eval_expr(u, &use_env)?;
                    }
                }
                Ok(Completion::Normal)
            }
            Stmt::ForIn { left, right, body, of: true } => {
                let label = self.loop_label.take();
                let subject = self.eval_expr(right, env)?;
                self.exec_for_of(left, body, env, subject, label)
            }
            Stmt::ForIn { left, right, body, of } => {
                let label = self.loop_label.take();
                let subject = self.eval_expr(right, env)?;
                let items: Vec<Value> = if *of {
                    self.iterate(&subject)?
                } else {
                    self.enumerable_keys(&subject)
                        .into_iter()
                        .map(Value::string)
                        .collect()
                };
                for item in items {
                    let iter_env = Env::new_block(env.clone());
                    match left {
                        ForLeft::Var(kind, pat) => match kind {
                            VarKind::Var => self.bind_pattern(pat, item, &iter_env, false)?,
                            VarKind::Let => self.bind_declare(pat, item, &iter_env, true)?,
                            VarKind::Const => self.bind_declare(pat, item, &iter_env, false)?,
                        },
                        ForLeft::Pat(pat) => self.bind_pattern(pat, item, &iter_env, false)?,
                    }
                    match self.exec_stmt(body, &iter_env)? {
                        Completion::Normal => {}
                        Completion::Break(l) if l.is_none() || l.as_deref() == label.as_deref() => break,
                        Completion::Continue(l) if l.is_none() || l.as_deref() == label.as_deref() => {}
                        other => return Ok(other),
                    }
                }
                Ok(Completion::Normal)
            }
            Stmt::While { test, body } => {
                let label = self.loop_label.take();
                let reusable: Option<(&[Stmt], EnvRef)> = if !Self::stmt_has_capture(body) {
                    if let Stmt::Block(stmts) = Self::unwrap_stmt(body) {
                        if Self::block_reusable_scope(stmts) {
                            Some((stmts.as_slice(), Env::new_block(env.clone())))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };
                let mut guard = 0u64;
                while self.eval_expr(test, env)?.truthy() {
                    let completion = match &reusable {
                        Some((stmts, benv)) => self.exec_reusable_block(stmts, benv)?,
                        None => self.exec_stmt(body, env)?,
                    };
                    match completion {
                        Completion::Normal => {}
                        Completion::Break(l) if l.is_none() || l.as_deref() == label.as_deref() => break,
                        Completion::Continue(l) if l.is_none() || l.as_deref() == label.as_deref() => {}
                        other => return Ok(other),
                    }
                    guard += 1;
                    if guard > 100_000_000 {
                        return Err(JsError::range_error("loop exceeded limit"));
                    }
                }
                Ok(Completion::Normal)
            }
            Stmt::DoWhile { body, test } => {
                let label = self.loop_label.take();
                loop {
                    match self.exec_stmt(body, env)? {
                        Completion::Normal => {}
                        Completion::Break(l) if l.is_none() || l.as_deref() == label.as_deref() => break,
                        Completion::Continue(l) if l.is_none() || l.as_deref() == label.as_deref() => {}
                        other => return Ok(other),
                    }
                    if !self.eval_expr(test, env)?.truthy() {
                        break;
                    }
                }
                Ok(Completion::Normal)
            }
            Stmt::Return(e) => {
                let v = match e {
                    Some(e) => self.eval_expr(e, env)?,
                    None => Value::Undefined,
                };
                let fn_env = self.function_env(env);
                fn_env
                    .borrow_mut()
                    .vars
                    .insert("__return__".into(), Binding { value: v, mutable: true });
                Ok(Completion::Return)
            }
            Stmt::Throw(e) => {
                let v = self.eval_expr(e, env)?;
                let mut err = JsError::throw(v.clone());
                err.message = match &v {
                    Value::String(text) => text.to_string(),
                    Value::Object(o) => {
                        let name = match &o.borrow().kind {
                            ObjKind::Error { name } => name.clone(),
                            _ => "Error".into(),
                        };
                        let msg = data_prop(o, "message")
                            .and_then(|m| m.as_str().map(|s| s.to_string()))
                            .unwrap_or_default();
                        if msg.is_empty() { name } else { format!("{name}: {msg}") }
                    }
                    other => format!("{other:?}"),
                };
                Err(err)
            }
            Stmt::Try { body, catch, finally } => {
                let result = self.exec_stmt(body, env);
                let mut completion = match result {
                    Ok(c) => Ok(c),
                    Err(err) => {
                        if err.kind == "__Suspend" {
                            return Err(err);
                        }
                        if let Some((pat, catch_body)) = catch {
                            let catch_env = Env::new_block(env.clone());
                            let value = self.error_value(&err);
                            if let Some(p) = pat {
                                self.bind_declare(p, value, &catch_env, true)?;
                            }
                            self.exec_stmt(catch_body, &catch_env)
                        } else {
                            Err(err)
                        }
                    }
                };
                if let Some(f) = finally {
                    if let Ok(c) = &completion {
                        if c == &Completion::Normal {
                            if let Err(e) = self.exec_stmt(f, env) {
                                completion = Err(e);
                            }
                        } else if let Err(e) = self.exec_stmt(f, env) {
                            completion = Err(e);
                        }
                    } else if let Err(e) = self.exec_stmt(f, env) {
                        completion = Err(e);
                    }
                }
                completion
            }
            Stmt::Switch { disc, cases } => {
                let label = self.loop_label.take();
                let d = self.eval_expr(disc, env)?;
                let mut start = None;
                for (i, (test, _)) in cases.iter().enumerate() {
                    if let Some(t) = test {
                        let v = self.eval_expr(t, env)?;
                        if strict_eq(&d, &v) {
                            start = Some(i);
                            break;
                        }
                    }
                }
                if start.is_none() {
                    start = cases.iter().position(|(t, _)| t.is_none());
                }
                let switch_env = Env::new_block(env.clone());
                if let Some(s) = start {
                    for (_, stmts) in &cases[s..] {
                        for st in stmts {
                            match self.exec_stmt(st, &switch_env)? {
                                Completion::Normal => {}
                                Completion::Break(l)
                                    if l.is_none() || l.as_deref() == label.as_deref() =>
                                {
                                    return Ok(Completion::Normal)
                                }
                                other => return Ok(other),
                            }
                        }
                    }
                }
                Ok(Completion::Normal)
            }
            Stmt::Break(label) => Ok(Completion::Break(label.clone())),
            Stmt::Continue(label) => Ok(Completion::Continue(label.clone())),
            Stmt::With { object, body } => {
                let value = self.eval_expr(object, env)?;
                if value.is_nullish() {
                    return Err(JsError::type_error("Cannot convert undefined or null to object"));
                }
                let obj = match value.as_object() {
                    Some(o) => o.clone(),
                    // Primitives are wrapped; their properties come from the
                    // prototype, which `has_property` sees through the wrapper.
                    None => {
                        let ctor = match &value {
                            Value::String(_) => "String",
                            Value::Number(_) => "Number",
                            Value::Bool(_) => "Boolean",
                            _ => "Object",
                        };
                        let c = self.get_member(Value::Object(self.global.clone()), ctor)?;
                        self.construct(&c, vec![value])?.as_object().cloned().unwrap_or_else(|| new_object(None))
                    }
                };
                let scope = Env::new_with(env.clone(), obj);
                self.exec_stmt(body, &scope)
            }
            Stmt::Labeled { label, body } => {
                let is_loop = matches!(
                    body.as_ref(),
                    Stmt::For { .. }
                        | Stmt::ForIn { .. }
                        | Stmt::While { .. }
                        | Stmt::DoWhile { .. }
                        | Stmt::Switch { .. }
                );
                if is_loop {
                    let previous = self.loop_label.replace(label.clone());
                    let result = self.exec_stmt(body, env);
                    self.loop_label = previous;
                    result
                } else {
                    match self.exec_stmt(body, env)? {
                        Completion::Break(l) if l.as_deref() == Some(label.as_str()) => {
                            Ok(Completion::Normal)
                        }
                        other => Ok(other),
                    }
                }
            }
        }
    }

    fn function_env(&self, env: &EnvRef) -> EnvRef {
        let mut cur = env.clone();
        loop {
            if cur.borrow().is_function {
                return cur;
            }
            let parent = cur.borrow().parent.clone();
            match parent {
                Some(p) => cur = p,
                None => return cur,
            }
        }
    }

    // ------------------------------------------------------------------
    // Expressions
    // ------------------------------------------------------------------

    fn eval_expr(&mut self, expr: &Expr, env: &EnvRef) -> Result<Value, JsError> {
        self.steps += 1;
        if self.step_log && self.steps % 100_000_000 == 0 {
            self.trace_steps();
        }
        if self.steps > self.step_limit {
            return Err(JsError::range_error("script exceeded its step limit"));
        }
        match expr {
            Expr::Number(n) => Ok(Value::Number(*n)),
            Expr::BigInt(n) => Ok(Value::BigInt(*n)),
            Expr::String(s) => Ok(Value::string(s.clone())),
            Expr::Bool(b) => Ok(Value::Bool(*b)),
            Expr::Null => Ok(Value::Null),
            Expr::Undefined => Ok(Value::Undefined),
            Expr::NewTarget => Ok(self
                .new_targets
                .last()
                .cloned()
                .flatten()
                .unwrap_or(Value::Undefined)),
            Expr::This => Ok(env_this(env)),
            Expr::Ident(name) if env.borrow().has_with && self.with_object_for(env, name).is_some() => {
                let obj = self.with_object_for(env, name).unwrap();
                self.get_member(Value::Object(obj), name)
            }
            Expr::Ident(name) => match lookup(env, name) {
                Some(v) => Ok(v),
                None => {
                    if let Some(g) = self.global_object_in(env) {
                        if let Some(p) = find_prop(&g, name) {
                            return self.get_from_object(&p.0, name, &Value::Object(g));
                        }
                    }
                    if let Some(v) = self.named_global_value(name) {
                        return Ok(v);
                    }
                    Err(JsError::reference_error(format!("{name} is not defined")))
                }
            },
            Expr::Array(items) => {
                let mut values = Vec::new();
                for item in items {
                    match item {
                        Some(Expr::Spread(e)) => {
                            let v = self.eval_expr(e, env)?;
                            values.extend(self.iterate(&v)?);
                        }
                        Some(e) => values.push(self.eval_expr(e, env)?),
                        None => values.push(Value::Undefined),
                    }
                }
                Ok(self.array_from(values))
            }
            Expr::Object(props) => {
                let obj = new_object(Some(self.intrinsics.object_proto.clone()));
                for p in props {
                    if p.kind == PropKind::Spread {
                        if let Some(e) = &p.value {
                            let v = self.eval_expr(e, env)?;
                            if let Some(src) = v.as_object() {
                                // CopyDataProperties reads each own enumerable
                                // property through [[Get]], so accessors must run
                                // and contribute their value (`{...schema}`).
                                for (k, val) in self.spread_values(src)? {
                                    define(&obj, &k, val);
                                }
                            }
                        }
                        continue;
                    }
                    let key = match &p.key {
                        PropKey::Static(s) => s.clone(),
                        PropKey::Computed(e) => {
                            let v = self.eval_expr(e, env)?;
                            self.to_property_key(&v)?
                        }
                    };
                    match p.kind {
                        PropKind::Get | PropKind::Set => {
                            let value = match &p.value {
                                Some(Expr::Function(node)) => {
                                    self.make_user_function(node.clone(), env.clone(), false, Some(obj.clone()))
                                }
                                _ => Value::Undefined,
                            };
                            let existing = own_prop(&obj, &key);
                            let (get, set) = if p.kind == PropKind::Get {
                                (Some(value), existing.and_then(|e| e.set))
                            } else {
                                (existing.and_then(|e| e.get), Some(value))
                            };
                            define_accessor(&obj, &key, get, set, true);
                        }
                        PropKind::Method => {
                            let value = match &p.value {
                                Some(Expr::Function(node)) => {
                                    self.make_user_function(node.clone(), env.clone(), false, Some(obj.clone()))
                                }
                                Some(e) => self.eval_expr(e, env)?,
                                None => Value::Undefined,
                            };
                            define(&obj, &key, value);
                        }
                        _ => {
                            let value = match &p.value {
                                Some(e) => self.eval_expr(e, env)?,
                                None => Value::Undefined,
                            };
                            define(&obj, &key, value);
                        }
                    }
                }
                Ok(Value::Object(obj))
            }
            Expr::Function(node) => {
                if node.is_arrow {
                    Ok(self.make_user_function(node.clone(), env.clone(), true, None))
                } else {
                    Ok(self.make_user_function(node.clone(), env.clone(), false, None))
                }
            }
            Expr::Class(node) => self.eval_class(node, env),
            Expr::Template { raw, exprs } => {
                let mut out = String::new();
                for (i, part) in raw.iter().enumerate() {
                    out.push_str(part);
                    if let Some(e) = exprs.get(i) {
                        let v = self.eval_expr(e, env)?;
                        out.push_str(&self.to_string(&v)?);
                    }
                }
                Ok(Value::string(out))
            }
            Expr::TaggedTemplate { tag, raw, exprs, source } => {
                let tag = self.eval_expr(tag, env)?;
                let strings: Vec<Value> = raw.iter().map(|s| Value::string(s.clone())).collect();
                let strings_value = self.array_from(strings);
                let strings = strings_value.as_object().unwrap();
                let raw_values: Vec<Value> = source.iter().map(|s| Value::string(s.clone())).collect();
                let raw_array = self.array_from(raw_values);
                {
                    let mut strings = strings.borrow_mut();
                    strings.props.insert("raw".into(), Prop::data(raw_array, false));
                    bump_shape(&mut strings);
                }
                let mut args = vec![strings_value];
                for e in exprs {
                    args.push(self.eval_expr(e, env)?);
                }
                self.call_value(&tag, Value::Undefined, args)
            }
            Expr::Regex { source, flags } => {
                let obj = new_object(Some(self.intrinsics.regexp_proto.clone()));
                {
                    let mut o = obj.borrow_mut();
                    o.kind = ObjKind::RegExp {
                        source: source.clone(),
                        flags: flags.clone(),
                        last_index: 0,
                    };
                    bump_shape(&mut o);
                }
                Ok(Value::Object(obj))
            }
            Expr::Unary(op, inner) => self.eval_unary(*op, inner, env),
            Expr::Update { inc, prefix, target } => {
                let r = self.eval_ref(target, env)?;
                let old = self.ref_get(&r)?;
                let new = if let Value::BigInt(n) = &old {
                    let v = if *inc { n.checked_add(1) } else { n.checked_sub(1) }
                        .ok_or_else(|| JsError::range_error("BigInt overflow"))?;
                    Value::BigInt(v)
                } else {
                    let n = self.to_number_value(&old)?;
                    Value::Number(if *inc { n + 1.0 } else { n - 1.0 })
                };
                self.ref_set(&r, new.clone())?;
                Ok(if *prefix { new } else { old })
            }
            Expr::Binary(op, a, b) => self.eval_binary(*op, a, b, env),
            Expr::Logical(op, a, b) => {
                let left = self.eval_expr(a, env)?;
                match op {
                    LogOp::And => {
                        if left.truthy() {
                            self.eval_expr(b, env)
                        } else {
                            Ok(left)
                        }
                    }
                    LogOp::Or => {
                        if left.truthy() {
                            Ok(left)
                        } else {
                            self.eval_expr(b, env)
                        }
                    }
                    LogOp::Nullish => {
                        if left.is_nullish() {
                            self.eval_expr(b, env)
                        } else {
                            Ok(left)
                        }
                    }
                }
            }
            Expr::Conditional(t, c, a) => {
                if self.eval_expr(t, env)?.truthy() {
                    self.eval_expr(c, env)
                } else {
                    self.eval_expr(a, env)
                }
            }
            Expr::Assign(op, target, value) => {
                if matches!(target.as_ref(), Expr::Array(_) | Expr::Object(_)) {
                    let v = self.eval_expr(value, env)?;
                    self.assign_pattern_expr(target, v, env)?;
                    return Ok(Value::Undefined);
                }
                let r = self.eval_ref(target, env)?;
                if *op == AssignOp::Assign {
                    let v = self.eval_expr(value, env)?;
                    self.ref_set(&r, v.clone())?;
                    return Ok(v);
                }
                let old = self.ref_get(&r)?;
                match op {
                    AssignOp::And => {
                        if !old.truthy() {
                            return Ok(old);
                        }
                    }
                    AssignOp::Or => {
                        if old.truthy() {
                            return Ok(old);
                        }
                    }
                    AssignOp::Nullish => {
                        if !old.is_nullish() {
                            return Ok(old);
                        }
                    }
                    _ => {}
                }
                let rhs = self.eval_expr(value, env)?;
                let new = if matches!(op, AssignOp::And | AssignOp::Or | AssignOp::Nullish) {
                    rhs
                } else {
                    let bin = assign_to_bin(*op).unwrap();
                    self.apply_binary(bin, old, rhs)?
                };
                self.ref_set(&r, new.clone())?;
                Ok(new)
            }
            Expr::Member { object, property, computed, optional, offset } => {
                let base = self.eval_expr(object, env)?;
                if *optional && base.is_nullish() {
                    return Ok(Value::Undefined);
                }
                let key = if *computed {
                    let k = self.eval_expr(property, env)?;
                    if let Some(index) = Self::as_index_key(&k) {
                        if !matches!(object.as_ref(), Expr::Super) {
                            return self.get_member_index(&base, index);
                        }
                    }
                    self.to_property_key(&k)?
                } else {
                    match property.as_ref() {
                        Expr::String(s) => s.clone(),
                        Expr::Ident(s) => s.clone(),
                        _ => String::new(),
                    }
                };
                if matches!(object.as_ref(), Expr::Super) {
                    if let Some(obj) = base.as_object() {
                        let obj = obj.clone();
                        let receiver = env_this(env);
                        return self.get_from_object(&obj, &key, &receiver);
                    }
                }
                self.member_offset = *offset;
                if *computed {
                    self.get_member(base, &key)
                } else {
                    self.get_member_site(base, &key, self.member_site(*offset))
                }
            }
            Expr::Chain { base, ops } => {
                // `o.m?.()` keeps `o` as the receiver even though the call
                // itself is the optional part of the chain.
                let (mut current, mut this) = match base.as_ref() {
                    Expr::Member { .. } => self.eval_callee(base, env)?,
                    _ => (self.eval_expr(base, env)?, Value::Undefined),
                };
                for op in ops {
                    match op {
                        ChainOp::Member { property, computed, optional, offset } => {
                            if *optional && current.is_nullish() {
                                return Ok(Value::Undefined);
                            }
                            let key = if *computed {
                                let k = self.eval_expr(property, env)?;
                                if let Some(index) = Self::as_index_key(&k) {
                                    this = current.clone();
                                    current = self.get_member_index(&current.clone(), index)?;
                                    continue;
                                }
                                self.to_property_key(&k)?
                            } else {
                                match property.as_ref() {
                                    Expr::String(s) => s.clone(),
                                    Expr::Ident(s) => s.clone(),
                                    _ => String::new(),
                                }
                            };
                            this = current.clone();
                            self.member_offset = *offset;
                            current = if *computed {
                                self.get_member(current, &key)?
                            } else {
                                self.get_member_site(current, &key, self.member_site(*offset))?
                            };
                        }
                        ChainOp::Call { args, optional } => {
                            if *optional && current.is_nullish() {
                                return Ok(Value::Undefined);
                            }
                            let values = self.eval_args(args, env)?;
                            let f = current.clone();
                            current = self.call_value(&f, this.clone(), values)?;
                            this = Value::Undefined;
                        }
                    }
                }
                Ok(current)
            }
            Expr::Call { callee, args, optional } => {
                let (f, this) = self.eval_callee(callee, env)?;
                if *optional && f.is_nullish() {
                    return Ok(Value::Undefined);
                }
                let values = self.eval_args(args, env)?;
                if !f.is_callable() {
                    if let Expr::Member { property, .. } = callee.as_ref() {
                        if let Expr::String(name) = property.as_ref() {
                            self.debug_locate(name);
                        }
                    }
                    return Err(JsError::type_error(format!(
                        "value is not a function: {}",
                        callee_label(callee)
                    )));
                }
                self.call_value(&f, this, values)
            }
            Expr::New { callee, args } => {
                let f = self.eval_expr(callee, env)?;
                let values = self.eval_args(args, env)?;
                match self.construct(&f, values) {
                    Ok(v) => Ok(v),
                    Err(mut e) if e.message.contains("not a constructor") => {
                        // Naming the callee turns an anonymous "not a
                        // constructor" into something a page author can act on
                        // (`Option`, `a.Foo`, ...), matching V8's message.
                        let label = describe_expr(callee);
                        // A function that exists but cannot be constructed (a
                        // method, an async function, a bound function) gets
                        // Chromium's plain wording; the shape dump belongs to
                        // values that are not functions at all.
                        if f.is_callable() {
                            e.message = format!("{label} is not a constructor");
                            if e.line == 0 {
                                e.line = self.current_line;
                            }
                            return Err(e);
                        }
                        let kind = match &f {
                            Value::Undefined => "undefined".to_string(),
                            Value::Null => "null".to_string(),
                            Value::Number(_) => "number".to_string(),
                            Value::String(_) => "string".to_string(),
                            Value::Bool(_) => "boolean".to_string(),
                            Value::BigInt(_) => "bigint".to_string(),
                            Value::Object(o) => {
                                // Naming the shape (an ES module namespace versus
                                // a plain object) is what makes the difference
                                // actionable for minified bundles.
                                let keys: Vec<String> = o
                                    .borrow()
                                    .props
                                    .keys()
                                    .take(6)
                                    .cloned()
                                    .collect();
                                format!("object({})", keys.join(","))
                            }
                        };
                        e.message = format!("{}: `{}` is {}", e.message, label, kind);
                        if e.line == 0 {
                            e.line = self.current_line;
                        }
                        Err(e)
                    }
                    Err(mut e) => {
                        if e.line == 0 {
                            e.line = self.current_line;
                        }
                        Err(e)
                    }
                }
            }
            Expr::Seq(items) => {
                let mut last = Value::Undefined;
                for e in items {
                    last = self.eval_expr(e, env)?;
                }
                Ok(last)
            }
            Expr::Spread(e) => self.eval_expr(e, env),
            Expr::Yield { value, delegate, id } => {
                if self.gen_current.is_some() {
                    return self.gen_yield_expr(*id, *delegate, value.as_deref(), env);
                }
                // `yield` outside a generator is a syntax error; evaluating the
                // operand keeps error reporting predictable if one gets here.
                match value {
                    Some(e) => self.eval_expr(e, env),
                    None => Ok(Value::Undefined),
                }
            }
            Expr::ImportMeta => {
                let url = lookup(env, "__module_url__")
                    .and_then(|v| v.as_str().map(|s| s.to_string()))
                    .unwrap_or_default();
                let obj = self.object();
                if let Some(o) = obj.as_object() {
                    define(o, "url", Value::string(url));
                }
                Ok(obj)
            }
            Expr::DynamicImport(spec) => {
                let specifier = self.eval_expr(spec, env)?;
                let specifier = self.to_string(&specifier)?;
                let (promise, data) = self.new_promise();
                let resolve = self.native("import.resolve", 1, {
                    let data = data.clone();
                    move |it, _, args| {
                        it.resolve_promise(&data, args.first().cloned().unwrap_or(Value::Undefined));
                        Ok(Value::Undefined)
                    }
                });
                let reject = self.native("import.reject", 1, {
                    let data = data.clone();
                    move |it, _, args| {
                        it.reject_promise(&data, args.first().cloned().unwrap_or(Value::Undefined));
                        Ok(Value::Undefined)
                    }
                });
                // `import()` resolves against the script that made the call,
                // not the document (bundlers split chunks relative to the
                // entry module).
                // A module knows its URL; in a classic script the function
                // containing the call (or the script itself, at top level)
                // names its source, so a callback that GTM or a timer runs
                // later still resolves against the right script.
                let is_url = |s: &str| s.starts_with("http:") || s.starts_with("https:") || s.starts_with("file:");
                let base = lookup(env, "__module_url__")
                    .and_then(|v| v.as_str().map(|s| s.to_string()))
                    .or_else(|| {
                        self.running_functions
                            .last()
                            .and_then(|u| u.source.clone())
                            .filter(|s| is_url(s))
                    })
                    .or_else(|| self.current_source.clone().filter(|s| is_url(s)))
                    .unwrap_or_default();
                self.pending_imports.push((specifier, base, resolve, reject));
                Ok(promise)
            }
            Expr::Await(e, await_id) => {
                // Top-level `await` in an ES module runs inside the resumable
                // module generator: treat it as a suspension that yields the
                // awaited operand to the host driver, and receives the settled
                // value (or throw) through the generator machinery.
                if let Some(id) = await_id {
                    if self.gen_current.is_some() {
                        return self.gen_yield_expr(*id, false, Some(e), env);
                    }
                }
                // A continuation resume delivers the settled value to the await
                // that suspended, so the awaited expression is not re-evaluated.
                if let Some(settled) = self.async_override.take() {
                    return match settled {
                        Ok(value) => Ok(value),
                        Err(value) => Err(JsError::throw(value)),
                    };
                }
                let v = self.eval_expr(e, env)?;
                let trace_await = |it: &Interp, value: &Value| {
                    if std::env::var_os("VEYRA_DEBUG_AWAIT").is_some() && value.is_undefined() {
                        eprintln!(
                            "[veyra] await => undefined line={} stack={}",
                            it.current_line,
                            it.stack.join("<")
                        );
                    }
                };
                if let Some(obj) = v.as_object() {
                    let promise = match &obj.borrow().kind {
                        ObjKind::Promise(p) => Some(p.clone()),
                        _ => None,
                    };
                    if let Some(p) = promise {
                        // `await` consumes the promise: it has a handler even
                        // when the promise already rejected before the await.
                        p.borrow_mut().handled = true;
                        let (state, value) = {
                            let d = p.borrow();
                            (d.state, d.value.clone())
                        };
                        return match state {
                            PromiseState::Fulfilled => {
                                trace_await(self, &value);
                                Ok(value)
                            }
                            PromiseState::Rejected => Err(JsError::throw(value)),
                            PromiseState::Pending => {
                                // The interpreter is synchronous. Drain the microtask
                                // queue (promise reactions, async continuations) so
                                // awaits on work that is already resolving can settle.
                                if self.timer_depth == 0 && self.task_depth == 0 && self.settle_depth == 0 {
                                    self.pump_until_settled(&p)?;
                                }
                                let (state, value) = {
                                    let d = p.borrow();
                                    (d.state, d.value.clone())
                                };
                                match state {
                                    PromiseState::Fulfilled => Ok(value),
                                    PromiseState::Rejected => Err(JsError::throw(value)),
                                    // Suspend this async body; the interpreter
                                    // resumes it when the promise settles.
                                    PromiseState::Pending => {
                                        self.async_suspend = Some(v.clone());
                                        Err(JsError { kind: "__Suspend", message: "await".into(), value: None, stack: Vec::new(), line: 0 })
                                    }
                                }
                            }
                        };
                    }
                }
                // `await` adopts any thenable, not just native promises.
                if let Some(obj) = v.as_object() {
                    let then = self.get_from_object(&obj, "then", &v)?;
                    if then.is_callable() {
                        let (adapted, data) = self.new_promise();
                        let resolve = self.native("", 1, {
                            let data = data.clone();
                            move |it, _, args| {
                                it.resolve_promise(
                                    &data,
                                    args.first().cloned().unwrap_or(Value::Undefined),
                                );
                                Ok(Value::Undefined)
                            }
                        });
                        let reject = self.native("", 1, {
                            let data = data.clone();
                            move |it, _, args| {
                                it.reject_promise(
                                    &data,
                                    args.first().cloned().unwrap_or(Value::Undefined),
                                );
                                Ok(Value::Undefined)
                            }
                        });
                        self.call_value(&then, v.clone(), vec![resolve, reject])?;
                        self.pump_until_settled(&data)?;
                        let (state, value) = {
                            let d = data.borrow();
                            (d.state, d.value.clone())
                        };
                        return match state {
                            PromiseState::Fulfilled => {
                                trace_await(self, &value);
                                Ok(value)
                            }
                            PromiseState::Rejected => Err(JsError::throw(value)),
                            // A thenable that has not settled yet still suspends
                            // the body. Returning `undefined` here would resume the
                            // async function with a wrong value the moment it
                            // awaited anything asynchronous (YouTube's task
                            // wrappers are thenables, not native promises).
                            PromiseState::Pending => {
                                self.async_suspend = Some(adapted);
                                Err(JsError {
                                    kind: "__Suspend",
                                    message: "await".into(),
                                    value: None,
                                    stack: Vec::new(),
                                    line: 0,
                                })
                            }
                        };
                    }
                }
                Ok(v)
            }
            Expr::Super => {
                let home = lookup(env, "__home__");
                if let Some(Value::Object(h)) = home {
                    if let Some(proto) = h.borrow().proto.clone() {
                        return Ok(Value::Object(proto));
                    }
                }
                Ok(Value::Undefined)
            }
            Expr::SuperCall(args) => {
                let parent = lookup(env, "__super_ctor__").ok_or_else(|| {
                    JsError::type_error("'super' keyword unexpected here")
                })?;
                let this = env_this(env);
                let values = self.eval_args(args, env)?;
                let saved_pending = self.pending_new_target.take();
                self.pending_new_target = self.new_targets.last().cloned().flatten();
                let result = self.call_value(&parent, this.clone(), values);
                self.pending_new_target = saved_pending;
                let result = result?;
                // A parent constructor may return an object; in a derived
                // constructor that object becomes `this` for the rest of the
                // body and for any implicit return.
                if result.is_object() {
                    Self::adopt_derived_proto(&parent, &this, &result);
                    env.borrow_mut().this = result.clone();
                    Ok(result)
                } else {
                    Ok(this)
                }
            }
        }
    }

    fn eval_args(&mut self, args: &[Expr], env: &EnvRef) -> Result<Vec<Value>, JsError> {
        let mut values = Vec::new();
        for a in args {
            if let Expr::Spread(e) = a {
                let v = self.eval_expr(e, env)?;
                values.extend(self.iterate(&v)?);
            } else {
                values.push(self.eval_expr(a, env)?);
            }
        }
        Ok(values)
    }

    fn eval_callee(&mut self, callee: &Expr, env: &EnvRef) -> Result<(Value, Value), JsError> {
        // A function found through a `with` object is called on that object.
        if let Expr::Ident(name) = callee {
            if env.borrow().has_with {
                if let Some(obj) = self.with_object_for(env, name) {
                    let f = self.get_member(Value::Object(obj.clone()), name)?;
                    return Ok((f, Value::Object(obj)));
                }
            }
        }
        match callee {
            Expr::Member { object, property, computed, optional, offset } => {
                let base = self.eval_expr(object, env)?;
                if *optional && base.is_nullish() {
                    return Ok((Value::Undefined, Value::Undefined));
                }
                let key = if *computed {
                    let k = self.eval_expr(property, env)?;
                    self.to_property_key(&k)?
                } else {
                    match property.as_ref() {
                        Expr::String(s) => s.clone(),
                        Expr::Ident(s) => s.clone(),
                        _ => String::new(),
                    }
                };
                self.member_offset = *offset;
                let f = if *computed {
                    self.get_member(base.clone(), &key)?
                } else {
                    self.get_member_site(base.clone(), &key, self.member_site(*offset))?
                };
                let this = if matches!(object.as_ref(), Expr::Super) {
                    env_this(env)
                } else {
                    base
                };
                Ok((f, this))
            }
            Expr::Super => {
                let home = lookup(env, "__home__");
                let base = if let Some(Value::Object(h)) = home {
                    h.borrow().proto.clone().map(Value::Object).unwrap_or(Value::Undefined)
                } else {
                    Value::Undefined
                };
                Ok((base, env_this(env)))
            }
            _ => {
                let f = self.eval_expr(callee, env)?;
                Ok((f, Value::Undefined))
            }
        }
    }

    fn eval_unary(&mut self, op: UnOp, inner: &Expr, env: &EnvRef) -> Result<Value, JsError> {
        match op {
            UnOp::Typeof => {
                if let Expr::Ident(name) = inner {
                    if lookup(env, name).is_none() {
                        if let Some(g) = self.global_object_in(env) {
                            if !has_property(&g, name) {
                                return Ok(Value::string("undefined"));
                            }
                        }
                    }
                }
                let v = self.eval_expr(inner, env)?;
                if v.is_symbol() {
                    return Ok(Value::string("symbol"));
                }
                Ok(Value::string(v.type_of()))
            }
            UnOp::Delete => match inner {
                Expr::Member { object, property, computed, .. } => {
                    let base = self.eval_expr(object, env)?;
                    let key = if *computed {
                        let k = self.eval_expr(property, env)?;
                        self.to_property_key(&k)?
                    } else {
                        match property.as_ref() {
                            Expr::String(s) => s.clone(),
                            Expr::Ident(s) => s.clone(),
                            _ => String::new(),
                        }
                    };
                    Ok(Value::Bool(self.delete_member(&base, &key)))
                }
                Expr::Ident(name) => {
                    if let Some(g) = self.global_object_in(env) {
                        delete_prop(&g, name);
                    }
                    Ok(Value::Bool(true))
                }
                _ => {
                    self.eval_expr(inner, env)?;
                    Ok(Value::Bool(true))
                }
            },
            UnOp::Void => {
                self.eval_expr(inner, env)?;
                Ok(Value::Undefined)
            }
            UnOp::Not => Ok(Value::Bool(!self.eval_expr(inner, env)?.truthy())),
            UnOp::Neg => {
                let v = self.eval_expr(inner, env)?;
                if let Value::BigInt(n) = &v {
                    return n
                        .checked_neg()
                        .map(Value::BigInt)
                        .ok_or_else(|| JsError::range_error("BigInt overflow"));
                }
                Ok(Value::Number(-self.to_number_value(&v)?))
            }
            UnOp::Pos => {
                let v = self.eval_expr(inner, env)?;
                if matches!(v, Value::BigInt(_)) {
                    return Ok(v);
                }
                Ok(Value::Number(self.to_number_value(&v)?))
            }
            UnOp::BitNot => {
                let v = self.eval_expr(inner, env)?;
                if let Value::BigInt(n) = &v {
                    return Ok(Value::BigInt(!*n));
                }
                Ok(Value::Number((!v.to_i32()) as f64))
            }
        }
    }

    fn eval_binary(&mut self, op: BinOp, a: &Expr, b: &Expr, env: &EnvRef) -> Result<Value, JsError> {
        if op == BinOp::In {
            let key = self.eval_expr(a, env)?;
            let obj = self.eval_expr(b, env)?;
            let key = self.to_property_key(&key)?;
            let obj = obj
                .as_object()
                .ok_or_else(|| JsError::type_error("right-hand side of 'in' is not an object"))?;
            return Ok(Value::Bool(self.has_property_of(&obj.clone(), &key)?));
        }
        if op == BinOp::Instanceof {
            let left = self.eval_expr(a, env)?;
            let right = self.eval_expr(b, env)?;
            let ctor = right
                .as_object()
                .ok_or_else(|| JsError::type_error("right-hand side of 'instanceof' is not callable"))?;
            // `InstanceofOperator`: a `[Symbol.hasInstance]` method decides
            // (custom brand checks, mixin libraries).
            if let Some((_, prop)) = find_prop(ctor, "@@symbol:Symbol.hasInstance") {
                let method = match prop.get {
                    Some(getter) => self.call_value(&getter, right.clone(), vec![])?,
                    None => prop.value.clone(),
                };
                if method.is_callable() {
                    let r = self.call_value(&method, right.clone(), vec![left])?;
                    return Ok(Value::Bool(r.truthy()));
                }
            }
            // `OrdinaryHasInstance` requires an object `prototype`; a
            // constructor without one makes the expression false rather than
            // failing the whole script, so a missing prototype on a host
            // constructor cannot take a page's feature detection down.
            let Some(proto) = data_prop(ctor, "prototype").and_then(|v| v.as_object().cloned()) else {
                return Ok(Value::Bool(false));
            };
            let mut cur = left.as_object().and_then(|o| o.borrow().proto.clone());
            let mut depth = 0;
            while let Some(o) = cur {
                if Rc::ptr_eq(&o, &proto) {
                    return Ok(Value::Bool(true));
                }
                cur = o.borrow().proto.clone();
                depth += 1;
                if depth > 200 {
                    break;
                }
            }
            return Ok(Value::Bool(false));
        }
        let left = self.eval_expr(a, env)?;
        let right = self.eval_expr(b, env)?;
        self.apply_binary(op, left, right)
    }

    pub(crate) fn apply_binary(&mut self, op: BinOp, left: Value, right: Value) -> Result<Value, JsError> {
        match op {
            BinOp::Eq => Ok(Value::Bool(loose_eq(&left, &right))),
            BinOp::Ne => Ok(Value::Bool(!loose_eq(&left, &right))),
            BinOp::StrictEq => Ok(Value::Bool(strict_eq(&left, &right))),
            BinOp::StrictNe => Ok(Value::Bool(!strict_eq(&left, &right))),
            BinOp::Add => {
                let lp = self.to_primitive(&left, false)?;
                let rp = self.to_primitive(&right, false)?;
                if matches!(lp, Value::String(_)) || matches!(rp, Value::String(_)) {
                    // Link the two strings instead of copying them (see
                    // `JsStr`), so building a string in a loop stays linear.
                    let a = match lp {
                        Value::String(s) => s,
                        other => crate::value::JsStr::from(self.to_string(&other)?),
                    };
                    let b = match rp {
                        Value::String(s) => s,
                        other => crate::value::JsStr::from(self.to_string(&other)?),
                    };
                    Ok(Value::String(crate::value::JsStr::concat(&a, &b)))
                } else if let (Value::BigInt(a), Value::BigInt(b)) = (&lp, &rp) {
                    a.checked_add(*b)
                        .map(Value::BigInt)
                        .ok_or_else(|| JsError::range_error("BigInt overflow"))
                } else if matches!(lp, Value::BigInt(_)) || matches!(rp, Value::BigInt(_)) {
                    Err(JsError::type_error(
                        "cannot mix BigInt and other types, use explicit conversions",
                    ))
                } else {
                    Ok(Value::Number(lp.to_number() + rp.to_number()))
                }
            }
            BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod | BinOp::Exp => {
                if let (Value::BigInt(a), Value::BigInt(b)) = (&left, &right) {
                    let v = match op {
                        BinOp::Sub => a.checked_sub(*b),
                        BinOp::Mul => a.checked_mul(*b),
                        BinOp::Div => {
                            if *b == 0 {
                                return Err(JsError::range_error("Division by zero"));
                            }
                            a.checked_div(*b)
                        }
                        BinOp::Mod => {
                            if *b == 0 {
                                return Err(JsError::range_error("Division by zero"));
                            }
                            a.checked_rem(*b)
                        }
                        _ => {
                            if *b < 0 {
                                return Err(JsError::range_error(
                                    "BigInt exponent must be non-negative",
                                ));
                            }
                            if *b > u32::MAX as i128 {
                                return Err(JsError::range_error("BigInt exponent too large"));
                            }
                            a.checked_pow(*b as u32)
                        }
                    };
                    return v
                        .map(Value::BigInt)
                        .ok_or_else(|| JsError::range_error("BigInt overflow"));
                }
                if matches!(left, Value::BigInt(_)) || matches!(right, Value::BigInt(_)) {
                    return Err(JsError::type_error(
                        "cannot mix BigInt and other types, use explicit conversions",
                    ));
                }
                let l = self.to_number_value(&left)?;
                let r = self.to_number_value(&right)?;
                Ok(Value::Number(match op {
                    BinOp::Sub => l - r,
                    BinOp::Mul => l * r,
                    BinOp::Div => l / r,
                    BinOp::Mod => l % r,
                    _ => l.powf(r),
                }))
            }
            BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr | BinOp::UShr => {
                if let (Value::BigInt(a), Value::BigInt(b)) = (&left, &right) {
                    let v = match op {
                        BinOp::BitAnd => *a & *b,
                        BinOp::BitOr => *a | *b,
                        BinOp::BitXor => *a ^ *b,
                        BinOp::Shl => {
                            if *b < 0 {
                                return Err(JsError::range_error("BigInt shift count is negative"));
                            }
                            if *b >= 128 {
                                0
                            } else {
                                a << (*b as u32)
                            }
                        }
                        BinOp::Shr => {
                            if *b < 0 {
                                return Err(JsError::range_error("BigInt shift count is negative"));
                            }
                            if *b >= 128 {
                                if *a < 0 { -1 } else { 0 }
                            } else {
                                a >> (*b as u32)
                            }
                        }
                        _ => {
                            return Err(JsError::type_error(
                                "BigInts have no unsigned right shift",
                            ));
                        }
                    };
                    return Ok(Value::BigInt(v));
                }
                if matches!(left, Value::BigInt(_)) || matches!(right, Value::BigInt(_)) {
                    return Err(JsError::type_error(
                        "cannot mix BigInt and other types, use explicit conversions",
                    ));
                }
                let l = left.to_i32();
                let r = right.to_i32();
                let n = match op {
                    BinOp::BitAnd => l & r,
                    BinOp::BitOr => l | r,
                    BinOp::BitXor => l ^ r,
                    BinOp::Shl => l.wrapping_shl((r as u32) & 31),
                    BinOp::Shr => l.wrapping_shr((r as u32) & 31),
                    _ => (left.to_u32() >> ((r as u32) & 31)) as i32,
                };
                Ok(Value::Number(n as f64))
            }
            BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge => {
                let lp = self.to_primitive(&left, false)?;
                let rp = self.to_primitive(&right, false)?;
                let result = if let (Value::String(a), Value::String(b)) = (&lp, &rp) {
                    match op {
                        BinOp::Lt => a < b,
                        BinOp::Gt => a > b,
                        BinOp::Le => a <= b,
                        _ => a >= b,
                    }
                } else if let (Value::BigInt(a), Value::BigInt(b)) = (&lp, &rp) {
                    match op {
                        BinOp::Lt => a < b,
                        BinOp::Gt => a > b,
                        BinOp::Le => a <= b,
                        _ => a >= b,
                    }
                } else {
                    let a = lp.to_number();
                    let b = rp.to_number();
                    match op {
                        BinOp::Lt => a < b,
                        BinOp::Gt => a > b,
                        BinOp::Le => a <= b,
                        _ => a >= b,
                    }
                };
                Ok(Value::Bool(result))
            }
            _ => Ok(Value::Bool(false)),
        }
    }

    fn eval_ref(&mut self, expr: &Expr, env: &EnvRef) -> Result<Ref, JsError> {
        match expr {
            Expr::Ident(name) => {
                if env.borrow().has_with {
                    if let Some(obj) = self.with_object_for(env, name) {
                        return Ok(Ref::Member(Value::Object(obj), name.clone(), 0));
                    }
                }
                Ok(Ref::Env(env.clone(), name.clone()))
            }
            Expr::Member { object, property, computed, offset, .. } => {
                let base = self.eval_expr(object, env)?;
                let key = if *computed {
                    let k = self.eval_expr(property, env)?;
                    self.to_property_key(&k)?
                } else {
                    match property.as_ref() {
                        Expr::String(s) => s.clone(),
                        Expr::Ident(s) => s.clone(),
                        _ => String::new(),
                    }
                };
                self.member_offset = *offset;
                Ok(Ref::Member(base, key, self.member_site(*offset)))
            }
            _ => {
                let _ = self.eval_expr(expr, env)?;
                Err(JsError::reference_error("invalid assignment target"))
            }
        }
    }

    fn ref_get(&mut self, r: &Ref) -> Result<Value, JsError> {
        match r {
            Ref::Env(env, name) => {
                if let Some(v) = lookup(env, name) {
                    return Ok(v);
                }
                if let Some(g) = self.global_object_in(env) {
                    if let Some((o, _)) = find_prop(&g, name) {
                        return self.get_from_object(&o, name, &Value::Object(g));
                    }
                }
                if let Some(v) = self.named_global_value(name) {
                    return Ok(v);
                }
                Err(JsError::reference_error(format!("{name} is not defined")))
            }
            Ref::Member(base, key, site) => self.get_member_site(base.clone(), key, *site),
        }
    }

    fn ref_set(&mut self, r: &Ref, value: Value) -> Result<(), JsError> {
        match r {
            Ref::Env(env, name) => {
                if !assign_env(env, name, value.clone()) {
                    let g = self.global_object_in(env).unwrap_or_else(|| self.global.clone());
                    define(&g, name, value.clone());
                    declare_lexical(env, name, value, true);
                }
                Ok(())
            }
            Ref::Member(base, key, site) => {
                self.set_member_at(base.clone(), key, value, Some(*site))
            }
        }
    }

    pub(crate) fn global_object_in(&self, env: &EnvRef) -> Option<ObjRef> {
        let mut cur = Some(env.clone());
        while let Some(e) = cur {
            if let Some(g) = e.borrow().global.clone() {
                return Some(g);
            }
            let p = e.borrow().parent.clone();
            cur = p;
        }
        None
    }

    // ------------------------------------------------------------------
    // Patterns
    // ------------------------------------------------------------------

    fn bind_declare(&mut self, pat: &Pattern, value: Value, env: &EnvRef, mutable: bool) -> Result<(), JsError> {
        match pat {
            Pattern::Ident(name) => {
                declare_lexical(env, name, value, mutable);
                Ok(())
            }
            Pattern::Default(inner, default) => {
                if value.is_undefined() {
                    let dv = self.eval_expr(default, env)?;
                    self.bind_declare(inner, dv, env, mutable)
                } else {
                    self.bind_declare(inner, value, env, mutable)
                }
            }
            Pattern::Rest(inner) => self.bind_declare(inner, value, env, mutable),
            Pattern::Array { items, rest } => {
                let values = self.destructure_values(&value, items.len(), rest.is_some())?;
                for (i, item) in items.iter().enumerate() {
                    if let Some(p) = item {
                        let v = values.get(i).cloned().unwrap_or(Value::Undefined);
                        self.bind_declare(p, v, env, mutable)?;
                    }
                }
                if let Some(r) = rest {
                    let remaining: Vec<Value> = values.iter().skip(items.len()).cloned().collect();
                    let arr = self.array_from(remaining);
                    self.bind_declare(r, arr, env, mutable)?;
                }
                Ok(())
            }
            Pattern::Object { props, rest } => {
                let mut used = Vec::new();
                for (key, p, _) in props {
                    let key_s = match key {
                        PropKey::Static(s) => s.clone(),
                        PropKey::Computed(e) => {
                            let v = self.eval_expr(e, env)?;
                            self.to_property_key(&v)?
                        }
                    };
                    used.push(key_s.clone());
                    let v = self.get_member(value.clone(), &key_s)?;
                    if let Some(p) = p {
                        self.bind_declare(p, v, env, mutable)?;
                    }
                }
                if let Some(r) = rest {
                    let obj = new_object(Some(self.intrinsics.object_proto.clone()));
                    if let Some(src) = value.as_object() {
                        for (k, v) in own_key_values(src) {
                            if !used.contains(&k) {
                                define(&obj, &k, v);
                            }
                        }
                    }
                    self.bind_declare(r, Value::Object(obj), env, mutable)?;
                }
                Ok(())
            }
        }
    }

    /// One `for…of` iteration: binds `item` and runs the body.
    fn for_of_step(
        &mut self,
        left: &ForLeft,
        body: &Stmt,
        env: &EnvRef,
        item: Value,
        label: &Option<String>,
    ) -> Result<Option<Completion>, JsError> {
        let iter_env = Env::new_block(env.clone());
        match left {
            ForLeft::Var(kind, pat) => match kind {
                VarKind::Var => self.bind_pattern(pat, item, &iter_env, false)?,
                VarKind::Let => self.bind_declare(pat, item, &iter_env, true)?,
                VarKind::Const => self.bind_declare(pat, item, &iter_env, false)?,
            },
            ForLeft::Pat(pat) => self.bind_pattern(pat, item, &iter_env, false)?,
        }
        Ok(match self.exec_stmt(body, &iter_env)? {
            Completion::Normal => None,
            Completion::Break(l) if l.is_none() || l.as_deref() == label.as_deref() => Some(Completion::Normal),
            Completion::Continue(l) if l.is_none() || l.as_deref() == label.as_deref() => None,
            other => Some(other),
        })
    }

    /// `for (x of subject)`. Arrays are walked live (items pushed during
    /// the loop are visited); other built-in collections are snapshotted;
    /// anything else goes through the iterator protocol one `next()` at a
    /// time, and leaving the loop early (`break`, `return`, a throw) calls
    /// the iterator's `return()`. Draining the iterator first hung on
    /// infinite generators and never closed them.
    fn exec_for_of(
        &mut self,
        left: &ForLeft,
        body: &Stmt,
        env: &EnvRef,
        subject: Value,
        label: Option<String>,
    ) -> Result<Completion, JsError> {
        enum Kind {
            Array,
            Snapshot,
            Protocol,
        }
        let kind = match &subject {
            Value::String(_) => Kind::Snapshot,
            Value::Object(o) => match &o.borrow().kind {
                ObjKind::Array(_) => Kind::Array,
                ObjKind::TypedArray(_) | ObjKind::Set(_) | ObjKind::Map(_) | ObjKind::Arguments => Kind::Snapshot,
                _ => Kind::Protocol,
            },
            _ => Kind::Protocol,
        };
        match kind {
            Kind::Array => {
                let mut i = 0usize;
                loop {
                    let len = match &subject {
                        Value::Object(o) => match &o.borrow().kind {
                            ObjKind::Array(v) => v.len(),
                            _ => 0,
                        },
                        _ => 0,
                    };
                    if i >= len {
                        break;
                    }
                    let item = self.get_member_index(&subject, i)?;
                    i += 1;
                    if let Some(c) = self.for_of_step(left, body, env, item, &label)? {
                        return Ok(c);
                    }
                }
                Ok(Completion::Normal)
            }
            Kind::Snapshot => {
                for item in self.iterate(&subject)? {
                    if let Some(c) = self.for_of_step(left, body, env, item, &label)? {
                        return Ok(c);
                    }
                }
                Ok(Completion::Normal)
            }
            Kind::Protocol => {
                let method = self.get_member(subject.clone(), "@@symbol:Symbol.iterator")?;
                if !method.is_callable() {
                    return Err(JsError::type_error(format!("{} is not iterable", iterable_name(&subject))));
                }
                let iter = self.call_value(&method, subject.clone(), Vec::new())?;
                if !iter.is_object() {
                    return Err(JsError::type_error("Result of the Symbol.iterator method is not an object"));
                }
                // Tolerate host code whose `[Symbol.iterator]` hands back an
                // array instead of an iterator.
                if let Some(values) = array_values(&iter) {
                    for item in values {
                        if let Some(c) = self.for_of_step(left, body, env, item, &label)? {
                            return Ok(c);
                        }
                    }
                    return Ok(Completion::Normal);
                }
                let next = self.get_member(iter.clone(), "next")?;
                loop {
                    let step = self.call_value(&next, iter.clone(), Vec::new())?;
                    if !step.is_object() {
                        return Err(JsError::type_error("Iterator result is not an object"));
                    }
                    if self.get_member(step.clone(), "done")?.truthy() {
                        return Ok(Completion::Normal);
                    }
                    let item = self.get_member(step, "value")?;
                    match self.for_of_step(left, body, env, item, &label) {
                        Ok(None) => {}
                        Ok(Some(c)) => {
                            self.close_iterator(&iter)?;
                            return Ok(c);
                        }
                        Err(e) => {
                            // The throw wins over anything `return()` does.
                            let _ = self.close_iterator(&iter);
                            return Err(e);
                        }
                    }
                }
            }
        }
    }

    /// The `with` object that binds `name`, when one does before any
    /// declared binding of that name between here and it.
    pub(crate) fn with_object_for(&self, env: &EnvRef, name: &str) -> Option<ObjRef> {
        let mut cur = Some(env.clone());
        let mut depth = 0;
        while let Some(e) = cur {
            let b = e.borrow();
            if !b.has_with {
                return None;
            }
            if b.vars.contains_key(name) {
                return None;
            }
            if let Some(o) = &b.with_object {
                if has_property(o, name) {
                    return Some(o.clone());
                }
            }
            cur = b.parent.clone();
            depth += 1;
            if depth > 500 {
                break;
            }
        }
        None
    }

    /// IteratorClose: calls `iterator.return()` when it has one.
    pub fn close_iterator(&mut self, iter: &Value) -> Result<(), JsError> {
        let ret = self.get_member(iter.clone(), "return")?;
        if ret.is_callable() {
            self.call_value(&ret, iter.clone(), Vec::new())?;
        }
        Ok(())
    }

    /// The values an array pattern binds: `count` of them, or all of them
    /// with a rest element. A generic iterator is pulled only that far and
    /// then closed, so `const [first] = infiniteGenerator()` terminates.
    fn destructure_values(&mut self, value: &Value, count: usize, rest: bool) -> Result<Vec<Value>, JsError> {
        let builtin = match value {
            Value::String(_) => true,
            Value::Object(o) => matches!(
                o.borrow().kind,
                ObjKind::Array(_) | ObjKind::TypedArray(_) | ObjKind::Set(_) | ObjKind::Map(_) | ObjKind::Arguments
            ),
            _ => false,
        };
        if builtin {
            return self.iterate(value);
        }
        if value.is_nullish() {
            return Err(JsError::type_error(format!("{} is not iterable", iterable_name(value))));
        }
        let method = self.get_member(value.clone(), "@@symbol:Symbol.iterator")?;
        if !method.is_callable() {
            return Err(JsError::type_error("object is not iterable"));
        }
        let iter = self.call_value(&method, value.clone(), Vec::new())?;
        if let Some(values) = array_values(&iter) {
            return Ok(values);
        }
        let next = self.get_member(iter.clone(), "next")?;
        let mut out = Vec::new();
        while rest || out.len() < count {
            let step = self.call_value(&next, iter.clone(), Vec::new())?;
            if self.get_member(step.clone(), "done")?.truthy() {
                return Ok(out);
            }
            out.push(self.get_member(step, "value")?);
            if out.len() > 10_000_000 {
                return Err(JsError::range_error("iterator produced too many values"));
            }
        }
        self.close_iterator(&iter)?;
        Ok(out)
    }

    fn bind_pattern(&mut self, pat: &Pattern, value: Value, env: &EnvRef, declare: bool) -> Result<(), JsError> {
        if declare {
            return self.bind_declare(pat, value, env, true);
        }
        match pat {
            Pattern::Ident(name) => {
                if !assign_env(env, name, value.clone()) {
                    self.ref_set(&Ref::Env(env.clone(), name.clone()), value)?;
                }
                Ok(())
            }
            Pattern::Default(inner, default) => {
                if value.is_undefined() {
                    let dv = self.eval_expr(default, env)?;
                    self.bind_pattern(inner, dv, env, false)
                } else {
                    self.bind_pattern(inner, value, env, false)
                }
            }
            Pattern::Rest(inner) => self.bind_pattern(inner, value, env, false),
            Pattern::Array { items, rest } => {
                let values = self.destructure_values(&value, items.len(), rest.is_some())?;
                for (i, item) in items.iter().enumerate() {
                    if let Some(p) = item {
                        let v = values.get(i).cloned().unwrap_or(Value::Undefined);
                        self.bind_pattern(p, v, env, false)?;
                    }
                }
                if let Some(r) = rest {
                    let remaining: Vec<Value> = values.iter().skip(items.len()).cloned().collect();
                    let arr = self.array_from(remaining);
                    self.bind_pattern(r, arr, env, false)?;
                }
                Ok(())
            }
            Pattern::Object { props, rest } => {
                let mut used = Vec::new();
                for (key, p, _) in props {
                    let key_s = match key {
                        PropKey::Static(s) => s.clone(),
                        PropKey::Computed(e) => {
                            let v = self.eval_expr(e, env)?;
                            self.to_property_key(&v)?
                        }
                    };
                    used.push(key_s.clone());
                    let v = self.get_member(value.clone(), &key_s)?;
                    if let Some(p) = p {
                        self.bind_pattern(p, v, env, false)?;
                    }
                }
                if let Some(r) = rest {
                    let obj = new_object(Some(self.intrinsics.object_proto.clone()));
                    if let Some(src) = value.as_object() {
                        for (k, v) in own_key_values(src) {
                            if !used.contains(&k) {
                                define(&obj, &k, v);
                            }
                        }
                    }
                    self.bind_pattern(r, Value::Object(obj), env, false)?;
                }
                Ok(())
            }
        }
    }

    /// A destructuring target may carry a default (`{a: b = 1}`), which the
    /// expression parser represents as an assignment. Apply the default only
    /// when the source value is undefined, then assign the resolved value.
    fn assign_pattern_value(&mut self, target: &Expr, value: Value, env: &EnvRef) -> Result<(), JsError> {
        if let Expr::Assign(AssignOp::Assign, actual, default) = target {
            let value = if value.is_undefined() {
                self.eval_expr(default, env)?
            } else {
                value
            };
            self.assign_pattern_expr(actual, value, env)
        } else {
            self.assign_pattern_expr(target, value, env)
        }
    }

    fn assign_pattern_expr(&mut self, target: &Expr, value: Value, env: &EnvRef) -> Result<(), JsError> {
        match target {
            Expr::Array(items) => {
                let has_rest = items.iter().any(|i| matches!(i, Some(Expr::Spread(_))));
                let values = self.destructure_values(&value, items.len(), has_rest)?;
                let mut i = 0;
                for item in items {
                    match item {
                        Some(Expr::Spread(e)) => {
                            let rest = self.array_from(values[i..].to_vec());
                            let r = self.eval_ref(e, env)?;
                            self.ref_set(&r, rest)?;
                            return Ok(());
                        }
                        Some(e) => {
                            let v = values.get(i).cloned().unwrap_or(Value::Undefined);
                            self.assign_pattern_value(e, v, env)?;
                            i += 1;
                        }
                        None => i += 1,
                    }
                }
                Ok(())
            }
            Expr::Object(props) => {
                let mut used = Vec::new();
                for p in props {
                    if p.kind == PropKind::Spread {
                        let obj = new_object(Some(self.intrinsics.object_proto.clone()));
                        if let Some(src) = value.as_object() {
                            for (k, v) in self.spread_values(src)? {
                                if !used.contains(&k) {
                                    define(&obj, &k, v);
                                }
                            }
                        }
                        if let Some(e) = &p.value {
                            let r = self.eval_ref(e, env)?;
                            self.ref_set(&r, Value::Object(obj))?;
                        }
                        continue;
                    }
                    let key = match &p.key {
                        PropKey::Static(s) => s.clone(),
                        PropKey::Computed(e) => {
                            let k = self.eval_expr(e, env)?;
                            self.to_property_key(&k)?
                        }
                    };
                    used.push(key.clone());
                    let v = self.get_member(value.clone(), &key)?;
                    if let Some(e) = &p.value {
                        self.assign_pattern_value(e, v, env)?;
                    }
                }
                Ok(())
            }
            _ => {
                let r = self.eval_ref(target, env)?;
                self.ref_set(&r, value)
            }
        }
    }

    // ------------------------------------------------------------------
    // JSON and regex helpers used by builtins
    // ------------------------------------------------------------------

    pub fn json_stringify(&mut self, value: &Value) -> Result<String, JsError> {
        Ok(self.json_stringify_with(value, &Value::Undefined, &Value::Undefined)?.unwrap_or_default())
    }

    /// `JSON.stringify(value, replacer, space)` per spec: a replacer function
    /// or allow-list array, indentation from a number or string, wrapper
    /// objects unboxed, and a TypeError on cycles instead of a stack overflow.
    /// Returns `None` when the result is `undefined`.
    pub fn json_stringify_with(&mut self, value: &Value, replacer: &Value, space: &Value) -> Result<Option<String>, JsError> {
        let mut space = space.clone();
        if let Value::Object(o) = &space {
            let unboxed = match &o.borrow().kind {
                ObjKind::NumberObj(n) => Some(Value::Number(*n)),
                ObjKind::StringObj(s) => Some(Value::string(s.clone())),
                _ => None,
            };
            if let Some(u) = unboxed {
                space = u;
            }
        }
        let gap = match &space {
            Value::Number(n) => " ".repeat(n.clamp(0.0, 10.0) as usize),
            Value::String(s) => s.chars().take(10).collect(),
            _ => String::new(),
        };
        let mut allow: Option<Vec<String>> = None;
        let mut replacer_fn = None;
        if replacer.is_callable() {
            replacer_fn = Some(replacer.clone());
        } else if let Some(items) = array_values(replacer) {
            let mut keys: Vec<String> = Vec::new();
            for item in items {
                let boxed = match &item {
                    Value::Object(o) => matches!(o.borrow().kind, ObjKind::NumberObj(_) | ObjKind::StringObj(_)),
                    _ => false,
                };
                let key = match &item {
                    Value::String(s) => s.to_string(),
                    Value::Number(_) => self.to_string(&item)?,
                    Value::Object(_) if boxed => self.to_string(&item)?,
                    _ => continue,
                };
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
            allow = Some(keys);
        }
        let wrapper = new_object(Some(self.intrinsics.object_proto.clone()));
        define(&wrapper, "", value.clone());
        let mut ctx = JsonCtx { replacer: replacer_fn, allow, gap, indent: String::new(), stack: Vec::new() };
        let mut out = String::new();
        let wrote = self.json_property(&mut ctx, &Value::Object(wrapper), "", value.clone(), &mut out)?;
        Ok(if wrote { Some(out) } else { None })
    }

    /// SerializeJSONProperty. Returns false when the value serializes to
    /// `undefined` (functions, symbols, undefined), so callers skip the key.
    fn json_property(&mut self, ctx: &mut JsonCtx, holder: &Value, key: &str, mut value: Value, out: &mut String) -> Result<bool, JsError> {
        if matches!(value, Value::Object(_) | Value::BigInt(_)) {
            if let Ok(f) = self.get_member(value.clone(), "toJSON") {
                if f.is_callable() {
                    value = self.call_value(&f, value.clone(), vec![Value::string(key)])?;
                }
            }
        }
        if let Some(r) = ctx.replacer.clone() {
            value = self.call_value(&r, holder.clone(), vec![Value::string(key), value])?;
        }
        if let Value::Object(o) = &value {
            let unboxed = match &o.borrow().kind {
                ObjKind::NumberObj(n) => Some(Value::Number(*n)),
                ObjKind::StringObj(s) => Some(Value::string(s.clone())),
                ObjKind::BooleanObj(b) => Some(Value::Bool(*b)),
                _ => None,
            };
            if let Some(u) = unboxed {
                value = match u {
                    Value::Number(_) => Value::Number(self.to_number_value(&value)?),
                    Value::String(_) => Value::string(self.to_string(&value)?),
                    other => other,
                };
            }
        }
        match &value {
            Value::Undefined => return Ok(false),
            Value::Null => out.push_str("null"),
            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Value::Number(n) => {
                if n.is_finite() {
                    out.push_str(&number_to_string(*n));
                } else {
                    out.push_str("null");
                }
            }
            Value::String(s) => {
                if value.is_symbol() {
                    return Ok(false);
                }
                out.push_str(&json_quote(s));
            }
            Value::BigInt(_) => {
                return Err(JsError::type_error("Do not know how to serialize a BigInt"));
            }
            Value::Object(o) => {
                if value.is_callable() {
                    return Ok(false);
                }
                if ctx.stack.iter().any(|x| Rc::ptr_eq(x, o)) {
                    return Err(JsError::type_error("Converting circular structure to JSON"));
                }
                ctx.stack.push(o.clone());
                let stepback = ctx.indent.clone();
                ctx.indent.push_str(&ctx.gap.clone());
                let is_array = matches!(o.borrow().kind, ObjKind::Array(_));
                let result = if is_array {
                    self.json_array(ctx, &value, out)
                } else {
                    self.json_object(ctx, o, &value, out)
                };
                ctx.indent = stepback;
                ctx.stack.pop();
                result?;
            }
        }
        Ok(true)
    }

    fn json_array(&mut self, ctx: &mut JsonCtx, value: &Value, out: &mut String) -> Result<(), JsError> {
        let values = array_values(value).unwrap_or_default();
        if values.is_empty() {
            out.push_str("[]");
            return Ok(());
        }
        out.push('[');
        for (i, v) in values.into_iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            if !ctx.gap.is_empty() {
                out.push('\n');
                out.push_str(&ctx.indent);
            }
            let mut item = String::new();
            if self.json_property(ctx, value, &i.to_string(), v, &mut item)? {
                out.push_str(&item);
            } else {
                out.push_str("null");
            }
        }
        if !ctx.gap.is_empty() {
            out.push('\n');
            out.push_str(&ctx.indent[..ctx.indent.len() - ctx.gap.len()]);
        }
        out.push(']');
        Ok(())
    }

    fn json_object(&mut self, ctx: &mut JsonCtx, o: &ObjRef, value: &Value, out: &mut String) -> Result<(), JsError> {
        let keys = match &ctx.allow {
            Some(list) => list.clone(),
            None => self.enumerable_own_keys(o)?,
        };
        let mut parts: Vec<String> = Vec::new();
        for k in keys {
            let v = self.get_member(value.clone(), &k)?;
            let mut item = String::new();
            if self.json_property(ctx, value, &k, v, &mut item)? {
                let sep = if ctx.gap.is_empty() { ":" } else { ": " };
                parts.push(format!("{}{}{}", json_quote(&k), sep, item));
            }
        }
        if parts.is_empty() {
            out.push_str("{}");
        } else if ctx.gap.is_empty() {
            out.push('{');
            out.push_str(&parts.join(","));
            out.push('}');
        } else {
            let outer = &ctx.indent[..ctx.indent.len() - ctx.gap.len()];
            out.push_str("{\n");
            out.push_str(&ctx.indent);
            out.push_str(&parts.join(&format!(",\n{}", ctx.indent)));
            out.push('\n');
            out.push_str(outer);
            out.push('}');
        }
        Ok(())
    }

    pub fn json_parse(&mut self, text: &str) -> Result<Value, JsError> {
        let parsed = json::parse(text).map_err(|e| JsError::syntax_error(format!("invalid JSON: {e}")))?;
        Ok(json_to_value(&parsed, &self.intrinsics))
    }

    /// Applies a `JSON.parse` reviver bottom-up over the parsed value
    /// (spec: InternalizeJSONProperty). The reviver receives the holder as
    /// `this` and `(key, value)`, and a returned `undefined` deletes the key.
    /// Apps use this to revive dates, ids and resolved references.
    pub fn json_revive(&mut self, holder: &ObjRef, key: &str, reviver: &Value) -> Result<Value, JsError> {
        let value = own_prop(holder, key).map(|p| p.value).unwrap_or(Value::Undefined);
        if let Some(obj) = value.as_object() {
            let is_plain = matches!(obj.borrow().kind, ObjKind::Ordinary | ObjKind::Array(_));
            if is_plain {
                let keys: Vec<String> = match &obj.borrow().kind {
                    ObjKind::Array(values) => (0..values.len()).map(|i| i.to_string()).collect(),
                    _ => own_keys(obj),
                };
                for k in keys {
                    let child = self.json_revive(obj, &k, reviver)?;
                    if child.is_undefined() {
                        delete_prop(obj, &k);
                    } else {
                        define_with(obj, &k, child, true, true, true);
                    }
                }
            }
        }
        self.call_value(reviver, Value::Object(holder.clone()), vec![Value::string(key), value])
    }

    /// Own enumerable values with accessors evaluated, matching
    /// CopyDataProperties (`Object.assign`, object spread).
    pub fn spread_values(&mut self, obj: &ObjRef) -> Result<Vec<(String, Value)>, JsError> {
        if obj.borrow().proxy.is_some() {
            return self.enumerable_own_entries(obj);
        }
        let keys = own_keys(obj);
        let mut out = Vec::with_capacity(keys.len());
        for key in keys {
            let value = match own_prop(obj, &key) {
                Some(p) => match p.get.clone() {
                    Some(getter) => {
                        self.call_value(&getter, Value::Object(obj.clone()), Vec::new())?
                    }
                    None => p.value.clone(),
                },
                None => Value::Undefined,
            };
            out.push((key, value));
        }
        Ok(out)
    }

    pub fn regex_for(&mut self, source: &str, flags: &str) -> Result<regress::Regex, JsError> {
        let key = format!("{source}/{flags}");
        if let Some(r) = self.regex_cache.get(&key) {
            return Ok(r.clone());
        }
        for f in flags.chars() {
            if !matches!(f, 'i' | 'm' | 's' | 'u' | 'g' | 'y' | 'd' | 'v') {
                return Err(JsError::syntax_error(format!("invalid regular expression flag '{f}'")));
            }
        }
        let parse_flags: String = flags.chars().filter(|f| matches!(f, 'i' | 'm' | 's' | 'u' | 'v')).collect();
        let re = regress::Regex::with_flags(source, regress::Flags::from(parse_flags.as_str()))
            .map_err(|e| JsError::syntax_error(format!("invalid regular expression: {e}")))?;
        // A page that builds regular expressions from data (a parser, a
        // highlighter) would otherwise grow this map for the life of the tab.
        if self.regex_cache.len() > 512 {
            self.regex_cache.clear();
        }
        self.regex_cache.insert(key, re.clone());
        Ok(re)
    }

    pub fn regexp_parts(&self, value: &Value) -> Option<(String, String)> {
        let obj = value.as_object()?;
        let o = obj.borrow();
        if let ObjKind::RegExp { source, flags, .. } = &o.kind {
            Some((source.clone(), flags.clone()))
        } else {
            None
        }
    }

    pub fn random(&mut self) -> f64 {
        self.rng = self
            .rng
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.rng >> 11) as f64) / ((1u64 << 53) as f64)
    }

    pub fn now_ms(&mut self) -> f64 {
        // Wall time keeps moving during a long synchronous turn, exactly as it
        // does in a browser. Time-budgeted loops (YouTube's scheduler drains
        // work against Date.now()) would otherwise never see the budget expire.
        let wall = self.host.now_ms();
        if self.now > wall {
            self.now
        } else {
            wall
        }
    }

    pub fn add_timer(&mut self, callback: Value, delay: f64, repeat: bool, args: Vec<Value>) -> f64 {
        let id = self.next_timer;
        self.next_timer += 1.0;
        let delay = if delay.is_finite() && delay > 0.0 { delay } else { 0.0 };
        // Deadlines are anchored to the real clock, not to the virtual time an
        // inline await may have advanced to, so scheduled work stays reachable
        // by the event loop.
        let now = self.host.now_ms();
        if std::env::var_os("VEYRA_TRACE_TASKS").is_some()
            && (id < 40.0 || (id as u64) % 500 == 0)
        {
            let frames: Vec<&str> = self.stack.iter().rev().take(5).map(|s| &**s).collect();
            eprintln!("[tasks] add_timer id={id} delay={delay} repeat={repeat} stack={frames:?}");
        }
        self.timers.push(Timer {
            id,
            due: now + delay,
            repeat: if repeat { Some(delay.max(1.0)) } else { None },
            callback,
            args,
        });
        id
    }

    pub fn clear_timer(&mut self, id: f64) {
        self.timers.retain(|t| t.id != id);
    }
}

fn promise_data_of(obj: &ObjRef) -> Option<Rc<RefCell<PromiseData>>> {
    match &obj.borrow().kind {
        ObjKind::Promise(d) => Some(d.clone()),
        _ => None,
    }
}

fn callee_label(e: &Expr) -> String {
    match e {
        Expr::Ident(n) => n.clone(),
        Expr::Member { object, property, computed, .. } => {
            let base = callee_label(object);
            if *computed {
                format!("{base}[{}]", callee_label(property))
            } else if let Expr::String(name) = property.as_ref() {
                format!("{base}.{name}")
            } else {
                base
            }
        }
        Expr::Call { callee, .. } => format!("{}()", callee_label(callee)),
        _ => "expression".into(),
    }
}

fn empty_fn(name: Option<String>) -> FnNode {
    FnNode {
        name,
        // A synthesised body has no source text to print.
        span: None,
        params: Vec::new(),
        body: FnBody::Block(Vec::new()),
        is_arrow: false,
        is_async: false,
        is_generator: false,
        self_bind: false,
        is_method: false,
        line: 0,
    }
}

fn make_native_value(
    name: &str,
    length: usize,
    proto: Option<ObjRef>,
    f: Rc<NativeImpl>,
) -> Value {
    let obj = Rc::new(RefCell::new(Object {
        shape: crate::value::next_shape_id(),
        version: 0,
        proto,
        props: Default::default(),
        kind: ObjKind::Function(Func::Native(Rc::new(NativeFunction {
            name: name.to_string(),
            length,
            f,
        }))),
        array_holes: None,
        extensible: true,
        proxy: None,
    }));
    Value::Object(obj)
}

pub(crate) fn assign_to_bin(op: AssignOp) -> Option<BinOp> {
    Some(match op {
        AssignOp::Add => BinOp::Add,
        AssignOp::Sub => BinOp::Sub,
        AssignOp::Mul => BinOp::Mul,
        AssignOp::Div => BinOp::Div,
        AssignOp::Mod => BinOp::Mod,
        AssignOp::Exp => BinOp::Exp,
        AssignOp::BitAnd => BinOp::BitAnd,
        AssignOp::BitOr => BinOp::BitOr,
        AssignOp::BitXor => BinOp::BitXor,
        AssignOp::Shl => BinOp::Shl,
        AssignOp::Shr => BinOp::Shr,
        AssignOp::UShr => BinOp::UShr,
        _ => return None,
    })
}

fn json_quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn json_to_value(v: &json::Json, intr: &Intrinsics) -> Value {
    match v {
        json::Json::Null => Value::Null,
        json::Json::Bool(b) => Value::Bool(*b),
        json::Json::Num(n) => Value::Number(*n),
        json::Json::Str(s) => Value::string(s.clone()),
        json::Json::Arr(items) => {
            let values = items.iter().map(|v| json_to_value(v, intr)).collect();
            Value::Object(new_array(values, intr.array_proto.clone()))
        }
        json::Json::Obj(map) => {
            let obj = new_object(Some(intr.object_proto.clone()));
            for (k, v) in map {
                define(&obj, k, json_to_value(v, intr));
            }
            Value::Object(obj)
        }
    }
}

fn format_date(ms: f64) -> String {
    if !ms.is_finite() {
        return "Invalid Date".into();
    }
    let secs = (ms / 1000.0).floor() as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;
    let _ = (y, m, d, hh, mm, ss);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.000Z",
        y,
        m,
        d,
        hh,
        mm,
        ss
    )
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

/// A short source-like description of an expression, used to make runtime
/// errors in minified bundles actionable (`a.b`, `f().c`, `(0, t.default)`).
fn describe_expr(e: &Expr) -> String {
    fn walk(e: &Expr, depth: u8) -> String {
        if depth > 6 {
            return "…".into();
        }
        match e {
            Expr::Ident(name) => name.clone(),
            Expr::This => "this".into(),
            Expr::Member { object, property, computed, .. } => {
                let obj = walk(object, depth + 1);
                if *computed {
                    format!("{obj}[{}]", walk(property, depth + 1))
                } else {
                    // A dotted member keeps its key as a string literal; print
                    // the key, not the quotes, so the message reads
                    // `o.sh is not a constructor` as Chromium does.
                    match property.as_ref() {
                        Expr::String(key) | Expr::Ident(key) => format!("{obj}.{key}"),
                        other => format!("{obj}.{}", walk(other, depth + 1)),
                    }
                }
            }
            Expr::Call { callee, .. } => format!("{}()", walk(callee, depth + 1)),
            Expr::Seq(items) => {
                let parts: Vec<String> = items.iter().map(|i| walk(i, depth + 1)).collect();
                format!("({})", parts.join(","))
            }
            Expr::Logical(_, a, b) => format!("({}||{})", walk(a, depth + 1), walk(b, depth + 1)),
            Expr::Conditional(a, _, _) => walk(a, depth + 1),
            Expr::New { callee, .. } => format!("new {}", walk(callee, depth + 1)),
            // Chromium names an expression it cannot print
            // `(intermediate value)`; a function literal is the common case
            // (`new (function* () {})`).
            Expr::Function(_) => "(intermediate value)".into(),
            _ => "…".into(),
        }
    }
    walk(e, 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::NullHost;

    #[test]
    fn turn_limit_aborts_a_busy_loop() {
        let mut it = Interp::new(Box::new(NullHost::default()));
        it.set_turn_limit_ms(1);
        let err = it.eval_script("while (true) {}").unwrap_err();
        assert!(
            err.message.contains("time limit"),
            "expected the wall-clock cap, got: {}",
            err.message
        );
    }

    /// The step budget belongs to one turn, not to the page: a document that
    /// has already run millions of steps in earlier callbacks must still get
    /// its full allowance for the next one.
    #[test]
    fn begin_turn_restores_the_step_budget() {
        let mut it = Interp::new(Box::new(NullHost::default()));
        it.eval_script("result = 1").unwrap();
        it.steps = it.step_limit + 1;
        it.begin_turn();
        assert_eq!(it.steps, 0);
        it.eval_source("result = 2")
            .unwrap_or_else(|e| panic!("turn failed after budget was spent: {e}"));
        let value = it.get_global("result").and_then(|v| it.to_string(&v).ok());
        assert_eq!(value.as_deref(), Some("2"));
    }

    /// Timer callbacks are separate turns. A batch of timers must not pool
    /// their step counts: GTM drains its queue in many small callbacks, and a
    /// shared budget aborts a perfectly ordinary page.
    #[test]
    fn timer_callbacks_each_get_a_fresh_step_budget() {
        let mut it = Interp::new(Box::new(NullHost::default()));
        it.step_limit = 6_000;
        it.eval_script(
            "var ticks = 0;\n\
             function tick(){ for (var i = 0; i < 800; i++) { ticks++; } }\n\
             setTimeout(tick, 0);\n\
             setTimeout(tick, 0);",
        )
        .expect("timer setup failed");
        it.run_due_timers(0.0)
            .unwrap_or_else(|e| panic!("second timer shared the first's budget: {e}"));
        let value = it.get_global("ticks").and_then(|v| it.to_string(&v).ok());
        assert_eq!(value.as_deref(), Some("1600"));
    }

    /// Promise jobs are separate microtasks. A hydration chain of many small
    /// reactions must not pool its step counts into one turn budget, exactly
    /// like timer callbacks; the wall-clock turn cap still covers the whole
    /// checkpoint because `run_microtasks` does not reset `turn_started`.
    #[test]
    fn microtask_jobs_each_get_a_fresh_step_budget() {
        let mut it = Interp::new(Box::new(NullHost::default()));
        it.step_limit = 6_000;
        it.eval_script(
            "var ticks = 0;\n\
             function tick(){ for (var i = 0; i < 800; i++) { ticks++; } }\n\
             Promise.resolve().then(tick).then(tick);",
        )
        .expect("promise setup failed");
        it.run_microtasks()
            .unwrap_or_else(|e| panic!("second microtask shared the first's budget: {e}"));
        let value = it.get_global("ticks").and_then(|v| it.to_string(&v).ok());
        assert_eq!(value.as_deref(), Some("1600"));
    }

    /// `x = yield* inner()` must receive `inner`'s return value, and the value
    /// sent into `next(value)` must reach the `yield` that suspended. Bundled
    /// page code assigns the result of a delegated generator and immediately
    /// reads a method off it, so losing the value fails the whole pipeline.
    #[test]
    fn yield_star_keeps_the_delegate_return_value() {
        let mut it = Interp::new(Box::new(NullHost::default()));
        it.eval_script(
            "function* inner(){ var got = yield 7; return got + 35; }\n\
             function* outer(){ var r = yield* inner(); return r; }\n\
             var g = outer();\n\
             var first = g.next();\n\
             var second = g.next(7);\n\
             result = first.value + '|' + second.value + '|' + second.done;",
        )
        .expect("generator delegation failed");
        let value = it.get_global("result").and_then(|v| it.to_string(&v).ok());
        assert_eq!(value.as_deref(), Some("7|42|true"));
    }

    /// A generator resumes at the `yield` it stopped at, receives the sent
    /// value there, and runs its `finally` block when it finishes normally.
    #[test]
    fn generators_resume_with_values_in_loops() {
        let mut it = Interp::new(Box::new(NullHost::default()));
        it.eval_script(
            "var cleanup = 'no';\n\
             function* g(){ var sum = 0;\n\
               try { for (var i = 0; i < 3; i++) { sum += yield i; } }\n\
               finally { cleanup = 'ran'; }\n\
               return sum; }\n\
             var g1 = g();\n\
             var seen = [g1.next().value, g1.next(10).value, g1.next(20).value];\n\
             var last = g1.next(0);\n\
             result = seen.join(',') + '|' + last.value + '|' + last.done + '|' + cleanup;",
        )
        .expect("generator loop failed");
        let value = it.get_global("result").and_then(|v| it.to_string(&v).ok());
        assert_eq!(value.as_deref(), Some("0,1,2|30|true|ran"));
    }

    /// `throw()` raises at the suspended yield, so a surrounding `catch` can
    /// handle it, and `return()` finishes the generator with its argument.
    #[test]
    fn generators_accept_throw_and_return_completions() {
        let mut it = Interp::new(Box::new(NullHost::default()));
        it.eval_script(
            "function* g(){ try { yield 1; } catch (e) { yield 'caught:' + e; } }\n\
             function* h(){ try { yield 1; } finally { cleanup = 'ran'; } }\n\
             var a = g(); a.next(); var thrown = a.throw('boom');\n\
             var b = h(); b.next(); var ret = b.return(9);\n\
             result = thrown.value + '|' + ret.value + '|' + ret.done + '|' + cleanup;",
        )
        .expect("generator completion failed");
        let value = it.get_global("result").and_then(|v| it.to_string(&v).ok());
        assert_eq!(value.as_deref(), Some("caught:boom|9|true|ran"));
    }
}

/// How "x is not iterable" names a value.
fn iterable_name(v: &Value) -> &'static str {
    match v {
        Value::Undefined => "undefined",
        Value::Null => "null",
        Value::Number(_) => "number",
        Value::Bool(_) => "boolean",
        Value::BigInt(_) => "bigint",
        Value::String(_) => "string",
        Value::Object(_) => "object",
    }
}

/// Walks the live object/environment graph so `shutdown` can detach every
/// node, not just the roots.
struct Walk<'a> {
    objects: &'a mut Vec<ObjRef>,
    envs: &'a mut Vec<EnvRef>,
    seen_objects: &'a mut HashSet<usize>,
    seen_envs: &'a mut HashSet<usize>,
    seen_promises: &'a mut HashSet<usize>,
    seen_generators: &'a mut HashSet<usize>,
}

impl<'a> Walk<'a> {
    fn object(&mut self, obj: &ObjRef) {
        let key = Rc::as_ptr(obj) as *const () as usize;
        if !self.seen_objects.insert(key) {
            return;
        }
        self.objects.push(obj.clone());
        let o = obj.borrow();
        if let Some(proto) = &o.proto {
            self.object(proto);
        }
        if let Some((target, handler)) = &o.proxy {
            self.object(target);
            self.object(handler);
        }
        for prop in o.props.values() {
            self.value(&prop.value);
            if let Some(v) = &prop.get {
                self.value(v);
            }
            if let Some(v) = &prop.set {
                self.value(v);
            }
        }
        match &o.kind {
            ObjKind::Array(items) => {
                for v in items {
                    self.value(v);
                }
            }
            ObjKind::Map(entries) => {
                for (k, v) in entries {
                    self.value(k);
                    self.value(v);
                }
            }
            ObjKind::Set(items) => {
                for v in items {
                    self.value(v);
                }
            }
            ObjKind::Function(Func::User(f)) => self.function(f),
            ObjKind::Promise(data) => self.promise(data),
            ObjKind::Generator(gen) => self.generator(gen),
            ObjKind::TypedArray(view) | ObjKind::DataView(view) => self.object(&view.buffer),
            _ => {}
        }
    }

    fn value(&mut self, v: &Value) {
        if let Value::Object(o) = v {
            self.object(o);
        }
    }

    fn env(&mut self, env: &EnvRef) {
        let key = Rc::as_ptr(env) as *const () as usize;
        if !self.seen_envs.insert(key) {
            return;
        }
        self.envs.push(env.clone());
        let e = env.borrow();
        for binding in e.vars.values() {
            self.value(&binding.value);
        }
        self.value(&e.this);
        if let Some(o) = &e.global {
            self.object(o);
        }
        if let Some(o) = &e.home {
            self.object(o);
        }
        if let Some(o) = &e.with_object {
            self.object(o);
        }
        if let Some(parent) = &e.parent {
            self.env(parent);
        }
    }

    fn function(&mut self, f: &Rc<UserFunction>) {
        self.env(&f.closure);
        if let Some(home) = &f.home {
            self.object(home);
        }
        if let Some(v) = &f.parent_ctor {
            self.value(v);
        }
        if let Some(proto) = &f.super_proto {
            self.object(proto);
        }
    }

    fn promise(&mut self, data: &Rc<RefCell<PromiseData>>) {
        let key = Rc::as_ptr(data) as *const () as usize;
        if !self.seen_promises.insert(key) {
            return;
        }
        let data = data.borrow();
        self.value(&data.value);
        for reaction in &data.reactions {
            if let Some(v) = &reaction.on_fulfilled {
                self.value(v);
            }
            if let Some(v) = &reaction.on_rejected {
                self.value(v);
            }
            self.promise(&reaction.result);
        }
    }

    fn generator(&mut self, gen: &Rc<RefCell<GenState>>) {
        let key = Rc::as_ptr(gen) as *const () as usize;
        if !self.seen_generators.insert(key) {
            return;
        }
        let gen = gen.borrow();
        self.function(&gen.func);
        self.value(&gen.this);
        self.value(&gen.self_value);
        for v in &gen.args {
            self.value(v);
        }
        if let Some(env) = &gen.env {
            self.env(env);
        }
        for v in gen.sent.values() {
            self.value(v);
        }
        for v in gen.loops.iter().flatten() {
            self.value(v);
        }
        for env in gen.envs.iter().flatten() {
            self.env(env);
        }
        self.value(&gen.result);
        if let Some((_, v)) = &gen.delivery {
            self.value(v);
        }
    }
}

fn graph_object(
    obj: &ObjRef,
    objects: &mut Vec<ObjRef>,
    envs: &mut Vec<EnvRef>,
    seen_objects: &mut HashSet<usize>,
    seen_envs: &mut HashSet<usize>,
    seen_promises: &mut HashSet<usize>,
    seen_generators: &mut HashSet<usize>,
) {
    Walk { objects, envs, seen_objects, seen_envs, seen_promises, seen_generators }.object(obj);
}

fn graph_value(
    value: &Value,
    objects: &mut Vec<ObjRef>,
    envs: &mut Vec<EnvRef>,
    seen_objects: &mut HashSet<usize>,
    seen_envs: &mut HashSet<usize>,
    seen_promises: &mut HashSet<usize>,
    seen_generators: &mut HashSet<usize>,
) {
    Walk { objects, envs, seen_objects, seen_envs, seen_promises, seen_generators }.value(value);
}

fn graph_env(
    env: &EnvRef,
    objects: &mut Vec<ObjRef>,
    envs: &mut Vec<EnvRef>,
    seen_objects: &mut HashSet<usize>,
    seen_envs: &mut HashSet<usize>,
    seen_promises: &mut HashSet<usize>,
    seen_generators: &mut HashSet<usize>,
) {
    Walk { objects, envs, seen_objects, seen_envs, seen_promises, seen_generators }.env(env);
}

fn graph_function_rc(
    f: &Rc<UserFunction>,
    objects: &mut Vec<ObjRef>,
    envs: &mut Vec<EnvRef>,
    seen_objects: &mut HashSet<usize>,
    seen_envs: &mut HashSet<usize>,
    seen_promises: &mut HashSet<usize>,
    seen_generators: &mut HashSet<usize>,
) {
    Walk { objects, envs, seen_objects, seen_envs, seen_promises, seen_generators }.function(f);
}

fn graph_generator(
    gen: &Rc<RefCell<GenState>>,
    objects: &mut Vec<ObjRef>,
    envs: &mut Vec<EnvRef>,
    seen_objects: &mut HashSet<usize>,
    seen_envs: &mut HashSet<usize>,
    seen_promises: &mut HashSet<usize>,
    seen_generators: &mut HashSet<usize>,
) {
    Walk { objects, envs, seen_objects, seen_envs, seen_promises, seen_generators }.generator(gen);
}

/// State for one `JSON.stringify` call.
struct JsonCtx {
    replacer: Option<Value>,
    allow: Option<Vec<String>>,
    gap: String,
    indent: String,
    stack: Vec<ObjRef>,
}
