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
//!   after another instead of overlapping;
//! - what each arm of the loop's top-level `if`s costs, since a pass runs only one arm and the every-branch
//!   total overstates it;
//! - a value that moves on one byte per pass with a byte load at it: a scan a vector compare does 16 at a time;
//! - work done before an `if` but used only inside it, which runs even when the `if` does not;
//! - a chain of three or more loads in a pass, each address made from the last load's value: a table lookup
//!   keyed by another table's answer, where one wider entry would do;
//! - a scan whose test checks both the end and the byte: a stop byte written past the end drops one test.
//!
//! The counts come from the source, not from the engine's machine code, so they point at places to measure; a
//! benchmark decides.

use crate::ast::*;
use crate::print::expr_text;
use crate::reports::{Facts, Finding, LoopRow};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// What a pass of one loop holds, not counting loops inside it.
#[derive(Default, Clone)]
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

thread_local! {
    /// The float and double params and locals of the function being reported on, set by `report`. A float
    /// divide gets no divide hint: it is a few times slower than a multiply, not tens, and a divide by a
    /// constant stays a divide unless the constant is a power of two.
    static FLOAT_NAMES: RefCell<BTreeSet<String>> = const { RefCell::new(BTreeSet::new()) };
    /// The params and locals of the function being reported: any other name is a global, which a call may
    /// change.
    static LOCAL_NAMES: RefCell<BTreeSet<String>> = const { RefCell::new(BTreeSet::new()) };
}

/// Whether `e` gives a float or double, as far as its parts show.
fn is_float(e: &Expr) -> bool {
    match e {
        Expr::Lit(LitVal::Float(_), _) => true,
        Expr::Lit(_, Some(t)) | Expr::Cast(_, t) => matches!(t, Ty::Float | Ty::Double),
        Expr::Var(n) | Expr::Tee(n, _) => FLOAT_NAMES.with(|f| f.borrow().contains(n)),
        Expr::Op { name, .. } => name.starts_with("f32.") || name.starts_with("f64."),
        Expr::Unary(_, x) => is_float(x),
        Expr::Binary(_, a, b) => is_float(a) || is_float(b),
        Expr::If { then, .. } => then.tail.as_deref().is_some_and(is_float),
        _ => false,
    }
}

/// A divide or remainder by something that is not a literal (after consts are substituted, so a const counts as
/// a literal). Engines turn a divide by a constant into a multiply and a shift.
fn is_variable_divide(e: &Expr) -> bool {
    match e {
        Expr::Binary(BinOp::Div | BinOp::Rem, a, b) => {
            !matches!(**b, Expr::Lit(..)) && !is_float(a) && !is_float(b)
        }
        Expr::Op { name, args, .. } => {
            (name.contains(".div") || name.contains(".rem"))
                && !name.starts_with('f')
                && args.get(1).is_some_and(|b| !matches!(b, Expr::Lit(..)))
        }
        _ => false,
    }
}

/// A vector made from literals only: built again on every pass when it sits in a loop.
/// A vector constant worth hoisting. All zeros and all ones are left out: engines make those from a register
/// in one instruction (`pxor`, `pcmpeqd`), cheaper than a load.
fn is_vector_const(e: &Expr) -> bool {
    match e {
        Expr::Op { name, imms, .. } if name == "v128.const" => {
            let lanes: Vec<i128> = imms
                .iter()
                .filter_map(|i| match i {
                    Imm::Num(n) => Some(*n),
                    Imm::Word(_) => None,
                })
                .collect();
            !(lanes.iter().all(|n| *n == 0) || lanes.iter().all(|n| *n == -1))
        }
        Expr::Op { name, args, .. } if name.ends_with(".splat") => match args.as_slice() {
            [Expr::Lit(LitVal::Int(0 | -1), _)] => false,
            [Expr::Lit(LitVal::Float(f), _)] => f
                .parse::<f64>()
                .map_or(true, |v| v != 0.0 || v.is_sign_negative()),
            _ => args.iter().all(|a| matches!(a, Expr::Lit(..))),
        },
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
    /// For profiling, let the caller visit each arm with its own execution count.
    arms: Option<&'b mut dyn FnMut(&'a Expr)>,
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
                if let Some(arms) = &mut self.arms {
                    arms(e);
                    return;
                }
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
    let mut v = Visit {
        expr,
        stmt,
        inner,
        arms: None,
    };
    // A parameter initializer can contain another loop. Number it before
    // the body, but leave the initializer's one-time work out of this pass.
    if let LoopRef::Loop(Expr::Loop { params, .. }) = l {
        for p in params {
            Visit {
                expr: &mut |_| {},
                stmt: &mut |_| {},
                arms: None,
                inner: v.inner,
            }
            .expr(&p.init);
        }
    }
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

/// Adds one expression node to the counts.
fn count_expr(p: &mut Pass, e: &Expr) {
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
}

fn count_stmt(p: &mut Pass, s: &Stmt) {
    if matches!(s, Stmt::BrIf(..) | Stmt::BrTable(..)) {
        p.branches += 1;
    }
}

/// The counts for what `walk` visits (loops inside are left out).
fn count<'a>(walk: impl FnOnce(&mut Visit<'a, '_>)) -> Pass {
    let p = RefCell::new(Pass::default());
    let mut v = Visit {
        arms: None,
        expr: &mut |e| count_expr(&mut p.borrow_mut(), e),
        stmt: &mut |s| count_stmt(&mut p.borrow_mut(), s),
        inner: &mut |_| {},
    };
    walk(&mut v);
    p.into_inner()
}

fn pass_of(l: LoopRef) -> Pass {
    let (cond, body) = parts(l);
    let mut p = count(|v| {
        if let Some(c) = cond {
            v.expr(c);
        }
        v.block(body);
    });
    // the loop's own test, each pass
    if matches!(l, LoopRef::While(_)) {
        p.branches += 1;
    }
    p
}

impl Pass {
    /// These counts less `o`'s (a part of them).
    fn minus(&self, o: &Pass) -> Pass {
        let mut calls = self.calls.clone();
        for (n, k) in &o.calls {
            if let Some(c) = calls.get_mut(n) {
                *c = c.saturating_sub(*k);
            }
        }
        calls.retain(|_, k| *k > 0);
        Pass {
            exprs: self.exprs.saturating_sub(o.exprs),
            loads: self.loads.saturating_sub(o.loads),
            stores: self.stores.saturating_sub(o.stores),
            branches: self.branches.saturating_sub(o.branches),
            calls,
            ..Pass::default()
        }
    }

    fn summary(&self) -> String {
        let mut t = format!(
            "{} expression{}, {} load{}, {} store{}, {} branch{}",
            self.exprs,
            if self.exprs == 1 { "" } else { "s" },
            self.loads,
            if self.loads == 1 { "" } else { "s" },
            self.stores,
            if self.stores == 1 { "" } else { "s" },
            self.branches,
            if self.branches == 1 { "" } else { "es" }
        );
        if !self.calls.is_empty() {
            t.push_str(&format!("; calls {}", counted(&self.calls)));
        }
        t
    }

    /// Holds a step that costs more than plain arithmetic.
    fn has_slow_step(&self) -> bool {
        self.loads > 0
            || !self.calls.is_empty()
            || !self.to_scalar.is_empty()
            || !self.divides.is_empty()
    }
}

