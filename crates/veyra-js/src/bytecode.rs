//! A small stack bytecode compiler and VM for the interpreter's hot path.
//!
//! The tree-walker stays the reference implementation and the fallback: a
//! function body or script is compiled only when *every* statement and
//! expression in it is understood here. A single unsupported node (a `try`,
//! a computed key, a `for…of`, an object setter) sends the whole body back to
//! `exec_stmt`/`eval_expr`, so a half-compiled body can never change meaning.
//!
//! The VM reuses the interpreter's own `Env`, `Value`, member access and call
//! machinery. It compiles only the control flow and the arithmetic around
//! them, which is where the tree-walker spends its time: a `for` loop no
//! longer walks an `Expr` tree (and re-dispatches on every node type) eight
//! times per iteration.
//!
//! Instructions address variables and static property keys by index into the
//! chunk's name table, constants by index into its constant table, and jumps
//! by instruction index. Everything is compiled once per function and cached
//! on the interpreter by the function node's address (weakly, so the cache
//! never keeps an AST alive).

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::ast::{
    BinOp, Expr, FnBody, FnNode, Pattern, PropKey, PropKind, Stmt, UnOp, VarKind,
};
use crate::runtime::{assign_to_bin, Interp};
use crate::value::{
    assign_env, declare_lexical, declare_var, find_prop, has_property, lookup, EnvRef, JsError,
    Value,
};

pub(crate) struct Chunk {
    /// Unique id for this compiled chunk, used to give every `Get`/`Set`
    /// instruction its own inline-cache site.
    cache_id: u64,
    ops: Vec<Op>,
    consts: Vec<Value>,
    fns: Vec<Rc<FnNode>>,
    names: Vec<String>,
    /// Function locals that live in the VM's own slot vector instead of the
    /// environment. Empty for scripts and for bodies that need the environment
    /// (closures, `arguments`, `eval`).
    slot_names: Vec<String>,
}

#[derive(Debug)]
enum Op {
    Const(u32),
    Undefined,
    LoadThis,
    Load(u32),
    Store(u32),
    LoadSlot(u32),
    StoreSlot(u32),
    DeclareSlot(u32),
    UpdateSlot(u32, bool, bool),
    TypeOfName(u32),
    DeclareVar(u32),
    DeclareLexical(u32, bool),
    Get(u32),
    Set(u32),
    Call(u16),
    CallMethod(u32, u16),
    Binary(BinOp),
    Unary(UnOp),
    ToString,
    Jump(usize),
    JumpIfFalse(usize),
    JumpIfFalsePeek(usize),
    JumpIfTruePeek(usize),
    Dup,
    Pop,
    Array(u16),
    ObjectStart,
    Closure(u32),
    Update(u32, bool, bool),
    /// `target = target op source`, fused: the compound assignment every
    /// numeric loop is built from otherwise costs four dispatches.
    LoadBinaryStore(u32, u32, BinOp),
    /// `if !(name op const) jump`, fused for the loop test.
    JumpIfNameConstFalse(u32, u32, BinOp, usize),
    Line(u32),
    Return,
}

/// Compile a whole program (the body of `eval_script`). `None` means some
/// node was outside the VM's subset and the caller must tree-walk it.
pub(crate) fn compile_program(stmts: &[Stmt]) -> Option<Rc<Chunk>> {
    let mut c = Compiler::new();
    for (i, stmt) in stmts.iter().enumerate() {
        let keep = i + 1 == stmts.len();
        if c.stmt(stmt, keep).is_err() {
            return None;
        }
    }
    Some(Rc::new(c.finish()))
}

/// Compile a function body. Async and generator functions are never compiled:
/// their bodies suspend, and the tree-walker's replay path is the only thing
/// that understands that.
pub(crate) fn compile_function(node: &Rc<FnNode>) -> Option<Rc<Chunk>> {
    if node.is_async || node.is_generator {
        return None;
    }
    let mut c = Compiler::new();
    c.plan_slots(node);
    match &node.body {
        FnBody::Block(stmts) => {
            for stmt in stmts {
                if c.stmt(stmt, false).is_err() {
                    return None;
                }
            }
        }
        FnBody::Expr(expr) => {
            if c.expr(expr).is_err() {
                return None;
            }
            c.ops.push(Op::Return);
        }
    }
    Some(Rc::new(c.finish()))
}

