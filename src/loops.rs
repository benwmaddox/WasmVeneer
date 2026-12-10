//! The loop report: what one pass of each loop does, after the optimizer has run, counted from the syntax tree.
//!
//! Engines run wasm loops much faster when a pass does little and passes can overlap, so the report counts the
//! things that measurably slowed loops down while tuning the examples:
//!
//! - vector constants made inside the loop: V8 builds a `v128.const` (or a splat of a literal) again on every
//!   pass, about three instructions, where a load from memory is one;
//! - moves from a vector to a plain number (`extract_lane`, `bitmask`, `any_true`): each crosses from the vector
//!   registers to the plain ones, which costs more on some processors than others;
//! - divides by a value known only at run time (a divide by a constant becomes a multiply);
//! - calls that stayed calls;
//! - values carried from one pass to the next whose new value waits on a load, a vector move, a call or a divide
//!   made from the old one. A pass then cannot start before the last one's slow step is done, so passes run one
//!   after another instead of overlapping.
//!
//! The counts come from the source, not from the engine's machine code, so they point at places to measure; a
//! benchmark decides.

use crate::ast::*;
use crate::print::expr_text;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// What a pass of one loop holds, not counting loops inside it.
#[derive(Default)]
struct Pass {
    exprs: usize,
    loads: usize,
    stores: usize,
    branches: usize,
    calls: BTreeMap<String, usize>,
    to_scalar: BTreeMap<String, usize>,
    vector_consts: Vec<String>,
    divides: Vec<String>,
}

/// A slow step: one that a value carried to the next pass may have to wait for.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Slow {
    Load,
    ToScalar,
    Call,
    Divide,
}

impl Slow {
    fn name(self) -> &'static str {
        match self {
            Slow::Load => "a load",
            Slow::ToScalar => "a vector-to-number move",
            Slow::Call => "a call",
            Slow::Divide => "a divide",
        }
    }
}

/// Which slow step an expression node is, if any (not counting what is inside it).
fn slow_kind(e: &Expr) -> Option<Slow> {
    match e {
        Expr::Op { name, .. } => {
            if name.contains(".load") {
                Some(Slow::Load)
            } else if is_to_scalar(name) {
                Some(Slow::ToScalar)
            } else if name.starts_with("call") {
                Some(Slow::Call)
            } else if is_variable_divide(e) {
                Some(Slow::Divide)
            } else {
                None
            }
        }
        Expr::Call(..) => Some(Slow::Call),
        Expr::Binary(..) if is_variable_divide(e) => Some(Slow::Divide),
        _ => None,
    }
}

fn is_to_scalar(name: &str) -> bool {
    name.contains("extract_lane")
        || name.ends_with(".bitmask")
        || name.ends_with("any_true")
        || name.ends_with("all_true")
}

/// A divide or remainder by something that is not a literal (after consts are substituted, so a const counts as
/// a literal). Engines turn a divide by a constant into a multiply and a shift.
fn is_variable_divide(e: &Expr) -> bool {
    match e {
        Expr::Binary(BinOp::Div | BinOp::Rem, _, b) => !matches!(**b, Expr::Lit(..)),
        Expr::Op { name, args, .. } => {
            (name.contains(".div") || name.contains(".rem"))
                && args.get(1).is_some_and(|b| !matches!(b, Expr::Lit(..)))
        }
        _ => false,
    }
}

/// A vector made from literals only: built again on every pass when it sits in a loop.
fn is_vector_const(e: &Expr) -> bool {
    match e {
        Expr::Op { name, args, .. } => {
            name == "v128.const"
                || (name.ends_with(".splat") && args.iter().all(|a| matches!(a, Expr::Lit(..))))
        }
        _ => false,
    }
}

/// Short source text for a report line.
fn short(e: &Expr) -> String {
    let t = expr_text(e);
    if t.chars().count() > 70 {
        format!("{}...", t.chars().take(67).collect::<String>())
    } else {
        t
    }
}

// ---------------------------------------------------------------------------
// Walking one loop

/// Calls `f` on every expression in a statement list, and `stmt` on every statement, not going into loops
/// (`while` or `loop`) inside: those are passed to `inner` instead.
struct Visit<'a, 'b> {
    expr: &'b mut dyn FnMut(&'a Expr),
    stmt: &'b mut dyn FnMut(&'a Stmt),
    inner: &'b mut dyn FnMut(LoopRef<'a>),
}