/// What each arm of the `if`s at the top of a loop's body costs, when an arm is big enough to matter. A pass runs
/// one arm of each, so the every-branch total can be far more than any pass does.
fn report_parts(out: &mut String, l: LoopRef, pad: &str, total: &Pass) {
    let (_, body) = parts(l);
    let mut arms: Vec<(String, Pass)> = vec![];
    let tail = body.tail.as_deref();
    for e in body
        .stmts
        .iter()
        .filter_map(|st| match st {
            Stmt::Expr(e) => Some(e),
            _ => None,
        })
        .chain(tail)
    {
        if let Expr::If {
            cond, then, els, ..
        } = e
        {
            arms.push((format!("if {}", short(cond)), count(|v| v.block(then))));
            if let Some(b) = els {
                arms.push(("else".into(), count(|v| v.block(b))));
            }
        }
    }
    if !arms.iter().any(|a| a.1.exprs >= 20) {
        return;
    }
    let rest = arms.iter().fold(total.clone(), |r, a| r.minus(&a.1));
    out.push_str(&format!(
        "{pad}by part (a pass runs only one arm of each `if`):\n"
    ));
    out.push_str(&format!(
        "{pad}  outside these arms, assuming every pass: {}\n",
        rest.summary()
    ));
    for (head, p) in arms {
        out.push_str(&format!("{pad}  {head}: {}\n", p.summary()));
    }
}

mod normalization;
mod scan;

fn is_plus_one(x: &str, v: &Expr) -> bool {
    scan::increment(x, v) == Some(1)
}

// ---------------------------------------------------------------------------
// Chains of loads, and scans that test the end

/// How many loads deep each value of one pass is: a load whose address is made from another load's value waits
/// for it. Only values the pass sets itself are followed; one carried from the pass before is a start (that wait
/// is the carried-value hint's).
struct Chains<'a> {
    values: HashMap<&'a str, Vec<&'a Expr>>,
    carried: BTreeSet<String>,
    memo: RefCell<HashMap<String, usize>>,
}

impl<'a> Chains<'a> {
    fn new(l: LoopRef<'a>) -> Self {
        let mut tees: Vec<(&'a str, &'a Expr)> = vec![];
        let mut sets: Vec<(&'a str, &'a Expr)> = vec![];
        visit_own(
            l,
            &mut |e| {
                if let Expr::Tee(x, v) = e {
                    tees.push((x, v));
                }
            },
            &mut |st| match st {
                Stmt::Assign(x, v)
                | Stmt::Local(Local {
                    name: x,
                    init: Some(v),
                    ..
                }) => sets.push((x, v)),
                _ => {}
            },
            &mut |_| {},
        );
        let mut values: HashMap<&'a str, Vec<&'a Expr>> = HashMap::new();
        for (x, v) in tees.into_iter().chain(sets) {
            values.entry(x).or_default().push(v);
        }
        Chains {
            values,
            carried: reads_of_old_values(l),
            memo: RefCell::new(HashMap::new()),
        }
    }

    fn name(&self, n: &str) -> usize {
        if self.carried.contains(n) {
            return 0;
        }
        if let Some(d) = self.memo.borrow().get(n) {
            return *d;
        }
        // (a value made from itself counts from 0 on the way round)
        self.memo.borrow_mut().insert(n.to_string(), 0);
        let d = self
            .values
            .get(n)
            .map(|vs| vs.iter().map(|v| self.depth(v)).max().unwrap_or(0))
            .unwrap_or(0);
        self.memo.borrow_mut().insert(n.to_string(), d);
        d
    }

    fn depth(&self, e: &Expr) -> usize {
        match e {
            Expr::Var(n) => self.name(n),
            Expr::Op { name, args, .. } if name.contains(".load") => {
                1 + args.first().map_or(0, |a| self.depth(a))
            }
            Expr::Unary(_, x) | Expr::Cast(x, _) | Expr::Tee(_, x) => self.depth(x),
            Expr::Binary(_, a, b) => self.depth(a).max(self.depth(b)),
            Expr::Op { args, .. } | Expr::Tuple(args) => {
                args.iter().map(|a| self.depth(a)).max().unwrap_or(0)
            }
            Expr::If {
                cond, then, els, ..
            } => {
                let tail = |b: &Block| b.tail.as_deref().map_or(0, |t| self.depth(t));
                self.depth(cond)
                    .max(tail(then))
                    .max(els.as_ref().map_or(0, tail))
            }
            Expr::Block { body, .. } => body.tail.as_deref().map_or(0, |t| self.depth(t)),
            _ => 0,
        }
    }
}

/// The longest chain of loads in one pass, when it is three or more: (its length, the last load).
fn load_chain(l: LoopRef) -> Option<(usize, String)> {
    let chains = Chains::new(l);
    let mut loads: Vec<&Expr> = vec![];
    visit_own(
        l,
        &mut |e| {
            if matches!(e, Expr::Op { name, .. } if name.contains(".load")) {
                loads.push(e);
            }
        },
        &mut |_| {},
        &mut |_| {},
    );
    let (d, e) = loads
        .into_iter()
        .map(|e| (chains.depth(e), e))
        .max_by_key(|x| x.0)?;
    (d >= 3).then(|| (d, short(e)))
}

// ---------------------------------------------------------------------------
// Work done before the `if` that uses it

/// What a statement, block or expression does: the names it sets and reads, and how it touches memory.
#[derive(Default)]
struct Effects {
    writes: BTreeSet<String>,
    reads: BTreeSet<String>,
    loads: bool,
    writes_memory: bool,
    /// It can leave early (`break`, `return`, a branch to a label) or holds a loop.
    exits: bool,
}

impl Effects {
    fn merge(&mut self, o: Effects) {
        self.writes.extend(o.writes);
        self.reads.extend(o.reads);
        self.loads |= o.loads;
        self.writes_memory |= o.writes_memory;
        self.exits |= o.exits;
    }
}

