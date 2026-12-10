//! Optimizations on the syntax tree, run before compiling:
//!
//! - inlining: a call is replaced by the function's body. Which calls depends on the goal (`Goal`): with no
//!   goal, small functions and functions called from one place; for speed, every function that can be; for
//!   size, those whose inlining does not make the module bigger.
//! - constant folding: `2 * 3 + 1` becomes `7`; `if true { a } else { b }` becomes `a`.
//! - tree shaking: functions, imports, globals and memory that nothing
//!   exported can reach are removed.
//!
//! Every change keeps what the program does. The source has already been
//! type-checked by an exact compile, so these passes can trust the types.

use crate::ast::*;
use std::collections::{HashMap, HashSet};

/// Functions up to this many syntax-tree nodes are inlined at every call (with no goal given).
const INLINE_SIZE: usize = 16;

/// What the optimizer aims for. Only inlining differs; folding, tree shaking and data joining help both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Goal {
    /// No goal given: inline functions of up to `INLINE_SIZE` nodes, and functions with one caller.
    Balanced,
    /// Inline every function that can be, whatever its size and number of callers: a call costs time, a copy
    /// only bytes.
    Speed,
    /// Inline a function only where a trial build shows the module does not get bigger.
    Size,
}

impl Goal {
    pub fn name(self) -> &'static str {
        match self {
            Goal::Balanced => "balanced",
            Goal::Speed => "speed",
            Goal::Size => "size",
        }
    }
}

/// What the optimizer left undone and why, in two parts: what bears on speed (calls that stayed) and what bears
/// on size (what inlining did to the bytes, functions removed, data segments).
#[derive(Default)]
pub struct Notes {
    pub speed: Vec<String>,
    pub size: Vec<String>,
}

pub fn optimize(m: &mut Module) {
    optimize_for(m, Goal::Balanced);
}

/// Optimizes `m` for `goal`, and says what the optimizer left undone and why (see `Notes`).
pub fn optimize_for(m: &mut Module, goal: Goal) -> Notes {
    let funcs_before: Vec<String> = m
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Func(f) => Some(f.name.clone()),
            _ => None,
        })
        .collect();
    let mut notes = Notes::default();
    // what each size trial did to the bytes (after minus before), by function
    let mut trials: std::collections::BTreeMap<String, i64> = std::collections::BTreeMap::new();
    let size_kept = inline(m, goal, &mut trials);
    let saved: Vec<String> = trials.iter().filter(|t| *t.1 < 0).map(|(n, d)| format!("{n} ({})", -d)).collect();
    let same: Vec<&str> = trials.iter().filter(|t| *t.1 == 0).map(|t| t.0.as_str()).collect();
    if !saved.is_empty() {
        notes.size.push(format!("inlined, saving bytes: {}", saved.join(", ")));
    }
    if !same.is_empty() {
        notes.size.push(format!("inlined, same size: {}", same.join(", ")));
    }
    for (n, d) in trials.iter().filter(|t| *t.1 > 0) {
        notes.size.push(format!("{n} kept as a call: inlining it would add {d} bytes"));
    }
    let data_note = finish(m);
    notes.speed = kept_calls(m, goal, &size_kept);
    let after: HashSet<String> = m
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Func(f) => Some(f.name.clone()),
            _ => None,
        })
        .collect();
    let gone: Vec<String> = funcs_before
        .into_iter()
        .filter(|n| !after.contains(n))
        .collect();
    if !gone.is_empty() {
        notes.size.push(format!(
            "removed (inlined everywhere, or never called from anything exported): {}",
            gone.join(", ")
        ));
    }
    notes.size.extend(data_note);
    notes
}

/// The passes after inlining: folding, tree shaking, joining data. Says what happened to the data segments.
fn finish(m: &mut Module) -> Option<String> {
    for item in &mut m.items {
        if let Item::Func(f) = item {
            for l in &mut f.locals {
                if let Some(e) = &mut l.init {
                    fold_expr(e);
                }
            }
            fold_block(&mut f.body);
        }
    }
    shake(m);
    join_data(m)
}

/// The bytes `m` would compile to once optimizing is finished, leaving out custom sections such as names (the
/// shipped size). None if it does not compile, which a trial then treats as "no".
fn finished_size(m: &Module) -> Option<usize> {
    let mut t = m.clone();
    finish(&mut t);
    let wasm = crate::compile::compile_with(&t, true).ok()?;
    crate::without_custom_sections(&wasm).ok().map(|w| w.len())
}

/// One note for each function still called after inlining: who calls it, how often, and why it stayed.
/// `size_kept`: the reason for functions a size trial kept.
fn kept_calls(m: &Module, goal: Goal, size_kept: &HashMap<String, String>) -> Vec<String> {
    let funcs: Vec<&Func> = m
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Func(f) => Some(f),
            _ => None,
        })
        .collect();
    let graph: HashMap<&str, Vec<String>> =
        funcs.iter().map(|f| (f.name.as_str(), calls(f))).collect();
    let reaches_itself = |start: &str| {
        let mut seen = HashSet::new();
        let mut work: Vec<&str> = graph[start].iter().map(|s| s.as_str()).collect();
        while let Some(n) = work.pop() {
            if n == start {
                return true;
            }
            if seen.insert(n)
                && let Some(next) = graph.get(n)
            {
                work.extend(next.iter().map(|s| s.as_str()));
            }
        }
        false
    };
    let mut notes = vec![];
    for callee in &funcs {
        // (caller, calls from it) in source order
        let mut callers: Vec<(&str, usize)> = vec![];
        for f in &funcs {
            let k = graph[f.name.as_str()]
                .iter()
                .filter(|c| **c == callee.name)
                .count();
            if k > 0 {
                callers.push((&f.name, k));
            }
        }
        if callers.is_empty() {
            continue;
        }
        let sites: usize = callers.iter().map(|c| c.1).sum();
        let refusal = match size_kept.get(&callee.name) {
            Some(r) => Some(r.clone()),
            None => inline_refusal(callee, reaches_itself(&callee.name), sites, goal),
        };
        let reason = refusal.unwrap_or_else(|| {
            // It could be inlined; what stopped it is in the caller.
            let globals = global_uses(callee);
            let clash = funcs.iter().filter(|f| callers.iter().any(|c| c.0 == f.name)).find_map(|f| {
                let own: HashSet<String> = f
                    .params
                    .iter()
                    .map(|p| p.name.clone())
                    .chain(all_locals(f).into_iter().map(|l| l.name.clone()))
                    .collect();
                globals.iter().find(|g| own.contains(*g)).map(|g| (f.name.clone(), g.clone()))
            });
            match clash {
                Some((caller, g)) => format!(
                    "it uses the global `{g}`, and `{caller}` has a local of that name, which would take its place"
                ),
                None => format!(
                    "inlining stops after {INLINE_ROUNDS} rounds, and calls nested this deep were not reached"
                ),
            }
        });
        let from: Vec<String> = callers
            .iter()
            .map(|(c, k)| {
                if *k == 1 {
                    c.to_string()
                } else {
                    format!("{c} ({k} calls)")
                }
            })
            .collect();
        notes.push(format!(
            "{} stays a call, from {}: {reason}",
            callee.name,
            from.join(", ")
        ));
    }
    notes
}