#[derive(Clone, Copy)]
enum LoopRef<'a> {
    While(&'a Stmt),
    Loop(&'a Expr),
}

impl<'a> Visit<'a, '_> {
    fn block(&mut self, b: &'a Block) {
        for s in &b.stmts {
            self.stmt(s);
        }
        if let Some(t) = &b.tail {
            self.expr(t);
        }
    }

    fn stmt(&mut self, s: &'a Stmt) {
        if let Stmt::While { .. } = s {
            (self.inner)(LoopRef::While(s));
            return;
        }
        (self.stmt)(s);
        match s {
            Stmt::Expr(e)
            | Stmt::Assign(_, e)
            | Stmt::Local(Local { init: Some(e), .. })
            | Stmt::Let(_, e)
            | Stmt::BrIf(_, e)
            | Stmt::BrTable(_, _, None, e)
            | Stmt::Return(Some(e))
            | Stmt::Br(_, Some(e)) => self.expr(e),
            Stmt::BrTable(_, _, Some(v), e) => {
                self.expr(v);
                self.expr(e);
            }
            _ => {}
        }
    }

    fn expr(&mut self, e: &'a Expr) {
        if let Expr::Loop { .. } = e {
            (self.inner)(LoopRef::Loop(e));
            return;
        }
        (self.expr)(e);
        match e {
            Expr::Lit(..) | Expr::Var(_) => {}
            Expr::Unary(_, x) | Expr::Cast(x, _) | Expr::Tee(_, x) => self.expr(x),
            Expr::Binary(_, a, b) => {
                self.expr(a);
                self.expr(b);
            }
            Expr::Call(_, args) | Expr::Op { args, .. } | Expr::Tuple(args) => {
                args.iter().for_each(|a| self.expr(a))
            }
            Expr::BrIf { value, cond, .. } => {
                self.expr(value);
                self.expr(cond);
            }
            Expr::BrOn { value, .. } => self.expr(value),
            Expr::If {
                params,
                cond,
                then,
                els,
                ..
            } => {
                params.iter().for_each(|p| self.expr(&p.init));
                self.expr(cond);
                self.block(then);
                if let Some(b) = els {
                    self.block(b);
                }
            }
            Expr::Block { params, body, .. } => {
                params.iter().for_each(|p| self.expr(&p.init));
                self.block(body);
            }
            Expr::Loop { .. } => unreachable!(),
        }
    }
}

/// The condition (for `while`) and body of a loop.
fn parts<'a>(l: LoopRef<'a>) -> (Option<&'a Expr>, &'a Block) {
    match l {
        LoopRef::While(Stmt::While { cond, body, .. }) => (Some(cond), body),
        LoopRef::Loop(Expr::Loop { body, .. }) => (None, body),
        _ => unreachable!(),
    }
}

fn title(l: LoopRef) -> String {
    match l {
        LoopRef::While(Stmt::While { cond, .. }) => format!("while {}", short(cond)),
        LoopRef::Loop(Expr::Loop { label, .. }) => format!("loop '{label}"),
        _ => unreachable!(),
    }
}

