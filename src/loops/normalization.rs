//! Bounded loops whose only work is conditional updates to a local. Once
//! none of the tests fire, the tested value is unchanged on later passes.
use super::*;

fn tested(e: &Expr) -> Option<&str> {
    let Expr::Binary(op, a, b) = e else {
        return None;
    };
    match op {
        BinOp::AndAlso | BinOp::OrElse => {
            let x = tested(a)?;
            (x == tested(b)?).then_some(x)
        }
        BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => match (&**a, &**b) {
            (Expr::Var(x), Expr::Lit(..)) | (Expr::Lit(..), Expr::Var(x)) => Some(x),
            _ => None,
        },
        _ => None,
    }
}

fn guard<'a>(e: &'a Expr, counter: &str) -> Option<&'a str> {
    let Expr::If {
        cond,
        params,
        then,
        els: None,
        ..
    } = e
    else {
        return None;
    };
    let x = tested(cond)?;
    if x == counter || !params.is_empty() || then.tail.is_some() {
        return None;
    }
    let mut changes_value = false;
    for stmt in &then.stmts {
        let Stmt::Assign(name, rhs) = stmt else {
            return None;
        };
        if name == counter || !LOCAL_NAMES.with(|names| names.borrow().contains(name)) {
            return None;
        }
        // Restrict this hint to local arithmetic. Calls, stores and hidden
        // writes in the RHS could change the induction variable or exit.
        let Expr::Binary(_, a, b) = rhs else {
            return None;
        };
        if !matches!(&**a, Expr::Var(v) if v == name) || !matches!(&**b, Expr::Lit(..)) {
            return None;
        }
        changes_value |= name == x;
    }
    changes_value.then_some(x)
}

fn candidate(l: LoopRef<'_>) -> Option<(&str, &str, u64, Vec<&Expr>)> {
    let (Some(Expr::Binary(BinOp::Lt, a, b)), body) = parts(l) else {
        return None;
    };
    let (Expr::Var(i), Expr::Lit(LitVal::Int(limit), _)) = (&**a, &**b) else {
        return None;
    };
    let bound = u64::try_from(*limit).ok()?;
    if bound < 16 || body.tail.is_some() || !LOCAL_NAMES.with(|names| names.borrow().contains(i)) {
        return None;
    }
    let (Stmt::Assign(target, value), work) = body.stmts.split_last()? else {
        return None;
    };
    if target != i || !is_plus_one(i, value) {
        return None;
    }
    // Decompilers often keep a plain block around the conditional work.
    let (work, tail) = match work {
        [
            Stmt::Expr(Expr::Block {
                body,
                params,
                catches: None,
                results,
                ..
            }),
        ] if params.is_empty() && results.is_empty() => (&body.stmts[..], body.tail.as_deref()),
        _ => (work, None),
    };
    let mut arms = work
        .iter()
        .map(|stmt| match stmt {
            Stmt::Expr(e) => Some(e),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    arms.extend(tail);
    let (first, rest) = arms.split_first()?;
    let value = guard(first, i)?;
    if !rest.iter().all(|e| guard(e, i) == Some(value)) {
        return None;
    }
    Some((i, value, bound, arms))
}

pub(super) fn report(
    out: &mut String,
    pad: &str,
    l: LoopRef<'_>,
    ctx: &mut Review<'_>,
    number: usize,
) {
    let Some((counter, value, bound, arms)) = candidate(l) else {
        return;
    };
    let passes = ctx
        .profile
        .samples
        .get(&std::ptr::from_ref(parts(l).1))
        .map(|s| s.passes);
    let idle = passes.and_then(|n| {
        // Multiple updates can fire in one pass. Subtracting their sum
        // from the pass count gives a lower bound on passes with no work.
        let updates = arms.iter().try_fold(0u128, |total, &e| {
            let &(_, yes, no) = ctx.profile.arms.get(&std::ptr::from_ref(e))?;
            (yes.checked_add(no) == Some(n)).then_some(total + yes as u128)
        })?;
        Some((n as u128).saturating_sub(updates) as u64)
    });
    if idle == Some(0) {
        return;
    }
    let mut action = format!("Stop when no update to `{value}` is needed (limit {bound})");
    if let (Some(n), Some(skipped)) = (passes, idle) {
        action.push_str(&format!(". At least {skipped}/{n} passes made no update"));
    }
    let warning = format!("Keep the limit and preserve the final `{counter}` if used later.");
    out.push_str(&format!("{pad}hint: {action}. {warning}\n"));
    ctx.facts.findings.push(
        Finding::new("normalization", action, "estimated")
            .at(ctx.function, number)
            .warn(warning)
            .metric("bound", bound)
            .metric("passes", passes)
            .metric("idle_passes", idle),
    );
}