/// Joins active data segments that sit close together into one, since each segment costs a few bytes of its
/// own. Only when every active segment has a fixed address in the same memory and none overlap: then the
/// order they are written in does not matter, and the bytes between two of them are zero. Nothing is joined
/// when code refers to segments (`memory.init`, `data.drop`), since that counts them.
/// Says what it did, or why it joined nothing, when there are segments to join.
fn join_data(m: &mut Module) -> Option<String> {
    const GAP: usize = 8;
    let mut refers = false;
    for item in &m.items {
        if let Item::Func(f) = item {
            walk_func(f, &mut |n| {
                if let Node::Expr(Expr::Op { name, .. }) = n {
                    if name == "memory.init" || name == "data.drop" {
                        refers = true;
                    }
                }
            });
        }
    }
    if refers {
        return Some(
            "data segments not joined: code uses memory.init or data.drop, which count them".into(),
        );
    }
    // (item index, memory, start, end, offset type)
    let mut segs: Vec<(usize, String, usize, usize, Option<Ty>)> = vec![];
    for (k, item) in m.items.iter().enumerate() {
        let Item::Data(d) = item else { continue };
        let Some((mem, Expr::Lit(LitVal::Int(at), s))) = &d.active else {
            if d.active.is_some() {
                return Some(
                    "data segments not joined: one has an address that is not a fixed number"
                        .into(),
                );
            }
            continue;
        };
        let Ok(at) = usize::try_from(*at) else {
            return Some("data segments not joined: one has an address out of range".into());
        };
        segs.push((k, mem.clone(), at, at + d.bytes.len(), *s));
    }
    if segs.len() < 2 {
        return None;
    }
    if segs.iter().any(|s| s.1 != segs[0].1) {
        return Some("data segments not joined: they are in different memories".into());
    }
    // The gaps are known to be zero only in a memory the module makes itself: an imported or shared memory
    // may already hold bytes there, and joining would write zeros over them.
    let own = m.items.iter().any(
        |i| matches!(i, Item::Memory(x) if x.name == segs[0].1 && x.import.is_none() && !x.shared),
    );
    if !own {
        return Some(
            "data segments not joined: the memory is imported or shared, so the bytes between them may not be zero"
                .into(),
        );
    }
    let mut sorted = segs.clone();
    sorted.sort_by_key(|s| s.2);
    if sorted.windows(2).any(|w| w[1].2 < w[0].3) {
        return Some("data segments not joined: two of them overlap".into());
    }
    // Groups of segments close enough to join, each written as one segment where its first one was.
    let bytes_of = |k: usize, m: &Module| match &m.items[k] {
        Item::Data(d) => d.bytes.clone(),
        _ => unreachable!(),
    };
    let mut drop: HashSet<usize> = HashSet::new();
    let mut i = 0;
    while i < sorted.len() {
        let mut j = i + 1;
        while j < sorted.len() && sorted[j].2 - sorted[j - 1].3 <= GAP {
            j += 1;
        }
        if j - i > 1 {
            let start = sorted[i].2;
            let mut bytes = vec![0u8; sorted[j - 1].3 - start];
            for s in &sorted[i..j] {
                bytes[s.2 - start..s.3 - start].copy_from_slice(&bytes_of(s.0, m));
            }
            let first = sorted[i..j].iter().map(|s| s.0).min().unwrap();
            for s in &sorted[i..j] {
                if s.0 != first {
                    drop.insert(s.0);
                }
            }
            if let Item::Data(d) = &mut m.items[first] {
                d.active = Some((
                    sorted[i].1.clone(),
                    Expr::Lit(LitVal::Int(start as i128), sorted[i].4),
                ));
                d.bytes = bytes;
            }
        }
        i = j;
    }
    let mut k = 0;
    m.items.retain(|_| {
        k += 1;
        !drop.contains(&(k - 1))
    });
    let left = segs.len() - drop.len();
    Some(if drop.is_empty() {
        format!(
            "{} data segments, none within {GAP} bytes of another, so none joined",
            segs.len()
        )
    } else {
        format!(
            "{} data segments joined into {left} (those within {GAP} bytes of each other)",
            segs.len()
        )
    })
}

// ---------------------------------------------------------------------------
// Walking the tree without changing it