struct Compiler {
    ops: Vec<Op>,
    consts: Vec<Value>,
    fns: Vec<Rc<FnNode>>,
    names: Vec<String>,
    name_ids: HashMap<String, u32>,
    /// (break jumps, continue jumps) for each enclosing loop.
    loops: Vec<(Vec<usize>, Vec<usize>)>,
    /// Names resolved to VM slots, and their names in slot order.
    slot_ids: HashMap<String, u32>,
    slot_names: Vec<String>,
}

impl Compiler {
    fn new() -> Compiler {
        Compiler {
            ops: Vec::new(),
            consts: Vec::new(),
            fns: Vec::new(),
            names: Vec::new(),
            name_ids: HashMap::new(),
            loops: Vec::new(),
            slot_ids: HashMap::new(),
            slot_names: Vec::new(),
        }
    }

    fn slot(&self, name: &str) -> Option<u32> {
        self.slot_ids.get(name).copied()
    }

    /// Parameters and function-scoped `var` declarations can live in slots.
    /// Anything that could observe the environment (`arguments`, a nested
    /// closure, direct `eval`) rejects the plan, because a slot is not the
    /// binding those features read.
    fn plan_slots(&mut self, node: &FnNode) {
        for param in &node.params {
            let Pattern::Ident(name) = param else {
                return;
            };
            self.add_slot(name);
        }
        let FnBody::Block(stmts) = &node.body else {
            return;
        };
        for stmt in stmts {
            if let Stmt::Var { kind: VarKind::Var, decls } = unwrap_located(stmt) {
                for (pattern, _) in decls {
                    if let Pattern::Ident(name) = pattern {
                        self.add_slot(name);
                    }
                }
            }
        }
    }

    fn add_slot(&mut self, name: &str) {
        if self.slot_ids.contains_key(name) {
            return;
        }
        let id = self.slot_names.len() as u32;
        self.slot_names.push(name.to_string());
        self.slot_ids.insert(name.to_string(), id);
    }

    fn finish(self) -> Chunk {
        static NEXT_CACHE_ID: AtomicU64 = AtomicU64::new(1);
        Chunk {
            cache_id: NEXT_CACHE_ID.fetch_add(1, Ordering::Relaxed),
            ops: self.ops,
            consts: self.consts,
            fns: self.fns,
            names: self.names,
            slot_names: self.slot_names,
        }
    }

    fn name(&mut self, name: &str) -> u32 {
        if let Some(id) = self.name_ids.get(name) {
            return *id;
        }
        let id = self.names.len() as u32;
        self.names.push(name.to_string());
        self.name_ids.insert(name.to_string(), id);
        id
    }

    fn constant(&mut self, value: Value) -> u32 {
        self.consts.push(value);
        (self.consts.len() - 1) as u32
    }

    fn closure(&mut self, node: Rc<FnNode>) -> u32 {
        self.fns.push(node);
        (self.fns.len() - 1) as u32
    }

    fn jump(&mut self, op: Op) -> usize {
        let at = self.ops.len();
        self.ops.push(op);
        at
    }

    fn patch(&mut self, at: usize, target: usize) {
        let target_op = match &self.ops[at] {
            Op::Jump(t)
            | Op::JumpIfFalse(t)
            | Op::JumpIfFalsePeek(t)
            | Op::JumpIfTruePeek(t)
            | Op::JumpIfNameConstFalse(_, _, _, t) => *t,
            other => panic!("patch on a non-jump instruction: {other:?}"),
        };
        debug_assert_eq!(target_op, usize::MAX);
        self.ops[at] = match &self.ops[at] {
            Op::Jump(_) => Op::Jump(target),
            Op::JumpIfFalse(_) => Op::JumpIfFalse(target),
            Op::JumpIfFalsePeek(_) => Op::JumpIfFalsePeek(target),
            Op::JumpIfTruePeek(_) => Op::JumpIfTruePeek(target),
            Op::JumpIfNameConstFalse(a, b, c, _) => Op::JumpIfNameConstFalse(*a, *b, *c, target),
            _ => unreachable!(),
        };
    }

    fn unsupported<T>(&mut self) -> Result<T, ()> {
        Err(())
    }

    // ---- statements ------------------------------------------------------

