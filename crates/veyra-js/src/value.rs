//! JavaScript values, objects, functions, environments and errors.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use indexmap::IndexMap;

use crate::fasthash::{FastBuildHasher, FastMap};
use std::fmt;
use std::rc::Rc;

use crate::ast::{ClassNode, Expr, FnNode, Pattern};
use crate::runtime::Interp;

pub type ObjRef = Rc<RefCell<Object>>;
pub type EnvRef = Rc<RefCell<Env>>;
pub type NativeImpl = dyn Fn(&mut Interp, Value, Vec<Value>) -> Result<Value, JsError>;

/// Weak registry of the objects and environments one interpreter allocated.
///
/// `Rc` alone cannot free a cycle, and a page's heap is full of them: every
/// function points at a prototype whose `constructor` points back, and a
/// closure environment can point at functions that close over it. Objects
/// still reachable at shutdown are detached by walking the roots; this
/// registry also catches the cycles that became unreachable while the page
/// ran (a temporary closure, a discarded object literal), which kept parsed
/// scripts alive after their page was gone.
pub struct ObjectRegistry {
    objects: RefCell<Vec<std::rc::Weak<RefCell<Object>>>>,
    envs: RefCell<Vec<std::rc::Weak<RefCell<Env>>>>,
    /// Lengths at which the lists are next compacted.
    objects_limit: std::cell::Cell<usize>,
    envs_limit: std::cell::Cell<usize>,
}

/// Smallest compaction limit for the registry lists.
const COMPACT_MIN: usize = 131_072;

impl ObjectRegistry {
    pub fn new() -> Rc<ObjectRegistry> {
        Rc::new(ObjectRegistry {
            objects: RefCell::new(Vec::new()),
            envs: RefCell::new(Vec::new()),
            objects_limit: std::cell::Cell::new(COMPACT_MIN),
            envs_limit: std::cell::Cell::new(COMPACT_MIN),
        })
    }

    fn register_object(&self, object: &ObjRef) {
        let mut objects = self.objects.borrow_mut();
        // Periodically drop the entries whose object has already died, so a
        // long-lived page pays for live objects, not every object it ever
        // allocated.
        // The limit doubles past the live count, so compaction stays
        // amortised O(1); a fixed limit rescanned the whole list on every
        // allocation once a page held more live objects than it (usa.gov
        // stalled for minutes).
        if objects.len() >= self.objects_limit.get() {
            objects.retain(|w| w.strong_count() > 0);
            self.objects_limit.set((objects.len() * 2).max(COMPACT_MIN));
        }
        objects.push(Rc::downgrade(object));
    }

    fn register_env(&self, env: &EnvRef) {
        let mut envs = self.envs.borrow_mut();
        if envs.len() >= self.envs_limit.get() {
            envs.retain(|w| w.strong_count() > 0);
            self.envs_limit.set((envs.len() * 2).max(COMPACT_MIN));
        }
        envs.push(Rc::downgrade(env));
    }

    /// Detaches everything still alive in the registry. At shutdown that is
    /// exactly the unreachable cyclic garbage: anything reachable has already
    /// been detached by the graph walk.
    pub fn sweep(&self) {
        for weak in self.objects.borrow().iter() {
            if let Some(object) = weak.upgrade() {
                if let Ok(mut object) = object.try_borrow_mut() {
                    object.props.clear();
                    object.proto = None;
                    object.proxy = None;
                    object.array_holes = None;
                    object.kind = ObjKind::Ordinary;
                }
            }
        }
        self.objects.borrow_mut().clear();
        for weak in self.envs.borrow().iter() {
            if let Some(env) = weak.upgrade() {
                if let Ok(mut env) = env.try_borrow_mut() {
                    env.vars.clear();
                    env.parent = None;
                    env.this = Value::Undefined;
                    env.global = None;
                    env.home = None;
                    env.with_object = None;
                }
            }
        }
        self.envs.borrow_mut().clear();
    }
}

thread_local! {
    static CURRENT_REGISTRY: RefCell<Option<Rc<ObjectRegistry>>> = RefCell::new(None);
}

/// Points allocations at one interpreter's registry for its lifetime.
pub struct RegistryGuard {
    previous: Option<Rc<ObjectRegistry>>,
}

impl RegistryGuard {
    pub fn enter(registry: Rc<ObjectRegistry>) -> RegistryGuard {
        let previous = CURRENT_REGISTRY.with(|current| current.replace(Some(registry)));
        RegistryGuard { previous }
    }
}

impl Drop for RegistryGuard {
    fn drop(&mut self) {
        let previous = self.previous.take();
        CURRENT_REGISTRY.with(|current| *current.borrow_mut() = previous);
    }
}

fn register_object(object: &ObjRef) {
    let registry = CURRENT_REGISTRY.with(|current| current.borrow().clone());
    if let Some(registry) = registry {
        registry.register_object(object);
    }
}

fn register_env(env: &EnvRef) {
    let registry = CURRENT_REGISTRY.with(|current| current.borrow().clone());
    if let Some(registry) = registry {
        registry.register_env(env);
    }
}

/// A lone UTF-16 surrogate has no UTF-8 representation, so escaped lone
/// surrogates are stored as Plane 15 private-use scalars. This keeps the code
/// unit intact (`isWellFormed`, `charCodeAt`, `codePointAt`) without turning
/// every JS string into a `Vec<u16>`. Strings containing these scalars are the
/// only ill-formed ones; a valid surrogate pair is combined into its real
/// scalar when a literal is lexed.
pub const LONE_SURROGATE_BASE: u32 = 0xF0000;

pub fn lone_surrogate(unit: u16) -> char {
    char::from_u32(LONE_SURROGATE_BASE + (unit as u32 - 0xD800)).unwrap_or('\u{fffd}')
}

pub fn surrogate_unit(c: char) -> Option<u16> {
    let v = c as u32;
    (LONE_SURROGATE_BASE..LONE_SURROGATE_BASE + 0x800)
        .contains(&v)
        .then(|| (0xD800 + (v - LONE_SURROGATE_BASE)) as u16)
}

pub fn string_is_well_formed(s: &str) -> bool {
    !s.chars().any(|c| surrogate_unit(c).is_some())
}

pub fn string_to_well_formed(s: &str) -> String {
    s.chars()
        .map(|c| if surrogate_unit(c).is_some() { '\u{fffd}' } else { c })
        .collect()
}

