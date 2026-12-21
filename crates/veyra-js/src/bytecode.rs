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
    BinOp, Expr, FnBody, FnNode, ForLeft, Pattern, PropKey, PropKind, Stmt, UnOp, VarKind,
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
    /// Function name (or `(script)`), only read by the profiler.
    name: String,
    ops: Vec<Op>,
    consts: Vec<Value>,
    fns: Vec<Rc<FnNode>>,
    names: Vec<String>,
    /// Function locals that live in the VM's own slot vector instead of the
    /// environment. Empty for scripts and for bodies that need the environment
    /// (closures, `arguments`, `eval`).
    pub(crate) slot_names: Vec<String>,
    /// True when all parameters and `var` names were planned as slots, so a
    /// call can seed the slot vector directly and skip binding/hoisting the
    /// environment. The first `param_count` slots are the parameters.
    pub(crate) slot_plan_ok: bool,
    pub(crate) param_count: usize,
    /// True when some instruction reads or writes the environment. A direct
    /// slot call can skip allocating the child environment when this is false.
    pub(crate) uses_env: bool,
    /// True when the body reads `this`.
    pub(crate) uses_this: bool,
}

#[derive(Debug, Clone)]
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
    /// `name = name op const` (or `const op name`) as a statement. The shape
    /// a numeric loop repeats; it otherwise costs five dispatches.
    LoadNameConstBinaryStore(u32, u32, BinOp, bool),
    /// `name++` / `name--` as a statement: the old value is not needed.
    UpdatePop(u32, bool),
    /// `target = object.key` as a statement, static key, identifier target.
    LoadMemberStore(u32, u32, u32),
    /// `object.key = value` as a statement, static key, identifier value.
    StoreMemberFromName(u32, u32, u32),
    /// Fused slot operations emitted by the peephole pass. The old opcodes
    /// remain the canonical forms and still run unchanged.
    LoadSlot2(u32, u32),
    BinarySlotConst(u32, u32, BinOp, bool),
    BinarySlots(u32, u32, BinOp),
    GetSlot(u32, u32),
    StoreSlotFromSlot(u32, u32),
    UpdateSlotPop(u32, bool),
    JumpIfBinaryFalse(BinOp, usize),
    JumpIfSlotCmpFalse(u32, u32, BinOp, usize),
    JumpIfSlotConstCmpFalse(u32, u32, BinOp, bool, usize),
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
        c.name = match &node.name {
            Some(n) => n.clone(),
            None => "(anonymous)".to_string(),
        };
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
    /// Name of the function being compiled, for the profiler only.
    name: String,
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
        slot_plan_ok: bool,
        param_count: usize,
        /// Last source line emitted as an `Op::Line`, so a run of statements on
    /// one line costs one dispatch instead of one per statement. Minified
    /// bundles put a whole hot loop on one line, where the duplicate `Line`
    /// instructions were 13 % of all instructions executed.
    last_line: u32,
}