#[derive(Clone, Copy)]
enum Root<'a> {
    Stmt(&'a Stmt),
    Block(&'a Block),
    Expr(&'a Expr),
}

/// The effects of `root`, loops inside included.
fn effects_of(root: Root) -> Effects {
    let f = RefCell::new(Effects::default());
    let mut loops: Vec<LoopRef> = vec![];
    {
        let mut v = Visit {
            arms: None,
            expr: &mut |e| {
                let mut f = f.borrow_mut();
                match e {
                    Expr::Var(n) => {
                        f.reads.insert(n.clone());
                    }
                    Expr::Tee(x, _) => {
                        f.writes.insert(x.clone());
                    }
                    // a call can read and write any memory
                    Expr::Call(..) => {
                        f.loads = true;
                        f.writes_memory = true;
                    }
                    Expr::Op { name, .. } => {
                        if name.contains(".load") || name.starts_with("call") {
                            f.loads = true;
                        }
                        if name.contains(".store")
                            || name.starts_with("memory.")
                            || name.starts_with("table.")
                            || name.starts_with("global.set")
                            || name.starts_with("call")
                        {
                            f.writes_memory = true;
                        }
                    }
                    Expr::BrIf { .. } | Expr::BrOn { .. } => f.exits = true,
                    _ => {}
                }
            },
            stmt: &mut |st| {
                let mut f = f.borrow_mut();
                match st {
                    Stmt::Assign(x, _) | Stmt::Local(Local { name: x, .. }) => {
                        f.writes.insert(x.clone());
                    }
                    Stmt::Let(xs, _) => f.writes.extend(xs.iter().cloned()),
                    Stmt::Break(_)
                    | Stmt::Continue(_)
                    | Stmt::Return(_)
                    | Stmt::Br(..)
                    | Stmt::BrIf(..)
                    | Stmt::BrTable(..)
                    | Stmt::Unreachable => f.exits = true,
                    _ => {}
                }
            },
            inner: &mut |l| loops.push(l),
        };
        match root {
            Root::Stmt(st) => v.stmt(st),
            Root::Block(b) => v.block(b),
            Root::Expr(e) => v.expr(e),
        }
    }
    let mut f = f.into_inner();
    for l in loops {
        f.exits = true;
        let (c, b) = parts(l);
        if let Some(c) = c {
            f.merge(effects_of(Root::Expr(c)));
        }
        f.merge(effects_of(Root::Block(b)));
    }
    f
}

/// For each `if` statement in `b` and each of its arms: the statements before it (by index) that only that arm
/// needs. This is a candidate for measurement, not a proof of equivalence. Each set is the largest one where
/// every statement sets values read only in that arm or by another statement of the set after it, and nothing
/// left in place between it and the `if` changes what it reads (or the memory it loads, or loads or writes the
/// memory it writes).
fn needed_only_in_arm(b: &Block) -> Vec<(usize, bool, Vec<usize>)> {
    let fx: Vec<Effects> = b
        .stmts
        .iter()
        .map(|st| effects_of(Root::Stmt(st)))
        .collect();
    let mut found = vec![];
    // each `if` with its place: a statement's index, or the number of statements for the tail
    let ifs = b
        .stmts
        .iter()
        .enumerate()
        .filter_map(|(j, st)| match st {
            Stmt::Expr(e) => Some((j, e)),
            _ => None,
        })
        .chain(b.tail.as_deref().map(|t| (b.stmts.len(), t)));
    for (j, e) in ifs {
        let Expr::If {
            cond, then, els, ..
        } = e
        else {
            continue;
        };
        let arms = [Some(then), els.as_ref()];
        for which in 0..2 {
            let Some(arm) = arms[which] else { continue };
            let inside = effects_of(Root::Block(arm)).reads;
            // what runs where the arm does not: the test, the other arm, and everything after the `if` (only reads
            // before a fresh value is set count)
            let mut outside = early_reads(&[Root::Expr(cond)]);
            if let Some(other) = arms[1 - which] {
                outside.extend(early_reads(&[Root::Block(other)]));
            }
            let mut after: Vec<Root> = b.stmts.iter().skip(j + 1).map(Root::Stmt).collect();
            if j < b.stmts.len() {
                after.extend(b.tail.as_deref().map(Root::Expr));
            }
            outside.extend(early_reads(&after));
            let mut set: BTreeSet<usize> = (0..j)
                .filter(|&k| {
                    matches!(
                        b.stmts[k],
                        Stmt::Local(Local { init: Some(_), .. })
                            | Stmt::Assign(..)
                            | Stmt::Expr(Expr::If { .. })
                    ) && !fx[k].exits
                        && !fx[k].writes.is_empty()
                })
                .collect();
            loop {
                let fits = |k: usize| {
                    let f = &fx[k];
                    let used = f.writes.iter().any(|w| {
                        inside.contains(w) || set.iter().any(|&r| r > k && fx[r].reads.contains(w))
                    });
                    let only_here = f.writes.iter().all(|w| {
                        !outside.contains(w)
                            && (k + 1..j).all(|r| {
                                set.contains(&r)
                                    || (!fx[r].writes.contains(w) && !fx[r].reads.contains(w))
                            })
                    });
                    let undisturbed = (k + 1..j).filter(|r| !set.contains(r)).all(|r| {
                        fx[r].writes.is_disjoint(&f.reads)
                            && !(f.loads && fx[r].writes_memory)
                            && !(f.writes_memory && (fx[r].loads || fx[r].writes_memory))
                    });
                    used && only_here && undisturbed
                };
                let keep: BTreeSet<usize> = set.iter().copied().filter(|&k| fits(k)).collect();
                if keep == set {
                    break;
                }
                set = keep;
            }
            if !set.is_empty() {
                found.push((j, which == 1, set.into_iter().collect()));
            }
        }
    }
    found
}

/// The hints for work a loop does before an `if` that only one arm needs.
fn report_needed_in_arm<'a>(
    out: &mut String,
    l: LoopRef<'a>,
    pad: &str,
    ctx: &mut Review<'a>,
    number: usize,
) {
    // the loop's body and every block in its own code
    let (_, body) = parts(l);
    let mut blocks: Vec<&Block> = vec![body];
    visit_own(
        l,
        &mut |e| match e {
            Expr::If { then, els, .. } => {
                blocks.push(then);
                blocks.extend(els.iter());
            }
            Expr::Block { body, .. } => blocks.push(body),
            _ => {}
        },
        &mut |_| {},
        &mut |_| {},
    );
    for b in blocks {
        for (j, in_else, moved) in needed_only_in_arm(b) {
            let stmts: Vec<&Stmt> = moved.iter().map(|&k| &b.stmts[k]).collect();
            let cost = count(|v| stmts.iter().for_each(|st| v.stmt(st)));
            if !cost.has_slow_step() && cost.exprs < 12 {
                continue;
            }
            let mut names: Vec<String> = vec![];
            for st in &stmts {
                if let Stmt::Local(Local { name, .. }) | Stmt::Assign(name, _) = st
                    && !names.contains(name)
                {
                    names.push(name.clone());
                }
            }
            let shown: Vec<String> = names.iter().take(6).map(|n| format!("`{n}`")).collect();
            let more = if names.len() > 6 {
                format!(" and {} more", names.len() - 6)
            } else {
                String::new()
            };
            let the_if = b.stmts.get(j).and_then(|st| match st {
                Stmt::Expr(e) => Some(e),
                _ => None,
            });
            let Some(test @ Expr::If { cond, .. }) = the_if.or(b.tail.as_deref()) else {
                unreachable!()
            };
            let arm = if in_else { " (its else)" } else { "" };
            let passes = ctx
                .profile
                .samples
                .get(&std::ptr::from_ref(parts(l).1))
                .map(|s| s.passes);
            let candidate = |evidence| {
                let what = match names.as_slice() {
                    [] => "work".to_string(),
                    [one] => format!("`{one}`"),
                    [one, rest @ ..] => format!("`{one}` and {} more", rest.len()),
                };
                let action = if in_else {
                    format!("Move {what} into the else branch of `if {}`", short(cond))
                } else {
                    format!("Move {what} inside `if {}`", short(cond))
                };
                let warning = if cost.stores > 0 {
                    "May skip a store or trap. Compare memory and results."
                } else if !cost.calls.is_empty() {
                    "Check skipped calls, traps and loop-carried values."
                } else {
                    "Check skipped traps and loop-carried values."
                };
                Finding::new("branch_move", action, evidence)
                    .at(ctx.function, number)
                    .metric("arm", if in_else { "else" } else { "then" })
                    .metric("locals", names.clone())
                    .metric("passes", passes)
                    .metric("expressions_per_visit", cost.exprs)
                    .metric("stores", cost.stores)
                    .warn(warning)
            };
            if let Some(&(k, yes, no)) = ctx.profile.arms.get(&std::ptr::from_ref(test)) {
                let skipped = if in_else { yes } else { no };
                if skipped != 0 {
                    let score = skipped as u128 * cost.exprs as u128;
                    let total = yes as u128 + no as u128;
                    let mut hint = format!(
                        "fn {} loop {number} if {k}: try moving {}{more} into `if {}`{arm} \
                         ({skipped}/{total} skipped, up to {score} expressions across this run, {})",
                        ctx.function,
                        shown.join(", "),
                        short(cond),
                        cost.summary()
                    );
                    if cost.stores > 0 {
                        hint.push_str("\n    This move can skip a store. Compare memory as well as returned values.");
                    }
                    ctx.ranked.push(Candidate {
                        score,
                        hint,
                        finding: candidate("measured")
                            .metric("if_number", k)
                            .metric("skipped", skipped)
                            .metric("visits", serde_json::json!(total))
                            .metric("estimated_expressions", serde_json::json!(score)),
                        function: ctx.function,
                        block: b,
                        j,
                        in_else,
                        moved,
                    });
                }
                continue;
            }
            ctx.facts.findings.push(candidate("estimated"));
            let verb = if names.len() == 1 { "is" } else { "are" };
            out.push_str(&format!(
                "{pad}hint: {}{more} ({}) {verb} worked out before `if {}` but used only inside it{arm}, so they \
                 run even when that arm does not. Moving them in saves that work when the arm is often skipped; \
                 when it nearly always runs, working them out early lets them overlap with the test\n",
                shown.join(", "),
                cost.summary(),
                short(cond),
            ));
        }
    }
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
        arms: None,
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
        arms: None,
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
    let (cond, body) = parts(l);
    let mut roots: Vec<Root> = cond.map(Root::Expr).into_iter().collect();
    roots.push(Root::Block(body));
    early_reads(&roots)
}

/// The names `roots`, run in order, may read before setting them themselves (see `reads_of_old_values`).
fn early_reads(roots: &[Root]) -> BTreeSet<String> {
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
    for r in roots {
        match *r {
            Root::Stmt(st) => o.stmt(st),
            Root::Block(b) => o.block(b),
            Root::Expr(e) => o.expr(e),
        }
    }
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

fn report_hints<'a>(
    func: &Func,
    out: &mut String,
    l: LoopRef<'a>,
    pad: &str,
    p: &Pass,
    ctx: &mut Review<'a>,
    number: usize,
) {
    let function = ctx.function;
    let passes = ctx
        .profile
        .samples
        .get(&std::ptr::from_ref(parts(l).1))
        .map(|s| s.passes);
    let estimate = |kind, action: String| {
        Finding::new(kind, action, "estimated")
            .at(function, number)
            .metric("passes", passes)
    };
    for c in &p.vector_consts {
        ctx.facts.findings.push(estimate(
            "vector_constant",
            format!("Set `{c}` once before the loop"),
        ));
        out.push_str(&format!(
            "{pad}hint: `{c}` is a vector constant made on every pass (V8 builds one again each time). Set it \
             in a local once before the loop (or pass it in as a param) and it stays in a register\n"
        ));
    }
    for d in &p.divides {
        ctx.facts.findings.push(estimate(
            "division",
            format!("Try a constant divisor for `{d}`"),
        ));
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
        ctx.facts.findings.push(estimate(
            "dependency",
            format!(
                "Check the dependency on `{v}` across iterations ({})",
                kinds.join(" and ")
            ),
        ));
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
    if p.loads == 1
        && p.stores == 1
        && let Some(copy) = scan::copy(func, l)
    {
        let index = copy.index;
        let width = copy.width;
        let amount = copy
            .total
            .map_or_else(|| format!("{width} B per step"), |n| format!("{n} B"));
        let action = format!("Try memory.copy for the contiguous copy at `{index}` ({amount})");
        let caution = "Check non-overlap, bounds and final local values.";
        let mut finding = estimate("bulk_copy", action.clone())
            .metric("bytes_per_pass", width)
            .warn(caution);
        if let Some(total) = copy.total {
            finding = finding.metric("copy_bytes", total);
        }
        ctx.facts.findings.push(finding);
        if width == 1 {
            out.push_str(&format!(
                "{pad}hint: `{index}` moves on one byte per pass, loading and storing one byte each time: if this \
                 copies or fills bytes, `memory.copy(to, from, count)` or `memory.fill(to, value, count)` does it \
                 in one instruction. {caution}\n"
            ));
        } else {
            out.push_str(&format!("{pad}hint: {action}. {caution}\n"));
        }
    }
    if p.exprs <= 40
        && p.loads == 1
        && p.stores == 0
        && p.calls.is_empty()
        && let Some(v) = scan::byte_scan(l)
    {
        ctx.facts.findings.push(estimate(
            "byte_scan",
            format!("Try scanning 16 bytes at a time at `{v}`"),
        ));
        out.push_str(&format!(
            "{pad}hint: `{v}` moves on one byte per pass and each pass loads the byte at it: comparing 16 \
             bytes at once (i8x16.eq, then i8x16.bitmask and i32.ctz for the first match) covers 16 per pass\n"
        ));
        if let Some(h) = scan::sentinel(l, v) {
            ctx.facts.findings.push(
                estimate(
                    "sentinel",
                    "Try a sentinel to remove the scan's end test".into(),
                )
                .warn("Requires writable space after the input and a cursor within bounds."),
            );
            out.push_str(&format!("{pad}{h}\n"));
        }
    }
    if let Some((d, last)) = load_chain(l) {
        ctx.facts.findings.push(
            estimate(
                "load_chain",
                format!("Shorten the chain of {d} dependent loads"),
            )
            .metric("loads", d),
        );
        out.push_str(&format!(
            "{pad}hint: a chain of {d} loads runs through each pass, each address made from the last load's value \
             (it ends at `{last}`), so each waits for the one before. A table entry that also holds what the next \
             table would give (one wider entry, one load) shortens the chain\n"
        ));
    }
    report_needed_in_arm(out, l, pad, ctx, number);
    normalization::report(out, pad, l, ctx, number);
    for (load, n) in repeated_loads(l).into_iter().take(3) {
        ctx.facts.findings.push(
            estimate("repeated_load", format!("Reuse `{load}` across {n} reads"))
                .metric("reads", n),
        );
        out.push_str(&format!(
            "{pad}hint: `{load}` is loaded {n} times in one pass with no store, call or change to its address \
             between: a local set from the first load saves {} loads a pass. Not done for you: engines often keep \
             such a load in a register themselves, so measure\n",
            n - 1
        ));
    }
    let inv = invariants(l);
    for (e, nodes, n) in inv.iter().take(3) {
        ctx.facts.findings.push(
            estimate("invariant", format!("Move `{e}` before the loop"))
                .metric("expressions", *nodes)
                .metric("uses", *n),
        );
        let times = if *n > 1 {
            format!(" ({n} times a pass)")
        } else {
            String::new()
        };
        out.push_str(&format!(
            "{pad}hint: `{e}` ({nodes} expressions) gives the same value on every pass but is worked out each \
             time{times}: set it in a local before the loop. Not done for you: engines often move such work out \
             themselves, and a value held across the loop takes a register\n"
        ));
    }
    if inv.len() > 3 {
        out.push_str(&format!(
            "{pad}and {} more expressions that give the same value on every pass\n",
            inv.len() - 3
        ));
    }
}

fn report_loop<'a>(
    func: &Func,
    out: &mut String,
    l: LoopRef<'a>,
    depth: usize,
    number: &mut usize,
    ctx: &mut Review<'a>,
) {
    *number += 1;
    let pad = "  ".repeat(depth + 1);
    out.push_str(&format!("{pad}loop {}: {}\n", number, title(l)));
    let p = pass_of(l);
    let pad = "  ".repeat(depth + 2);
    out.push_str(&format!(
        "{pad}each pass (every branch counted): {} expressions, {} loads, {} stores, {} branches\n",
        p.exprs, p.loads, p.stores, p.branches
    ));
    report_parts(out, l, &pad, &p);
    if !p.calls.is_empty() {
        out.push_str(&format!("{pad}calls: {}\n", counted(&p.calls)));
    }
    if !p.to_scalar.is_empty() {
        out.push_str(&format!(
            "{pad}vector-to-number moves: {}\n",
            counted(&p.to_scalar)
        ));
    }
    let row = ctx.profile.row(ctx.function, *number, l, p.exprs);
    let cold = row.cold;
    ctx.facts.loops.push(row);
    if cold {
        out.push_str(&format!("{pad}cold in this run, skipping hints (zero passes or below 1% of both peak passes and estimated loop work)\n"));
    } else {
        report_hints(func, out, l, &pad, &p, ctx, *number);
    }
    let mut inners = vec![];
    visit_own(l, &mut |_| {}, &mut |_| {}, &mut |i| inners.push(i));
    for i in inners {
        report_loop(func, out, i, depth + 1, number, ctx);
    }
}

/// The loop report for an optimized module (see the module comment).
pub fn report(m: &Module) -> String {
    review(m, &Profile::default(), None, &mut Facts::default()).0
}

mod trials;
use trials::{Candidate, Review};

pub(crate) fn review(
    m: &Module,
    profile: &Profile,
    wasm: Option<&[u8]>,
    facts: &mut Facts,
) -> (String, Option<Vec<u8>>) {
    let mut ctx = Review {
        function: "",
        profile,
        facts,
        ranked: vec![],
    };
    let mut out = String::new();
    for item in &m.items {
        let Item::Func(f) = item else { continue };
        FLOAT_NAMES.with(|n| {
            let mut n = n.borrow_mut();
            n.clear();
            let float = |t: &Ty| matches!(t, Ty::Float | Ty::Double);
            n.extend(
                f.params
                    .iter()
                    .filter(|p| float(&p.ty))
                    .map(|p| p.name.clone()),
            );
            n.extend(
                all_locals(f)
                    .into_iter()
                    .filter(|l| float(&l.ty))
                    .map(|l| l.name.clone()),
            );
        });
        LOCAL_NAMES.with(|n| {
            let mut n = n.borrow_mut();
            n.clear();
            n.extend(f.params.iter().map(|p| p.name.clone()));
            n.extend(all_locals(f).into_iter().map(|l| l.name.clone()));
        });
        let mut loops = vec![];
        let mut v = Visit {
            arms: None,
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
            ctx.function = &f.name;
            report_loop(f, &mut out, l, 0, &mut number, &mut ctx);
        }
    }
    if out.is_empty() {
        out.push_str("no loops\n");
    }
    let (mut summary, trial) = ctx.finish(m, wasm);
    summary.push_str(&out);
    (summary, trial)
}

// ---------------------------------------------------------------------------
// Counting passes in a benchmark

/// The export name of the counter for loop `number` of `func` (numbered as the loop report numbers them), or for
/// the function itself with no number.
pub fn counter_name(func: &str, number: Option<usize>) -> String {
    match number {
        Some(n) => format!("count fn {func} loop {n}"),
        None => format!("count fn {func}"),
    }
}

fn arm_name(loop_name: &str, branch: usize, side: &str) -> String {
    format!("{loop_name} if {branch} {side}")
}

/// Count each function, loop and if arm in a loop body, including plain if fallthrough.
/// Each counter goes up by one on entry. A benchmark run on the counting build then says which loops really run
/// most, where the loop report can only say what one pass holds (see `report --counts`). Loops are numbered in
/// the same order as the loop report, a pass through each function depth first.
///
/// `built_for` names what the module was built for (a goal, or a built module looked at as it is) in one more
/// export, `count built for X`, so a report made another way refuses the counts instead of matching them to the
/// wrong loops (inlining moves loops between functions and so changes the numbers).
pub fn add_counters(m: &mut Module, built_for: &str) {
    let mut globals: Vec<Item> = vec![Item::Global(Global {
        export: Some(format!("count built for {built_for}")),
        import: None,
        mutable: false,
        ty: Ty::Long,
        name: "count:built_for".to_string(),
        init: Some(Expr::Lit(LitVal::Int(0), Some(Ty::Long))),
    })];
    for item in &mut m.items {
        let Item::Func(f) = item else { continue };
        let fname = f.name.clone();
        let mut add = |point: Point, b: &mut Block| {
            // A colon keeps compiler-generated counters distinct from source names.
            let name = format!("count:{}", globals.len());
            globals.push(Item::Global(Global {
                export: Some(match point {
                    Point::Block => return,
                    Point::Function => counter_name(&fname, None),
                    Point::Loop(n) => counter_name(&fname, Some(n)),
                    Point::Arm(n, k, side) => arm_name(&counter_name(&fname, Some(n)), k, side),
                }),
                import: None,
                mutable: true,
                ty: Ty::Long,
                name: name.clone(),
                init: Some(Expr::Lit(LitVal::Int(0), Some(Ty::Long))),
            }));
            b.stmts.insert(
                0,
                Stmt::Assign(
                    name.clone(),
                    Expr::Binary(
                        BinOp::Add,
                        Box::new(Expr::Var(name)),
                        Box::new(Expr::Lit(LitVal::Int(1), Some(Ty::Long))),
                    ),
                ),
            );
        };
        let mut number = Numbering::default();
        // the same order as `report`: the leading declarations' values, then the body
        for l in &mut f.locals {
            if let Some(e) = &mut l.init {
                count_expr_mut(e, &mut number, &mut add);
            }
        }
        count_block_mut(&mut f.body, &mut number, &mut add);
        add(Point::Function, &mut f.body);
    }
    m.items.extend(globals);
}

enum Point {
    Block,
    Function,
    Loop(usize),
    Arm(usize, usize, &'static str),
}

#[derive(Default)]
struct Numbering {
    trial: bool,
    next_loop: usize,
    // (loop number, last if number) while inside a loop body.
    active: Option<(usize, usize)>,
}

type AddCounter<'a> = dyn FnMut(Point, &mut Block) + 'a;

fn count_loop_mut(
    cond: Option<&mut Expr>,
    params: &mut [BlockParam],
    body: &mut Block,
    number: &mut Numbering,
    add: &mut AddCounter,
) {
    number.next_loop += 1;
    let mine = number.next_loop;
    // A while condition also runs on the final failed test. Keep its ifs out
    // of the body profile, just as loop parameters are evaluated on entry.
    let outer = number.active.take();
    for p in params {
        count_expr_mut(&mut p.init, number, add);
    }
    // loops inside are numbered after this one, as the report does
    if let Some(c) = cond {
        count_expr_mut(c, number, add);
    }
    number.active = Some((mine, 0));
    count_block_mut(body, number, add);
    number.active = outer;
    add(Point::Loop(mine), body);
}

fn count_block_mut(b: &mut Block, number: &mut Numbering, add: &mut AddCounter) {
    for s in &mut b.stmts {
        count_stmt_mut(s, number, add);
    }
    if let Some(t) = &mut b.tail {
        count_expr_mut(t, number, add);
    }
    if number.trial {
        add(Point::Block, b);
    }
}

fn count_stmt_mut(s: &mut Stmt, number: &mut Numbering, add: &mut AddCounter) {
    match s {
        Stmt::While { cond, body, .. } => count_loop_mut(Some(cond), &mut [], body, number, add),
        Stmt::Expr(e)
        | Stmt::Assign(_, e)
        | Stmt::Local(Local { init: Some(e), .. })
        | Stmt::Let(_, e)
        | Stmt::BrIf(_, e)
        | Stmt::BrTable(_, _, None, e)
        | Stmt::Return(Some(e))
        | Stmt::Br(_, Some(e)) => count_expr_mut(e, number, add),
        Stmt::BrTable(_, _, Some(v), e) => {
            count_expr_mut(v, number, add);
            count_expr_mut(e, number, add);
        }
        _ => {}
    }
}

fn count_expr_mut(e: &mut Expr, number: &mut Numbering, add: &mut AddCounter) {
    match e {
        Expr::Loop { params, body, .. } => {
            count_loop_mut(None, params, body, number, add);
        }
        Expr::Lit(..) | Expr::Var(_) => {}
        Expr::Unary(_, x) | Expr::Cast(x, _) | Expr::Tee(_, x) => count_expr_mut(x, number, add),
        Expr::Binary(_, a, b) => {
            count_expr_mut(a, number, add);
            count_expr_mut(b, number, add);
        }
        Expr::Call(_, args) | Expr::Op { args, .. } | Expr::Tuple(args) => {
            args.iter_mut().for_each(|a| count_expr_mut(a, number, add))
        }
        Expr::BrIf { value, cond, .. } => {
            count_expr_mut(value, number, add);
            count_expr_mut(cond, number, add);
        }
        Expr::BrOn { value, .. } => count_expr_mut(value, number, add),
        Expr::If {
            params,
            cond,
            then,
            els,
            ..
        } => {
            params
                .iter_mut()
                .for_each(|p| count_expr_mut(&mut p.init, number, add));
            count_expr_mut(cond, number, add);
            let arm = number.active.as_mut().map(|(n, k)| {
                *k += 1;
                (*n, *k)
            });
            count_block_mut(then, number, add);
            if let Some((n, k)) = arm {
                add(Point::Arm(n, k, "then"), then);
            }
            // Count fallthrough too. Early exits can make the enclosing pass count
            // a poor estimate of how often this test was reached.
            if arm.is_some() && params.is_empty() && !number.trial {
                els.get_or_insert_with(Block::default);
            }
            if let Some(b) = els {
                count_block_mut(b, number, add);
                if let Some((n, k)) = arm {
                    add(Point::Arm(n, k, "else"), b);
                }
            }
        }
        Expr::Block { params, body, .. } => {
            params
                .iter_mut()
                .for_each(|p| count_expr_mut(&mut p.init, number, add));
            count_block_mut(body, number, add);
        }
    }
}

/// Each loop as the report numbers it, together with its enclosing function.
fn numbered(m: &Module) -> Vec<(&str, usize, LoopRef<'_>)> {
    fn walk<'a>(
        f: &'a str,
        l: LoopRef<'a>,
        number: &mut usize,
        out: &mut Vec<(&'a str, usize, LoopRef<'a>)>,
    ) {
        *number += 1;
        out.push((f, *number, l));
        let mut inners = vec![];
        visit_own(l, &mut |_| {}, &mut |_| {}, &mut |i| inners.push(i));
        for i in inners {
            walk(f, i, number, out);
        }
    }
    let mut out = vec![];
    for item in &m.items {
        let Item::Func(f) = item else { continue };
        let mut loops = vec![];
        let mut v = Visit {
            arms: None,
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
        let mut number = 0;
        for l in loops {
            walk(&f.name, l, &mut number, &mut out);
        }
    }
    out
}

/// Weight each expression by entries to its innermost measured arm. A
/// missing counter uses its parent's frequency, as in older count files.
#[derive(Default)]
struct Estimate {
    arms: HashMap<*const Expr, (usize, u64, u64)>,
    expressions: u128,
    loads: u128,
    branches: usize,
    missing: bool,
    details: String,
}

impl Estimate {
    fn block(&mut self, b: &Block, runs: u64, name: &str, got: &HashMap<String, u64>) {
        let mut expressions = 0u128;
        let mut loads = 0u128;
        let mut v = Visit {
            expr: &mut |e| {
                expressions += 1;
                if matches!(e, Expr::Op { name, .. } if name.contains(".load")) {
                    loads += 1;
                }
            },
            stmt: &mut |_| {},
            inner: &mut |_| {},
            arms: Some(&mut |e| {
                let Expr::If {
                    cond, then, els, ..
                } = e
                else {
                    unreachable!()
                };
                self.branches += 1;
                let k = self.branches;
                if let (Some(&yes), Some(&no)) = (
                    got.get(&arm_name(name, k, "then")),
                    got.get(&arm_name(name, k, "else")),
                ) {
                    self.arms.insert(e, (k, yes, no));
                }
                let mut children = Vec::new();
                let mut entries = Vec::new();
                for (side, arm) in [("then", Some(then)), ("else", els.as_ref())] {
                    let count = got.get(&arm_name(name, k, side)).copied();
                    if let Some(n) = count {
                        entries.push(format!("{side} {n}"));
                    } else if arm.is_some() {
                        self.missing = true;
                    }
                    if let Some(arm) = arm {
                        children.push((arm, count.unwrap_or(runs)));
                    }
                }
                if !entries.is_empty() {
                    self.details.push_str(&format!(
                        "    if {k} ({}): {}\n",
                        short(cond),
                        entries.join(", ")
                    ));
                }
                for (arm, count) in children {
                    self.block(arm, count, name, got);
                }
            }),
        };
        v.block(b);
        self.expressions += expressions * runs as u128;
        self.loads += loads * runs as u128;
    }
}

/// Measured loop and branch entries, ranked by estimated expression counts.
pub fn counts_report(m: &Module, counts: &str, built_for: &str) -> Result<String, String> {
    Ok(profile(m, counts, built_for)?.text)
}

// Node identities are used only within a report on the same immutable module.
#[derive(Default)]
pub(crate) struct Profile {
    pub counts: HashMap<String, u64>,
    pub partial: bool,
    pub text: String,
    arms: HashMap<*const Expr, (usize, u64, u64)>,
    samples: HashMap<*const Block, Sample>,
}

impl Profile {
    fn row(&self, function: &str, number: usize, l: LoopRef, expressions: usize) -> LoopRow {
        let sample = self.samples.get(&std::ptr::from_ref(parts(l).1));
        LoopRow {
            function: function.to_owned(),
            number,
            expressions,
            passes: sample.map(|s| s.passes),
            estimated: sample.map(|s| s.estimated),
            cold: sample.is_some_and(|s| s.cold),
        }
    }
    pub fn rows(&self, m: &Module) -> Vec<LoopRow> {
        numbered(m)
            .into_iter()
            .map(|(f, n, l)| self.row(f, n, l, pass_of(l).exprs))
            .collect()
    }
}

struct Sample {
    passes: u64,
    estimated: u128,
    cold: bool,
}

pub(crate) fn profile(m: &Module, counts: &str, built_for: &str) -> Result<Profile, String> {
    let mut profile = Profile::default();
    let mut got: HashMap<String, u64> = HashMap::new();
    for line in counts.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(rest) = line.strip_prefix("count built for ") {
            let theirs = rest
                .rsplit_once(char::is_whitespace)
                .map_or(rest, |r| r.0)
                .trim();
            if theirs != built_for {
                return Err(format!(
                    "counts: they come from a counting build made for {theirs}, and this report is for {built_for}: \
                     the loops would not match (give the same --goal to both)"
                ));
            }
            continue;
        }
        let (name, v) = line
            .rsplit_once(char::is_whitespace)
            .ok_or_else(|| format!("counts: `{line}` is not `name value`"))?;
        let v: u64 = v
            .trim()
            .parse()
            .map_err(|_| format!("counts: `{v}` in `{line}` is not a count"))?;
        got.insert(name.trim().to_string(), v);
    }
    let loops = numbered(m);
    let mut matched = 0;
    let mut rows = vec![];
    let mut missing = false;
    for &(f, n, l) in &loops {
        let name = counter_name(f, Some(n));
        let Some(&passes) = got.get(&name) else {
            continue;
        };
        matched += 1;
        if passes == 0 {
            profile.samples.insert(
                parts(l).1,
                Sample {
                    passes,
                    estimated: 0,
                    cold: true,
                },
            );
            continue;
        }
        let (cond, body) = parts(l);
        let mut work = Estimate::default();
        if let Some(c) = cond {
            let test = count(|v| v.expr(c));
            work.expressions += test.exprs as u128 * passes as u128;
            work.loads += test.loads as u128 * passes as u128;
        }
        work.block(body, passes, &name, &got);
        missing |= work.missing;
        profile.arms.extend(work.arms);
        profile.samples.insert(
            body,
            Sample {
                passes,
                estimated: work.expressions,
                cold: false,
            },
        );
        rows.push((
            work.expressions,
            format!(
                "fn {f} loop {n} ({}): {passes} pass{}, estimated {} expressions and {} load{}",
                title(l),
                if passes == 1 { "" } else { "es" },
                work.expressions,
                work.loads,
                if work.loads == 1 { "" } else { "s" }
            ),
            work.details,
        ));
    }
    let mut calls: Vec<(u64, String)> = vec![];
    for item in &m.items {
        let Item::Func(f) = item else { continue };
        if let Some(&c) = got.get(&counter_name(&f.name, None)) {
            matched += 1;
            if c > 0 {
                calls.push((c, format!("{} x{c}", f.name)));
            }
        }
    }
    if matched == 0 {
        return Err(
            "counts: no line names a loop or function of this module; the counts come from `build --count` of the \
             same source"
                .into(),
        );
    }
    rows.sort_by_key(|r| std::cmp::Reverse(r.0));
    calls.sort_by_key(|c| std::cmp::Reverse(c.0));
    let total: u128 = rows.iter().map(|r| r.0).sum();
    let peak = profile
        .samples
        .values()
        .map(|s| s.passes)
        .max()
        .unwrap_or(0);
    for s in profile.samples.values_mut() {
        s.cold |= (s.passes as u128) * 100 < peak as u128 && s.estimated * 100 < total;
    }
    let mut out = String::new();
    if !rows.is_empty() {
        out.push_str(
            "  Measured passes and if-arm entries. Estimates weight source expressions by entries, assuming full \
             passes. Short circuits, early exits and final failed tests can change the totals.\n",
        );
        if missing {
            out.push_str(
                "  Missing arm counters: estimates count each unmeasured arm on every entry to its parent. \
                 Rebuild with --count for branch frequencies.\n",
            );
        }
    }
    for (work, line, details) in rows.iter().take(12) {
        let share = if total == 0 {
            0.0
        } else {
            *work as f64 * 100.0 / total as f64
        };
        out.push_str(&format!(
            "  {line} ({share:.0}% of estimated loop expressions)\n{details}"
        ));
    }
    if rows.len() > 12 {
        out.push_str(&format!("  and {} more loops that ran\n", rows.len() - 12));
    }
    let never: Vec<String> = loops
        .iter()
        .filter(|(f, n, ..)| got.get(&counter_name(f, Some(*n))) == Some(&0))
        .map(|(f, n, ..)| format!("{f} loop {n}"))
        .collect();
    if !never.is_empty() {
        out.push_str(&format!("  loops that never ran: {}\n", never.join(", ")));
    }
    if !calls.is_empty() {
        out.push_str(&format!(
            "  calls: {}\n",
            calls
                .iter()
                .take(12)
                .map(|c| c.1.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    profile.partial = missing || profile.samples.len() < loops.len();
    profile.counts = got;
    profile.text = out;
    Ok(profile)
}

// ---------------------------------------------------------------------------
// Repeated loads and work that does not change inside a loop

fn is_memory_write(name: &str) -> bool {
    name.contains(".store")
        || name.contains("atomic")
        || (name.starts_with("memory.") && name != "memory.size")
        || name.starts_with("table.")
}

/// What one statement of a pass does, for following loads through a pass in order.
#[derive(Default)]
struct StepFx {
    /// each plain load: its text and the names its address reads
    loads: Vec<(String, BTreeSet<String>)>,
    /// writes memory, calls, or holds a loop: anything may change after it
    barrier: bool,
    assigned: BTreeSet<String>,
}

fn step_fx<'a>(walk: impl FnOnce(&mut Visit<'a, '_>)) -> StepFx {
    let fx = RefCell::new(StepFx::default());
    let mut v = Visit {
        arms: None,
        expr: &mut |e| {
            let mut fx = fx.borrow_mut();
            match e {
                Expr::Op { name, .. } if name.contains(".load") && !name.contains("atomic") => {
                    fx.loads.push((expr_text(e), names_read(e)));
                }
                Expr::Op { name, .. } if is_memory_write(name) || name.starts_with("call") => {
                    fx.barrier = true
                }
                Expr::Call(..) => fx.barrier = true,
                Expr::Tee(n, _) => {
                    fx.assigned.insert(n.clone());
                }
                Expr::If { params, .. } | Expr::Block { params, .. } => {
                    fx.assigned.extend(params.iter().map(|p| p.name.clone()));
                }
                _ => {}
            }
        },
        stmt: &mut |s| {
            let mut fx = fx.borrow_mut();
            match s {
                Stmt::Assign(n, _) => {
                    fx.assigned.insert(n.clone());
                }
                Stmt::Local(l) => {
                    fx.assigned.insert(l.name.clone());
                }
                Stmt::Let(ns, _) => fx.assigned.extend(ns.iter().cloned()),
                _ => {}
            }
        },
        inner: &mut |_| fx.borrow_mut().barrier = true,
    };
    walk(&mut v);
    fx.into_inner()
}

/// Loads a pass makes more than once from the same address with nothing between that could change what they
/// give: no store or other memory write, no call, no loop, and no change to a name the address reads. Followed
/// statement by statement through the loop's own body (a statement holding a write is a barrier as a whole).
/// Gives each load and how many times it is made, most first.
fn repeated_loads(l: LoopRef) -> Vec<(String, usize)> {
    let (cond, body) = parts(l);
    let mut tracked: Vec<(String, BTreeSet<String>, usize)> = vec![];
    let mut found: Vec<(String, usize)> = vec![];
    let mut step = |fx: StepFx, tracked: &mut Vec<(String, BTreeSet<String>, usize)>| {
        if fx.barrier {
            found.extend(tracked.drain(..).filter(|t| t.2 > 1).map(|t| (t.0, t.2)));
            return;
        }
        for (text, reads) in fx.loads {
            match tracked.iter_mut().find(|t| t.0 == text) {
                Some(t) => t.2 += 1,
                None => tracked.push((text, reads, 1)),
            }
        }
        let (gone, kept): (Vec<_>, Vec<_>) = tracked
            .drain(..)
            .partition(|t| t.1.iter().any(|n| fx.assigned.contains(n)));
        found.extend(gone.into_iter().filter(|t| t.2 > 1).map(|t| (t.0, t.2)));
        *tracked = kept;
    };
    if let Some(c) = cond {
        step(step_fx(|v| v.expr(c)), &mut tracked);
    }
    for s in &body.stmts {
        step(step_fx(|v| v.stmt(s)), &mut tracked);
    }
    if let Some(t) = &body.tail {
        step(step_fx(|v| v.expr(t)), &mut tracked);
    }
    found.extend(tracked.into_iter().filter(|t| t.2 > 1).map(|t| (t.0, t.2)));
    found.sort_by_key(|f| std::cmp::Reverse(f.1));
    found
}

/// An instruction that gives the same answer for the same arguments and cannot trap.
fn pure_op(name: &str) -> bool {
    const NUMERIC: [&str; 12] = [
        "i32.", "i64.", "f32.", "f64.", "v128.", "i8x16.", "i16x8.", "i32x4.", "i64x2.", "f32x4.",
        "f64x2.", "f16x8.",
    ];
    const NOT: [&str; 7] = [
        ".load", ".store", "atomic", ".div", ".rem", "trunc_f", "const",
    ];
    NUMERIC.iter().any(|p| name.starts_with(p)) && !NOT.iter().any(|n| name.contains(n))
}

/// Whether `e` gives the same value on every pass of a loop that sets the names in `assigned` (and calls
/// something, when `calls`: then globals may change too). Only plain arithmetic that cannot trap counts, so
/// moving it before the loop never adds a trap.
fn invariant(e: &Expr, assigned: &BTreeSet<String>, calls: bool) -> bool {
    match e {
        Expr::Lit(..) => true,
        Expr::Var(n) => {
            !assigned.contains(n) && (!calls || LOCAL_NAMES.with(|l| l.borrow().contains(n)))
        }
        Expr::Unary(_, x) | Expr::Cast(x, _) => invariant(x, assigned, calls),
        Expr::Binary(op, a, b) => {
            let traps = matches!(op, BinOp::Div | BinOp::Rem) && !is_float(a) && !is_float(b);
            !traps && invariant(a, assigned, calls) && invariant(b, assigned, calls)
        }
        Expr::Op { name, args, .. } => {
            pure_op(name) && args.iter().all(|a| invariant(a, assigned, calls))
        }
        _ => false,
    }
}

/// The operations in `e` (not counting names, literals and casts), and whether it reads any name.
fn work_in(e: &Expr) -> (usize, bool) {
    match e {
        Expr::Lit(..) => (0, false),
        Expr::Var(_) => (0, true),
        Expr::Unary(_, x) => {
            let (n, v) = work_in(x);
            (n + 1, v)
        }
        Expr::Cast(x, _) => work_in(x),
        Expr::Binary(_, a, b) => {
            let (n, v) = work_in(a);
            let (m, w) = work_in(b);
            (n + m + 1, v || w)
        }
        Expr::Op { args, .. } => args
            .iter()
            .map(work_in)
            .fold((1, false), |(n, v), (m, w)| (n + m, v || w)),
        _ => (0, false),
    }
}

/// The largest expressions in a loop's own pass that give the same value every pass (see `invariant`): each
/// with its size in expressions and how many times one pass works it out, biggest first. Only those of three
/// operations or more; vector constants are left out (they have a hint of their own), and so are expressions
/// with no name in them (the optimizer folds those).
fn invariants(l: LoopRef) -> Vec<(String, usize, usize)> {
    let assigned_cell: RefCell<BTreeSet<String>> = RefCell::new(BTreeSet::new());
    let mut calls = false;
    visit_all(
        l,
        &mut |e| match e {
            Expr::Tee(n, _) => {
                assigned_cell.borrow_mut().insert(n.clone());
            }
            Expr::If { params, .. } | Expr::Block { params, .. } | Expr::Loop { params, .. } => {
                assigned_cell
                    .borrow_mut()
                    .extend(params.iter().map(|p| p.name.clone()));
            }
            Expr::Call(..) => calls = true,
            Expr::Op { name, .. } if name.starts_with("call") => calls = true,
            _ => {}
        },
        &mut |s| match s {
            Stmt::Assign(n, _) => {
                assigned_cell.borrow_mut().insert(n.clone());
            }
            Stmt::Local(l) => {
                assigned_cell.borrow_mut().insert(l.name.clone());
            }
            Stmt::Let(ns, _) => assigned_cell.borrow_mut().extend(ns.iter().cloned()),
            _ => {}
        },
    );
    let mut assigned = assigned_cell.into_inner();
    // a loop's own params are set on each pass
    if let LoopRef::Loop(Expr::Loop { params, .. }) = l {
        assigned.extend(params.iter().map(|p| p.name.clone()));
    }
    let mut found: Vec<(String, usize, usize)> = vec![];
    fn find(e: &Expr, a: &BTreeSet<String>, calls: bool, found: &mut Vec<(String, usize, usize)>) {
        if let Expr::Loop { .. } = e {
            return;
        }
        if invariant(e, a, calls) {
            let (work, reads) = work_in(e);
            // one or two operations (`p + 1`, `(i << 2) + 64`) cost about what holding them in a register
            // across the loop does, and engines move such address arithmetic out themselves
            if work >= 3 && reads && !is_vector_const(e) {
                let text = short(e);
                match found.iter_mut().find(|f| f.0 == text) {
                    Some(f) => f.2 += 1,
                    None => found.push((text, count_nodes(e), 1)),
                }
            }
            return;
        }
        match e {
            Expr::Unary(_, x) | Expr::Cast(x, _) | Expr::Tee(_, x) => find(x, a, calls, found),
            Expr::Binary(_, x, y) => {
                find(x, a, calls, found);
                find(y, a, calls, found);
            }
            Expr::Call(_, args) | Expr::Op { args, .. } | Expr::Tuple(args) => {
                args.iter().for_each(|x| find(x, a, calls, found))
            }
            Expr::BrIf { value, cond, .. } => {
                find(value, a, calls, found);
                find(cond, a, calls, found);
            }
            Expr::BrOn { value, .. } => find(value, a, calls, found),
            Expr::If {
                params,
                cond,
                then,
                els,
                ..
            } => {
                params.iter().for_each(|p| find(&p.init, a, calls, found));
                find(cond, a, calls, found);
                find_block(then, a, calls, found);
                if let Some(b) = els {
                    find_block(b, a, calls, found);
                }
            }
            Expr::Block { params, body, .. } => {
                params.iter().for_each(|p| find(&p.init, a, calls, found));
                find_block(body, a, calls, found);
            }
            _ => {}
        }
    }
    fn find_block(
        b: &Block,
        a: &BTreeSet<String>,
        calls: bool,
        found: &mut Vec<(String, usize, usize)>,
    ) {
        for s in &b.stmts {
            match s {
                Stmt::While { .. } => {}
                Stmt::Expr(e)
                | Stmt::Assign(_, e)
                | Stmt::Local(Local { init: Some(e), .. })
                | Stmt::Let(_, e)
                | Stmt::BrIf(_, e)
                | Stmt::BrTable(_, _, None, e)
                | Stmt::Return(Some(e))
                | Stmt::Br(_, Some(e)) => find(e, a, calls, found),
                Stmt::BrTable(_, _, Some(v), e) => {
                    find(v, a, calls, found);
                    find(e, a, calls, found);
                }
                _ => {}
            }
        }
        if let Some(t) = &b.tail {
            find(t, a, calls, found);
        }
    }
    let (cond, body) = parts(l);
    if let Some(c) = cond {
        find(c, &assigned, calls, &mut found);
    }
    find_block(body, &assigned, calls, &mut found);
    found.sort_by_key(|f| std::cmp::Reverse(f.1 * f.2));
    found
}

fn count_nodes(e: &Expr) -> usize {
    let mut n = 0;
    let mut v = Visit {
        arms: None,
        expr: &mut |_| n += 1,
        stmt: &mut |_| {},
        inner: &mut |_| {},
    };
    v.expr(e);
    n
}

/// Each call a loop's own pass makes to a named function: (caller, loop number as the report numbers it,
/// callee, calls in one pass).
pub fn calls_in_loops(m: &Module) -> Vec<(String, usize, String, usize)> {
    let mut out = vec![];
    for item in &m.items {
        let Item::Func(f) = item else { continue };
        let mut loops = vec![];
        let mut v = Visit {
            arms: None,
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
        fn walk<'a>(
            f: &str,
            l: LoopRef<'a>,
            number: &mut usize,
            out: &mut Vec<(String, usize, String, usize)>,
        ) {
            *number += 1;
            let mine = *number;
            let mut calls: BTreeMap<String, usize> = BTreeMap::new();
            visit_own(
                l,
                &mut |e| {
                    if let Expr::Call(c, _) = e {
                        *calls.entry(c.clone()).or_default() += 1;
                    }
                },
                &mut |_| {},
                &mut |_| {},
            );
            out.extend(calls.into_iter().map(|(c, k)| (f.to_string(), mine, c, k)));
            let mut inners = vec![];
            visit_own(l, &mut |_| {}, &mut |_| {}, &mut |i| inners.push(i));
            for i in inners {
                walk(f, i, number, out);
            }
        }
        let mut number = 0;
        for l in loops {
            walk(&f.name, l, &mut number, &mut out);
        }
    }
    out
}