    /// `name < const` and friends as one instruction: a `for` test otherwise
    /// dispatches load, constant, compare and branch separately on every
    /// iteration.
    fn compare_jump(&mut self, test: &Expr) -> Option<usize> {
        let Expr::Binary(op, left, right) = test else {
            return None;
        };
        if !matches!(
            op,
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne | BinOp::StrictEq | BinOp::StrictNe
        ) {
            return None;
        }
        let Expr::Ident(name) = left.as_ref() else {
            return None;
        };
        let Expr::Number(value) = right.as_ref() else {
            return None;
        };
        let name = self.name(name);
        let constant = self.constant(Value::Number(*value));
        Some(self.jump(Op::JumpIfNameConstFalse(name, constant, *op, usize::MAX)))
    }

    fn stmt(&mut self, stmt: &Stmt, keep: bool) -> Result<(), ()> {
        match stmt {
            Stmt::Located { line, stmt } => {
                self.ops.push(Op::Line(*line));
                self.stmt(stmt, keep)
            }
            Stmt::Empty | Stmt::Debugger => Ok(()),
            Stmt::Expr(expr) => {
                self.expr(expr)?;
                if !keep {
                    self.ops.push(Op::Pop);
                }
                Ok(())
            }
            Stmt::Var { kind, decls } => {
                for (pattern, init) in decls {
                    let Pattern::Ident(name) = pattern else {
                        return self.unsupported();
                    };
                    let id = self.name(name);
                    match init {
                        Some(expr) => {
                            self.expr(expr)?;
                            match kind {
                                VarKind::Var => match self.slot(name) {
                                    Some(slot) => self.ops.push(Op::DeclareSlot(slot)),
                                    None => self.ops.push(Op::DeclareVar(id)),
                                },
                                VarKind::Let => self.ops.push(Op::DeclareLexical(id, true)),
                                VarKind::Const => self.ops.push(Op::DeclareLexical(id, false)),
                            }
                        }
                        // `var x;` was declared by hoisting; nothing to do.
                        None if matches!(kind, VarKind::Var) => {}
                        None => {
                            self.ops.push(Op::Undefined);
                            match kind {
                                VarKind::Let => self.ops.push(Op::DeclareLexical(id, true)),
                                _ => self.ops.push(Op::DeclareLexical(id, false)),
                            }
                        }
                    }
                }
                Ok(())
            }
            Stmt::Block(body) => {
                // A block that declares something needs its own environment,
                // which the VM does not manage; leave the whole body to the
                // tree-walker instead of changing scope rules.
                if Interp::block_needs_scope(body) {
                    return self.unsupported();
                }
                for stmt in body {
                    self.stmt(stmt, false)?;
                }
                Ok(())
            }
            Stmt::If { test, cons, alt } => {
                self.expr(test)?;
                let else_jump = self.jump(Op::JumpIfFalse(usize::MAX));
                self.stmt(cons, false)?;
                match alt {
                    Some(alt) => {
                        let end_jump = self.jump(Op::Jump(usize::MAX));
                        let here = self.ops.len();
                        self.patch(else_jump, here);
                        self.stmt(alt, false)?;
                        let end = self.ops.len();
                        self.patch(end_jump, end);
                    }
                    None => {
                        let end = self.ops.len();
                        self.patch(else_jump, end);
                    }
                }
                Ok(())
            }
            Stmt::While { test, body } => {
                let start = self.ops.len();
                self.expr(test)?;
                let exit = self.jump(Op::JumpIfFalse(usize::MAX));
                self.loops.push((Vec::new(), Vec::new()));
                self.stmt(body, false)?;
                let (breaks, continues) = self.loops.pop().expect("loop stack");
                let here = self.ops.len();
                for jump in continues {
                    self.patch(jump, here);
                }
                self.ops.push(Op::Jump(start));
                let end = self.ops.len();
                for jump in breaks {
                    self.patch(jump, end);
                }
                self.patch(exit, end);
                Ok(())
            }
            Stmt::For { init, test, update, body } => {
                if let Some(init) = init {
                    match unwrap_located(init) {
                        Stmt::Var { kind: VarKind::Var, .. } | Stmt::Expr(_) => {
                            self.stmt(init, false)?
                        }
                        // `let` loop variables need a fresh binding per
                        // iteration; that is the tree-walker's job.
                        _ => return self.unsupported(),
                    }
                }
                let start = self.ops.len();
                let exit = match test {
                    Some(test) => {
                        if let Some(jump) = self.compare_jump(test) {
                            Some(jump)
                        } else {
                            self.expr(test)?;
                            Some(self.jump(Op::JumpIfFalse(usize::MAX)))
                        }
                    }
                    None => None,
                };
                self.loops.push((Vec::new(), Vec::new()));
                self.stmt(body, false)?;
                let (breaks, continues) = self.loops.pop().expect("loop stack");
                let here = self.ops.len();
                for jump in continues {
                    self.patch(jump, here);
                }
                if let Some(update) = update {
                    self.expr(update)?;
                    self.ops.push(Op::Pop);
                }
                self.ops.push(Op::Jump(start));
                let end = self.ops.len();
                for jump in breaks {
                    self.patch(jump, end);
                }
                if let Some(jump) = exit {
                    self.patch(jump, end);
                }
                Ok(())
            }
            Stmt::Return(value) => {
                match value {
                    Some(expr) => self.expr(expr)?,
                    None => self.ops.push(Op::Undefined),
                }
                self.ops.push(Op::Return);
                Ok(())
            }
            Stmt::Break(None) => {
                let jump = self.jump(Op::Jump(usize::MAX));
                match self.loops.last_mut() {
                    Some((breaks, _)) => {
                        breaks.push(jump);
                        Ok(())
                    }
                    None => self.unsupported(),
                }
            }
            Stmt::Continue(None) => {
                let jump = self.jump(Op::Jump(usize::MAX));
                match self.loops.last_mut() {
                    Some((_, continues)) => {
                        continues.push(jump);
                        Ok(())
                    }
                    None => self.unsupported(),
                }
            }
            // Everything below needs semantics the VM deliberately does not
            // duplicate. Falling back keeps one implementation authoritative.
            _ => self.unsupported(),
        }
    }

