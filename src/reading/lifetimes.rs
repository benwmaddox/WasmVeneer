//! Recover distinct uses of one wasm slot in the reading view.
use crate::ast::*;
use std::collections::{HashMap, HashSet};

/// A direct assignment in the function body dominates every following
/// statement. Nested writes can instead be conditional or loop-carried:
/// rename them with their enclosing lifetime, never start a new one there.
/// The decompiler assigns unique names even to block-scoped bindings.
pub(super) fn split(f: &mut Func, taken: &mut HashSet<String>) {
    let mut types = HashMap::new();
    let mut seen = HashSet::new();
    let mut current = HashMap::<String, String>::new();
    let mut versions = HashMap::<String, usize>::new();
    for p in &f.params {
        types.insert(p.name.clone(), p.ty);
        seen.insert(p.name.clone());
    }
    for l in &f.locals {
        types.insert(l.name.clone(), l.ty);
        if l.init.is_some() {
            seen.insert(l.name.clone());
        }
    }

    for s in &mut f.body.stmts {
        if let Stmt::Local(l) = s {
            types.insert(l.name.clone(), l.ty);
            if l.init.is_some() {
                seen.insert(l.name.clone());
            }
        }
        // Resolve reads and tees on the right before changing the binding.
        let mut update = |name: &mut String| {
            seen.insert(name.clone());
            if let Some(new) = current.get(name) {
                name.clone_from(new);
            }
        };
        let Stmt::Assign(name, rhs) = s else {
            visit_stmt(s, &mut update);
            continue;
        };
        let mut dependent = false;
        visit_expr(rhs, &mut |n| {
            dependent |= n == name;
            update(n);
        });
        let Some(&ty) = types.get(name) else {
            continue; // global
        };
        if seen.insert(name.clone()) || dependent {
            if let Some(new) = current.get(name) {
                name.clone_from(new);
            }
            continue;
        }
        let version = versions.entry(name.clone()).or_insert(1);
        let new = loop {
            *version += 1;
            let candidate = format!("{name}_{version}");
            if taken.insert(candidate.clone()) {
                break candidate;
            }
        };
        current.insert(name.clone(), new.clone());
        *s = Stmt::Local(Local {
            name: new,
            ty,
            init: Some(std::mem::replace(rhs, Expr::Tuple(vec![]))),
        });
    }
    if let Some(tail) = &mut f.body.tail {
        visit_expr(tail, &mut |n| {
            if let Some(new) = current.get(n) {
                n.clone_from(new);
            }
        });
    }
}

type Visit<'a> = dyn FnMut(&mut String) + 'a;

pub(super) fn visit_block(b: &mut Block, visit: &mut Visit<'_>) {
    for s in &mut b.stmts {
        visit_stmt(s, visit);
    }
    if let Some(e) = &mut b.tail {
        visit_expr(e, visit);
    }
}

fn visit_stmt(s: &mut Stmt, visit: &mut Visit<'_>) {
    match s {
        Stmt::Assign(n, e) => {
            visit_expr(e, visit);
            visit(n);
        }
        Stmt::Expr(e) | Stmt::Let(_, e) | Stmt::BrIf(_, e) => visit_expr(e, visit),
        Stmt::Local(Local { init, .. }) | Stmt::Return(init) | Stmt::Br(_, init) => {
            if let Some(e) = init {
                visit_expr(e, visit);
            }
        }
        Stmt::BrTable(_, _, v, e) => {
            if let Some(v) = v {
                visit_expr(v, visit);
            }
            visit_expr(e, visit);
        }
        Stmt::While { cond, body, .. } => {
            visit_expr(cond, visit);
            visit_block(body, visit);
        }
        Stmt::Break(_) | Stmt::Continue(_) | Stmt::Nop | Stmt::Unreachable | Stmt::Comment(_) => {}
    }
}

fn visit_expr(e: &mut Expr, visit: &mut Visit<'_>) {
    match e {
        Expr::Lit(..) => {}
        Expr::Var(n) => visit(n),
        Expr::Tee(n, x) => {
            visit_expr(x, visit);
            visit(n);
        }
        Expr::Unary(_, x) | Expr::Cast(x, _) | Expr::BrOn { value: x, .. } => visit_expr(x, visit),
        Expr::Binary(_, a, b)
        | Expr::BrIf {
            value: a, cond: b, ..
        } => {
            visit_expr(a, visit);
            visit_expr(b, visit);
        }
        Expr::Call(_, a) | Expr::Tuple(a) | Expr::Op { args: a, .. } => {
            for x in a {
                visit_expr(x, visit);
            }
        }
        Expr::If {
            params,
            cond,
            then,
            els,
            ..
        } => {
            for p in params {
                visit_expr(&mut p.init, visit);
            }
            visit_expr(cond, visit);
            visit_block(then, visit);
            if let Some(b) = els {
                visit_block(b, visit);
            }
        }
        Expr::Block { params, body, .. } | Expr::Loop { params, body, .. } => {
            for p in params {
                visit_expr(&mut p.init, visit);
            }
            visit_block(body, visit);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(src: &str) -> String {
        let mut module = crate::parser::parse(src).unwrap();
        let mut taken = HashSet::from(["x_2".to_owned()]);
        for item in &mut module.items {
            if let Item::Func(f) = item {
                split(f, &mut taken);
            }
        }
        let text = crate::print::print(&module);
        crate::compile_source(&text, crate::Mode::Exact).unwrap();
        text
    }

    #[test]
    fn independent_assignments_split_and_updates_stay_together() {
        let s = render(
            "export fn f(int x) : int {
            int a = x;
            x = 7;
            x = x + 2;
            a = x;
            x = 8;
            a + x
        }",
        );
        assert!(s.contains("int x_3 = 7;"), "{s}");
        assert!(s.contains("x_3 = x_3 + 2;"), "{s}");
        assert!(s.contains("int a_2 = x_3;"), "{s}");
        assert!(s.contains("a_2 + x_4"), "{s}");
    }

    #[test]
    fn do_not_split_conditional_or_loop_carried_writes() {
        let s = render(
            "export fn f(int x, int n) : int {
            x = 0;
            while n > 0 {
                if n == 2 { x = 5; }
                n = n - 1;
            }
            (x := x + 1)
        }",
        );
        assert!(s.contains("x_3 = 5;"), "{s}");
        assert!(!s.contains("x_4"), "{s}");
        assert!(s.contains("x_3 := x_3 + 1"), "{s}");
        let bytes = crate::compile_source(&s, crate::Mode::Exact).unwrap();
        let engine = wasmi::Engine::default();
        let module = wasmi::Module::new(&engine, &bytes[..]).unwrap();
        let mut store = wasmi::Store::new(&engine, ());
        let instance = wasmi::Linker::new(&engine)
            .instantiate_and_start(&mut store, &module)
            .unwrap();
        let f = instance
            .get_typed_func::<(i32, i32), i32>(&store, "f")
            .unwrap();
        for (passes, expected) in [(0, 1), (1, 1), (2, 6), (4, 6)] {
            assert_eq!(f.call(&mut store, (90, passes)).unwrap(), expected);
        }
    }
}