/// A JavaScript string value.
///
/// Concatenation builds a rope instead of copying: `s += x` in a loop was
/// quadratic, and usa.gov's analytics script spent over three minutes
/// building one string. A rope is flattened the first time its text is read
/// and then behaves like a flat string; short results are copied directly.
#[derive(Clone)]
pub struct JsStr(Rc<StrNode>);

struct StrNode {
    flat: std::cell::OnceCell<Box<str>>,
    parts: RefCell<Option<(JsStr, JsStr)>>,
    len: usize,
}

impl JsStr {
    /// Results shorter than this are copied instead of linked.
    const ROPE_MIN: usize = 256;

    fn flat(text: Box<str>) -> JsStr {
        let len = text.len();
        let flat = std::cell::OnceCell::new();
        let _ = flat.set(text);
        JsStr(Rc::new(StrNode { flat, parts: RefCell::new(None), len }))
    }

    /// `a + b`, without copying either side when the result is long.
    pub fn concat(a: &JsStr, b: &JsStr) -> JsStr {
        if b.0.len == 0 {
            return a.clone();
        }
        if a.0.len == 0 {
            return b.clone();
        }
        let len = a.0.len + b.0.len;
        if len < Self::ROPE_MIN {
            let mut s = String::with_capacity(len);
            s.push_str(a);
            s.push_str(b);
            return JsStr::flat(s.into_boxed_str());
        }
        JsStr(Rc::new(StrNode {
            flat: std::cell::OnceCell::new(),
            parts: RefCell::new(Some((a.clone(), b.clone()))),
            len,
        }))
    }

    /// Byte length, known without flattening.
    pub fn byte_len(&self) -> usize {
        self.0.len
    }

    pub fn as_str(&self) -> &str {
        self.0.flat.get_or_init(|| {
            // Walk the rope left to right with an explicit stack: a string
            // built one character at a time is a chain as deep as it is long.
            let mut out = String::with_capacity(self.0.len);
            let mut stack: Vec<JsStr> = Vec::new();
            if let Some((a, b)) = self.0.parts.borrow().as_ref() {
                stack.push(b.clone());
                stack.push(a.clone());
            }
            while let Some(node) = stack.pop() {
                if let Some(text) = node.0.flat.get() {
                    out.push_str(text);
                } else if let Some((a, b)) = node.0.parts.borrow().as_ref() {
                    stack.push(b.clone());
                    stack.push(a.clone());
                }
            }
            out.into_boxed_str()
        });
        // The pieces are no longer needed once the text is flat.
        let parts = self.0.parts.borrow_mut().take();
        drop(parts);
        self.0.flat.get().map(|s| &**s).unwrap_or("")
    }
}

impl Drop for StrNode {
    fn drop(&mut self) {
        // Dropping a deep rope recursively would overflow the stack; unlink
        // uniquely owned children iteratively instead.
        let mut stack: Vec<JsStr> = Vec::new();
        if let Some((a, b)) = self.parts.get_mut().take() {
            stack.push(a);
            stack.push(b);
        }
        while let Some(node) = stack.pop() {
            if let Ok(mut inner) = Rc::try_unwrap(node.0) {
                if let Some((a, b)) = inner.parts.get_mut().take() {
                    stack.push(a);
                    stack.push(b);
                }
            }
        }
    }
}

