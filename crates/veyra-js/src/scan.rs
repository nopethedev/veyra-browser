//! Does a function body need its own `arguments` object?
//!
//! Every call used to build one: an array-like object, two `define`s and a
//! property on the function environment. That was 60 % of the cost of a call
//! (2845 ns down to 1135 ns per call in `scripts/js_bench.mjs` when it was
//! skipped). Most functions never look at `arguments`, so the binding is only
//! built when the body can reach it.
//!
//! The scan is deliberately conservative: it answers `true` whenever the
//! identifier appears anywhere in the body, in any nested arrow function
//! (arrows see the enclosing `arguments`), in a default value or in a class
//! field, and whenever the body calls `eval` or `Function` directly, because
//! those can read the binding without naming it in the source. Nested
//! non-arrow functions are skipped: they have their own `arguments`.

use crate::ast::*;

/// `true` when the body of `node` may read `arguments`.
pub fn needs_arguments(node: &FnNode) -> bool {
    body_mentions(&node.body) || node.params.iter().any(pattern_mentions)
}

fn body_mentions(body: &FnBody) -> bool {
    match body {
        FnBody::Block(stmts) => stmts.iter().any(stmt_mentions),
        FnBody::Expr(expr) => expr_mentions(expr),
    }
}

fn stmt_mentions(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Located { stmt, .. } => stmt_mentions(stmt),
        Stmt::Expr(e) => expr_mentions(e),
        Stmt::Block(stmts) => stmts.iter().any(stmt_mentions),
        Stmt::Empty | Stmt::Debugger | Stmt::Break(_) | Stmt::Continue(_) => false,
        Stmt::Var { decls, .. } => decls
            .iter()
            .any(|(p, e)| pattern_mentions(p) || e.as_ref().map(expr_mentions).unwrap_or(false)),
        // A declaration creates its own function or class scope.
        Stmt::FuncDecl(_) => false,
        Stmt::ClassDecl(class) => class_mentions(class),
        Stmt::If { test, cons, alt } => {
            expr_mentions(test)
                || stmt_mentions(cons)
                || alt.as_ref().map(|s| stmt_mentions(s)).unwrap_or(false)
        }
        Stmt::For { init, test, update, body } => {
            init.as_ref().map(|s| stmt_mentions(s)).unwrap_or(false)
                || test.as_ref().map(expr_mentions).unwrap_or(false)
                || update.as_ref().map(expr_mentions).unwrap_or(false)
                || stmt_mentions(body)
        }
        Stmt::ForIn { left, right, body, .. } => {
            for_left_mentions(left) || expr_mentions(right) || stmt_mentions(body)
        }
        Stmt::While { test, body } | Stmt::DoWhile { body, test } => {
            expr_mentions(test) || stmt_mentions(body)
        }
        Stmt::Return(e) => e.as_ref().map(expr_mentions).unwrap_or(false),
        Stmt::Throw(e) => expr_mentions(e),
        Stmt::Try { body, catch, finally } => {
            stmt_mentions(body)
                || catch
                    .as_ref()
                    .map(|(p, s)| {
                        p.as_ref().map(pattern_mentions).unwrap_or(false) || stmt_mentions(s)
                    })
                    .unwrap_or(false)
                || finally.as_ref().map(|s| stmt_mentions(s)).unwrap_or(false)
        }
        Stmt::Switch { disc, cases } => {
            expr_mentions(disc)
                || cases.iter().any(|(test, stmts)| {
                    test.as_ref().map(expr_mentions).unwrap_or(false)
                        || stmts.iter().any(stmt_mentions)
                })
        }
        Stmt::Labeled { body, .. } => stmt_mentions(body),
        Stmt::With { object, body } => expr_mentions(object) || stmt_mentions(body),
    }
}

fn for_left_mentions(left: &ForLeft) -> bool {
    match left {
        ForLeft::Var(_, p) | ForLeft::Pat(p) => pattern_mentions(p),
    }
}

fn pattern_mentions(pattern: &Pattern) -> bool {
    match pattern {
        Pattern::Ident(_) => false,
        Pattern::Array { items, rest } => {
            items.iter().flatten().any(pattern_mentions)
                || rest.as_ref().map(|p| pattern_mentions(p)).unwrap_or(false)
        }
        Pattern::Object { props, rest } => {
            props
                .iter()
                .any(|(key, pat, default)| {
                    key_mentions(key)
                        || pat.as_ref().map(pattern_mentions).unwrap_or(false)
                        || default.as_ref().map(expr_mentions).unwrap_or(false)
                })
                || rest.as_ref().map(|p| pattern_mentions(p)).unwrap_or(false)
        }
        Pattern::Default(inner, default) => pattern_mentions(inner) || expr_mentions(default),
        Pattern::Rest(inner) => pattern_mentions(inner),
    }
}

fn key_mentions(key: &PropKey) -> bool {
    match key {
        PropKey::Static(_) => false,
        PropKey::Computed(e) => expr_mentions(e),
    }
}