enum Node<'a> {
    Stmt(&'a Stmt),
    Expr(&'a Expr),
}

fn walk_block<'a>(b: &'a Block, f: &mut dyn FnMut(Node<'a>)) {
    for s in &b.stmts {
        walk_stmt(s, f);
    }
    if let Some(t) = &b.tail {
        walk_expr(t, f);
    }
}

fn walk_stmt<'a>(s: &'a Stmt, f: &mut dyn FnMut(Node<'a>)) {
    f(Node::Stmt(s));
    match s {
        Stmt::Expr(e)
        | Stmt::Assign(_, e)
        | Stmt::Local(Local { init: Some(e), .. })
        | Stmt::Let(_, e)
        | Stmt::BrIf(_, e)
        | Stmt::BrTable(_, _, None, e) => walk_expr(e, f),
        Stmt::Return(Some(e)) | Stmt::Br(_, Some(e)) => walk_expr(e, f),
        Stmt::BrTable(_, _, Some(v), e) => {
            walk_expr(v, f);
            walk_expr(e, f);
        }
        Stmt::While { cond, body, .. } => {
            walk_expr(cond, f);
            walk_block(body, f);
        }
        _ => {}
    }
}

fn walk_expr<'a>(e: &'a Expr, f: &mut dyn FnMut(Node<'a>)) {
    f(Node::Expr(e));
    match e {
        Expr::Lit(..) | Expr::Var(_) => {}
        Expr::Unary(_, x) | Expr::Cast(x, _) | Expr::Tee(_, x) => walk_expr(x, f),
        Expr::Binary(_, a, b) => {
            walk_expr(a, f);
            walk_expr(b, f);
        }
        Expr::Call(_, args) | Expr::Op { args, .. } | Expr::Tuple(args) => {
            args.iter().for_each(|a| walk_expr(a, f))
        }
        Expr::BrIf { value, cond, .. } => {
            walk_expr(value, f);
            walk_expr(cond, f);
        }
        Expr::BrOn { value, .. } => walk_expr(value, f),
        Expr::If {
            params,
            cond,
            then,
            els,
            ..
        } => {
            params.iter().for_each(|p| walk_expr(&p.init, f));
            walk_expr(cond, f);
            walk_block(then, f);
            if let Some(b) = els {
                walk_block(b, f);
            }
        }
        Expr::Block { params, body, .. } | Expr::Loop { params, body, .. } => {
            params.iter().for_each(|p| walk_expr(&p.init, f));
            walk_block(body, f)
        }
    }
}

fn walk_func<'a>(func: &'a Func, f: &mut dyn FnMut(Node<'a>)) {
    for l in &func.locals {
        if let Some(e) = &l.init {
            walk_expr(e, f);
        }
    }
    walk_block(&func.body, f);
}

fn calls(func: &Func) -> Vec<String> {
    let mut out = Vec::new();
    walk_func(func, &mut |n| {
        if let Node::Expr(Expr::Call(name, _)) = n {
            out.push(name.clone());
        }
    });
    out
}

fn size(func: &Func) -> usize {
    let mut n = func.locals.len();
    walk_func(func, &mut |_| n += 1);
    n
}

/// True when a function declares a local after its first statement (`int x = e;` mid-body).
fn has_local_stmt(func: &Func) -> bool {
    let mut found = false;
    walk_func(func, &mut |n| {
        if let Node::Stmt(Stmt::Local(_)) = n {
            found = true;
        }
    });
    found
}

/// The function with every mid-body declaration moved to the top: `int x = e;` becomes `x = e;` where it was,
/// and a bare `int x;` goes, since a wasm local belongs to the whole function and the declaration does nothing.
/// The inliner then renames these locals and resets them in loops like any other.
fn hoist_locals(func: &Func) -> Func {
    fn block(b: &mut Block, out: &mut Vec<Local>) {
        let stmts = std::mem::take(&mut b.stmts);
        for mut st in stmts {
            match &mut st {
                Stmt::Local(l) => {
                    out.push(Local {
                        ty: l.ty,
                        name: l.name.clone(),
                        init: None,
                    });
                    match l.init.take() {
                        Some(mut e) => {
                            expr(&mut e, out);
                            b.stmts.push(Stmt::Assign(l.name.clone(), e));
                        }
                        None => {}
                    }
                    continue;
                }
                Stmt::Expr(e) | Stmt::Assign(_, e) | Stmt::Let(_, e) | Stmt::BrIf(_, e) => {
                    expr(e, out)
                }
                Stmt::Return(Some(e)) | Stmt::Br(_, Some(e)) => expr(e, out),
                Stmt::BrTable(_, _, v, i) => {
                    if let Some(v) = v {
                        expr(v, out);
                    }
                    expr(i, out);
                }
                Stmt::While { cond, body, .. } => {
                    expr(cond, out);
                    block(body, out);
                }
                _ => {}
            }
            b.stmts.push(st);
        }
        if let Some(t) = &mut b.tail {
            expr(t, out);
        }
    }
    fn expr(e: &mut Expr, out: &mut Vec<Local>) {
        match e {
            Expr::Lit(..) | Expr::Var(_) => {}
            Expr::Unary(_, a) | Expr::Cast(a, _) | Expr::Tee(_, a) => expr(a, out),
            Expr::Binary(_, a, b) => {
                expr(a, out);
                expr(b, out);
            }
            Expr::Call(_, args) | Expr::Op { args, .. } | Expr::Tuple(args) => {
                args.iter_mut().for_each(|a| expr(a, out))
            }
            Expr::If {
                params,
                cond,
                then,
                els,
                ..
            } => {
                params.iter_mut().for_each(|p| expr(&mut p.init, out));
                expr(cond, out);
                block(then, out);
                if let Some(b) = els {
                    block(b, out);
                }
            }
            Expr::BrIf { value, cond, .. } => {
                expr(value, out);
                expr(cond, out);
            }
            Expr::BrOn { value, .. } => expr(value, out),
            Expr::Block { params, body, .. } | Expr::Loop { params, body, .. } => {
                params.iter_mut().for_each(|p| expr(&mut p.init, out));
                block(body, out);
            }
        }
    }
    let mut f = func.clone();
    let mut out = vec![];
    block(&mut f.body, &mut out);
    f.locals.extend(out);
    f
}

/// True when a function keeps values on the stack with `let`; those are not inlined.
fn has_let(func: &Func) -> bool {
    let mut found = false;
    walk_func(func, &mut |n| match n {
        Node::Stmt(Stmt::Let(..)) => found = true,
        Node::Expr(
            Expr::Block { params, .. } | Expr::Loop { params, .. } | Expr::If { params, .. },
        ) if !params.is_empty() => found = true,
        _ => {}
    });
    found
}

/// A tail call leaves the function it is written in, so it can't be moved into another.
fn has_tail_call(func: &Func) -> bool {
    let mut found = false;
    walk_func(func, &mut |n| {
        if let Node::Expr(Expr::Op { name, .. }) = n
            && name.starts_with("return_call")
        {
            found = true;
        }
    });
    found
}

/// Names a function reads or writes that are not its own params or locals.
fn global_uses(func: &Func) -> HashSet<String> {
    // Every name the function declares itself, wherever it is declared, is not a global.
    let own: HashSet<String> = func
        .params
        .iter()
        .map(|p| p.name.clone())
        .chain(all_locals(func).into_iter().map(|l| l.name.clone()))
        .collect();
    let mut lets = HashSet::new();
    walk_func(func, &mut |n| match n {
        Node::Stmt(Stmt::Let(xs, _)) => lets.extend(xs.iter().cloned()),
        Node::Expr(
            Expr::Block { params, .. } | Expr::Loop { params, .. } | Expr::If { params, .. },
        ) => lets.extend(params.iter().map(|p| p.name.clone())),
        _ => {}
    });
    let mut out = HashSet::new();
    walk_func(func, &mut |n| {
        let name = match n {
            Node::Expr(Expr::Var(x) | Expr::Tee(x, _)) | Node::Stmt(Stmt::Assign(x, _)) => x,
            _ => return,
        };
        if !own.contains(name) && !lets.contains(name) {
            out.insert(name.clone());
        }
    });
    out
}

fn labels(func: &Func) -> HashSet<String> {
    let mut out = HashSet::new();
    walk_func(func, &mut |n| match n {
        Node::Expr(Expr::Block { label, .. } | Expr::Loop { label, .. }) => {
            out.insert(label.clone());
        }
        Node::Stmt(Stmt::While { label: Some(l), .. })
        | Node::Expr(Expr::If { label: Some(l), .. }) => {
            out.insert(l.clone());
        }
        _ => {}
    });
    out
}

// ---------------------------------------------------------------------------
// Constant folding

fn bool_lit(b: bool) -> Expr {
    Expr::Lit(LitVal::Int(b as i128), Some(Ty::Bool))
}

fn lit_bool(e: &Expr) -> Option<bool> {
    match e {
        Expr::Lit(LitVal::Int(v), Some(Ty::Bool)) => Some(*v != 0),
        _ => None,
    }
}

/// An integer literal of type `t`, with its value wrapped to fit.
fn int_lit(v: i128, t: Ty) -> Expr {
    let v = match t {
        Ty::Int => v as i32 as i128,
        Ty::UInt => v as u32 as i128,
        Ty::Long => v as i64 as i128,
        Ty::ULong => v as u64 as i128,
        _ => v,
    };
    Expr::Lit(LitVal::Int(v), if t == Ty::Int { None } else { Some(t) })
}

fn fold_int(op: BinOp, t: Ty, x: i128, y: i128) -> Option<Expr> {
    if t == Ty::Bool {
        let (a, b) = (x != 0, y != 0);
        return Some(bool_lit(match op {
            BinOp::And => a & b,
            BinOp::Or => a | b,
            BinOp::Xor => a ^ b,
            BinOp::Eq => a == b,
            BinOp::Ne => a != b,
            _ => return None,
        }));
    }
    if !t.is_integer() {
        // Float folding is left out: NaN bit patterns could differ from wasm's.
        return None;
    }
    let uns = t.is_unsigned();
    macro_rules! fold_width {
        ($S:ty, $U:ty) => {{
            let (a, b) = (x as $S, y as $S);
            let (ua, ub) = (a as $U, b as $U);
            let num = |v: $U| Some(int_lit(if uns { v as i128 } else { v as $S as i128 }, t));
            let cmp = |r: bool| Some(bool_lit(r));
            match op {
                BinOp::Add => num(ua.wrapping_add(ub)),
                BinOp::Sub => num(ua.wrapping_sub(ub)),
                BinOp::Mul => num(ua.wrapping_mul(ub)),
                BinOp::And => num(ua & ub),
                BinOp::Or => num(ua | ub),
                BinOp::Xor => num(ua ^ ub),
                BinOp::Shl => num(ua.wrapping_shl(ub as u32)),
                BinOp::Shr if uns => num(ua.wrapping_shr(ub as u32)),
                BinOp::Shr => num(a.wrapping_shr(ub as u32) as $U),
                // Division by zero, and MIN / -1, trap at run time: leave them.
                BinOp::Div | BinOp::Rem if b == 0 => None,
                BinOp::Div if uns => num(ua / ub),
                BinOp::Div if a == <$S>::MIN && b == -1 => None,
                BinOp::Div => num(a.wrapping_div(b) as $U),
                BinOp::Rem if uns => num(ua % ub),
                BinOp::Rem => num(a.wrapping_rem(b) as $U),
                BinOp::Eq => cmp(ua == ub),
                BinOp::Ne => cmp(ua != ub),
                BinOp::Lt => cmp(if uns { ua < ub } else { a < b }),
                BinOp::Le => cmp(if uns { ua <= ub } else { a <= b }),
                BinOp::Gt => cmp(if uns { ua > ub } else { a > b }),
                BinOp::Ge => cmp(if uns { ua >= ub } else { a >= b }),
                BinOp::AndAlso | BinOp::OrElse => None,
            }
        }};
    }
    if t.val() == Val::I32 {
        fold_width!(i32, u32)
    } else {
        fold_width!(i64, u64)
    }
}

fn try_fold(e: &Expr) -> Option<Expr> {
    match e {
        Expr::Unary(UnOp::Neg, x) => match &**x {
            Expr::Lit(LitVal::Int(v), s) if LitVal::Int(0).ty(*s).is_integer() => {
                Some(int_lit(-*v, LitVal::Int(0).ty(*s)))
            }
            _ => None,
        },
        Expr::Unary(UnOp::Not, x) => lit_bool(x).map(|b| bool_lit(!b)),
        Expr::Binary(BinOp::AndAlso, a, b) => match lit_bool(a) {
            Some(true) => Some((**b).clone()),
            Some(false) => Some(bool_lit(false)),
            None => None,
        },
        Expr::Binary(BinOp::OrElse, a, b) => match lit_bool(a) {
            Some(true) => Some(bool_lit(true)),
            Some(false) => Some((**b).clone()),
            None => None,
        },
        Expr::Binary(op, a, b) => match (&**a, &**b) {
            (Expr::Lit(LitVal::Int(x), sa), Expr::Lit(LitVal::Int(y), sb)) => {
                let t = LitVal::Int(0).ty(*sa);
                if t != LitVal::Int(0).ty(*sb) {
                    return None;
                }
                fold_int(*op, t, *x, *y)
            }
            // Adding 0 changes nothing (in integers; in floats -0.0 + 0.0 is 0.0). This comes up when a
            // table at address 0 is named: `TABLE + i * 8`.
            (Expr::Lit(LitVal::Int(0), s), x)
                if *op == BinOp::Add && LitVal::Int(0).ty(*s).is_integer() =>
            {
                Some(x.clone())
            }
            (x, Expr::Lit(LitVal::Int(0), s))
                if matches!(op, BinOp::Add | BinOp::Sub) && LitVal::Int(0).ty(*s).is_integer() =>
            {
                Some(x.clone())
            }
            _ => None,
        },
        Expr::Cast(x, to) => {
            let Expr::Lit(LitVal::Int(v), s) = &**x else {
                return None;
            };
            let from = LitVal::Int(0).ty(*s);
            let v = *v;
            match (from, *to) {
                (f, t)
                    if !(f.is_integer() || f == Ty::Bool) || !(t.is_integer() || t == Ty::Bool) =>
                {
                    None
                }
                (_, Ty::Bool) if from != Ty::Bool => None,
                (Ty::Int, Ty::Long | Ty::ULong) => Some(int_lit(v as i32 as i128, *to)),
                (Ty::UInt, Ty::Long | Ty::ULong) => Some(int_lit(v as u32 as i128, *to)),
                (_, t) => Some(int_lit(v, t)),
            }
        }
        _ => None,
    }
}

pub(crate) fn fold_expr(e: &mut Expr) {
    match e {
        Expr::Lit(..) | Expr::Var(_) => {}
        Expr::Unary(_, x) | Expr::Cast(x, _) | Expr::Tee(_, x) => fold_expr(x),
        Expr::Binary(_, a, b) => {
            fold_expr(a);
            fold_expr(b);
        }
        Expr::Call(_, args) | Expr::Op { args, .. } | Expr::Tuple(args) => {
            args.iter_mut().for_each(fold_expr)
        }
        Expr::BrIf { value, cond, .. } => {
            fold_expr(value);
            fold_expr(cond);
        }
        Expr::BrOn { value, .. } => fold_expr(value),
        Expr::If {
            params,
            cond,
            then,
            els,
            ..
        } => {
            params.iter_mut().for_each(|p| fold_expr(&mut p.init));
            fold_expr(cond);
            fold_block(then);
            if let Some(b) = els {
                fold_block(b);
            }
        }
        Expr::Block { params, body, .. } | Expr::Loop { params, body, .. } => {
            params.iter_mut().for_each(|p| fold_expr(&mut p.init));
            fold_block(body)
        }
    }
    if let Some(v) = try_fold(e) {
        *e = v;
        return;
    }
    // An if with a known condition whose chosen branch is a single value.
    if let Expr::If {
        label: None,
        params,
        cond,
        then,
        els,
        ..
    } = e
        && params.is_empty()
        && let Some(c) = lit_bool(cond)
    {
        let chosen = if c { Some(then) } else { els.as_mut() };
        if let Some(ch) = chosen
            && ch.stmts.is_empty()
            && let Some(t) = ch.tail.take()
        {
            *e = *t;
        }
    }
}

/// The statements and value of the branch an if with a known condition takes.
fn chosen_branch(cond: &Expr, then: Block, els: Option<Block>) -> Option<Block> {
    let c = lit_bool(cond)?;
    Some(if c { then } else { els.unwrap_or_default() })
}

fn fold_block(b: &mut Block) {
    let old = std::mem::take(&mut b.stmts);
    for mut s in old {
        fold_stmt(&mut s);
        match s {
            Stmt::Expr(Expr::If {
                label: None,
                params,
                cond,
                then,
                els,
                ..
            }) if params.is_empty() && lit_bool(&cond).is_some() => {
                let ch = chosen_branch(&cond, then, els).unwrap();
                b.stmts.extend(ch.stmts);
                if let Some(t) = ch.tail {
                    b.stmts.push(Stmt::Expr(*t));
                }
            }
            Stmt::While { cond, .. } if lit_bool(&cond) == Some(false) => {}
            Stmt::BrIf(_, c) if lit_bool(&c) == Some(false) => {}
            Stmt::BrIf(l, c) if lit_bool(&c) == Some(true) => b.stmts.push(Stmt::Br(l, None)),
            // A literal or variable on its own does nothing.
            Stmt::Expr(Expr::Lit(..) | Expr::Var(_)) => {}
            s => b.stmts.push(s),
        }
    }
    if let Some(t) = &mut b.tail {
        fold_expr(t);
    }
    if matches!(b.tail.as_deref(), Some(Expr::If { label: None, params, cond, .. }) if params.is_empty() && lit_bool(cond).is_some())
    {
        let Some(Expr::If {
            cond, then, els, ..
        }) = b.tail.take().map(|t| *t)
        else {
            unreachable!()
        };
        let ch = chosen_branch(&cond, then, els).unwrap();
        b.stmts.extend(ch.stmts);
        b.tail = ch.tail;
    }
}

fn fold_stmt(s: &mut Stmt) {
    match s {
        Stmt::Expr(e)
        | Stmt::Assign(_, e)
        | Stmt::Local(Local { init: Some(e), .. })
        | Stmt::Let(_, e)
        | Stmt::BrIf(_, e)
        | Stmt::BrTable(_, _, None, e) => fold_expr(e),
        Stmt::Return(Some(e)) | Stmt::Br(_, Some(e)) => fold_expr(e),
        Stmt::While { cond, body, .. } => {
            fold_expr(cond);
            fold_block(body);
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Inlining

/// Inlining runs at most this many rounds; each round inlines the functions that call no other candidate.
const INLINE_ROUNDS: usize = 4;

/// Why `f` is not inlined where it is called, or None when it can be. `recursive`: it reaches itself through
/// calls. `call_sites`: how many calls to it the module has. The inliner and the report (`kept_calls`) both
/// ask this, so the report says exactly what the inliner decided. For the size goal a trial build decides
/// after this (see `inline`).
fn inline_refusal(f: &Func, recursive: bool, call_sites: usize, goal: Goal) -> Option<String> {
    if recursive {
        return Some("it calls itself (directly or through other functions)".into());
    }
    if has_let(f) {
        return Some("it keeps values on the stack (`let`, or block params)".into());
    }
    if has_tail_call(f) {
        return Some("it makes a tail call, which leaves the function it is written in".into());
    }
    if f.results.len() > 1 {
        return Some("it gives several results".into());
    }
    if goal != Goal::Balanced {
        return None;
    }
    // The balanced rule weighs bytes against calls: a small body costs about what the call did, and a body with
    // one caller moves rather than copies.
    let n = size(f);
    if n > INLINE_SIZE {
        if call_sites != 1 {
            return Some(format!(
                "kept to avoid copying {n} syntax-tree nodes into {call_sites} places (with no goal, a function \
                 is inlined when it has {INLINE_SIZE} nodes or fewer, or one caller; --goal speed inlines it)"
            ));
        }
        if f.export.is_some() {
            return Some(format!(
                "kept because it is exported, so inlining its {n} nodes would copy rather than move them \
                 (--goal speed inlines it)"
            ));
        }
    }
    None
}

/// Inlines for `goal`. For the size goal, records what each trial did to the bytes in `trials` (the last trial
/// of a function wins), and gives the reason for each function a trial kept (by name).
fn inline(
    m: &mut Module,
    goal: Goal,
    trials: &mut std::collections::BTreeMap<String, i64>,
) -> HashMap<String, String> {
    // Functions a size trial kept as calls. They stay kept: they are leaves when tried, so their bodies do not
    // change later, and their callers must be able to become leaves in turn.
    let mut size_kept: HashMap<String, String> = HashMap::new();
    for _round in 0..INLINE_ROUNDS {
        let funcs: HashMap<String, Func> = m
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Func(f) => Some((f.name.clone(), f.clone())),
                _ => None,
            })
            .collect();
        let globals: HashSet<String> = m
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Global(g) => Some(g.name.clone()),
                _ => None,
            })
            .collect();

        let graph: HashMap<&String, Vec<String>> =
            funcs.iter().map(|(n, f)| (n, calls(f))).collect();
        let mut count: HashMap<&str, usize> = HashMap::new();
        for cs in graph.values() {
            for c in cs {
                *count.entry(c.as_str()).or_default() += 1;
            }
        }
        let recursive = |start: &String| -> bool {
            let mut seen = HashSet::new();
            let mut work: Vec<&String> = graph
                .get(start)
                .map(|v| v.iter().collect())
                .unwrap_or_default();
            while let Some(n) = work.pop() {
                if n == start {
                    return true;
                }
                if seen.insert(n)
                    && let Some(next) = graph.get(n)
                {
                    work.extend(next.iter());
                }
            }
            false
        };
        let cands: HashMap<String, (Func, HashSet<String>)> = funcs
            .iter()
            .filter(|(n, f)| {
                !size_kept.contains_key(*n)
                    && inline_refusal(f, recursive(n), count.get(n.as_str()).copied().unwrap_or(0), goal)
                        .is_none()
            })
            .map(|(n, f)| (n.clone(), (f.clone(), global_uses(f))))
            .collect();
        // Leaves first: a function that calls another candidate waits for a later round, so its size is
        // judged with those calls already in place. Otherwise a small helper would make its caller look
        // small too, and the caller would be copied into every call site.
        let mut cands: HashMap<String, (Func, HashSet<String>)> = cands
            .iter()
            .filter(|(n, _)| graph[n].iter().all(|c| !cands.contains_key(c)))
            .map(|(n, v)| (n.clone(), v.clone()))
            .collect();
        if goal == Goal::Size && !cands.is_empty() {
            // Try each one alone against the module as it is: inline it only when the bytes do not grow.
            let before = finished_size(m);
            // (a function nothing calls has nothing to inline)
            let mut names: Vec<String> =
                cands.keys().filter(|n| count.contains_key(n.as_str())).cloned().collect();
            names.sort();
            for n in names {
                let one: HashMap<String, (Func, HashSet<String>)> =
                    [(n.clone(), cands[&n].clone())].into_iter().collect();
                let mut trial = m.clone();
                inline_round(&mut trial, &one, &globals);
                let after = finished_size(&trial);
                match (before, after) {
                    (Some(b), Some(a)) if a <= b => {
                        trials.insert(n.clone(), a as i64 - b as i64);
                    }
                    (Some(b), Some(a)) => {
                        trials.insert(n.clone(), a as i64 - b as i64);
                        size_kept.insert(n.clone(), format!("kept as a call: inlining it would add {} bytes", a - b));
                        cands.remove(&n);
                    }
                    _ => {
                        size_kept.insert(n.clone(), "kept as a call: its trial build failed".into());
                        cands.remove(&n);
                    }
                }
            }
        }
        if cands.is_empty() {
            return size_kept;
        }
        if !inline_round(m, &cands, &globals) {
            return size_kept;
        }
    }
    size_kept
}