impl std::ops::Deref for JsStr {
    type Target = str;
    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl AsRef<str> for JsStr {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl std::borrow::Borrow<str> for JsStr {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl PartialEq for JsStr {
    fn eq(&self, other: &JsStr) -> bool {
        Rc::ptr_eq(&self.0, &other.0) || (self.0.len == other.0.len && self.as_str() == other.as_str())
    }
}
impl Eq for JsStr {}

impl PartialOrd for JsStr {
    fn partial_cmp(&self, other: &JsStr) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for JsStr {
    fn cmp(&self, other: &JsStr) -> std::cmp::Ordering {
        self.as_str().cmp(other.as_str())
    }
}

impl std::hash::Hash for JsStr {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        self.as_str().hash(h)
    }
}

impl fmt::Debug for JsStr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

impl fmt::Display for JsStr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<String> for JsStr {
    fn from(s: String) -> JsStr {
        JsStr::flat(s.into_boxed_str())
    }
}

impl From<&str> for JsStr {
    fn from(s: &str) -> JsStr {
        JsStr::flat(s.into())
    }
}

impl From<Rc<str>> for JsStr {
    fn from(s: Rc<str>) -> JsStr {
        JsStr::flat((*s).into())
    }
}

impl From<JsStr> for Rc<str> {
    fn from(s: JsStr) -> Rc<str> {
        Rc::from(s.as_str())
    }
}

#[derive(Clone)]
pub enum Value {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    BigInt(i128),
    String(JsStr),
    Object(ObjRef),
}

impl Value {
    pub fn string(s: impl Into<String>) -> Value {
        Value::String(JsStr::from(s.into()))
    }

    pub fn is_undefined(&self) -> bool {
        matches!(self, Value::Undefined)
    }
    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }
    pub fn is_nullish(&self) -> bool {
        matches!(self, Value::Undefined | Value::Null)
    }
    pub fn is_object(&self) -> bool {
        matches!(self, Value::Object(_))
    }
    pub fn as_object(&self) -> Option<&ObjRef> {
        match self {
            Value::Object(o) => Some(o),
            _ => None,
        }
    }
    pub fn is_callable(&self) -> bool {
        match self {
            Value::Object(o) => matches!(o.borrow().kind, ObjKind::Function(_)),
            _ => false,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Number(n) => Some(*n),
            _ => None,
        }
    }
    pub fn as_bigint(&self) -> Option<i128> {
        match self {
            Value::BigInt(n) => Some(*n),
            _ => None,
        }
    }
    pub fn truthy(&self) -> bool {
        match self {
            Value::Undefined | Value::Null => false,
            Value::Bool(b) => *b,
            Value::Number(n) => *n != 0.0 && !n.is_nan(),
            Value::BigInt(n) => *n != 0,
            Value::String(s) => !s.is_empty(),
            Value::Object(_) => true,
        }
    }
    pub fn type_of(&self) -> &'static str {
        match self {
            Value::Undefined => "undefined",
            Value::Null => "object",
            Value::Bool(_) => "boolean",
            Value::Number(_) => "number",
            Value::BigInt(_) => "bigint",
            Value::String(_) => "string",
            Value::Object(o) => match o.borrow().kind {
                ObjKind::Function(_) => "function",
                _ => "object",
            },
        }
    }
    pub fn to_number(&self) -> f64 {
        match self {
            Value::Undefined => f64::NAN,
            Value::Null => 0.0,
            Value::Bool(b) => {
                if *b {
                    1.0
                } else {
                    0.0
                }
            }
            Value::Number(n) => *n,
            Value::BigInt(n) => *n as f64,
            Value::String(s) => string_to_number(s),
            Value::Object(_) => f64::NAN,
        }
    }
    pub fn to_string_primitive(&self) -> String {
        match self {
            Value::Undefined => "undefined".into(),
            Value::Null => "null".into(),
            Value::Bool(b) => b.to_string(),
            Value::Number(n) => number_to_string(*n),
            Value::BigInt(n) => n.to_string(),
            Value::String(s) => s.to_string(),
            Value::Object(_) => "[object Object]".into(),
        }
    }
    pub fn to_i32(&self) -> i32 {
        let n = self.to_number();
        if !n.is_finite() || n == 0.0 {
            return 0;
        }
        let m = n.trunc() as i64 as u64;
        (m & 0xffff_ffff) as u32 as i32
    }
    pub fn to_u32(&self) -> u32 {
        self.to_i32() as u32
    }
    pub fn to_index(&self) -> usize {
        let n = self.to_number();
        if n.is_nan() || n < 0.0 {
            0
        } else if n > 9_007_199_254_740_991.0 {
            usize::MAX
        } else {
            n as usize
        }
    }
    /// Symbols are represented as tagged strings (`@@symbol:…`) so that
    /// property keys, `Symbol.for` identity and well-known symbols work with
    /// the engine's string-keyed property tables. `typeof` must still report
    /// `"symbol"`: React keys its Fragment/Portal handling off that.
    pub fn is_symbol(&self) -> bool {
        matches!(self, Value::String(s) if s.starts_with("@@symbol:"))
    }

    pub fn same_value_zero(&self, other: &Value) -> bool {
        match (self, other) {
            (Value::BigInt(a), Value::BigInt(b)) => a == b,
            (Value::Number(a), Value::Number(b)) => {
                (a.is_nan() && b.is_nan()) || (a == b)
            }
            (Value::String(a), Value::String(b)) => a == b,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Null, Value::Null) => true,
            (Value::Undefined, Value::Undefined) => true,
            (Value::Object(a), Value::Object(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Undefined => write!(f, "undefined"),
            Value::Null => write!(f, "null"),
            Value::Bool(b) => write!(f, "{b}"),
            Value::Number(n) => write!(f, "{n}"),
            Value::BigInt(n) => write!(f, "{n}n"),
            Value::String(s) => write!(f, "{s:?}"),
            Value::Object(o) => {
                let o = o.borrow();
                match &o.kind {
                    ObjKind::Function(fun) => write!(f, "[Function {}]", fun.name()),
                    ObjKind::Array(_) => write!(f, "[Array]"),
                    _ => write!(f, "[Object]"),
                }
            }
        }
    }
}

pub fn strict_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Undefined, Value::Undefined) | (Value::Null, Value::Null) => true,
        (Value::Number(x), Value::Number(y)) => x == y,
        (Value::BigInt(x), Value::BigInt(y)) => x == y,
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Object(x), Value::Object(y)) => Rc::ptr_eq(x, y),
        _ => false,
    }
}

pub fn loose_eq(a: &Value, b: &Value) -> bool {
    if strict_eq(a, b) {
        return true;
    }
    match (a, b) {
        (Value::Null, Value::Undefined) | (Value::Undefined, Value::Null) => true,
        (Value::Number(x), Value::String(s)) => *x == string_to_number(s),
        (Value::String(s), Value::Number(x)) => string_to_number(s) == *x,
        (Value::BigInt(x), Value::Number(y)) | (Value::Number(y), Value::BigInt(x)) => *x as f64 == *y,
        (Value::BigInt(x), Value::String(s)) | (Value::String(s), Value::BigInt(x)) => {
            s.trim().parse::<i128>().map(|v| v == *x).unwrap_or(false)
        }
        (Value::Bool(x), _) => Value::Number(if *x { 1.0 } else { 0.0 }).same_value_zero(a) || {
            let n = Value::Number(if *x { 1.0 } else { 0.0 });
            loose_eq(&n, b)
        },
        (_, Value::Bool(y)) => loose_eq(a, &Value::Number(if *y { 1.0 } else { 0.0 })),
        (Value::Number(x), _) if b.is_object() => *x == b.to_number(),
        (_, Value::Number(y)) if a.is_object() => a.to_number() == *y,
        (Value::String(x), _) if b.is_object() => x.as_ref() == b.to_string_primitive(),
        (_, Value::String(y)) if a.is_object() => a.to_string_primitive() == y.as_ref(),
        _ => false,
    }
}

pub fn number_to_string(n: f64) -> String {
    if n.is_nan() {
        return "NaN".into();
    }
    if n == f64::INFINITY {
        return "Infinity".into();
    }
    if n == f64::NEG_INFINITY {
        return "-Infinity".into();
    }
    if n == 0.0 {
        return "0".into();
    }
    if n.fract() == 0.0 && n.abs() < 1e21 {
        // `as i64` saturates, so 0x8000000000000000 printed as
        // 9223372036854775807. JavaScript prints every integer below 1e21 in
        // full digits.
        return format!("{n:.0}");
    }
    let mut s = format!("{n}");
    if let Some(pos) = s.find('e') {
        let (mantissa, exp) = s.split_at(pos);
        let exp = &exp[1..];
        let exp = exp.strip_prefix('+').unwrap_or(exp);
        s = format!("{mantissa}e{exp}");
    }
    s
}

