//! Temporary tracing for runaway recursion.
//!
//! `VEYRA_TRACE_RECURSION=1` makes every JavaScript function body print one
//! line when it is entered (depth, name, current source line, argument count
//! and the first argument), for the first `LIMIT` frames of the outermost
//! call. That is enough to see the shape of a cycle that overflows the stack
//! without a debugger: which function re-enters which, and how many frames one
//! round takes.
//!
//! Off by default; when off this costs one atomic load per call.

use crate::ast::FnNode;
use crate::value::Value;
use std::cell::Cell;

/// How many frames to print once the trace starts, and how deep to be before
/// it starts. A page runs dozens of shallow calls during load, so printing
/// from the first frame only shows setup; the cycle lives near the bottom.
/// `VEYRA_TRACE_FROM` overrides the starting depth.
const LIMIT: u32 = 80;
const DEFAULT_FROM: u32 = 120;

fn limit() -> u32 {
    static LIMIT_OVERRIDE: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *LIMIT_OVERRIDE.get_or_init(|| {
        std::env::var("VEYRA_TRACE_LIMIT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(LIMIT)
    })
}

/// Depth of the frame being entered, so native tracing can start at the same
/// place the body trace does.
pub fn depth() -> u32 {
    DEPTH.with(|d| d.get())
}

/// Prints one native call with every argument, from `VEYRA_TRACE_FROM` upward.
/// This is how a wrapped builtin (`String.prototype.trim` called with a
/// `"String#trim"` marker) gets named: the arguments say who the caller is.
pub fn native(name: &str, this: &Value, args: &[Value]) {
    if !on() {
        return;
    }
    let depth = depth();
    if depth < from() {
        return;
    }
    let shown: Vec<String> = args.iter().take(6).map(|a| describe(Some(a))).collect();
    eprintln!(
        "[native] {depth:>3} {name} this {} args [{}]{}",
        describe(Some(this)),
        shown.join(", "),
        if args.len() > 6 { format!(", +{} more", args.len() - 6) } else { String::new() }
    );
}

fn from() -> u32 {
    static FROM: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *FROM.get_or_init(|| {
        std::env::var("VEYRA_TRACE_FROM")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(DEFAULT_FROM)
    })
}

thread_local! {
    static DEPTH: Cell<u32> = const { Cell::new(0) };
    static PRINTED: Cell<u32> = const { Cell::new(0) };
}

pub fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("VEYRA_TRACE_RECURSION")
            .map(|v| v != "0" && !v.eq_ignore_ascii_case("false"))
            .unwrap_or(false)
    })
}

/// The first line of a function's own source text, cut to `width` characters.
/// This is the only way to see what a minified frame does: a bundle puts every
/// function on line 1, so a line number alone does not name the code.
pub fn snippet(node: &FnNode, width: usize) -> String {
    let Some(span) = &node.span else { return String::new() };
    let text = span.text();
    let first = text.split('\n').next().unwrap_or(text).trim();
    first.chars().take(width).collect()
}

fn source_snippet(node: &FnNode) -> String {
    let text = snippet(node, 110);
    if text.is_empty() {
        String::new()
    } else {
        format!(" src {text:?}")
    }
}

/// A human name for the function, or `(anonymous)` for a closure.
pub fn fn_name(node: &FnNode) -> String {
    match &node.name {
        Some(n) if !n.is_empty() => n.clone(),
        _ => "(anonymous)".to_string(),
    }
}

/// A short description of one argument, for the trace line.
fn describe(value: Option<&Value>) -> String {
    match value {
        None => "-".to_string(),
        Some(Value::Undefined) => "undefined".to_string(),
        Some(Value::Null) => "null".to_string(),
        Some(Value::Bool(b)) => format!("bool {b}"),
        Some(Value::Number(n)) => format!("number {n}"),
        Some(Value::BigInt(n)) => format!("bigint {n}"),
        Some(Value::String(s)) => {
            let text: String = s.to_string();
            let clipped: String = text.chars().take(24).collect();
            format!("string {clipped:?}")
        }
        Some(Value::Object(_)) => "object".to_string(),
    }
}

/// Call when a function body is about to run. Returns true when the caller
/// must pass it to [`exit`] once the body is done.
pub fn enter(
    node: &FnNode,
    line: u32,
    argc: usize,
    first_arg: Option<&Value>,
    last_native: &str,
) -> bool {
    if !on() {
        return false;
    }
    let depth = DEPTH.with(|d| {
        let v = d.get() + 1;
        d.set(v);
        v
    });
    if depth < from() {
        return true;
    }
    let printed = PRINTED.with(|p| p.get());
    let cap = limit();
    if printed < cap {
        PRINTED.with(|p| p.set(printed + 1));
        eprintln!(
            "[trace] {depth:>3} {} line {line} args {argc} first {} after {}{}",
            fn_name(node),
            describe(first_arg),
            if last_native.is_empty() { "-" } else { last_native },
            source_snippet(node)
        );
    } else if printed == cap {
        PRINTED.with(|p| p.set(printed + 1));
        eprintln!("[trace] ... frames beyond {cap} not printed ...");
    }
    true
}

/// Call when the body has finished, successfully or not.
pub fn exit() {
    let depth = DEPTH.with(|d| {
        let v = d.get().saturating_sub(1);
        d.set(v);
        v
    });
    if depth == 0 {
        PRINTED.with(|p| p.set(0));
    }
}
