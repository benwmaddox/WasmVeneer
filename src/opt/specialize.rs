//! A kept helper can still disappear at a particular call. For example, a literal mode
//! can select an identity arm while the other calls still need the expensive arm.
use super::*;

/// Only substitute cheap arguments whose evaluation can be dropped or repeated. After
/// folding, require a single value so no labels, control flow or callee names escape.
fn value(locals: &HashSet<&str>, callee: &Func, args: &[Expr]) -> Option<Expr> {
    if args.len() != callee.params.len() || !args.iter().any(|a| matches!(a, Expr::Lit(..))) {
        return None;
    }
    let mut vars = HashMap::new();
    for (p, a) in callee.params.iter().zip(args) {
        match a {
            Expr::Lit(v, suffix) if v.ty(*suffix) == p.ty => {}
            Expr::Var(n) if locals.contains(n.as_str()) => {}
            _ => return None,
        }
        vars.insert(p.name.clone(), a.clone());
    }
    let mut result = callee.body.tail.as_deref()?.clone();
    rename_expr(&mut result, &vars, &HashMap::new(), "");
    fold_expr(&mut result);
    matches!(result, Expr::Lit(..) | Expr::Var(_)).then_some(result)
}

/// Bound both the amount of substitution and the number of full trial encodes. Visit
/// sites in source order and try identical calls in the same caller together.
pub(super) fn run(m: &mut Module, goal: Goal, notes: &mut Notes, mut report: Option<&mut Facts>) {
    let mut leaves = HashMap::new();
    for item in &m.items {
        if let Item::Func(f) = item
            && f.results.len() == 1
            && f.locals.is_empty()
            && f.body.stmts.is_empty()
            && size(f) <= 128
            && calls(f).is_empty()
            && !has_local_stmt(f)
            && inline_refusal(f, false, 0, Goal::Speed).is_none()
            && global_uses(f).is_empty()
        {
            leaves.insert(&f.name, f);
        }
    }
    let mut sites = Vec::new();
    for item in &m.items {
        if leaves.is_empty() || sites.len() >= 12 {
            break;
        }
        let Item::Func(f) = item else { continue };
        let locals = std::cell::LazyCell::new(|| {
            f.params
                .iter()
                .map(|p| p.name.as_str())
                .chain(all_locals(f).into_iter().map(|l| l.name.as_str()))
                .collect()
        });
        walk_func(f, &mut |node| {
            if sites.len() < 12
                && let Node::Expr(call @ Expr::Call(name, args)) = node
                && let Some(callee) = leaves.get(name)
                && !sites
                    .iter()
                    .any(|(caller, old, _)| caller == &f.name && old == call)
                && let Some(result) = value(&locals, callee, args)
            {
                sites.push((f.name.clone(), call.clone(), result));
            }
        });
    }
    if sites.is_empty() {
        return;
    }
    let Some(mut before) = shipped_sizes(m) else {
        return;
    };
    for (caller, call, result) in sites {
        let mut trial = m.clone();
        let mut changed = false;
        for item in &mut trial.items {
            if let Item::Func(f) = item
                && f.name == caller
            {
                each_func_expr_mut(f, &mut |e| {
                    if *e == call {
                        *e = result.clone();
                        changed = true;
                    }
                });
                fold_block(&mut f.body);
            }
        }
        if !changed {
            continue;
        }
        shake(&mut trial);
        if let Some(after) = shipped_sizes(&trial)
            && after.0 <= before.0
            && (goal == Goal::Size || after.1 <= before.1)
        {
            if let Some(facts) = report.as_deref_mut()
                && let Expr::Call(callee, _) = &call
            {
                facts.findings.push(
                    Finding::new(
                        "specialize",
                        format!("Specialized {callee} in {caller}"),
                        "applied",
                    )
                    .delta(after.0 - before.0, after.1 - before.1)
                    .metric("caller", caller.as_str())
                    .metric("callee", callee.as_str()),
                );
            }
            notes.size.push(format!(
                "specialized `{}` in {caller} to `{}` ({:+} bytes shipped, {:+} gzipped)",
                crate::print::expr_text(&call),
                crate::print::expr_text(&result),
                after.0 - before.0,
                after.1 - before.1
            ));
            *m = trial;
            before = after;
        }
    }
}
