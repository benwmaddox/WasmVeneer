//! Read-only presentation of pre-tested Wasm loops. The exact decompiler
//! keeps these shapes since a source while emits a different branch layout.
use crate::ast::*;
use crate::comptime::{Node, each_expr_node, each_node};

pub(super) fn recover(f: &mut Func) {
    recover_block(&mut f.body, Some(&f.params));
}

fn recover_block(block: &mut Block, params: Option<&[Param]>) {
    let last = block.stmts.len().checked_sub(1);
    for (i, stmt) in block.stmts.iter_mut().enumerate() {
        if let Stmt::Expr(Expr::Loop {
            label,
            params: inputs,
            results,
            ty: None,
            body,
        }) = stmt
            && inputs.is_empty()
            && results.is_empty()
            && let Some(recovered) = guarded_loop(
                label,
                body,
                params.filter(|_| Some(i) == last),
                block.tail.as_deref(),
            )
        {
            *stmt = recovered;
        }
        match stmt {
            Stmt::Expr(Expr::Loop { body, .. } | Expr::Block { body, .. })
            | Stmt::While { body, .. } => recover_block(body, None),
            Stmt::Expr(Expr::If { then, els, .. }) => {
                recover_block(then, None);
                if let Some(b) = els {
                    recover_block(b, None);
                }
            }
            _ => {}
        }
    }
}

fn guarded_loop(
    label: &str,
    body: &Block,
    last_params: Option<&[Param]>,
    tail: Option<&Expr>,
) -> Option<Stmt> {
    let (guard, prefix) = body.stmts.split_last()?;
    let Stmt::Expr(Expr::If {
        label: None,
        params,
        cond,
        results,
        ty: None,
        then,
        els: None,
    }) = guard
    else {
        return None;
    };
    if body.tail.is_some()
        || then.tail.is_some()
        || !params.is_empty()
        || results.as_ref().is_some_and(|r| !r.is_empty())
        || !matches!(then.stmts.last(), Some(Stmt::Br(target, None)) if target == label)
    {
        return None;
    }

    // A second reference would lose its target when the loop label goes away.
    let mut refs = 0;
    each_node(body, &mut |node| match node {
        Node::Stmt(Stmt::Br(t, _) | Stmt::BrIf(t, _))
        | Node::Expr(Expr::BrIf { label: t, .. } | Expr::BrOn { label: t, .. })
            if t == label =>
        {
            refs += 1
        }
        Node::Stmt(Stmt::BrTable(ts, d, ..)) if d == label || ts.iter().any(|t| t == label) => {
            refs += 1
        }
        Node::Expr(Expr::Block {
            catches: Some(cs), ..
        }) if cs.iter().any(|c| c.label == label) => refs += 1,
        _ => {}
    });
    if refs != 1 {
        return None;
    }
    let mut inner = then.clone();
    inner.stmts.pop();
    let test = if prefix.is_empty() {
        (**cond).clone()
    } else {
        countdown(prefix, cond, last_params?, tail, &mut inner)?
    };
    Some(Stmt::While {
        label: None,
        cond: test,
        body: inner,
    })
}

// n = (old := n) - 1; if old != 0 { ...; br loop }
// The original also writes n and old on the final failed test. Discard
// those writes only for local parameters dead at function exit. Restrict
// this rewrite to the final top-level statement to exclude outer backedges.
fn countdown(
    prefix: &[Stmt],
    cond: &Expr,
    params: &[Param],
    tail: Option<&Expr>,
    inner: &mut Block,
) -> Option<Expr> {
    let [Stmt::Assign(n, Expr::Binary(BinOp::Sub, tmp, one))] = prefix else {
        return None;
    };
    let Expr::Tee(old, src) = &**tmp else {
        return None;
    };
    let Expr::Binary(BinOp::Ne, tested, zero) = cond else {
        return None;
    };
    if n == old
        || !matches!(&**one, Expr::Lit(LitVal::Int(1), _))
        || !matches!(&**zero, Expr::Lit(LitVal::Int(0), _))
        || !matches!(&**src, Expr::Var(v) if v == n)
        || !matches!(&**tested, Expr::Var(v) if v == old)
        || ![n, old]
            .iter()
            .all(|&v| params.iter().any(|p| p.name == *v && p.ty == Ty::Int))
    {
        return None;
    }
    let mut used = false;
    let mut check = |node| match node {
        Node::Expr(Expr::Var(v) | Expr::Tee(v, _)) | Node::Stmt(Stmt::Assign(v, _))
            if v == n || v == old =>
        {
            used = true
        }
        _ => {}
    };
    each_node(inner, &mut check);
    if let Some(tail) = tail {
        each_expr_node(tail, &mut check);
    }
    if used {
        return None;
    }
    inner.stmts.push(Stmt::Assign(
        n.clone(),
        Expr::Binary(BinOp::Sub, src.clone(), one.clone()),
    ));
    Some(Expr::Binary(BinOp::Ne, src.clone(), zero.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(body: &str) -> String {
        let wasm = crate::compile_source(
            &format!("export fn run(int n, int old) : int {{ int x = 0; {body} }}"),
            crate::Mode::Exact,
        )
        .unwrap();
        let mut m = crate::decompile::decompile(&wasm).unwrap();
        for item in &mut m.items {
            if let Item::Func(f) = item {
                recover(f);
            }
        }
        let src = crate::print::print(&m);
        crate::compile_source(&src, crate::Mode::Exact).unwrap();
        src
    }

    #[test]
    fn countdown_requires_dead_locals() {
        let src = "loop 'a { n = (old := n) - 1; if old != 0 { x = x + 1; br 'a; }; } x";
        let out = read(src);
        assert!(out.contains("while n != 0"), "{out}");
        assert!(out.contains("n = n - 1;"));
        let wasm = crate::compile_source(&out, crate::Mode::Exact).unwrap();
        let engine = wasmi::Engine::default();
        let m = wasmi::Module::new(&engine, &wasm[..]).unwrap();
        let mut store = wasmi::Store::new(&engine, ());
        let instance = wasmi::Linker::new(&engine)
            .instantiate_and_start(&mut store, &m)
            .unwrap();
        let run = instance
            .get_typed_func::<(i32, i32), i32>(&store, "run")
            .unwrap();
        for n in [0, 1, 5] {
            assert_eq!(run.call(&mut store, (n, 127)).unwrap(), n);
        }
        for change in [
            src.replace("} x", "} n"),
            src.replace("} x", "} old"),
            src.replace("x + 1", "x + n"),
            src.replace("x + 1", "x + old"),
        ] {
            assert!(!read(&change).contains("while "));
        }
    }

    #[test]
    fn single_backedge_only() {
        let src = "loop 'a { if n != 0 { n = n - 1; br 'a; }; } n";
        assert!(read(src).contains("while n != 0"));
        assert!(!read(&src.replace("n = n", "br_if 'a old != 0; n = n")).contains("while "));
    }
}
