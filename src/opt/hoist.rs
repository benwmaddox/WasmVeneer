//! Move pure, nontrivial integer work into a while loop's preheader for the speed goal.
use super::*;

pub(super) fn run(m: &mut Module, notes: &mut Notes, mut report: Option<&mut Facts>) {
    for item in &mut m.items {
        let Item::Func(f) = item else { continue };
        // These names are in scope at every preheader. In particular this excludes
        // globals (a call can change them), stack temporaries and block parameters.
        let locals: HashMap<_, _> = f
            .params
            .iter()
            .map(|p| (p.name.clone(), p.ty))
            .chain(f.locals.iter().map(|l| (l.name.clone(), l.ty)))
            .filter(|(_, t)| t.is_integer())
            .collect();
        if locals.is_empty() {
            continue;
        }
        let mut serial = 0;
        each_block_mut(&mut f.body, &mut |e| match e {
            Expr::If { then, els, .. } => {
                block(then, &locals, &mut serial);
                if let Some(b) = els {
                    block(b, &locals, &mut serial);
                }
            }
            Expr::Block { body, .. } | Expr::Loop { body, .. } => block(body, &locals, &mut serial),
            _ => {}
        });
        block(&mut f.body, &locals, &mut serial);
        if serial > 0 {
            if let Some(facts) = report.as_deref_mut() {
                facts.findings.push(
                    Finding::new(
                        "hoist",
                        format!("Moved invariant arithmetic before loops in {}", f.name),
                        "applied",
                    )
                    .metric("function", f.name.as_str())
                    .metric("expressions", serial),
                );
            }
            notes.speed.push(format!(
                "fn {}: moved {serial} invariant integer expression{} before while loops",
                f.name,
                if serial == 1 { "" } else { "s" }
            ));
        }
    }
}

fn block(b: &mut Block, locals: &HashMap<String, Ty>, serial: &mut usize) {
    if !b.stmts.iter().any(|s| matches!(s, Stmt::While { .. })) {
        return;
    }
    for mut s in std::mem::take(&mut b.stmts) {
        if matches!(s, Stmt::While { .. }) {
            let mut stable = locals.clone();
            // Include writes in the test, nested control flow, and tee expressions.
            walk_stmt(&s, &mut |node| match node {
                Node::Stmt(Stmt::Assign(n, _)) | Node::Expr(Expr::Tee(n, _)) => {
                    stable.remove(n);
                }
                Node::Stmt(Stmt::Local(l)) => {
                    stable.remove(&l.name);
                }
                Node::Stmt(Stmt::Let(ns, _)) => {
                    for n in ns {
                        stable.remove(n);
                    }
                }
                Node::Expr(
                    Expr::Block { params, .. }
                    | Expr::Loop { params, .. }
                    | Expr::If { params, .. },
                ) => {
                    for p in params {
                        stable.remove(&p.name);
                    }
                }
                _ => {}
            });
            let Stmt::While { cond, body, .. } = &mut s else {
                unreachable!()
            };
            block(body, locals, serial);
            let mut saved: Vec<Local> = vec![];
            let mut lift = |e: &mut Expr| {
                let Some((ty, ops)) = arithmetic(e, &stable) else {
                    return;
                };
                if ops < 3 {
                    return;
                }
                if let Some(l) = saved.iter().find(|l| l.init.as_ref() == Some(e)) {
                    *e = Expr::Var(l.name.clone());
                    return;
                }
                *serial += 1;
                let name = format!("hoisted:{serial}");
                let init = Some(std::mem::replace(e, Expr::Var(name.clone())));
                saved.push(Local { name, ty, init });
            };
            each_expr_mut(cond, &mut lift);
            each_block_mut(body, &mut lift);
            b.stmts.extend(saved.into_iter().map(Stmt::Local));
        }
        b.stmts.push(s);
    }
}

/// Even when the body never executes, these operations cannot trap or change state.
fn arithmetic(e: &Expr, stable: &HashMap<String, Ty>) -> Option<(Ty, usize)> {
    match e {
        Expr::Var(n) => Some((*stable.get(n)?, 0)),
        Expr::Lit(v, suffix) if v.ty(*suffix).is_integer() => Some((v.ty(*suffix), 0)),
        Expr::Binary(
            BinOp::Add
            | BinOp::Sub
            | BinOp::Mul
            | BinOp::And
            | BinOp::Or
            | BinOp::Xor
            | BinOp::Shl
            | BinOp::Shr,
            a,
            b,
        ) => {
            let (ty, left) = arithmetic(a, stable)?;
            let (other, right) = arithmetic(b, stable)?;
            (ty == other).then_some((ty, left + right + 1))
        }
        _ => None,
    }
}