/// Inlines every call to `cands` in `m` (one round). True when something changed.
fn inline_round(
    m: &mut Module,
    cands: &HashMap<String, (Func, HashSet<String>)>,
    globals: &HashSet<String>,
) -> bool {
    let mut changed = false;
    {
        for item in &mut m.items {
            let Item::Func(f) = item else { continue };
            let own: HashSet<String> = f
                .params
                .iter()
                .map(|p| p.name.clone())
                .chain(all_locals(f).into_iter().map(|l| l.name.clone()))
                .collect();
            let mut cx = Inliner {
                cands,
                caller: f.name.clone(),
                names: own.iter().cloned().chain(globals.iter().cloned()).collect(),
                labels: labels(f),
                own,
                new_locals: Vec::new(),
                changed: false,
            };
            for l in &mut f.locals {
                if let Some(e) = &mut l.init {
                    cx.expr(e, false);
                }
            }
            cx.block(&mut f.body, false);
            f.locals.extend(cx.new_locals);
            changed |= cx.changed;
        }
    }
    changed
}

struct Inliner<'a> {
    cands: &'a HashMap<String, (Func, HashSet<String>)>,
    caller: String,
    /// Every name in use in the caller, so new ones do not clash.
    names: HashSet<String>,
    labels: HashSet<String>,
    /// The caller's own params and locals.
    own: HashSet<String>,
    new_locals: Vec<Local>,
    changed: bool,
}