pub fn string_to_number(s: &str) -> f64 {
    let t = s.trim();
    if t.is_empty() {
        return 0.0;
    }
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        return u128::from_str_radix(hex, 16).map(|v| v as f64).unwrap_or(f64::NAN);
    }
    if let Some(bin) = t.strip_prefix("0b").or_else(|| t.strip_prefix("0B")) {
        return u128::from_str_radix(bin, 2).map(|v| v as f64).unwrap_or(f64::NAN);
    }
    if let Some(oct) = t.strip_prefix("0o").or_else(|| t.strip_prefix("0O")) {
        return u128::from_str_radix(oct, 8).map(|v| v as f64).unwrap_or(f64::NAN);
    }
    match t {
        "Infinity" | "+Infinity" => f64::INFINITY,
        "-Infinity" => f64::NEG_INFINITY,
        _ => t.parse::<f64>().unwrap_or(f64::NAN),
    }
}

#[derive(Clone)]
pub enum Func {
    User(Rc<UserFunction>),
    Native(Rc<NativeFunction>),
}

impl Func {
    pub fn name(&self) -> String {
        match self {
            Func::User(f) => f.node.name.clone().unwrap_or_default(),
            Func::Native(f) => f.name.clone(),
        }
    }
}

pub struct UserFunction {
    pub node: Rc<FnNode>,
    pub source: Option<String>,
    /// `name@line[source]`, formatted once when the closure is created. Every
    /// call pushes this frame, so formatting it per call cost three heap
    /// allocations in the interpreter's hottest path.
    pub frame: Rc<str>,
    pub closure: EnvRef,
    pub home: Option<ObjRef>,
    pub parent_ctor: Option<Value>,
    pub super_proto: Option<ObjRef>,
    pub fields: Vec<(String, Option<Expr>)>,
    pub is_class_ctor: bool,
    pub derived: bool,
    /// Namespace for this function's member-access sites. Offsets are only
    /// unique within the source a function was parsed from, so a global site
    /// id needs this stamp as well.
    pub site_base: u64,
}

pub struct NativeFunction {
    pub name: String,
    pub length: usize,
    pub f: Rc<NativeImpl>,
}

impl fmt::Debug for NativeFunction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "native {}", self.name)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PromiseState {
    Pending,
    Fulfilled,
    Rejected,
}

pub struct PromiseData {
    pub state: PromiseState,
    pub value: Value,
    pub reactions: Vec<PromiseReaction>,
    /// Set when any `then`/`catch` attaches a reaction. Browsers report an
    /// unhandled rejection only at the end of the turn, so a `catch` attached
    /// in the same turn suppresses the report.
    pub handled: bool,
}

pub struct PromiseReaction {
    pub on_fulfilled: Option<Value>,
    pub on_rejected: Option<Value>,
    pub result: Rc<RefCell<PromiseData>>,
}

/// How a suspended generator is resumed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GenStep {
    Next,
    Throw,
    Return,
}

/// The outcome of running a generator body until it suspends or finishes.
pub enum GenOutcome {
    Yielded(Value),
    Done(Value),
}

/// Where a resumed generator must re-enter: `index` is the statement to
/// continue in the sequence being executed, `tail` the path below it.
#[derive(Clone)]
pub struct GenResume {
    pub index: usize,
    pub tail: Vec<usize>,
}

impl GenResume {
    /// The resume record for a container's single child statement.
    pub fn child(&self) -> GenResume {
        GenResume {
            index: self.tail.first().copied().unwrap_or(0),
            tail: self.tail.get(1..).map(|s| s.to_vec()).unwrap_or_default(),
        }
    }
}

/// A `yield*` delegation in progress. Remembering the iterator lets a resumed
/// delegation continue where it stopped instead of starting over.
#[derive(Clone)]
pub enum Delegate {
    Running(Value),
    Done(Value),
}

/// Everything needed to continue a generator after its Rust stack was unwound
/// at a suspension: the closure environment, the statement path into the body,
/// the values already sent into yields of the replayed statement, live loop and
/// delegation iterators, and any throw/return still to be delivered.
pub struct GenState {
    pub func: Rc<UserFunction>,
    pub this: Value,
    pub self_value: Value,
    pub args: Vec<Value>,
    pub env: Option<EnvRef>,
    pub started: bool,
    pub done: bool,
    /// `path[0]` is a statement index in the body; one entry per nested
    /// container (block, branch, loop body, `try`) below it.
    pub path: Vec<usize>,
    /// Values already sent into each yield, so replaying a partially evaluated
    /// statement reproduces the same result instead of suspending again.
    pub sent: HashMap<u32, Value>,
    /// Delegated iterators, keyed by yield site *and* the execution instance
    /// of the statement containing it: the same `yield*` in a loop must start a
    /// fresh delegation on each pass, while a replay of the suspended statement
    /// continues the existing one.
    pub delegates: HashMap<(u32, u64), Delegate>,
    /// Counter identifying the current execution of the statement being run.
    pub frame: u64,
    /// Live loop iterators, by loop nesting depth.
    pub loops: Vec<Option<Value>>,
    /// Environments created by containers, by depth.
    pub envs: Vec<Option<EnvRef>>,
    /// Which arm a container took (`if` branch, `try` section), by depth.
    pub branch: Vec<u8>,
    /// Per-depth progress inside resumable statements (`switch` case index,
    /// `var` declarator index), stacked beside `branch`.
    pub stmt_state: Vec<u32>,
    /// The yield id the generator is suspended at.
    pub pending: Option<u32>,
    /// Deepest statement slot recorded by the last suspension.
    pub suspend_depth: usize,
    /// How many times `next`/`throw`/`return` resumed this generator.
    pub steps: u64,
    /// A `throw()`/`return()` waiting to be delivered at `pending`.
    pub delivery: Option<(GenStep, Value)>,
    pub result: Value,
}

pub enum ObjKind {
    Ordinary,
    Generator(Rc<RefCell<GenState>>),
    Array(Vec<Value>),
    Function(Func),
    Error { name: String },
    Date(f64),
    RegExp { source: String, flags: String, last_index: usize },
    Map(Vec<(Value, Value)>),
    Set(Vec<Value>),
    Promise(Rc<RefCell<PromiseData>>),
    Arguments,
    BooleanObj(bool),
    NumberObj(f64),
    StringObj(String),
    /// An `ArrayBuffer`'s bytes, shared with every view over it.
    ArrayBuffer(crate::typed::Bytes),
    TypedArray(Box<crate::typed::View>),
    DataView(Box<crate::typed::View>),
}