/// Visits a loop's own condition and body (not loops inside it).
fn visit_own<'a>(
    l: LoopRef<'a>,
    expr: &mut dyn FnMut(&'a Expr),
    stmt: &mut dyn FnMut(&'a Stmt),
    inner: &mut dyn FnMut(LoopRef<'a>),
) {
    let (cond, body) = parts(l);
    let mut v = Visit { expr, stmt, inner };
    if let Some(c) = cond {
        v.expr(c);
    }
    v.block(body);
}

/// Visits a loop's condition and body, loops inside included.
fn visit_all<'a>(l: LoopRef<'a>, expr: &mut dyn FnMut(&'a Expr), stmt: &mut dyn FnMut(&'a Stmt)) {
    let mut inners: Vec<LoopRef<'a>> = vec![];
    visit_own(l, expr, stmt, &mut |i| inners.push(i));
    for i in inners {
        visit_all(i, expr, stmt);
    }
}

fn pass_of(l: LoopRef) -> Pass {
    let mut p = Pass::default();
    // the loop's own test, each pass
    if matches!(l, LoopRef::While(_)) {
        p.branches += 1;
    }
    let mut stmt_branches = 0;
    visit_own(
        l,
        &mut |e| {
            p.exprs += 1;
            match e {
                Expr::Op { name, .. } => {
                    if name.contains(".load") {
                        p.loads += 1;
                    }
                    if name.contains(".store") {
                        p.stores += 1;
                    }
                    if is_to_scalar(name) {
                        *p.to_scalar.entry(name.clone()).or_default() += 1;
                    }
                    if name.starts_with("call") {
                        *p.calls.entry(name.clone()).or_default() += 1;
                    }
                }
                Expr::Call(n, _) => *p.calls.entry(n.clone()).or_default() += 1,
                Expr::If { .. } | Expr::BrIf { .. } | Expr::BrOn { .. } => p.branches += 1,
                Expr::Binary(BinOp::AndAlso | BinOp::OrElse, ..) => p.branches += 1,
                _ => {}
            }
            if is_vector_const(e) {
                p.vector_consts.push(short(e));
            }
            if is_variable_divide(e) {
                p.divides.push(short(e));
            }
        },
        &mut |s| {
            if matches!(s, Stmt::BrIf(..) | Stmt::BrTable(..)) {
                stmt_branches += 1;
            }
        },
        &mut |_| {},
    );
    p.branches += stmt_branches;
    p
}

// ---------------------------------------------------------------------------
// Values carried from pass to pass

/// One assignment inside a loop: the names its value reads, and for each slow step in it, the names that step
/// reads.
struct Assign {
    reads: BTreeSet<String>,
    slow: Vec<(Slow, BTreeSet<String>)>,
}

fn names_read(e: &Expr) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut v = Visit {
        expr: &mut |x| {
            if let Expr::Var(n) = x {
                out.insert(n.clone());
            }
        },
        stmt: &mut |_| {},
        inner: &mut |_| {},
    };
    v.expr(e);
    out
}

fn assignment(e: &Expr) -> Assign {
    let mut slow = vec![];
    let mut v = Visit {
        expr: &mut |x| {
            if let Some(k) = slow_kind(x) {
                slow.push((k, names_read(x)));
            }
        },
        stmt: &mut |_| {},
        inner: &mut |_| {},
    };
    v.expr(e);
    Assign {
        reads: names_read(e),
        slow,
    }
}

/// For each value the loop carries to its next pass (one it sets from its own earlier value), the slow steps a
/// pass must wait for from the pass before, and which values the wait goes through. Only values the loop sets in
/// its own body count (a value set only in a loop inside is that loop's). Conservative otherwise: every
/// assignment counts, whichever branch it is in.
fn carried(l: LoopRef) -> Vec<(String, BTreeSet<Slow>, BTreeSet<String>)> {
    let old_seen = reads_of_old_values(l);
    // the names the loop's own body sets, outside any loop inside it
    let mut own_tees: BTreeSet<String> = BTreeSet::new();
    let mut own_sets: BTreeSet<String> = BTreeSet::new();
    visit_own(
        l,
        &mut |e| {
            if let Expr::Tee(x, _) = e {
                own_tees.insert(x.clone());
            }
        },
        &mut |s| match s {
            Stmt::Assign(x, _) | Stmt::Local(Local { name: x, .. }) => {
                own_sets.insert(x.clone());
            }
            _ => {}
        },
        &mut |_| {},
    );
    own_sets.extend(own_tees);
    // (name, value) for each `x = v`, `int x = v` and `(x := v)`
    let mut tees: Vec<(&String, &Expr)> = vec![];
    let mut sets: Vec<(&String, &Expr)> = vec![];
    visit_all(
        l,
        &mut |e| {
            if let Expr::Tee(x, v) = e {
                tees.push((x, v));
            }
        },
        &mut |s| match s {
            Stmt::Assign(x, v)
            | Stmt::Local(Local {
                name: x,
                init: Some(v),
                ..
            }) => sets.push((x, v)),
            _ => {}
        },
    );
    let mut assigns: HashMap<String, Vec<Assign>> = HashMap::new();
    for (x, v) in tees.into_iter().chain(sets) {
        assigns.entry(x.clone()).or_default().push(assignment(v));
    }
    // Every name a value set in the loop is made from, following other values set in the loop.
    let sources = |start: &BTreeSet<String>| -> BTreeSet<String> {
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut work: Vec<String> = start.iter().cloned().collect();
        while let Some(n) = work.pop() {
            if seen.insert(n.clone())
                && let Some(list) = assigns.get(&n)
            {
                for a in list {
                    work.extend(a.reads.iter().cloned());
                }
            }
        }
        seen
    };
    let mut out = vec![];
    let mut names: Vec<&String> = assigns.keys().collect();
    names.sort();
    for v in names {
        if !own_sets.contains(v) || !old_seen.contains(v) {
            continue; // set afresh each pass before it is read, or set only in a loop inside
        }
        let reads: BTreeSet<String> = assigns[v]
            .iter()
            .flat_map(|a| a.reads.iter().cloned())
            .collect();
        let from = sources(&reads);
        if !from.contains(v) {
            continue; // its new value does not come from its old one
        }
        // A slow step on the way: one in the making of v (or of a value v is made from) that itself reads v's
        // earlier value.
        let mut kinds = BTreeSet::new();
        let mut through = BTreeSet::new();
        for u in from.iter().chain(std::iter::once(v)) {
            let Some(list) = assigns.get(u) else { continue };
            for a in list {
                for (k, step_reads) in &a.slow {
                    if sources(step_reads).contains(v) {
                        kinds.insert(*k);
                        if u != v {
                            through.insert(u.clone());
                        }
                    }
                }
            }
        }
        out.push((v.clone(), kinds, through));
    }
    out
}