impl Inliner<'_> {
    fn fresh(&mut self, base: &str) -> String {
        let mut n = 1;
        loop {
            let name = format!("{base}_{n}");
            if self.names.insert(name.clone()) {
                return name;
            }
            n += 1;
        }
    }

    fn fresh_label(&mut self, base: &str) -> String {
        let mut n = 1;
        loop {
            let name = format!("{base}_{n}");
            if self.labels.insert(name.clone()) {
                return name;
            }
            n += 1;
        }
    }

    fn block(&mut self, b: &mut Block, in_loop: bool) {
        for s in &mut b.stmts {
            match s {
                Stmt::Expr(e)
                | Stmt::Assign(_, e)
                | Stmt::Local(Local { init: Some(e), .. })
                | Stmt::Let(_, e)
                | Stmt::BrIf(_, e)
                | Stmt::BrTable(_, _, None, e) => self.expr(e, in_loop),
                Stmt::Return(Some(e)) | Stmt::Br(_, Some(e)) => self.expr(e, in_loop),
                Stmt::BrTable(_, _, Some(v), e) => {
                    self.expr(v, in_loop);
                    self.expr(e, in_loop);
                }
                Stmt::While { cond, body, .. } => {
                    self.expr(cond, true);
                    self.block(body, true);
                }
                _ => {}
            }
        }
        if let Some(t) = &mut b.tail {
            self.expr(t, in_loop);
        }
    }

    fn expr(&mut self, e: &mut Expr, in_loop: bool) {
        match e {
            Expr::Lit(..) | Expr::Var(_) => {}
            Expr::Unary(_, x) | Expr::Cast(x, _) | Expr::Tee(_, x) => self.expr(x, in_loop),
            Expr::Binary(_, a, b) => {
                self.expr(a, in_loop);
                self.expr(b, in_loop);
            }
            Expr::Call(_, args) | Expr::Op { args, .. } | Expr::Tuple(args) => {
                args.iter_mut().for_each(|a| self.expr(a, in_loop))
            }
            Expr::BrIf { value, cond, .. } => {
                self.expr(value, in_loop);
                self.expr(cond, in_loop);
            }
            Expr::BrOn { value, .. } => self.expr(value, in_loop),
            Expr::If {
                params,
                cond,
                then,
                els,
                ..
            } => {
                params
                    .iter_mut()
                    .for_each(|p| self.expr(&mut p.init, in_loop));
                self.expr(cond, in_loop);
                self.block(then, in_loop);
                if let Some(b) = els {
                    self.block(b, in_loop);
                }
            }
            Expr::Block { params, body, .. } => {
                params
                    .iter_mut()
                    .for_each(|p| self.expr(&mut p.init, in_loop));
                self.block(body, in_loop)
            }
            Expr::Loop { params, body, .. } => {
                params
                    .iter_mut()
                    .for_each(|p| self.expr(&mut p.init, in_loop));
                self.block(body, true)
            }
        }
        let Expr::Call(name, args) = e else { return };
        if *name == self.caller {
            return;
        }
        let Some((callee, callee_globals)) = self.cands.get(name) else {
            return;
        };
        // A caller local with the same name as a global the callee uses would
        // capture it after inlining.
        if callee_globals.iter().any(|g| self.own.contains(g)) {
            return;
        }
        let args = std::mem::take(args);
        *e = self.expand(callee, args, in_loop);
        self.changed = true;
    }

    fn expand(&mut self, callee: &Func, args: Vec<Expr>, in_loop: bool) -> Expr {
        // Declarations after the first statement move to the top, so they are renamed and reset with the rest.
        let hoisted;
        let callee = if has_local_stmt(callee) {
            hoisted = hoist_locals(callee);
            &hoisted
        } else {
            callee
        };
        let mut assigned = HashSet::new();
        walk_func(callee, &mut |n| match n {
            Node::Stmt(Stmt::Assign(x, _)) | Node::Expr(Expr::Tee(x, _)) => {
                assigned.insert(x.clone());
            }
            _ => {}
        });
        // Could an argument change a caller local while it runs?
        let mut args_write = false;
        for a in &args {
            walk_expr(a, &mut |n| {
                if matches!(
                    n,
                    Node::Expr(
                        Expr::Tee(..) | Expr::Block { .. } | Expr::Loop { .. } | Expr::If { .. }
                    )
                ) {
                    args_write = true;
                }
            });
        }

        let mut vars: HashMap<String, Expr> = HashMap::new();
        let mut prologue = Vec::new();
        for (p, a) in callee.params.iter().zip(args) {
            // Literals and caller locals can stand in for a parameter the
            // callee never changes, with no extra local.
            let pure = matches!(a, Expr::Lit(..))
                || (matches!(&a, Expr::Var(x) if self.own.contains(x)) && !args_write);
            if pure && !assigned.contains(&p.name) {
                vars.insert(p.name.clone(), a);
            } else {
                let n = self.fresh(&p.name);
                self.new_locals.push(Local {
                    ty: p.ty,
                    name: n.clone(),
                    init: None,
                });
                prologue.push(Stmt::Assign(n.clone(), a));
                vars.insert(p.name.clone(), Expr::Var(n));
            }
        }
        let mut local_inits = Vec::new();
        for l in &callee.locals {
            let n = self.fresh(&l.name);
            self.new_locals.push(Local {
                ty: l.ty,
                name: n.clone(),
                init: None,
            });
            vars.insert(l.name.clone(), Expr::Var(n.clone()));
            local_inits.push((n, l));
        }
        // Locals start at zero on every call, so inside a loop reset them.
        for (n, l) in local_inits {
            match &l.init {
                Some(init) => {
                    let mut init = init.clone();
                    rename_expr(&mut init, &vars, &HashMap::new(), "");
                    prologue.push(Stmt::Assign(n, init));
                }
                // A non-null reference has no zero; wasm makes the callee set it before use.
                None if in_loop
                    && !matches!(
                        l.ty,
                        Ty::Ref(RefTy {
                            nullable: false,
                            ..
                        })
                    ) =>
                {
                    prologue.push(Stmt::Assign(n, zero(l.ty)))
                }
                None => {}
            }
        }

        let mut label_map = HashMap::new();
        for l in labels(callee) {
            let fresh = self.fresh_label(&l);
            label_map.insert(l, fresh);
        }
        let ret = self.fresh_label(&format!("{}_ret", callee.name));
        label_map.insert(FN_LABEL.to_string(), ret.clone());
        let mut body = callee.body.clone();
        let mut has_return = false;
        walk_block(&body, &mut |n| {
            let to_fn = |l: &String| l == FN_LABEL;
            match n {
                Node::Stmt(Stmt::Return(_)) => has_return = true,
                Node::Stmt(Stmt::Br(l, _) | Stmt::BrIf(l, _)) if to_fn(l) => has_return = true,
                Node::Stmt(Stmt::BrTable(ls, d, ..)) if to_fn(d) || ls.iter().any(to_fn) => {
                    has_return = true
                }
                Node::Expr(Expr::BrIf { label, .. } | Expr::BrOn { label, .. }) if to_fn(label) => {
                    has_return = true
                }
                Node::Expr(Expr::Block {
                    catches: Some(cs), ..
                }) if cs.iter().any(|c| to_fn(&c.label)) => has_return = true,
                _ => {}
            }
        });
        rename_block(&mut body, &vars, &label_map, &ret);

        if prologue.is_empty()
            && body.stmts.is_empty()
            && !has_return
            && let Some(t) = body.tail
        {
            return *t;
        }
        prologue.extend(body.stmts);
        Expr::Block {
            label: ret,
            params: vec![],
            results: callee.results.clone(),
            ty: None,
            catches: None,
            body: Block {
                stmts: prologue,
                tail: body.tail,
            },
        }
    }
}

