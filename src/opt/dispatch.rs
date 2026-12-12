//! Dense integer cases after named constants have been resolved. A packed
//! lookup uses a literal, so it needs neither linear memory nor a data segment.
use super::*;

fn number(e: &Expr) -> Option<i32> {
    match e {
        Expr::Lit(LitVal::Int(n), None | Some(Ty::Int)) => i32::try_from(*n).ok(),
        _ => None,
    }
}

fn tail(b: &Block) -> Option<&Expr> {
    if !b.stmts.is_empty() {
        return None;
    }
    b.tail.as_deref()
}

struct Cases {
    index: Expr,
    values: Vec<i32>,
    default: i32,
}

impl Cases {
    fn read(mut e: &Expr, locals: &HashSet<String>) -> Option<Self> {
        let mut cases = std::collections::BTreeMap::new();
        let mut selector = None;
        while let Expr::If {
            label: None,
            params,
            cond,
            results: None,
            ty: None,
            then,
            els: Some(els),
        } = e
        {
            if !params.is_empty() || cases.len() >= 32 {
                return None;
            }
            let Expr::Binary(BinOp::Eq, a, b) = &**cond else {
                return None;
            };
            let Expr::Var(n) = &**a else { return None };
            if !locals.contains(n) || selector.get_or_insert(n) != &n {
                return None;
            }
            if cases.insert(number(b)?, number(tail(then)?)?).is_some() {
                return None;
            }
            e = tail(els)?;
        }
        let default = number(e)?;
        let lo = *cases.first_key_value()?.0;
        let hi = *cases.last_key_value()?.0;
        if cases.len() < 4 || hi as i64 - lo as i64 + 1 != cases.len() as i64 {
            return None;
        }
        let x = Expr::Var(selector?.clone());
        let index = if lo == 0 {
            x
        } else {
            bin(BinOp::Sub, x, lit(lo))
        };
        Some(Self {
            index,
            values: cases.into_values().collect(),
            default,
        })
    }

    fn packed(&self) -> Option<Expr> {
        let bits = self
            .values
            .iter()
            .map(|v| 32 - v.leading_zeros())
            .max()?
            .max(1);
        if bits * self.values.len() as u32 > 32 {
            return None;
        }
        let packed = self
            .values
            .iter()
            .rev()
            .fold(0u32, |acc, &v| (acc << bits) | v as u32);
        let count = self.values.len() as i32;
        let shift = if bits == 1 {
            self.index.clone()
        } else {
            bin(BinOp::Mul, self.index.clone(), lit(bits as i32))
        };
        let value = bin(
            BinOp::And,
            op("i32.shr_u", lit(packed as i32), shift),
            lit((1 << bits) - 1),
        );
        // Keep the default for negative, out-of-range and unchecked selectors.
        Some(Expr::If {
            label: None,
            params: vec![],
            results: None,
            ty: None,
            cond: Box::new(op("i32.lt_u", self.index.clone(), lit(count))),
            then: value_block(value),
            els: Some(value_block(lit(self.default))),
        })
    }

    fn table(&self) -> Expr {
        let labels: Vec<_> = (0..self.values.len())
            .map(|i| format!("dispatch:{i}"))
            .collect();
        let exit = "dispatch:result";
        let fallback = "dispatch:default";
        let mut body = vec![Stmt::BrTable(
            labels.clone(),
            fallback.into(),
            None,
            self.index.clone(),
        )];
        for (label, &v) in labels.iter().zip(&self.values) {
            body = vec![
                Stmt::Expr(block(label, body)),
                Stmt::Br(exit.into(), Some(lit(v))),
            ];
        }
        Expr::Block {
            label: exit.into(),
            params: vec![],
            results: vec![Ty::Int],
            ty: None,
            catches: None,
            body: Block {
                stmts: vec![Stmt::Expr(block(fallback, body))],
                tail: Some(Box::new(lit(self.default))),
            },
        }
    }
}

fn value_block(x: Expr) -> Block {
    Block {
        stmts: vec![],
        tail: Some(Box::new(x)),
    }
}
fn block(name: &str, stmts: Vec<Stmt>) -> Expr {
    Expr::Block {
        label: name.into(),
        params: vec![],
        results: vec![],
        ty: None,
        catches: None,
        body: Block { stmts, tail: None },
    }
}
fn lit(n: i32) -> Expr {
    int_lit(n as i128, Ty::Int)
}
fn bin(op: BinOp, a: Expr, b: Expr) -> Expr {
    Expr::Binary(op, Box::new(a), Box::new(b))
}
fn op(name: &str, a: Expr, b: Expr) -> Expr {
    Expr::Op {
        name: name.into(),
        imms: vec![],
        keys: vec![],
        args: vec![a, b],
    }
}

pub(super) fn run(m: &mut Module, goal: Goal, notes: &mut Notes, report: Option<&mut Facts>) {
    // Find complete chains before touching their suffixes. Never collapse
    // repeated reads of a global, a stack temp, or an effectful expression.
    let mut changes = Vec::new();
    for (i, item) in m.items.iter().enumerate() {
        let Item::Func(f) = item else { continue };
        if has_let(f) || labels(f).iter().any(|n| n.starts_with("dispatch:")) {
            continue;
        }
        let locals: HashSet<_> = f
            .params
            .iter()
            .filter(|p| p.ty == Ty::Int)
            .map(|p| p.name.clone())
            .chain(
                f.locals
                    .iter()
                    .filter(|l| l.ty == Ty::Int)
                    .map(|l| l.name.clone()),
            )
            .collect();
        let mut longest = None;
        walk_func(f, &mut |n| {
            if let Node::Expr(e @ Expr::If { .. }) = n
                && let Some(c) = Cases::read(e, &locals)
                && longest
                    .as_ref()
                    .is_none_or(|(_, best): &(_, Cases)| c.values.len() > best.values.len())
            {
                longest = Some((e.clone(), c));
            }
        });
        if let Some((old, cases)) = longest {
            changes.push((i, old, cases));
        }
    }
    if changes.is_empty() {
        return;
    }
    let Some(before) = shipped_sizes(m) else {
        return;
    };
    let mut trial = m.clone();
    let mut packed = 0;
    for (i, old, cases) in &changes {
        let Item::Func(f) = &mut trial.items[*i] else {
            unreachable!()
        };
        let mut replacement = Some(if let Some(v) = cases.packed() {
            packed += 1;
            v
        } else {
            cases.table()
        });
        each_func_expr_mut(f, &mut |e| {
            if e == old
                && let Some(new) = replacement.take()
            {
                *e = new;
            }
        });
    }
    let Some(after) = shipped_sizes(&trial) else {
        return;
    };
    if goal != Goal::Speed && (after.0 > before.0 || goal == Goal::Balanced && after.1 > before.1) {
        return;
    }
    *m = trial;
    if let Some(facts) = report {
        facts.findings.push(
            Finding::new("dispatch", "Lowered dense integer cases", "applied")
                .delta(after.0 - before.0, after.1 - before.1)
                .metric("packed_lookups", packed)
                .metric("branch_tables", changes.len() - packed),
        );
    }
    let note = format!(
        "dense integer cases: {packed} packed lookups, {} br_table dispatches ({:+} shipped bytes, {:+} gzipped)",
        changes.len() - packed,
        after.0 - before.0,
        after.1 - before.1
    );
    notes.size.push(note.clone());
    if goal == Goal::Speed {
        notes.speed.push(note);
    }
}