pub struct Object {
    pub proto: Option<ObjRef>,
    /// Insertion-ordered so `Object.keys`, `for…in` and `JSON.stringify` follow
    /// JavaScript's own-property ordering instead of hash order. The hasher is
    /// the interpreter's fast one: property reads are the hottest operation a
    /// page's JavaScript performs.
    pub props: IndexMap<String, Prop, FastBuildHasher>,
    pub kind: ObjKind,
    /// For arrays: which indices are holes (present in length but absent as
    /// own properties). Holes are skipped by map/forEach/filter and by
    /// Array.prototype iteration, just as in V8.
    pub array_holes: Option<Vec<bool>>,
    pub extensible: bool,
    /// A JS Proxy: (target, handler). Traps are applied on member access.
    pub proxy: Option<(ObjRef, ObjRef)>,
    /// A fresh identity for every structural change to this object: adding or
    /// deleting a property, changing its attributes, its prototype, kind,
    /// proxy state or extensibility. Inline caches compare it before trusting
    /// a cached property location. Ordinary value writes do not change it,
    /// so writing `this.x` does not throw away the shape of the receiver.
    pub shape: u64,
    /// Bumped on every own-property write. Inline caches that store a property
    /// value compare this, so a cached value can never go stale. It is a plain
    /// per-object counter, not a process-wide id: only equality matters.
    pub version: u64,
}

#[derive(Clone)]
pub struct Prop {
    pub value: Value,
    pub get: Option<Value>,
    pub set: Option<Value>,
    pub writable: bool,
    pub enumerable: bool,
    pub configurable: bool,
}

impl Prop {
    pub fn data(value: Value, enumerable: bool) -> Prop {
        Prop {
            value,
            get: None,
            set: None,
            writable: true,
            enumerable,
            configurable: true,
        }
    }
    pub fn ro(value: Value) -> Prop {
        Prop {
            value,
            get: None,
            set: None,
            writable: false,
            enumerable: false,
            configurable: true,
        }
    }
    pub fn accessor(get: Option<Value>, set: Option<Value>, enumerable: bool) -> Prop {
        Prop {
            value: Value::Undefined,
            get,
            set,
            writable: false,
            enumerable,
            configurable: true,
        }
    }
}

static NEXT_SHAPE: AtomicU64 = AtomicU64::new(1);

/// A new identity for one object's shape or value state. IDs are never reused,
/// including after a realm is torn down, so a cache entry cannot alias a later
/// object or an earlier version of the same object.
#[inline]
pub fn next_shape_id() -> u64 {
    NEXT_SHAPE.fetch_add(1, Ordering::Relaxed)
}

#[inline]
pub fn bump_shape(o: &mut Object) {
    o.shape = next_shape_id();
}

#[inline]
pub fn bump_version(o: &mut Object) {
    // Value writes are the hottest mutation: a global loop counter is updated
    // on every iteration. A per-object counter is enough to invalidate cached
    // values, and it does not need a process-wide atomic or a globally unique
    // id. Wrapping can only alias after 2^64 writes to one object.
    o.version = o.version.wrapping_add(1);
}

pub fn new_object(proto: Option<ObjRef>) -> ObjRef {
    let object = Rc::new(RefCell::new(Object {
        shape: next_shape_id(),
        version: 0,
        proto,
        props: IndexMap::default(),
        kind: ObjKind::Ordinary,
        array_holes: None,
        extensible: true,
        proxy: None,
    }));
    register_object(&object);
    object
}

pub fn new_array(values: Vec<Value>, array_proto: ObjRef) -> ObjRef {
    let object = Rc::new(RefCell::new(Object {
        shape: next_shape_id(),
        version: 0,
        proto: Some(array_proto),
        props: IndexMap::default(),
        kind: ObjKind::Array(values),
        array_holes: None,
        extensible: true,
        proxy: None,
    }));
    register_object(&object);
    object
}

pub fn new_array_with_holes(values: Vec<Value>, holes: Vec<bool>, array_proto: ObjRef) -> ObjRef {
    let obj = new_array(values, array_proto);
    obj.borrow_mut().array_holes = Some(holes);
    obj
}

pub fn new_array_like(values: Vec<Value>, proto: ObjRef) -> ObjRef {
    let mut props = IndexMap::default();
    for (i, v) in values.iter().enumerate() {
        props.insert(i.to_string(), Prop::data(v.clone(), true));
    }
    props.insert("length".into(), Prop::data(Value::Number(values.len() as f64), false));
    let object = Rc::new(RefCell::new(Object {
        shape: next_shape_id(),
        version: 0,
        proto: Some(proto),
        props,
        kind: ObjKind::Arguments,
        array_holes: None,
        extensible: true,
        proxy: None,
    }));
    register_object(&object);
    object
}

pub fn array_values(v: &Value) -> Option<Vec<Value>> {
    match v {
        Value::Object(o) => match &o.borrow().kind {
            ObjKind::Array(values) => Some(values.clone()),
            // Lets the read-only Array.prototype methods (join, indexOf,
            // forEach, reduce, iteration...) serve typed arrays too.
            ObjKind::TypedArray(view) => Some(view.values()),
            _ => None,
        },
        _ => None,
    }
}

pub fn is_array(v: &Value) -> bool {
    matches!(v, Value::Object(o) if matches!(o.borrow().kind, ObjKind::Array(_)))
}

pub fn is_string_object(v: &Value) -> bool {
    matches!(v, Value::Object(o) if matches!(o.borrow().kind, ObjKind::StringObj(_)))
}

pub fn own_prop(obj: &ObjRef, key: &str) -> Option<Prop> {
    own_prop_in(&obj.borrow(), key)
}