/// The names a pass may read before the pass itself sets them: those reads see the pass before's value. Walks
/// the loop in the order it runs. A value set in a branch (an `if` arm, the right side of `&&`, a loop inside)
/// counts as set only within that branch, so the answer errs towards "may see the old value".
fn reads_of_old_values(l: LoopRef) -> BTreeSet<String> {
    struct Order {
        set: Vec<String>,
        early: BTreeSet<String>,
    }
    impl Order {
        fn read(&mut self, n: &str) {
            if !self.set.iter().any(|s| s == n) {
                self.early.insert(n.to_string());
            }
        }
        /// Runs `f` as a branch: what it sets is forgotten afterwards.
        fn branch(&mut self, f: impl FnOnce(&mut Self)) {
            let mark = self.set.len();
            f(self);
            self.set.truncate(mark);
        }
        fn block(&mut self, b: &Block) {
            for s in &b.stmts {
                self.stmt(s);
            }
            if let Some(t) = &b.tail {
                self.expr(t);
            }
        }
        fn stmt(&mut self, s: &Stmt) {
            match s {
                Stmt::Assign(x, e)
                | Stmt::Local(Local {
                    name: x,
                    init: Some(e),
                    ..
                }) => {
                    self.expr(e);
                    self.set.push(x.clone());
                }
                Stmt::While { cond, body, .. } => self.branch(|o| {
                    o.expr(cond);
                    o.block(body);
                }),
                Stmt::Expr(e)
                | Stmt::Let(_, e)
                | Stmt::BrIf(_, e)
                | Stmt::BrTable(_, _, None, e)
                | Stmt::Return(Some(e))
                | Stmt::Br(_, Some(e)) => self.expr(e),
                Stmt::BrTable(_, _, Some(v), e) => {
                    self.expr(v);
                    self.expr(e);
                }
                _ => {}
            }
        }
        fn expr(&mut self, e: &Expr) {
            match e {
                Expr::Lit(..) => {}
                Expr::Var(n) => self.read(n),
                Expr::Tee(x, v) => {
                    self.expr(v);
                    self.set.push(x.clone());
                }
                Expr::Unary(_, x) | Expr::Cast(x, _) => self.expr(x),
                Expr::Binary(BinOp::AndAlso | BinOp::OrElse, a, b) => {
                    self.expr(a);
                    self.branch(|o| o.expr(b));
                }
                Expr::Binary(_, a, b) => {
                    self.expr(a);
                    self.expr(b);
                }
                Expr::Call(_, args) | Expr::Op { args, .. } | Expr::Tuple(args) => {
                    args.iter().for_each(|a| self.expr(a))
                }
                Expr::BrIf { value, cond, .. } => {
                    self.expr(value);
                    self.expr(cond);
                }
                Expr::BrOn { value, .. } => self.expr(value),
                Expr::If {
                    params,
                    cond,
                    then,
                    els,
                    ..
                } => {
                    params.iter().for_each(|p| self.expr(&p.init));
                    self.expr(cond);
                    self.branch(|o| o.block(then));
                    if let Some(b) = els {
                        self.branch(|o| o.block(b));
                    }
                }
                // an inlined call's block always runs (a branch out of it can skip the rest, which only makes
                // later reads look early)
                Expr::Block { params, body, .. } => {
                    params.iter().for_each(|p| self.expr(&p.init));
                    self.block(body);
                }
                Expr::Loop { params, body, .. } => {
                    params.iter().for_each(|p| self.expr(&p.init));
                    self.branch(|o| o.block(body));
                }
            }
        }
    }
    let mut o = Order {
        set: vec![],
        early: BTreeSet::new(),
    };
    let (cond, body) = parts(l);
    if let Some(c) = cond {
        o.expr(c);
    }
    o.block(body);
    o.early
}