    // ---- expressions -----------------------------------------------------

    fn expr(&mut self, expr: &Expr) -> Result<(), ()> {
        match expr {
            Expr::Number(n) => {
                let id = self.constant(Value::Number(*n));
                self.ops.push(Op::Const(id));
            }
            Expr::String(s) => {
                let id = self.constant(Value::string(s.clone()));
                self.ops.push(Op::Const(id));
            }
            Expr::Bool(b) => {
                let id = self.constant(Value::Bool(*b));
                self.ops.push(Op::Const(id));
            }
            Expr::Null => {
                let id = self.constant(Value::Null);
                self.ops.push(Op::Const(id));
            }
            Expr::Undefined => self.ops.push(Op::Undefined),
            Expr::This => self.ops.push(Op::LoadThis),
            Expr::Ident(name) => {
                if name == "arguments" && !self.slot_names.is_empty() {
                    // `arguments` aliases parameters in sloppy mode; a slot
                    // would not see that alias.
                    return self.unsupported();
                }
                if let Some(slot) = self.slot(name) {
                    self.ops.push(Op::LoadSlot(slot));
                } else {
                    let id = self.name(name);
                    self.ops.push(Op::Load(id));
                }
            }
            Expr::Array(items) => {
                if items.len() > u16::MAX as usize {
                    return self.unsupported();
                }
                for item in items {
                    match item {
                        Some(Expr::Spread(_)) => return self.unsupported(),
                        Some(expr) => self.expr(expr)?,
                        None => self.ops.push(Op::Undefined),
                    }
                }
                self.ops.push(Op::Array(items.len() as u16));
            }
            Expr::Object(props) => {
                self.ops.push(Op::ObjectStart);
                for prop in props {
                    let key = match &prop.key {
                        PropKey::Static(key) => key.clone(),
                        PropKey::Computed(_) => return self.unsupported(),
                    };
                    if !matches!(prop.kind, PropKind::Init) {
                        return self.unsupported();
                    }
                    let Some(value) = &prop.value else {
                        return self.unsupported();
                    };
                    let id = self.name(&key);
                    self.ops.push(Op::Dup);
                    self.expr(value)?;
                    self.ops.push(Op::Set(id));
                    self.ops.push(Op::Pop);
                }
            }
            Expr::Function(node) => {
                // A closure captures the environment, and slotted locals are
                // not put there; keep the whole body on the tree-walker.
                if !self.slot_names.is_empty() {
                    return self.unsupported();
                }
                let id = self.closure(node.clone());
                self.ops.push(Op::Closure(id));
            }
            Expr::Template { raw, exprs } => {
                let first = self.constant(Value::string(
                    raw.first().cloned().unwrap_or_default(),
                ));
                self.ops.push(Op::Const(first));
                for (i, expr) in exprs.iter().enumerate() {
                    self.expr(expr)?;
                    self.ops.push(Op::ToString);
                    self.ops.push(Op::Binary(BinOp::Add));
                    if let Some(part) = raw.get(i + 1) {
                        let id = self.constant(Value::string(part.clone()));
                        self.ops.push(Op::Const(id));
                        self.ops.push(Op::Binary(BinOp::Add));
                    }
                }
            }
            Expr::Unary(op, inner) => match op {
                UnOp::Typeof => {
                    if let Expr::Ident(name) = inner.as_ref() {
                        if let Some(slot) = self.slot(name) {
                            self.ops.push(Op::LoadSlot(slot));
                            self.ops.push(Op::Unary(UnOp::Typeof));
                        } else {
                            let id = self.name(name);
                            self.ops.push(Op::TypeOfName(id));
                        }
                    } else {
                        self.expr(inner)?;
                        self.ops.push(Op::Unary(UnOp::Typeof));
                    }
                }
                UnOp::Not | UnOp::Neg | UnOp::Pos | UnOp::Void => {
                    self.expr(inner)?;
                    self.ops.push(Op::Unary(*op));
                }
                _ => return self.unsupported(),
            },
            Expr::Binary(op, a, b) => {
                if matches!(op, BinOp::In | BinOp::Instanceof) {
                    return self.unsupported();
                }
                self.expr(a)?;
                self.expr(b)?;
                self.ops.push(Op::Binary(*op));
            }
            Expr::Logical(op, a, b) => {
                use crate::ast::LogOp;
                self.expr(a)?;
                let jump = match op {
                    LogOp::And => self.jump(Op::JumpIfFalsePeek(usize::MAX)),
                    LogOp::Or => self.jump(Op::JumpIfTruePeek(usize::MAX)),
                    LogOp::Nullish => return self.unsupported(),
                };
                self.ops.push(Op::Pop);
                self.expr(b)?;
                let end = self.ops.len();
                self.patch(jump, end);
            }
            Expr::Conditional(test, cons, alt) => {
                self.expr(test)?;
                let else_jump = self.jump(Op::JumpIfFalse(usize::MAX));
                self.expr(cons)?;
                let end_jump = self.jump(Op::Jump(usize::MAX));
                let here = self.ops.len();
                self.patch(else_jump, here);
                self.expr(alt)?;
                let end = self.ops.len();
                self.patch(end_jump, end);
            }
            Expr::Assign(op, target, value) => match target.as_ref() {
                Expr::Ident(name) => {
                    let slot = self.slot(name);
                    if *op == crate::ast::AssignOp::Assign {
                        self.expr(value)?;
                    } else {
                        let Some(bin) = assign_to_bin(*op) else {
                            return self.unsupported();
                        };
                        if slot.is_none() {
                            if let Expr::Ident(source) = value.as_ref() {
                                if self.slot(source).is_some() {
                                    return self.unsupported();
                                }
                                let target_id = self.name(name);
                                let source = self.name(source);
                                self.ops.push(Op::LoadBinaryStore(target_id, source, bin));
                                return Ok(());
                            }
                        }
                        match slot {
                            Some(id) => self.ops.push(Op::LoadSlot(id)),
                            None => {
                                let id = self.name(name);
                                self.ops.push(Op::Load(id));
                            }
                        }
                        self.expr(value)?;
                        self.ops.push(Op::Binary(bin));
                    }
                    match slot {
                        Some(id) => self.ops.push(Op::StoreSlot(id)),
                        None => {
                            let id = self.name(name);
                            self.ops.push(Op::Store(id));
                        }
                    }
                }
                Expr::Member { object, property, computed: false, optional: false, .. } => {
                    let key = static_key(property).ok_or(())?;
                    let id = self.name(&key);
                    self.expr(object)?;
                    if *op == crate::ast::AssignOp::Assign {
                        self.expr(value)?;
                    } else {
                        let Some(bin) = assign_to_bin(*op) else {
                            return self.unsupported();
                        };
                        self.ops.push(Op::Dup);
                        self.ops.push(Op::Get(id));
                        self.expr(value)?;
                        self.ops.push(Op::Binary(bin));
                    }
                    self.ops.push(Op::Set(id));
                }
                _ => return self.unsupported(),
            },
            Expr::Update { inc, prefix, target } => match target.as_ref() {
                Expr::Ident(name) => match self.slot(name) {
                    Some(id) => self.ops.push(Op::UpdateSlot(id, *inc, *prefix)),
                    None => {
                        let id = self.name(name);
                        self.ops.push(Op::Update(id, *inc, *prefix));
                    }
                },
                _ => return self.unsupported(),
            },
            Expr::Member { object, property, computed: false, optional: false, .. } => {
                let key = static_key(property).ok_or(())?;
                let id = self.name(&key);
                self.expr(object)?;
                self.ops.push(Op::Get(id));
            }
            Expr::Call { callee, args, optional: false } => {
                if args.len() > u16::MAX as usize {
                    return self.unsupported();
                }
                if args.iter().any(|a| matches!(a, Expr::Spread(_))) {
                    return self.unsupported();
                }
                match callee.as_ref() {
                    Expr::Member { object, property, computed: false, optional: false, .. } => {
                        let key = static_key(property).ok_or(())?;
                        let id = self.name(&key);
                        // Evaluate the receiver once, then the property get,
                        // then the arguments: `o.m(f())` calls `f` after the
                        // method is resolved, exactly as the tree-walker does.
                        self.expr(object)?;
                        self.ops.push(Op::Dup);
                        self.ops.push(Op::Get(id));
                        for arg in args {
                            self.expr(arg)?;
                        }
                        self.ops.push(Op::CallMethod(id, args.len() as u16));
                    }
                    _ => {
                        // Direct `eval` can read locals; slotted bodies keep
                        // the tree-walker instead.
                        if !self.slot_names.is_empty() {
                            if let Expr::Ident(name) = callee.as_ref() {
                                if name == "eval" || name == "Function" {
                                    return self.unsupported();
                                }
                            }
                        }
                        self.expr(callee)?;
                        for arg in args {
                            self.expr(arg)?;
                        }
                        self.ops.push(Op::Call(args.len() as u16));
                    }
                }
            }
            _ => return self.unsupported(),
        }
        Ok(())
    }
}