/// Own-property lookup on an object the caller has already borrowed, so a
/// prototype walk can read the property, the proxy link and the next prototype
/// from a single borrow per level.
pub fn own_prop_in(o: &Object, key: &str) -> Option<Prop> {
    if let ObjKind::TypedArray(view) = &o.kind {
        if let Some(i) = parse_index(key) {
            return view.get(i).map(|v| Prop::data(v, true));
        }
    }
    if let ObjKind::Array(values) = &o.kind {
        if key == "length" {
            return Some(Prop::data(Value::Number(values.len() as f64), false));
        }
        if let Some(i) = parse_index(key) {
            return values.get(i).cloned().map(|v| Prop::data(v, true));
        }
    }
    if let ObjKind::StringObj(s) = &o.kind {
        if key == "length" {
            return Some(Prop::ro(Value::Number(s.chars().count() as f64)));
        }
        if let Some(i) = parse_index(key) {
            return s.chars().nth(i).map(|c| Prop::data(Value::string(c.to_string()), true));
        }
    }
    // A function answers `length` and `name` from its payload, but a real
    // property wins: `Object.defineProperty(fn, 'name', …)` and the name a
    // computed method gets from its key are ordinary own properties.
    if let ObjKind::Function(_) = &o.kind {
        if let Some(p) = o.props.get(key) {
            return Some(p.clone());
        }
    }
    if let ObjKind::Function(f) = &o.kind {
        if key == "length" {
            return Some(Prop::ro(Value::Number(match f {
                Func::Native(n) => n.length as f64,
                Func::User(u) => u.node.params.len() as f64,
            })));
        }
        if key == "name" {
            return Some(Prop::ro(Value::string(f.name())));
        }
    }
    o.props.get(key).cloned()
}

pub fn find_prop(obj: &ObjRef, key: &str) -> Option<(ObjRef, Prop)> {
    let mut cur = Some(obj.clone());
    let mut depth = 0;
    while let Some(o) = cur {
        if let Some(p) = own_prop(&o, key) {
            return Some((o, p));
        }
        let next = o.borrow().proto.clone();
        cur = next;
        depth += 1;
        if depth > 200 {
            break;
        }
    }
    None
}

pub fn data_prop(obj: &ObjRef, key: &str) -> Option<Value> {
    find_prop(obj, key).and_then(|(_, p)| {
        if p.get.is_none() {
            Some(p.value)
        } else {
            None
        }
    })
}

pub fn has_property(obj: &ObjRef, key: &str) -> bool {
    find_prop(obj, key).is_some()
}

pub fn set_object_proto(obj: &ObjRef, proto: Option<ObjRef>) {
    // A DOM wrapper inherits its node API from a shared object marked
    // `__veyra_dom_api` (the host's equivalent of own properties). A page
    // that swaps the wrapper's prototype (a custom-element polyfill) must
    // not lose that API, so it is copied onto the wrapper first.
    let old = obj.borrow().proto.clone();
    if let Some(old) = old {
        let same = proto.as_ref().is_some_and(|p| Rc::ptr_eq(p, &old));
        if !same && old.borrow().props.contains_key("__veyra_dom_api") {
            // Only copy API members the new prototype chain does not provide.
            // A ShadyDOM ShadyRoot reuses a DocumentFragment node and swaps
            // its prototype to ShadyRoot.prototype: the polyfill's logical
            // appendChild/insertBefore/accessors must win over the node API.
            // Copying every API member as an own property shadowed them.
            let provided = |name: &str| {
                let mut cur = proto.clone();
                while let Some(p) = cur {
                    let prop = p.borrow().props.get(name).cloned();
                    if let Some(prop) = prop {
                        // The engine's forwarding stubs on interface prototypes
                        // dispatch back to the wrapper's own method. They do
                        // not provide an implementation, so keep the node API
                        // method when a polyfill swaps the prototype.
                        let stub = prop
                            .value
                            .as_object()
                            .map(|o| {
                                let o = o.borrow();
                                o.props.contains_key("__veyra_forward")
                                    || o.props.contains_key("__veyra_non_node_event_target")
                            })
                            .unwrap_or(false);
                        if !stub {
                            return true;
                        }
                    }
                    cur = p.borrow().proto.clone();
                }
                false
            };
            let inherited: Vec<(String, Prop)> = old
                .borrow()
                .props
                .iter()
                .filter(|(k, _)| k.as_str() != "__veyra_dom_api")
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let mut o = obj.borrow_mut();
            for (k, v) in inherited {
                if !o.props.contains_key(&k) && !provided(&k) {
                    o.props.insert(k, v);
                }
            }
        }
    }
    let mut o = obj.borrow_mut();
    o.proto = proto;
    bump_shape(&mut o);
}

pub fn set_kind(obj: &ObjRef, kind: ObjKind) {
    let mut o = obj.borrow_mut();
    o.kind = kind;
    bump_shape(&mut o);
}

pub fn prevent_extensions(obj: &ObjRef) {
    let mut o = obj.borrow_mut();
    if o.extensible {
        o.extensible = false;
        bump_shape(&mut o);
    }
}

pub fn define(obj: &ObjRef, key: &str, value: Value) {
    define_with(obj, key, value, true, true, true);
}

pub fn define_with(
    obj: &ObjRef,
    key: &str,
    value: Value,
    writable: bool,
    enumerable: bool,
    configurable: bool,
) {
    let mut o = obj.borrow_mut();
    let Object { kind, array_holes, .. } = &mut *o;
    // Integer-indexed exotic object: an index stores into the buffer (out
    // of range stores are dropped), never into the property map.
    if let ObjKind::TypedArray(view) = kind {
        if let Some(i) = parse_index(key) {
            view.set(i, &value);
            return;
        }
        if key == "length" {
            return;
        }
    }
    if let ObjKind::Array(values) = kind {
        if key == "length" {
            let n = value.to_index();
            if n < values.len() {
                values.truncate(n);
                if let Some(h) = array_holes {
                    h.truncate(n);
                }
            } else {
                while values.len() < n {
                    values.push(Value::Undefined);
                    if let Some(h) = array_holes {
                        h.push(true);
                    }
                }
            }
            return;
        }
        if let Some(i) = parse_index(key) {
            while values.len() <= i {
                values.push(Value::Undefined);
                if let Some(h) = array_holes {
                    h.push(true);
                }
            }
            values[i] = value;
            if let Some(h) = array_holes {
                // Writing an index fills the hole: `Array(n)[0] = x` must be
                // visited by filter/map/forEach, which skip holes.
                while h.len() < values.len() {
                    h.push(true);
                }
                h[i] = false;
            }
            return;
        }
    }
    // Overwriting a plain data property with the same attributes is the
    // common case (`obj.x = v` in a loop): update it in place instead of
    // allocating a new key string and re-inserting it.
    let value = match o.props.get_mut(key) {
        Some(old)
            if old.get.is_none()
                && old.set.is_none()
                && old.writable == writable
                && old.enumerable == enumerable
                && old.configurable == configurable =>
        {
            old.value = value;
            None
        }
        _ => Some(value),
    };
    let Some(value) = value else {
        bump_version(&mut o);
        return;
    };
    let structural = match o.props.get(key) {
        None => true,
        Some(old) => {
            old.get.is_some()
                || old.set.is_some()
                || old.writable != writable
                || old.enumerable != enumerable
                || old.configurable != configurable
        }
    };
    o.props.insert(
        key.to_string(),
        Prop {
            value,
            get: None,
            set: None,
            writable,
            enumerable,
            configurable,
        },
    );
    if structural {
        bump_shape(&mut o);
    }
    bump_version(&mut o);
}