fn class_mentions(class: &ClassNode) -> bool {
    class.super_class.as_ref().map(expr_mentions).unwrap_or(false)
        || class.members.iter().any(|m| {
            key_mentions(&m.key) || m.value.as_ref().map(fn_or_expr_mentions).unwrap_or(false)
        })
}

/// A function expression: only arrows see the enclosing `arguments`.
fn fn_or_expr_mentions(expr: &Expr) -> bool {
    match expr {
        Expr::Function(f) => {
            if f.is_arrow {
                needs_arguments(f)
            } else {
                false
            }
        }
        other => expr_mentions(other),
    }
}

fn expr_mentions(expr: &Expr) -> bool {
    match expr {
        Expr::Ident(name) => name == "arguments",
        Expr::Number(_)
        | Expr::BigInt(_)
        | Expr::String(_)
        | Expr::Bool(_)
        | Expr::Null
        | Expr::Undefined
        | Expr::This
        | Expr::NewTarget
        | Expr::Super
        | Expr::Regex { .. }
        | Expr::ImportMeta => false,
        Expr::Array(items) => items
            .iter()
            .flatten()
            .any(expr_mentions),
        Expr::Object(props) => props.iter().any(|p| {
            key_mentions(&p.key) || p.value.as_ref().map(fn_or_expr_mentions).unwrap_or(false)
        }),
        Expr::Function(f) => fn_or_expr_mentions(&Expr::Function(f.clone())),
        Expr::Class(class) => class_mentions(class),
        Expr::Template { exprs, .. } => exprs.iter().any(expr_mentions),
        Expr::TaggedTemplate { tag, exprs, .. } => {
            expr_mentions(tag) || exprs.iter().any(expr_mentions)
        }
        Expr::Unary(_, e) | Expr::Spread(e) | Expr::Await(e, _) | Expr::DynamicImport(e) => {
            expr_mentions(e)
        }
        Expr::Update { target, .. } => expr_mentions(target),
        Expr::Binary(_, l, r) | Expr::Logical(_, l, r) => expr_mentions(l) || expr_mentions(r),
        Expr::Conditional(c, a, b) => expr_mentions(c) || expr_mentions(a) || expr_mentions(b),
        Expr::Assign(_, target, value) => expr_mentions(target) || expr_mentions(value),
        Expr::Member { object, property, .. } => expr_mentions(object) || expr_mentions(property),
        Expr::Chain { base, ops } => {
            expr_mentions(base)
                || ops.iter().any(|op| match op {
                    ChainOp::Member { property, .. } => expr_mentions(property),
                    ChainOp::Call { args, .. } => args.iter().any(expr_mentions),
                })
        }
        Expr::Call { callee, args, .. } => {
            // `eval("arguments[0]")` reads the binding without naming it.
            if let Expr::Ident(name) = callee.as_ref() {
                if name == "eval" || name == "Function" {
                    return true;
                }
            }
            expr_mentions(callee) || args.iter().any(expr_mentions)
        }
        Expr::New { callee, args } => {
            if let Expr::Ident(name) = callee.as_ref() {
                if name == "Function" {
                    return true;
                }
            }
            expr_mentions(callee) || args.iter().any(expr_mentions)
        }
        Expr::Seq(exprs) => exprs.iter().any(expr_mentions),
        Expr::Yield { value, .. } => value.as_ref().map(|e| expr_mentions(e)).unwrap_or(false),
        Expr::SuperCall(args) => args.iter().any(expr_mentions),
    }
}

#[cfg(test)]
mod tests {
    use crate::parser::parse_program;

    fn needs(src: &str) -> bool {
       	        let program = parse_program(src).expect("parse");
        let Some(stmt) = program.first() else { panic!("empty") };
        match stmt {
            crate::ast::Stmt::Located { stmt, .. } => match stmt.as_ref() {
                crate::ast::Stmt::FuncDecl(f) => super::needs_arguments(f.as_ref()),
                other => panic!("unexpected {other:?}"),
            },
            crate::ast::Stmt::FuncDecl(f) => super::needs_arguments(f.as_ref()),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn plain_function_does_not_need_arguments() {
        assert!(!needs("function f(a, b) { return a + b; }"));
    }

    #[test]
    fn direct_read_of_arguments_counts() {
        assert!(needs("function f() { return arguments.length; }"));
        assert!(needs("function f() { return typeof arguments; }"));
        assert!(needs("function f() { return [...arguments]; }"));
    }

    #[test]
    fn nested_arrow_sees_outer_arguments_but_a_function_does_not() {
        assert!(needs("function f() { return () => arguments[0]; }"));
        assert!(!needs("function f() { return function () { return arguments[0]; }; }"));
    }

    #[test]
    fn dynamic_code_counts() {
        assert!(needs("function f() { return eval('arguments[0]'); }"));
        assert!(needs("function f() { return new Function('return 1'); }"));
    }
}