// ---------------------------------------------------------------------------
// The report

fn counted(m: &BTreeMap<String, usize>) -> String {
    m.iter()
        .map(|(n, k)| {
            if *k == 1 {
                n.clone()
            } else {
                format!("{n} x{k}")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn report_loop(out: &mut String, l: LoopRef, depth: usize, number: &mut usize) {
    *number += 1;
    let pad = "  ".repeat(depth + 1);
    out.push_str(&format!("{pad}loop {}: {}\n", number, title(l)));
    let p = pass_of(l);
    let pad = "  ".repeat(depth + 2);
    out.push_str(&format!(
        "{pad}each pass (every branch counted): {} expressions, {} loads, {} stores, {} branches\n",
        p.exprs, p.loads, p.stores, p.branches
    ));
    if !p.calls.is_empty() {
        out.push_str(&format!("{pad}calls: {}\n", counted(&p.calls)));
    }
    if !p.to_scalar.is_empty() {
        out.push_str(&format!(
            "{pad}vector-to-number moves: {}\n",
            counted(&p.to_scalar)
        ));
    }
    for c in &p.vector_consts {
        out.push_str(&format!(
            "{pad}hint: `{c}` is a vector constant made on every pass (V8 builds one again each time); a load \
             from memory is cheaper\n"
        ));
    }
    for d in &p.divides {
        out.push_str(&format!(
            "{pad}hint: `{d}` divides by a value known only at run time, which is slow; by a constant it becomes \
             a multiply\n"
        ));
    }
    let carried = carried(l);
    let (slow, cheap): (Vec<_>, Vec<_>) = carried.iter().partition(|c| !c.1.is_empty());
    if !cheap.is_empty() {
        let names: Vec<&str> = cheap.iter().map(|c| c.0.as_str()).collect();
        out.push_str(&format!(
            "{pad}carried to the next pass, no wait: {}\n",
            names.join(", ")
        ));
    }
    for (v, kinds, through) in slow {
        let kinds: Vec<&str> = kinds.iter().map(|k| k.name()).collect();
        let via = if through.is_empty() {
            String::new()
        } else {
            format!(
                " (through {})",
                through.iter().cloned().collect::<Vec<_>>().join(", ")
            )
        };
        out.push_str(&format!(
            "{pad}hint: `{v}` is carried to the next pass, and its new value can wait on {} made from the old \
             one{via}: passes cannot overlap there\n",
            kinds.join(" and ")
        ));
    }
    let mut inners = vec![];
    visit_own(l, &mut |_| {}, &mut |_| {}, &mut |i| inners.push(i));
    for i in inners {
        report_loop(out, i, depth + 1, number);
    }
}

/// The loop report for an optimized module (see the module comment).
pub fn report(m: &Module) -> String {
    let mut out = String::new();
    for item in &m.items {
        let Item::Func(f) = item else { continue };
        let mut loops = vec![];
        let mut v = Visit {
            expr: &mut |_| {},
            stmt: &mut |_| {},
            inner: &mut |l| loops.push(l),
        };
        for l in &f.locals {
            if let Some(e) = &l.init {
                v.expr(e);
            }
        }
        v.block(&f.body);
        if loops.is_empty() {
            continue;
        }
        out.push_str(&format!("fn {}\n", f.name));
        let mut number = 0;
        for l in loops {
            report_loop(&mut out, l, 0, &mut number);
        }
    }
    if out.is_empty() {
        out.push_str("no loops\n");
    }
    out
}