pub fn define_accessor(obj: &ObjRef, key: &str, get: Option<Value>, set: Option<Value>, enumerable: bool) {
    let mut o = obj.borrow_mut();
    o.props.insert(key.to_string(), Prop::accessor(get, set, enumerable));
    bump_shape(&mut o);
    bump_version(&mut o);
}

pub fn delete_prop(obj: &ObjRef, key: &str) -> bool {
    let mut o = obj.borrow_mut();
    let Object { kind, array_holes, .. } = &mut *o;
    if let ObjKind::Array(values) = kind {
        if let Some(i) = parse_index(key) {
            // `delete a[1]` leaves a hole: the length and every other index
            // stay put, unlike `splice`.
            if i < values.len() {
                values[i] = Value::Undefined;
                let holes = array_holes.get_or_insert_with(|| vec![false; values.len()]);
                while holes.len() < values.len() {
                    holes.push(false);
                }
                holes[i] = true;
            }
            return true;
        }
    }
    let removed = o.props.shift_remove(key).is_some();
    if removed {
        bump_shape(&mut o);
        bump_version(&mut o);
    }
    removed
}

pub fn own_keys(obj: &ObjRef) -> Vec<String> {
    let o = obj.borrow();
    let mut keys = Vec::new();
    // A function answers `length` and `name` from its `ObjKind::Function`
    // payload, so they are not in `props`; every own-key listing must still
    // show them, in Chromium's order, or a library that copies properties off
    // a method (`Object.getOwnPropertyNames(fn)`) sees a different function.
    if let ObjKind::Function(_) = &o.kind {
        keys.push("length".to_string());
        keys.push("name".to_string());
    }
    if let ObjKind::Array(values) = &o.kind {
        for i in 0..values.len() {
            keys.push(i.to_string());
        }
    }
    if let ObjKind::StringObj(s) = &o.kind {
        for i in 0..s.chars().count() {
            keys.push(i.to_string());
        }
    }
    // Ordinary objects list array-index keys first, in ascending numeric
    // order, then the remaining string keys in insertion order. Schemas and
    // validators built from object literals rely on this ordering.
    let mut indices: Vec<(usize, String)> = Vec::new();
    let mut others: Vec<String> = Vec::new();
    for (k, p) in &o.props {
        if !p.enumerable || keys.contains(k) {
            continue;
        }
        match parse_index(k) {
            Some(i) => indices.push((i, k.clone())),
            None => others.push(k.clone()),
        }
    }
    indices.sort_by_key(|(i, _)| *i);
    keys.extend(indices.into_iter().map(|(_, k)| k));
    keys.extend(others);
    keys
}

pub fn own_key_values(obj: &ObjRef) -> Vec<(String, Value)> {
    own_keys(obj)
        .into_iter()
        .filter_map(|k| own_prop(obj, &k).map(|p| (k, p.value)))
        .collect()
}

pub fn parse_index(key: &str) -> Option<usize> {
    if key.is_empty() || (key.len() > 1 && key.starts_with('0')) {
        return None;
    }
    if key.chars().all(|c| c.is_ascii_digit()) {
        key.parse().ok()
    } else {
        None
    }
}

pub struct Env {
    pub vars: FastMap<String, Binding>,
    pub parent: Option<EnvRef>,
    pub this: Value,
    pub is_function: bool,
    pub global: Option<ObjRef>,
    pub home: Option<ObjRef>,
    /// The object of a `with` statement: its properties are bindings here.
    pub with_object: Option<ObjRef>,
    /// This scope or an enclosing one is a `with` scope, so identifier
    /// lookups must consult objects (and cannot use the plain fast path).
    pub has_with: bool,
}

#[derive(Clone)]
pub struct Binding {
    pub value: Value,
    pub mutable: bool,
}

impl Env {
    pub fn new(parent: Option<EnvRef>, this: Value, is_function: bool) -> EnvRef {
        let has_with = parent.as_ref().map(|p| p.borrow().has_with).unwrap_or(false);
        let env = Rc::new(RefCell::new(Env {
            vars: FastMap::default(),
            parent,
            this,
            is_function,
            global: None,
            home: None,
            with_object: None,
            has_with,
        }));
        register_env(&env);
        env
    }

    pub fn new_block(parent: EnvRef) -> EnvRef {
        let (this, has_with) = {
            let p = parent.borrow();
            (p.this.clone(), p.has_with)
        };
        let env = Rc::new(RefCell::new(Env {
            vars: FastMap::default(),
            parent: Some(parent),
            this,
            is_function: false,
            global: None,
            home: None,
            with_object: None,
            has_with,
        }));
        register_env(&env);
        env
    }

    /// The scope a `with (object)` body runs in.
    pub fn new_with(parent: EnvRef, object: ObjRef) -> EnvRef {
        let this = parent.borrow().this.clone();
        let env = Rc::new(RefCell::new(Env {
            vars: FastMap::default(),
            parent: Some(parent),
            this,
            is_function: false,
            global: None,
            home: None,
            with_object: Some(object),
            has_with: true,
        }));
        register_env(&env);
        env
    }
}

pub fn lookup(env: &EnvRef, name: &str) -> Option<Value> {
    let mut cur = Some(env.clone());
    let mut depth = 0;
    while let Some(e) = cur {
        // One borrow per scope: reading the binding and the parent through the
        // same borrow halves the RefCell traffic on the interpreter's hottest
        // path (`t += i` looks up two identifiers per iteration).
        let next = {
            let borrowed = e.borrow();
            if let Some(b) = borrowed.vars.get(name) {
                return Some(b.value.clone());
            }
            borrowed.parent.clone()
        };
        cur = next;
        depth += 1;
        if depth > 500 {
            break;
        }
    }
    None
}