/// Parser statements carry a source-location wrapper; the loop init needs to
/// see through it to decide whether the loop is `var`-scoped.
fn unwrap_located(stmt: &Stmt) -> &Stmt {
    let mut stmt = stmt;
    while let Stmt::Located { stmt: inner, .. } = stmt {
        stmt = inner;
    }
    stmt
}

fn static_key(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Ident(name) => Some(name.clone()),
        Expr::String(name) => Some(name.clone()),
        _ => None,
    }
}

fn load_name(it: &mut Interp, env: &EnvRef, name: &str) -> Result<Value, JsError> {
    if env.borrow().has_with {
        if let Some(obj) = it.with_object_for(env, name) {
            return it.get_member(Value::Object(obj), name);
        }
    }
    if let Some(value) = lookup(env, name) {
        return Ok(value);
    }
    if let Some(global) = it.global_object_in(env) {
        if let Some((owner, _)) = find_prop(&global, name) {
            return it.get_from_object(&owner, name, &Value::Object(global));
        }
    }
    Err(JsError::reference_error(format!("{name} is not defined")))
}

fn store_name(it: &mut Interp, env: &EnvRef, name: &str, value: Value) -> Result<(), JsError> {
    if env.borrow().has_with {
        if let Some(obj) = it.with_object_for(env, name) {
            return it.set_member(Value::Object(obj), name, value);
        }
    }
    if !assign_env(env, name, value.clone()) {
        let global = it.global_object_in(env).unwrap_or_else(|| it.global.clone());
        crate::value::define(&global, name, value.clone());
        declare_lexical(env, name, value, true);
    }
    Ok(())
}