fn zero(t: Ty) -> Expr {
    match t {
        Ty::Float | Ty::Double => Expr::Lit(
            LitVal::Float("0.0".into()),
            if t == Ty::Float { Some(t) } else { None },
        ),
        Ty::Ref(r) => Expr::Op {
            name: "ref.null".into(),
            imms: vec![Imm::Word(r.heap.word().into())],
            keys: vec![],
            args: vec![],
        },
        t => Expr::Lit(LitVal::Int(0), if t == Ty::Int { None } else { Some(t) }),
    }
}

fn var_name(vars: &HashMap<String, Expr>, n: &mut String) {
    if let Some(Expr::Var(new)) = vars.get(n) {
        *n = new.clone();
    }
}

fn label_name(labels: &HashMap<String, String>, l: &mut String) {
    if let Some(new) = labels.get(l) {
        *l = new.clone();
    }
}

/// Renames a callee's variables and labels for its new home, and turns
/// `return` into a branch out of the inlined block labeled `ret`.
fn rename_block(
    b: &mut Block,
    vars: &HashMap<String, Expr>,
    labels: &HashMap<String, String>,
    ret: &str,
) {
    for s in &mut b.stmts {
        match s {
            Stmt::Expr(e) => rename_expr(e, vars, labels, ret),
            Stmt::Assign(n, e) => {
                var_name(vars, n);
                rename_expr(e, vars, labels, ret);
            }
            Stmt::Local(l) => {
                var_name(vars, &mut l.name);
                if let Some(e) = &mut l.init {
                    rename_expr(e, vars, labels, ret);
                }
            }
            Stmt::Let(ns, e) => {
                ns.iter_mut().for_each(|n| var_name(vars, n));
                rename_expr(e, vars, labels, ret);
            }
            Stmt::While { label, cond, body } => {
                if let Some(l) = label {
                    label_name(labels, l);
                }
                rename_expr(cond, vars, labels, ret);
                rename_block(body, vars, labels, ret);
            }
            Stmt::Break(Some(l)) | Stmt::Continue(Some(l)) => label_name(labels, l),
            Stmt::Return(v) => {
                let mut v = v.take();
                if let Some(e) = &mut v {
                    rename_expr(e, vars, labels, ret);
                }
                *s = Stmt::Br(ret.to_string(), v);
            }
            Stmt::Br(l, v) => {
                label_name(labels, l);
                if let Some(e) = v {
                    rename_expr(e, vars, labels, ret);
                }
            }
            Stmt::BrIf(l, e) => {
                label_name(labels, l);
                rename_expr(e, vars, labels, ret);
            }
            Stmt::BrTable(ls, d, v, e) => {
                ls.iter_mut().for_each(|l| label_name(labels, l));
                label_name(labels, d);
                if let Some(v) = v {
                    rename_expr(v, vars, labels, ret);
                }
                rename_expr(e, vars, labels, ret);
            }
            Stmt::Break(None)
            | Stmt::Continue(None)
            | Stmt::Unreachable
            | Stmt::Nop
            | Stmt::Comment(_) => {}
        }
    }
    if let Some(t) = &mut b.tail {
        rename_expr(t, vars, labels, ret);
    }
}