pub fn env_this(env: &EnvRef) -> Value {
    let mut cur = Some(env.clone());
    while let Some(e) = cur {
        let borrowed = e.borrow();
        if borrowed.is_function {
            return borrowed.this.clone();
        }
        cur = borrowed.parent.clone();
    }
    Value::Undefined
}

/// Declares a binding in the nearest function/global scope (for `var`).
pub fn declare_var(env: &EnvRef, name: &str, value: Value) {
    let mut cur = Some(env.clone());
    while let Some(e) = cur {
        let is_fn = {
            let b = e.borrow();
            b.is_function || b.global.is_some()
        };
        if is_fn {
            let mut b = e.borrow_mut();
            b.vars.entry(name.to_string()).or_insert(Binding { value: value.clone(), mutable: true });
            if let Some(g) = &b.global {
                let mut gb = g.borrow_mut();
                gb.props.insert(name.to_string(), Prop::data(value, true));
                bump_shape(&mut gb);
                bump_version(&mut gb);
            }
            return;
        }
        let parent = e.borrow().parent.clone();
        cur = parent;
    }
}

pub fn declare_lexical(env: &EnvRef, name: &str, value: Value, mutable: bool) {
    env.borrow_mut().vars.insert(name.to_string(), Binding { value, mutable });
}

pub fn assign_env(env: &EnvRef, name: &str, value: Value) -> bool {
    let mut cur = Some(env.clone());
    while let Some(e) = cur {
        let mut b = e.borrow_mut();
        if let Some(binding) = b.vars.get_mut(name) {
            if binding.mutable {
                binding.value = value.clone();
                if let Some(g) = &b.global {
                    let mut gb = g.borrow_mut();
                    if let Some(p) = gb.props.get_mut(name) {
                        // The global object is deliberately not an inline-cache
                        // receiver (it changes too often), so this hot path can
                        // skip the version bump that other objects need.
                        p.value = value;
                    }
                }
            }
            return true;
        }
        // Assignment to an undeclared name becomes a global property.
        if let Some(g) = b.global.clone() {
            {
                let mut gb = g.borrow_mut();
                gb.props.insert(name.to_string(), Prop::data(value.clone(), true));
                bump_shape(&mut gb);
                bump_version(&mut gb);
            }
            b.vars.insert(name.to_string(), Binding { value, mutable: true });
            return true;
        }
        let parent = b.parent.clone();
        cur = parent.map(|p| p);
    }
    false
}

#[derive(Debug, Clone)]
pub struct JsError {
    pub kind: &'static str,
    pub message: String,
    pub value: Option<Value>,
    pub stack: Vec<String>,
    /// Source line where the error was first raised.
    pub line: u32,
}

impl JsError {
    pub fn type_error(msg: impl Into<String>) -> JsError {
        let message = msg.into();
        JsError { kind: "TypeError", message, value: None, stack: Vec::new(), line: 0 }
    }
    pub fn range_error(msg: impl Into<String>) -> JsError {
        let message = msg.into();
        JsError { kind: "RangeError", message, value: None, stack: Vec::new(), line: 0 }
    }
    pub fn reference_error(msg: impl Into<String>) -> JsError {
        let message = msg.into();
        JsError { kind: "ReferenceError", message, value: None, stack: Vec::new(), line: 0 }
    }
    pub fn syntax_error(msg: impl Into<String>) -> JsError {
        let message = msg.into();
        JsError { kind: "SyntaxError", message, value: None, stack: Vec::new(), line: 0 }
    }
    pub fn throw(value: Value) -> JsError {
        JsError { kind: "throw", message: "uncaught exception".into(), value: Some(value), stack: Vec::new(), line: 0 }
    }
    pub fn display(&self) -> String {
        if self.kind == "throw" {
            let base = match &self.value {
                Some(v) => format!("Uncaught {}", thrown_to_string(v)),
                None => "Uncaught exception".into(),
            };
            if self.line > 0 {
                format!("{base} [line {}]", self.line)
            } else {
                base
            }
        } else if self.message.is_empty() {
            self.kind.to_string()
        } else {
            let base = format!("{}: {}", self.kind, self.message);
            if self.line > 0 {
                format!("{base} [line {}]", self.line)
            } else {
                base
            }
        }
    }
}

/// Render a thrown value the way a console does: strings as-is, error objects
/// as `Name: message`, everything else with its debug form.
fn thrown_to_string(v: &Value) -> String {
    if let Value::String(s) = v {
        return s.to_string();
    }
    if let Some(o) = v.as_object() {
        let o = o.borrow();
        let text = |key: &str| match o.props.get(key).map(|p| &p.value) {
            Some(Value::String(s)) => Some(s.clone()),
            _ => None,
        };
        if let Some(message) = text("message") {
            let name = text("name").unwrap_or_else(|| "Error".into());
            return format!("{name}: {message}");
        }
    }
    format!("{v:?}")
}

impl fmt::Display for JsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.display())
    }
}

/// A class constructor's static class record, used while evaluating classes.
pub struct ClassRecord {
    pub node: Rc<ClassNode>,
    pub closure: EnvRef,
    pub prototype: ObjRef,
    pub ctor: Option<Rc<UserFunction>>,
}

pub fn pattern_names(pat: &Pattern, out: &mut Vec<String>) {
    match pat {
        Pattern::Ident(n) => out.push(n.clone()),
        Pattern::Array { items, rest } => {
            for i in items.iter().flatten() {
                pattern_names(i, out);
            }
            if let Some(r) = rest {
                pattern_names(r, out);
            }
        }
        Pattern::Object { props, rest } => {
            for (_, p, _) in props {
                if let Some(p) = p {
                    pattern_names(p, out);
                }
            }
            if let Some(r) = rest {
                pattern_names(r, out);
            }
        }
        Pattern::Default(p, _) => pattern_names(p, out),
        Pattern::Rest(p) => pattern_names(p, out),
    }
}

pub fn is_constructor_value(v: &Value) -> bool {
    match v {
        Value::Object(o) => match &o.borrow().kind {
            ObjKind::Function(Func::User(_)) => true,
            ObjKind::Function(Func::Native(_)) => true,
            _ => false,
        },
        _ => false,
    }
}