/// Run a chunk. `Ok(None)` means the body fell off its end without `return`,
/// which lets the caller apply its own fall-through rule (a constructor's
/// `this`, a script's last expression).
pub(crate) fn run(
    it: &mut Interp,
    chunk: &Chunk,
    env: &EnvRef,
    keep_last: bool,
) -> Result<Option<Value>, JsError> {
    it.bytecode_runs += 1;
    let mut stack: Vec<Value> = Vec::with_capacity(16);
    // Seed slots from the environment once: parameters and hoisted `var`s are
    // already bound there before the body starts.
    let mut locals: Vec<Value> = chunk
        .slot_names
        .iter()
        .map(|name| lookup(env, name).unwrap_or(Value::Undefined))
        .collect();
    let mut pc = 0usize;
    while pc < chunk.ops.len() {
        // Step accounting happens at back-edges and calls, not on every
        // instruction: the counter and limit check cost more than most
        // instructions they were guarding, and a straight-line body cannot
        // run forever. Every loop iteration still passes through a jump.
        let op = &chunk.ops[pc];
        let op_index = pc as u64;
        pc += 1;
        match op {
            Op::Const(id) => stack.push(chunk.consts[*id as usize].clone()),
            Op::Undefined => stack.push(Value::Undefined),
            Op::LoadThis => stack.push(crate::value::env_this(env)),
            Op::Load(id) => {
                let name = &chunk.names[*id as usize];
                stack.push(load_name(it, env, name)?);
            }
            Op::Store(id) => {
                let name = &chunk.names[*id as usize];
                let value = stack.pop().unwrap_or(Value::Undefined);
                store_name(it, env, name, value.clone())?;
                stack.push(value);
            }
            Op::TypeOfName(id) => {
                let name = &chunk.names[*id as usize];
                let known = lookup(env, name).is_some()
                    || it
                        .global_object_in(env)
                        .map(|g| has_property(&g, name))
                        .unwrap_or(false);
                if !known {
                    stack.push(Value::string("undefined"));
                } else {
                    let value = load_name(it, env, name)?;
                    stack.push(Value::string(if value.is_symbol() {
                        "symbol"
                    } else {
                        value.type_of()
                    }));
                }
            }
            Op::DeclareVar(id) => {
                let name = &chunk.names[*id as usize];
                let value = stack.pop().unwrap_or(Value::Undefined);
                // `var` is hoisted before the body runs, so the binding already
                // exists with an `undefined` value: assigning it is the whole
                // declaration. `declare_var` uses `or_insert` and would keep
                // the hoisted value (that turned every `var x = []` into
                // `undefined`).
                if !assign_env(env, name, value.clone()) {
                    declare_var(env, name, value);
                }
            }
            Op::DeclareLexical(id, mutable) => {
                let name = &chunk.names[*id as usize];
                let value = stack.pop().unwrap_or(Value::Undefined);
                declare_lexical(env, name, value, *mutable);
            }
            Op::Get(id) => {
                let name = &chunk.names[*id as usize];
                let base = stack.pop().unwrap_or(Value::Undefined);
                let site = (chunk.cache_id << 32) | op_index;
                stack.push(it.get_member_site(base, name, site)?);
            }
            Op::Set(id) => {
                let name = &chunk.names[*id as usize];
                let value = stack.pop().unwrap_or(Value::Undefined);
                let base = stack.pop().unwrap_or(Value::Undefined);
                let site = (chunk.cache_id << 32) | op_index;
                it.set_member_at(base, name, value.clone(), Some(site))?;
                stack.push(value);
            }
            Op::Call(argc) => {
                let argc = *argc as usize;
                let args = stack.split_off(stack.len().saturating_sub(argc));
                let callee = stack.pop().unwrap_or(Value::Undefined);
                stack.push(it.call_value(&callee, Value::Undefined, args)?);
            }
            Op::CallMethod(id, argc) => {
                let name = &chunk.names[*id as usize];
                let _ = name;
                let argc = *argc as usize;
                let args = stack.split_off(stack.len().saturating_sub(argc));
                let callee = stack.pop().unwrap_or(Value::Undefined);
                let receiver = stack.pop().unwrap_or(Value::Undefined);
                stack.push(it.call_value(&callee, receiver, args)?);
            }
            Op::Binary(op) => {
                let right = stack.pop().unwrap_or(Value::Undefined);
                let left = stack.pop().unwrap_or(Value::Undefined);
                stack.push(it.apply_binary(*op, left, right)?);
            }
            Op::Unary(op) => {
                let value = stack.pop().unwrap_or(Value::Undefined);
                stack.push(unary(it, *op, value)?);
            }
            Op::ToString => {
                let value = stack.pop().unwrap_or(Value::Undefined);
                stack.push(Value::string(it.to_string(&value)?));
            }
            Op::Jump(target) => {
                it.steps += 1;
                if it.steps & 1023 == 0 {
                    it.check_turn()?;
                    if it.steps > it.step_limit {
                        return Err(JsError::range_error("script exceeded its step limit"));
                    }
                }
                pc = *target;
            }
            Op::JumpIfFalse(target) => {
                let value = stack.pop().unwrap_or(Value::Undefined);
                if !value.truthy() {
                    pc = *target;
                }
            }
            Op::JumpIfFalsePeek(target) => {
                if !stack.last().map(|v| v.truthy()).unwrap_or(false) {
                    pc = *target;
                }
            }
            Op::JumpIfTruePeek(target) => {
                if stack.last().map(|v| v.truthy()).unwrap_or(false) {
                    pc = *target;
                }
            }
            Op::Dup => {
                let value = stack.last().cloned().unwrap_or(Value::Undefined);
                stack.push(value);
            }
            Op::Pop => {
                stack.pop();
            }
            Op::Array(len) => {
                let len = *len as usize;
                let values = stack.split_off(stack.len().saturating_sub(len));
                stack.push(it.array_from(values));
            }
            Op::ObjectStart => stack.push(it.object()),
            Op::Closure(id) => {
                let node = chunk.fns[*id as usize].clone();
                let is_arrow = node.is_arrow;
                stack.push(it.make_user_function(node, env.clone(), is_arrow, None));
            }
            Op::LoadBinaryStore(target, source, op) => {
                let target = &chunk.names[*target as usize];
                let source = &chunk.names[*source as usize];
                let left = load_name(it, env, target)?;
                let right = load_name(it, env, source)?;
                let value = it.apply_binary(*op, left, right)?;
                store_name(it, env, target, value.clone())?;
                stack.push(value);
            }
            Op::JumpIfNameConstFalse(name, constant, op, target) => {
                let name = &chunk.names[*name as usize];
                let left = load_name(it, env, name)?;
                let right = chunk.consts[*constant as usize].clone();
                if !it.apply_binary(*op, left, right)?.truthy() {
                    pc = *target;
                }
            }
            Op::LoadSlot(id) => stack.push(
                locals
                    .get(*id as usize)
                    .cloned()
                    .unwrap_or(Value::Undefined),
            ),
            Op::StoreSlot(id) => {
                let value = stack.pop().unwrap_or(Value::Undefined);
                if let Some(slot) = locals.get_mut(*id as usize) {
                    *slot = value.clone();
                }
                stack.push(value);
            }
            Op::DeclareSlot(id) => {
                let value = stack.pop().unwrap_or(Value::Undefined);
                if let Some(slot) = locals.get_mut(*id as usize) {
                    *slot = value;
                }
            }
            Op::UpdateSlot(id, inc, prefix) => {
                let old = locals
                    .get(*id as usize)
                    .cloned()
                    .unwrap_or(Value::Undefined);
                let new = if let Value::BigInt(n) = &old {
                    let value = if *inc { n.checked_add(1) } else { n.checked_sub(1) }
                        .ok_or_else(|| JsError::range_error("BigInt overflow"))?;
                    Value::BigInt(value)
                } else {
                    let number = it.to_number_value(&old)?;
                    Value::Number(if *inc { number + 1.0 } else { number - 1.0 })
                };
                if let Some(slot) = locals.get_mut(*id as usize) {
                    *slot = new.clone();
                }
                stack.push(if *prefix { new } else { old });
            }
            Op::Update(id, inc, prefix) => {
                let name = &chunk.names[*id as usize];
                let old = load_name(it, env, name)?;
                let new = if let Value::BigInt(n) = &old {
                    let value = if *inc { n.checked_add(1) } else { n.checked_sub(1) }
                        .ok_or_else(|| JsError::range_error("BigInt overflow"))?;
                    Value::BigInt(value)
                } else {
                    let number = it.to_number_value(&old)?;
                    Value::Number(if *inc { number + 1.0 } else { number - 1.0 })
                };
                store_name(it, env, name, new.clone())?;
                stack.push(if *prefix { new } else { old });
            }
            Op::Line(line) => it.current_line = *line,
            Op::Return => {
                return Ok(Some(stack.pop().unwrap_or(Value::Undefined)));
            }
        }
    }
    if keep_last {
        return Ok(Some(stack.pop().unwrap_or(Value::Undefined)));
    }
    Ok(None)
}

fn unary(it: &mut Interp, op: UnOp, value: Value) -> Result<Value, JsError> {
    Ok(match op {
        UnOp::Typeof => {
            if value.is_symbol() {
                Value::string("symbol")
            } else {
                Value::string(value.type_of())
            }
        }
        UnOp::Void => Value::Undefined,
        UnOp::Not => Value::Bool(!value.truthy()),
        UnOp::Neg => {
            if let Value::BigInt(n) = &value {
                Value::BigInt(-*n)
            } else {
                Value::Number(-it.to_number_value(&value)?)
            }
        }
        UnOp::Pos => Value::Number(it.to_number_value(&value)?),
        // `delete`, `~` and the update operators stay in the tree-walker.
        other => {
            return Err(JsError::type_error(format!(
                "unary operator {other:?} is not available in compiled code"
            )))
        }
    })
}