fn rename_expr(
    e: &mut Expr,
    vars: &HashMap<String, Expr>,
    labels: &HashMap<String, String>,
    ret: &str,
) {
    match e {
        Expr::Lit(..) => {}
        Expr::Var(n) => {
            if let Some(r) = vars.get(n) {
                *e = r.clone();
            }
        }
        Expr::Tee(n, x) => {
            var_name(vars, n);
            rename_expr(x, vars, labels, ret);
        }
        Expr::Unary(_, x) | Expr::Cast(x, _) => rename_expr(x, vars, labels, ret),
        Expr::Binary(_, a, b) => {
            rename_expr(a, vars, labels, ret);
            rename_expr(b, vars, labels, ret);
        }
        Expr::Call(_, args) | Expr::Op { args, .. } | Expr::Tuple(args) => args
            .iter_mut()
            .for_each(|a| rename_expr(a, vars, labels, ret)),
        Expr::BrIf { label, value, cond } => {
            label_name(labels, label);
            rename_expr(value, vars, labels, ret);
            rename_expr(cond, vars, labels, ret);
        }
        Expr::BrOn { label, value, .. } => {
            label_name(labels, label);
            rename_expr(value, vars, labels, ret);
        }
        Expr::If {
            label,
            params,
            cond,
            then,
            els,
            ..
        } => {
            if let Some(l) = label {
                label_name(labels, l);
            }
            for p in params {
                rename_expr(&mut p.init, vars, labels, ret);
            }
            rename_expr(cond, vars, labels, ret);
            rename_block(then, vars, labels, ret);
            if let Some(b) = els {
                rename_block(b, vars, labels, ret);
            }
        }
        Expr::Block {
            label,
            params,
            body,
            catches,
            ..
        } => {
            label_name(labels, label);
            // A clause jumping out of the callee now jumps out of the inlined block.
            for c in catches.iter_mut().flatten() {
                label_name(labels, &mut c.label);
            }
            for p in params {
                rename_expr(&mut p.init, vars, labels, ret);
            }
            rename_block(body, vars, labels, ret);
        }
        Expr::Loop {
            label,
            params,
            body,
            ..
        } => {
            label_name(labels, label);
            for p in params {
                rename_expr(&mut p.init, vars, labels, ret);
            }
            rename_block(body, vars, labels, ret);
        }
    }
}