impl Compiler {
    fn new() -> Compiler {
        Compiler {
            name: "(script)".to_string(),
            ops: Vec::new(),
            consts: Vec::new(),
            fns: Vec::new(),
            names: Vec::new(),
            name_ids: HashMap::new(),
            loops: Vec::new(),
            slot_ids: HashMap::new(),
            slot_names: Vec::new(),
            slot_plan_ok: false,
            param_count: 0,
            last_line: 0,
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
        let FnBody::Block(stmts) = &node.body else {
            return;
        };
        for param in &node.params {
            let Pattern::Ident(name) = param else {
                return;
            };
            // `arguments` aliases parameters, and duplicate parameter names
            // resolve to the last argument; neither maps to one slot per
            // argument position.
            if name == "arguments" || self.slot_ids.contains_key(name) {
                return;
            }
            self.add_slot(name);
        }
        if !self.plan_var_slots(stmts) {
            return;
        }
        self.param_count = node.params.len();
        self.slot_plan_ok = true;
    }

    /// Collect every function-scoped `var` (also inside blocks and loops) so
    /// a compiled call needs no per-call environment hoist. Returns false for
    /// a destructuring or `arguments` declaration, which keeps the normal
    /// environment path.
    fn plan_var_slots(&mut self, stmts: &[Stmt]) -> bool {
        for stmt in stmts {
            let ok = match unwrap_located(stmt) {
                Stmt::Var { kind: VarKind::Var, decls } => {
                    let mut ok = true;
                    for (pattern, _) in decls {
                        let Pattern::Ident(name) = pattern else {
                            ok = false;
                            break;
                        };
                        if name == "arguments" {
                            ok = false;
                            break;
                        }
                        self.add_slot(name);
                    }
                    ok
                }
                Stmt::Block(body) => self.plan_var_slots(body),
                Stmt::If { cons, alt, .. } => {
                    self.plan_var_slots(std::slice::from_ref(cons))
                        && alt
                            .as_deref()
                            .map(|a| self.plan_var_slots(std::slice::from_ref(a)))
                            .unwrap_or(true)
                }
                Stmt::While { body, .. } => self.plan_var_slots(std::slice::from_ref(body)),
                Stmt::For { init, body, .. } => {
                    init.as_deref()
                        .map(|i| self.plan_var_slots(std::slice::from_ref(i)))
                        .unwrap_or(true)
                        && self.plan_var_slots(std::slice::from_ref(body))
                }
                Stmt::ForIn { left: ForLeft::Var(VarKind::Var, pat), body, .. } => {
                    let Pattern::Ident(name) = pat else {
                        return false;
                    };
                    if name == "arguments" {
                        return false;
                    }
                    self.add_slot(name);
                    self.plan_var_slots(std::slice::from_ref(body))
                }
                Stmt::ForIn { body, .. } => self.plan_var_slots(std::slice::from_ref(body)),
                _ => true,
            };
            if !ok {
                return false;
            }
        }
        true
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
        let uses_env = self.ops.iter().any(|op| {
            matches!(
                op,
                Op::Load(_)
                    | Op::Store(_)
                    | Op::TypeOfName(_)
                    | Op::DeclareVar(_)
                    | Op::DeclareLexical(..)
                    | Op::Closure(_)
                    | Op::Update(..)
                    | Op::LoadBinaryStore(..)
                    | Op::JumpIfNameConstFalse(..)
                    | Op::LoadNameConstBinaryStore(..)
                    | Op::UpdatePop(..)
                    | Op::LoadMemberStore(..)
                    | Op::StoreMemberFromName(..)
            )
        });
        let uses_this = self.ops.iter().any(|op| matches!(op, Op::LoadThis));
        let ops = fuse_ops(self.ops);
        Chunk {
            cache_id: NEXT_CACHE_ID.fetch_add(1, Ordering::Relaxed),
            name: self.name,
            ops,
            consts: self.consts,
            fns: self.fns,
            names: self.names,
            slot_names: self.slot_names,
            slot_plan_ok: self.slot_plan_ok,
            param_count: self.param_count,
            uses_env,
            uses_this,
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

    /// A name that can be read and written through the environment. Slotted
    /// locals and `arguments` have their own rules.
    fn env_name(&mut self, name: &str) -> Option<u32> {
        if name == "arguments" && !self.slot_names.is_empty() {
            return None;
        }
        if self.slot(name).is_some() {
            return None;
        }
        Some(self.name(name))
    }

    /// A literal that can live in the constant pool, interned on demand.
    fn literal_id(&mut self, expr: &Expr) -> Option<u32> {
        let value = match expr {
            Expr::Number(n) => Value::Number(*n),
            Expr::String(s) => Value::string(s.clone()),
            Expr::Bool(b) => Value::Bool(*b),
            Expr::Null => Value::Null,
            _ => return None,
        };
        Some(self.constant(value))
    }

    /// Compile an expression whose value is thrown away as one instruction,
    /// for the shapes a loop body repeats. Each fused instruction runs the
    /// same operations in the same order as the sequence it replaces; this
    /// only removes the stack round trip and the dispatches between them.
    fn try_fuse_discard(&mut self, expr: &Expr) -> bool {
        if let Expr::Update { inc, target, .. } = expr {
            let Expr::Ident(name) = target.as_ref() else {
                return false;
            };
            let Some(id) = self.env_name(name) else {
                return false;
            };
            self.ops.push(Op::UpdatePop(id, *inc));
            return true;
        }
        let Expr::Assign(crate::ast::AssignOp::Assign, target, value) = expr else {
            return false;
        };
        if let Expr::Ident(target) = target.as_ref() {
            // `x = x op <literal>;` — the increment every numeric loop is
            // built from.
            if let Expr::Binary(op, left, right) = value.as_ref() {
                if matches!(op, BinOp::In | BinOp::Instanceof) {
                    return false;
                }
                let target_left = matches!(left.as_ref(), Expr::Ident(n) if n == target);
                let target_right = matches!(right.as_ref(), Expr::Ident(n) if n == target);
                if target_left == target_right {
                    return false;
                }
                let literal = if target_left { right } else { left };
                let Some(konst) = self.literal_id(literal) else {
                    return false;
                };
                let Some(id) = self.env_name(target) else {
                    return false;
                };
                self.ops
                    .push(Op::LoadNameConstBinaryStore(id, konst, *op, target_right));
                return true;
            }
            // `x = o.k;`
            if let Expr::Member { object, property, computed: false, optional: false, .. } =
                value.as_ref()
            {
                let Expr::Ident(object) = object.as_ref() else {
                    return false;
                };
                let Some(key) = static_key(property) else {
                    return false;
                };
                let Some(object_id) = self.env_name(object) else {
                    return false;
                };
                let Some(target_id) = self.env_name(target) else {
                    return false;
                };
                let key_id = self.name(&key);
                self.ops
                    .push(Op::LoadMemberStore(object_id, key_id, target_id));
                return true;
            }
            return false;
        }
        // `o.k = x;`
        let Expr::Member { object, property, computed: false, optional: false, .. } =
            target.as_ref()
        else {
            return false;
        };
        let Expr::Ident(value) = value.as_ref() else {
            return false;
        };
        let Expr::Ident(object) = object.as_ref() else {
            return false;
        };
        let Some(key) = static_key(property) else {
            return false;
        };
        let Some(object_id) = self.env_name(object) else {
            return false;
        };
        let Some(value_id) = self.env_name(value) else {
            return false;
        };
        let key_id = self.name(&key);
        self.ops
            .push(Op::StoreMemberFromName(object_id, key_id, value_id));
        true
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
        // A slotted local lives in the VM's slot vector, not the environment;
        // the fused name test would read the wrong binding.
        if self.slot(name).is_some() {
            return None;
        }
        let name = self.name(name);
        let constant = self.constant(Value::Number(*value));
        Some(self.jump(Op::JumpIfNameConstFalse(name, constant, *op, usize::MAX)))
    }

    fn stmt(&mut self, stmt: &Stmt, keep: bool) -> Result<(), ()> {
        match stmt {
            Stmt::Located { line, stmt } => {
                if *line != self.last_line {
                    self.last_line = *line;
                    self.ops.push(Op::Line(*line));
                }
                self.stmt(stmt, keep)
            }
            Stmt::Empty | Stmt::Debugger => Ok(()),
            Stmt::Expr(expr) => {
                if keep {
                    self.expr(expr)?;
                } else if !self.try_fuse_discard(expr) {
                    self.expr(expr)?;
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
                    if !self.try_fuse_discard(update) {
                        self.expr(update)?;
                        self.ops.push(Op::Pop);
                    }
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

fn is_cmp_op(op: &BinOp) -> bool {
    matches!(
        op,
        BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne | BinOp::StrictEq | BinOp::StrictNe
    )
}

fn jump_target(op: &Op) -> Option<usize> {
    match op {
        Op::Jump(t)
        | Op::JumpIfFalse(t)
        | Op::JumpIfFalsePeek(t)
        | Op::JumpIfTruePeek(t)
        | Op::JumpIfNameConstFalse(_, _, _, t)
        | Op::JumpIfBinaryFalse(_, t)
        | Op::JumpIfSlotCmpFalse(_, _, _, t)
        | Op::JumpIfSlotConstCmpFalse(_, _, _, _, t) => Some(*t),
        _ => None,
    }
}

fn set_jump_target(op: &mut Op, target: usize) {
    match op {
        Op::Jump(t)
        | Op::JumpIfFalse(t)
        | Op::JumpIfFalsePeek(t)
        | Op::JumpIfTruePeek(t)
        | Op::JumpIfNameConstFalse(_, _, _, t)
        | Op::JumpIfBinaryFalse(_, t)
        | Op::JumpIfSlotCmpFalse(_, _, _, t)
        | Op::JumpIfSlotConstCmpFalse(_, _, _, _, t) => *t = target,
        _ => {}
    }
}

/// Fuse adjacent hot opcode pairs into the slot superinstructions. Only
/// non-jump-target interiors are consumed, and every jump is remapped to
/// the fused stream. Existing opcodes keep working everywhere else.
fn fuse_ops(ops: Vec<Op>) -> Vec<Op> {
    let n = ops.len();
    let mut targets = vec![false; n + 1];
    for op in &ops {
        if let Some(t) = jump_target(op) {
            if t <= n {
                targets[t] = true;
            }
        }
    }
    let mut out = Vec::with_capacity(n);
    let mut map = vec![0usize; n + 1];
    let mut i = 0;
    while i < n {
        map[i] = out.len();
        let can1 = i + 1 < n && !targets[i + 1];
        let can2 = can1 && i + 2 < n && !targets[i + 2];
        let can3 = can2 && i + 3 < n && !targets[i + 3];
        let mut fused: Option<Op> = None;
        let mut take = 0usize;
        if can3 {
            if let (Op::LoadSlot(a), Op::LoadSlot(b), Op::Binary(op), Op::JumpIfFalse(t)) =
                (&ops[i], &ops[i + 1], &ops[i + 2], &ops[i + 3])
            {
                if is_cmp_op(op) {
                    fused = Some(Op::JumpIfSlotCmpFalse(*a, *b, *op, *t));
                    take = 4;
                }
            }
        }
        if fused.is_none() && can3 {
            match (&ops[i], &ops[i + 1], &ops[i + 2], &ops[i + 3]) {
                (Op::LoadSlot(a), Op::Const(k), Op::Binary(op), Op::JumpIfFalse(t))
                | (Op::Const(k), Op::LoadSlot(a), Op::Binary(op), Op::JumpIfFalse(t))
                    if is_cmp_op(op) =>
                {
                    // Only the LoadSlot-first shape is emitted by ordinary
                    // source; the Const-first arm keeps the operand order.
                    let const_first = matches!(&ops[i], Op::Const(_));
                    fused = Some(Op::JumpIfSlotConstCmpFalse(*a, *k, *op, const_first, *t));
                    take = 4;
                }
                _ => {}
            }
        }
        if fused.is_none() && can2 {
            match (&ops[i], &ops[i + 1], &ops[i + 2]) {
                (Op::LoadSlot(a), Op::LoadSlot(b), Op::Binary(op)) => {
                    fused = Some(Op::BinarySlots(*a, *b, *op));
                    take = 3;
                }
                (Op::LoadSlot(a), Op::Const(k), Op::Binary(op)) => {
                    fused = Some(Op::BinarySlotConst(*a, *k, *op, false));
                    take = 3;
                }
                (Op::Const(k), Op::LoadSlot(a), Op::Binary(op)) => {
                    fused = Some(Op::BinarySlotConst(*a, *k, *op, true));
                    take = 3;
                }
                _ => {}
            }
        }
        if fused.is_none() && can1 {
            match (&ops[i], &ops[i + 1]) {
                (Op::LoadSlot(a), Op::LoadSlot(b)) => {
                    fused = Some(Op::LoadSlot2(*a, *b));
                    take = 2;
                }
                (Op::LoadSlot(a), Op::Get(k)) => {
                    fused = Some(Op::GetSlot(*a, *k));
                    take = 2;
                }
                (Op::LoadSlot(a), Op::StoreSlot(b)) => {
                    fused = Some(Op::StoreSlotFromSlot(*b, *a));
                    take = 2;
                }
                (Op::UpdateSlot(a, inc, _), Op::Pop) => {
                    fused = Some(Op::UpdateSlotPop(*a, *inc));
                    take = 2;
                }
                (Op::Binary(op), Op::JumpIfFalse(t)) if is_cmp_op(op) => {
                    fused = Some(Op::JumpIfBinaryFalse(*op, *t));
                    take = 2;
                }
                _ => {}
            }
        }
        if let Some(op) = fused {
            out.push(op);
            i += take;
        } else {
            out.push(ops[i].clone());
            i += 1;
        }
    }
    map[n] = out.len();
    for op in &mut out {
        if let Some(t) = jump_target(op) {
            if t <= n {
                set_jump_target(op, map[t]);
            }
        }
    }
    out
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

/// The interpreter's own fast paths for name access can be turned off with
/// `VEYRA_ENV_FAST=0`, so a page that disagrees can be retested without a
/// rebuild. Read once; the value cannot change under a running page.
fn env_fast() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| match std::env::var("VEYRA_ENV_FAST") {
        Ok(v) => !(v == "0" || v.eq_ignore_ascii_case("false")),
        Err(_) => true,
    })
}

fn load_name(it: &mut Interp, env: &EnvRef, name: &str) -> Result<Value, JsError> {
    // Common case: no `with` anywhere in the chain and the binding sits in
    // this very scope. One borrow answers both questions, and the answer is
    // the same one `lookup` would give on its first step.
    if env_fast() {
        let hit = {
            let e = env.borrow();
            if !e.has_with {
                e.vars.get(name).map(|b| b.value.clone())
            } else {
                None
            }
        };
        if let Some(value) = hit {
            return Ok(value);
        }
    }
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
    // Mirrors the first step of `assign_env` exactly, including the global
    // object copy that keeps `window.name` in step with the binding.
    if env_fast() {
        let mut e = env.borrow_mut();
        if !e.has_with {
            if let Some(binding) = e.vars.get_mut(name) {
                if binding.mutable {
                    binding.value = value.clone();
                    if let Some(g) = &e.global {
                        if let Some(p) = g.borrow_mut().props.get_mut(name) {
                            p.value = value.clone();
                        }
                    }
                }
                return Ok(());
            }
        }
    }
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
    // Seed slots from the environment once: parameters and hoisted `var`s are
    // already bound there before the body starts.
    let locals: Vec<Value> = chunk
        .slot_names
        .iter()
        .map(|name| lookup(env, name).unwrap_or(Value::Undefined))
        .collect();
    run_with_locals(it, chunk, env, keep_last, locals)
}

/// Run a function chunk whose slots are already seeded from the call's
/// arguments (parameters) and `undefined` (hoisted `var`s). Used by the
/// direct-slot call path, which skips binding and hoisting the environment.
pub(crate) fn run_with_locals(
    it: &mut Interp,
    chunk: &Chunk,
    env: &EnvRef,
    keep_last: bool,
    locals: Vec<Value>,
) -> Result<Option<Value>, JsError> {
    run_chunk(it, chunk, Some(env), None, keep_last, locals)
}

/// Run a function chunk that never touches the environment (all locals are
/// slots and the body has no free names or lexical declarations). No child
/// `Env` is allocated for the call; `this` is passed directly for `LoadThis`.
pub(crate) fn run_with_locals_no_env(
    it: &mut Interp,
    chunk: &Chunk,
    this: &Value,
    keep_last: bool,
    locals: Vec<Value>,
) -> Result<Option<Value>, JsError> {
    run_chunk(it, chunk, None, Some(this), keep_last, locals)
}

fn need_env<'a>(env: Option<&'a EnvRef>) -> Result<&'a EnvRef, JsError> {
    env.ok_or_else(|| {
        JsError::type_error("compiled function without an environment ran an environment instruction")
    })
}

fn run_chunk(
    it: &mut Interp,
    chunk: &Chunk,
    env: Option<&EnvRef>,
    this: Option<&Value>,
    keep_last: bool,
    locals: Vec<Value>,
) -> Result<Option<Value>, JsError> {
    it.bytecode_runs += 1;
    let _prof = ProfScope(profile::enter(&chunk.name));
    let mut stack: Vec<Value> = Vec::with_capacity(16);
    let mut locals = locals;
    let mut pc = 0usize;
    while pc < chunk.ops.len() {
        // Step accounting happens at back-edges and calls, not on every
        // instruction: the counter and limit check cost more than most
        // instructions they were guarding, and a straight-line body cannot
        // run forever. Every loop iteration still passes through a jump.
        let op = &chunk.ops[pc];
        let op_index = pc as u64;
        pc += 1;
        if profile::on() {
            profile::note(op);
        }
        match op {
            Op::Const(id) => stack.push(chunk.consts[*id as usize].clone()),
            Op::Undefined => stack.push(Value::Undefined),
            Op::LoadThis => stack.push(match env {
                Some(env) => crate::value::env_this(env),
                None => this.cloned().unwrap_or(Value::Undefined),
            }),
            Op::Load(id) => {
                let env = need_env(env)?;
                let name = &chunk.names[*id as usize];
                stack.push(load_name(it, env, name)?);
            }
            Op::Store(id) => {
                let env = need_env(env)?;
                let name = &chunk.names[*id as usize];
                let value = stack.pop().unwrap_or(Value::Undefined);
                store_name(it, env, name, value.clone())?;
                stack.push(value);
            }
            Op::TypeOfName(id) => {
                let env = need_env(env)?;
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
                let env = need_env(env)?;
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
                let env = need_env(env)?;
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
                let env = need_env(env)?;
                let node = chunk.fns[*id as usize].clone();
                let is_arrow = node.is_arrow;
                stack.push(it.make_user_function(node, env.clone(), is_arrow, None));
            }
            Op::LoadBinaryStore(target, source, op) => {
                let env = need_env(env)?;
                let target = &chunk.names[*target as usize];
                let source = &chunk.names[*source as usize];
                let left = load_name(it, env, target)?;
                let right = load_name(it, env, source)?;
                let value = it.apply_binary(*op, left, right)?;
                store_name(it, env, target, value.clone())?;
                stack.push(value);
            }
            Op::JumpIfNameConstFalse(name, constant, op, target) => {
                let env = need_env(env)?;
                let name = &chunk.names[*name as usize];
                let left = load_name(it, env, name)?;
                let right = chunk.consts[*constant as usize].clone();
                if !it.apply_binary(*op, left, right)?.truthy() {
                    pc = *target;
                }
            }
            Op::LoadNameConstBinaryStore(target, constant, op, const_first) => {
                let env = need_env(env)?;
                let name = &chunk.names[*target as usize];
                let left = load_name(it, env, name)?;
                let right = chunk.consts[*constant as usize].clone();
                let value = if *const_first {
                    it.apply_binary(*op, right, left)?
                } else {
                    it.apply_binary(*op, left, right)?
                };
                store_name(it, env, name, value)?;
            }
            Op::UpdatePop(id, inc) => {
                let env = need_env(env)?;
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
                store_name(it, env, name, new)?;
            }
            Op::LoadMemberStore(object, key, target) => {
                let env = need_env(env)?;
                let base = load_name(it, env, &chunk.names[*object as usize])?;
                let site = (chunk.cache_id << 32) | op_index;
                let value = it.get_member_site(base, &chunk.names[*key as usize], site)?;
                store_name(it, env, &chunk.names[*target as usize], value)?;
            }
            Op::StoreMemberFromName(object, key, value) => {
                let env = need_env(env)?;
                let base = load_name(it, env, &chunk.names[*object as usize])?;
                let held = load_name(it, env, &chunk.names[*value as usize])?;
                let site = (chunk.cache_id << 32) | op_index;
                it.set_member_at(base, &chunk.names[*key as usize], held, Some(site))?;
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
                let env = need_env(env)?;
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
            Op::LoadSlot2(a, b) => {
                let va = locals.get(*a as usize).cloned().unwrap_or(Value::Undefined);
                let vb = locals.get(*b as usize).cloned().unwrap_or(Value::Undefined);
                stack.push(va);
                stack.push(vb);
            }
            Op::BinarySlotConst(a, k, op, const_first) => {
                let slot = locals.get(*a as usize).cloned().unwrap_or(Value::Undefined);
                let konst = chunk.consts[*k as usize].clone();
                let (left, right) = if *const_first { (konst, slot) } else { (slot, konst) };
                stack.push(it.apply_binary(*op, left, right)?);
            }
            Op::BinarySlots(a, b, op) => {
                let left = locals.get(*a as usize).cloned().unwrap_or(Value::Undefined);
                let right = locals.get(*b as usize).cloned().unwrap_or(Value::Undefined);
                stack.push(it.apply_binary(*op, left, right)?);
            }
            Op::GetSlot(a, k) => {
                let base = locals.get(*a as usize).cloned().unwrap_or(Value::Undefined);
                let site = (chunk.cache_id << 32) | op_index;
                stack.push(it.get_member_site(base, &chunk.names[*k as usize], site)?);
            }
            Op::StoreSlotFromSlot(dst, src) => {
                let value = locals.get(*src as usize).cloned().unwrap_or(Value::Undefined);
                if let Some(slot) = locals.get_mut(*dst as usize) {
                    *slot = value.clone();
                }
                stack.push(value);
            }
            Op::UpdateSlotPop(id, inc) => {
                let old = locals.get(*id as usize).cloned().unwrap_or(Value::Undefined);
                let new = if let Value::BigInt(n) = &old {
                    let value = if *inc { n.checked_add(1) } else { n.checked_sub(1) }
                        .ok_or_else(|| JsError::range_error("BigInt overflow"))?;
                    Value::BigInt(value)
                } else {
                    let number = it.to_number_value(&old)?;
                    Value::Number(if *inc { number + 1.0 } else { number - 1.0 })
                };
                if let Some(slot) = locals.get_mut(*id as usize) {
                    *slot = new;
                }
            }
            Op::JumpIfBinaryFalse(op, target) => {
                let right = stack.pop().unwrap_or(Value::Undefined);
                let left = stack.pop().unwrap_or(Value::Undefined);
                if !it.apply_binary(*op, left, right)?.truthy() {
                    pc = *target;
                }
            }
            Op::JumpIfSlotCmpFalse(a, b, op, target) => {
                let left = locals.get(*a as usize).cloned().unwrap_or(Value::Undefined);
                let right = locals.get(*b as usize).cloned().unwrap_or(Value::Undefined);
                if !it.apply_binary(*op, left, right)?.truthy() {
                    pc = *target;
                }
            }
            Op::JumpIfSlotConstCmpFalse(a, k, op, const_first, target) => {
                let slot = locals.get(*a as usize).cloned().unwrap_or(Value::Undefined);
                let konst = chunk.consts[*k as usize].clone();
                let (left, right) = if *const_first { (konst, slot) } else { (slot, konst) };
                if !it.apply_binary(*op, left, right)?.truthy() {
                    pc = *target;
                }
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

// ---------------------------------------------------------------------------
// Opt-in profiler. `VEYRA_PROFILE_JS=1` makes `veyra eval` print a report at
// the end of the run. It measures the bytecode VM only: tree-walked bodies,
// the DOM, style and layout are outside it.
// ---------------------------------------------------------------------------
mod profile {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    use super::Op;

    /// Instructions per time sample. 64 keeps the attribution local (a window
    /// is a couple of microseconds) and costs one `Instant::now()` per 64
    /// instructions, well under a nanosecond per op.
    const WINDOW: u64 = 64;

    const NAMES: [&str; 46] = [
        "Const",
        "Undefined",
        "LoadThis",
        "Load",
        "Store",
        "LoadSlot",
        "StoreSlot",
        "DeclareSlot",
        "UpdateSlot",
        "TypeOfName",
        "DeclareVar",
        "DeclareLexical",
        "Get",
        "Set",
        "Call",
        "CallMethod",
        "Binary",
        "Unary",
        "ToString",
        "Jump",
        "JumpIfFalse",
        "JumpIfFalsePeek",
        "JumpIfTruePeek",
        "Dup",
        "Pop",
        "Array",
        "ObjectStart",
        "Closure",
        "Update",
        "LoadBinaryStore",
        "JumpIfNameConstFalse",
        "LoadNameConstBinaryStore",
        "UpdatePop",
        "LoadMemberStore",
        "StoreMemberFromName",
        "LoadSlot2",
        "BinarySlotConst",
        "BinarySlots",
        "GetSlot",
        "StoreSlotFromSlot",
        "UpdateSlotPop",
        "JumpIfBinaryFalse",
        "JumpIfSlotCmpFalse",
        "JumpIfSlotConstCmpFalse",
        "Line",
        "Return",
    ];

    fn idx(op: &Op) -> usize {
        match op {
            Op::Const(_) => 0,
            Op::Undefined => 1,
            Op::LoadThis => 2,
            Op::Load(_) => 3,
            Op::Store(_) => 4,
            Op::LoadSlot(_) => 5,
            Op::StoreSlot(_) => 6,
            Op::DeclareSlot(_) => 7,
            Op::UpdateSlot(..) => 8,
            Op::TypeOfName(_) => 9,
            Op::DeclareVar(_) => 10,
            Op::DeclareLexical(..) => 11,
            Op::Get(_) => 12,
            Op::Set(_) => 13,
            Op::Call(_) => 14,
            Op::CallMethod(..) => 15,
            Op::Binary(_) => 16,
            Op::Unary(_) => 17,
            Op::ToString => 18,
            Op::Jump(_) => 19,
            Op::JumpIfFalse(_) => 20,
            Op::JumpIfFalsePeek(_) => 21,
            Op::JumpIfTruePeek(_) => 22,
            Op::Dup => 23,
            Op::Pop => 24,
            Op::Array(_) => 25,
            Op::ObjectStart => 26,
            Op::Closure(_) => 27,
            Op::Update(..) => 28,
            Op::LoadBinaryStore(..) => 29,
            Op::JumpIfNameConstFalse(..) => 30,
            Op::LoadNameConstBinaryStore(..) => 31,
            Op::UpdatePop(..) => 32,
            Op::LoadMemberStore(..) => 33,
            Op::StoreMemberFromName(..) => 34,
            Op::LoadSlot2(..) => 37,
            Op::BinarySlotConst(..) => 38,
            Op::BinarySlots(..) => 39,
            Op::GetSlot(..) => 40,
            Op::StoreSlotFromSlot(..) => 41,
            Op::UpdateSlotPop(..) => 42,
            Op::JumpIfBinaryFalse(..) => 43,
            Op::JumpIfSlotCmpFalse(..) => 44,
            Op::JumpIfSlotConstCmpFalse(..) => 45,
            Op::Line(_) => 35,
            Op::Return => 36,
        }
    }

    struct Prof {
        times: [Duration; 46],
        funcs: HashMap<String, (u64, Duration)>,
        cur: String,
        /// Source line from the last `Op::Line` executed in this thread.
        cur_line: u32,
        /// Nesting of `run` calls; a timer or a script is depth 1.
        depth: u32,
        ops: u64,
        /// Instructions since the last time window closed.
        win: u64,
        ticks: u64,
        /// All time spent inside the VM (outermost `run` entry to exit).
        span: Duration,
        /// Start of the current outermost `run`, kept apart from the window
        /// clock so the windows cannot steal it.
        span_start: Option<Instant>,
        last_idx: usize,
        last: Option<Instant>,
    }

    impl Default for Prof {
        fn default() -> Prof {
            Prof {
                times: [Duration::ZERO; 46],
                funcs: HashMap::new(),
                cur: String::new(),
                cur_line: 0,
                depth: 0,
                ops: 0,
                win: 0,
                ticks: 0,
                span: Duration::ZERO,
                span_start: None,
                last_idx: 0,
                last: None,
            }
        }
    }

    thread_local! {
        static PROF: RefCell<Prof> = RefCell::new(Prof::default());
        /// Time spent in native (host) calls, keyed by the API name. Only
        /// filled when the profiler is on, so a normal run pays one flag test
        /// per native call and nothing else.
        static NATIVES: RefCell<HashMap<String, (u64, Duration)>> = RefCell::new(HashMap::new());
    }

    /// Per-opcode counters. One relaxed `fetch_add` per dispatch keeps the
    /// counting under a few nanoseconds; the slower window bookkeeping runs
    /// once every `WINDOW` instructions.
    static COUNTS: [AtomicU64; 46] = [const { AtomicU64::new(0) }; 46];
    static OPS: AtomicU64 = AtomicU64::new(0);
    static ON: AtomicBool = AtomicBool::new(false);
    static CHECKED: AtomicBool = AtomicBool::new(false);

    /// Reads `VEYRA_PROFILE_JS` once, then a single relaxed load per check.
    #[inline]
    pub(super) fn on() -> bool {
        if !CHECKED.load(Ordering::Relaxed) && !CHECKED.swap(true, Ordering::Relaxed) {
            if std::env::var_os("VEYRA_PROFILE_JS").is_some() {
                ON.store(true, Ordering::Relaxed);
            }
        }
        ON.load(Ordering::Relaxed)
    }

    /// Count one dispatch, and close the current time window every `WINDOW`
    /// instructions.
    #[inline]
    pub(super) fn note(op: &Op) {
        if let Op::Line(line) = op {
            let _ = PROF.try_with(|cell| cell.borrow_mut().cur_line = *line);
        }
        let i = idx(op);
        COUNTS[i].fetch_add(1, Ordering::Relaxed);
        let n = OPS.fetch_add(1, Ordering::Relaxed) + 1;
        if n & (WINDOW - 1) == 0 {
            window(i);
        }
    }

    fn window(i: usize) {
        let now = Instant::now();
        let _ = PROF.try_with(|cell| {
            let mut p = cell.borrow_mut();
            let dt = p
                .last
                .map(|last| now.saturating_duration_since(last))
                .unwrap_or_default();
            if p.last.is_some() {
                let at = p.last_idx;
                p.times[at] += dt;
                p.ticks += 1;
                let cur = if p.cur_line > 0 {
                    format!("{}:{}", p.cur, p.cur_line)
                } else {
                    p.cur.clone()
                };
                match p.funcs.get_mut(&cur) {
                    Some(e) => e.1 += dt,
                    None => {
                        p.funcs.insert(cur, (0, dt));
                    }
                }
            }
            p.last = Some(now);
            p.last_idx = i;
        });
    }

    /// Enter a chunk. Returns the name to restore when it exits.
    pub(super) fn enter(name: &str) -> Option<String> {
        if !on() {
            return None;
        }
        let mut prev = None;
        let _ = PROF.try_with(|cell| {
            let mut p = cell.borrow_mut();
            prev = Some(p.cur.clone());
            p.cur = name.to_string();
            p.depth += 1;
            // One clock pair per outermost entry measures all VM time; the
            // event loop, image decoding and layout sit outside it.
            if p.depth == 1 {
                let now = Instant::now();
                p.span_start = Some(now);
                p.last = Some(now);
                p.win = 0;
            }
        });
        prev
    }

    pub(super) fn leave(prev: Option<String>) {
        if let Some(prev) = prev {
            let _ = PROF.try_with(|cell| {
                let mut p = cell.borrow_mut();
                p.cur = prev;
                p.depth = p.depth.saturating_sub(1);
                if p.depth == 0 {
                    if let Some(start) = p.span_start.take() {
                        p.span += Instant::now().saturating_duration_since(start);
                    }
                    p.last = None;
                }
            });
        }
    }

    /// Add one native call to the opt-in report. The caller has already
    /// checked `native_on()`.
    pub fn note_native(name: &str, elapsed: Duration) {
        let _ = NATIVES.try_with(|cell| {
            let mut m = cell.borrow_mut();
            let e = m.entry(name.to_string()).or_insert((0, Duration::ZERO));
            e.0 += 1;
            e.1 += elapsed;
        });
    }

    /// `None` when profiling was off. Sorted by time, then by count.
    pub fn report() -> Option<String> {
        if !on() {
            return None;
        }
        let ops = OPS.load(Ordering::Relaxed);
        if ops == 0 {
            return None;
        }
        let counts: Vec<u64> = (0..46).map(|i| COUNTS[i].load(Ordering::Relaxed)).collect();
        PROF.try_with(|cell| {
            let p = cell.borrow();
            let total = p.span.max(Duration::from_nanos(1));
            let attributed: Duration = p.times.iter().sum();
            let mut out = String::new();
            out.push_str(&format!(
                "[js-profile] {} instructions, {:.2} s inside the VM ({:.1} ns/op), {} time windows worth {:.2} s ({:.0}% attributed)\n",
                ops,
                total.as_secs_f64(),
                total.as_secs_f64() * 1e9 / ops as f64,
                p.ticks,
                attributed.as_secs_f64(),
                attributed.as_secs_f64() * 100.0 / total.as_secs_f64(),
            ));
            out.push_str("@opcode time (self, sampled)\n");
            let mut rows: Vec<(usize, u64, Duration)> =
                (0..46).map(|i| (i, counts[i], p.times[i])).collect();
            rows.sort_by(|a, b| b.2.cmp(&a.2));
            for (i, count, time) in rows.iter().take(12) {
                if *count == 0 {
                    continue;
                }
                out.push_str(&format!(
                    "  {:<20} {:>13} ops  {:>6.1}% count  {:>8.3} s  {:>6.1}% time  {:>7.1} ns/op\n",
                    NAMES[*i],
                    count,
                    *count as f64 * 100.0 / ops as f64,
                    time.as_secs_f64(),
                    time.as_secs_f64() * 100.0 / attributed.as_secs_f64().max(1e-9),
                    time.as_secs_f64() * 1e9 / *count as f64,
                ));
            }
            out.push_str("@function time (sampled)\n");
            let mut fns: Vec<(&String, &(u64, Duration))> = p.funcs.iter().collect();
            fns.sort_by(|a, b| b.1 .1.cmp(&a.1 .1));
            for (name, (fops, time)) in fns.iter().take(40) {
                out.push_str(&format!(
                    "  {:>8.3} s  {:>6.1}%  {:>10} ops\t{}\n",
                    time.as_secs_f64(),
                    time.as_secs_f64() * 100.0 / attributed.as_secs_f64().max(1e-9),
                    fops,
                    name
                ));
            }
            let mut natives: Vec<(String, (u64, Duration))> = NATIVES
                .try_with(|cell| cell.borrow().iter().map(|(k, v)| (k.clone(), *v)).collect())
                .unwrap_or_default();
            natives.sort_by(|a, b| b.1 .1.cmp(&a.1 .1));
            if !natives.is_empty() {
                out.push_str("@native call time (sampled)\n");
                for (name, (ncalls, time)) in natives.iter().take(30) {
                    out.push_str(&format!(
                        "  {:>8.3} s  {:>10} calls  {:>9.1} us/call\t{}\n",
                        time.as_secs_f64(),
                        ncalls,
                        time.as_secs_f64() * 1e6 / (*ncalls).max(1) as f64,
                        name
                    ));
                }
            }
            Some(out)
        })
        .ok()
        .flatten()
    }
}

/// Print the VM profile collected so far, when `VEYRA_PROFILE_JS` is set.
pub fn profile_report() -> Option<String> {
    profile::report()
}

pub(crate) fn native_profile_on() -> bool {
    profile::on()
}

pub(crate) fn native_profile_add(name: &str, elapsed: std::time::Duration) {
    profile::note_native(name, elapsed);
}

struct ProfScope(Option<String>);

impl Drop for ProfScope {
    fn drop(&mut self) {
        profile::leave(self.0.take());
    }
}