// ---------------------------------------------------------------------------
// Tree shaking

fn shake(m: &mut Module) {
    // Roots: exports, the start function, table entries and anything a
    // constant expression names. Without any, keep the module as written.
    let mut roots: Vec<String> = Vec::new();
    let mut root_globals: HashSet<String> = HashSet::new();
    let mut const_exprs: Vec<&Expr> = Vec::new();
    for i in &m.items {
        match i {
            Item::Func(f) if f.export.is_some() => roots.push(f.name.clone()),
            Item::Global(g) => {
                if g.export.is_some() || g.import.is_some() {
                    root_globals.insert(g.name.clone());
                }
                const_exprs.extend(g.init.iter());
            }
            Item::Export(e) => match e.kind {
                ExportKind::Func => roots.push(e.target.clone()),
                ExportKind::Global => {
                    root_globals.insert(e.target.clone());
                }
                _ => {}
            },
            Item::Start(f) => roots.push(f.clone()),
            Item::Elem(e) => {
                if let ElemMode::Active { offset, .. } = &e.mode {
                    const_exprs.push(offset);
                }
                match &e.items {
                    ElemItems::Funcs(fs) => roots.extend(fs.iter().cloned()),
                    ElemItems::Exprs(_, es) => const_exprs.extend(es.iter()),
                }
            }
            Item::Data(d) => const_exprs.extend(d.active.iter().map(|(_, off)| off)),
            Item::Table(t) => const_exprs.extend(t.init.iter()),
            _ => {}
        }
    }
    let names_in = |e: &Expr, out: &mut Vec<String>| {
        walk_expr(e, &mut |n| match n {
            Node::Expr(Expr::Var(x)) => out.push(x.clone()),
            Node::Expr(Expr::Op { imms, .. }) => {
                for i in imms {
                    if let Imm::Word(w) = i {
                        out.push(w.clone());
                    }
                }
            }
            _ => {}
        });
    };
    let mut const_names = Vec::new();
    for e in &const_exprs {
        names_in(e, &mut const_names);
    }
    roots.extend(const_names.iter().cloned());
    root_globals.extend(const_names.iter().cloned());
    if roots.is_empty() && root_globals.is_empty() {
        return;
    }
    let funcs: HashMap<&String, &Func> = m
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Func(f) => Some((&f.name, f)),
            _ => None,
        })
        .collect();
    let mut live: HashSet<String> = roots.iter().cloned().collect();
    let mut work: Vec<String> = roots;
    while let Some(n) = work.pop() {
        if let Some(f) = funcs.get(&n) {
            let mut named = calls(f).into_iter().collect::<Vec<_>>();
            // Functions named in immediates, such as return_call[f].
            walk_func(f, &mut |node| {
                if let Node::Expr(Expr::Op { imms, .. }) = node {
                    for i in imms {
                        if let Imm::Word(w) = i {
                            named.push(w.clone());
                        }
                    }
                }
            });
            for c in named {
                if live.insert(c.clone()) {
                    work.push(c);
                }
            }
        }
    }
    let mut live_globals = root_globals;
    let mut uses_memory = m.items.iter().any(|i| {
        matches!(i, Item::Data(_)) || matches!(i, Item::Export(e) if e.kind == ExportKind::Memory)
    });
    for n in &live {
        if let Some(f) = funcs.get(n) {
            live_globals.extend(global_uses(f));
            walk_func(f, &mut |node| {
                if let Node::Expr(Expr::Op { name, .. }) = node
                    && crate::instr::row(name).is_some_and(|r| r.mem)
                {
                    uses_memory = true;
                }
            });
        }
    }
    m.items.retain(|i| match i {
        Item::Func(f) => live.contains(&f.name),
        Item::Import(im) => live.contains(&im.name),
        Item::Global(g) => {
            g.export.is_some() || g.import.is_some() || live_globals.contains(&g.name)
        }
        Item::Memory(mm) => mm.export.is_some() || mm.import.is_some() || uses_memory,
        _ => true,
    });
}
