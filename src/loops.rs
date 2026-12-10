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
            "{} expressions, {} loads, {} stores, {} branches",
            self.exprs, self.loads, self.stores, self.branches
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
    out.push_str(&format!("{pad}  every pass: {}\n", rest.summary()));
    for (head, p) in arms {
        out.push_str(&format!("{pad}  {head}: {}\n", p.summary()));
    }
}

/// `v` is `x + 1` or `1 + x`.
fn is_plus_one(x: &str, v: &Expr) -> bool {
    let var = |e: &Expr| matches!(e, Expr::Var(n) if n == x);
    let one = |e: &Expr| matches!(e, Expr::Lit(LitVal::Int(1), _));
    matches!(v, Expr::Binary(BinOp::Add, a, b) if (var(a) && one(b)) || (one(a) && var(b)))
}

/// Values the loop moves on by one each pass that a byte load in the loop reads at: a byte-at-a-time scan.
fn byte_steps(l: LoopRef) -> BTreeSet<String> {
    let mut tee_steps = BTreeSet::new();
    let mut set_steps = BTreeSet::new();
    let mut byte_addresses = BTreeSet::new();
    visit_own(
        l,
        &mut |e| match e {
            Expr::Tee(x, v) if is_plus_one(x, v) => {
                tee_steps.insert(x.clone());
            }
            Expr::Op { name, args, .. }
                if name.ends_with(".load8_u") || name.ends_with(".load8_s") =>
            {
                if let Some(a) = args.first() {
                    byte_addresses.extend(names_read(a));
                }
            }
            _ => {}
        },
        &mut |st| {
            if let Stmt::Assign(x, v) = st
                && is_plus_one(x, v)
            {
                set_steps.insert(x.clone());
            }
        },
        &mut |_| {},
    );
    set_steps.extend(tee_steps);
    set_steps.intersection(&byte_addresses).cloned().collect()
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

/// A `while` that tests the end and then loads at the same place: `p < end && i32.load8_u(p) != 10`. Gives the
/// hint, with the change written out when the test is a byte compared with a number.
fn sentinel_hint(l: LoopRef) -> Option<String> {
    let LoopRef::While(Stmt::While { cond, .. }) = l else {
        return None;
    };
    let Expr::Binary(BinOp::AndAlso, bound, test) = cond else {
        return None;
    };
    let Expr::Binary(BinOp::Lt | BinOp::Le | BinOp::Ne | BinOp::Gt | BinOp::Ge, x, y) = &**bound
    else {
        return None;
    };
    let (at, end) = match (&**x, &**y) {
        (Expr::Var(p), other) | (other, Expr::Var(p)) => (p, other),
        _ => return None,
    };
    let mut loads_there = false;
    let mut v = Visit {
        expr: &mut |e| {
            if let Expr::Op { name, args, .. } = e
                && name.contains(".load")
                && args.first().is_some_and(|a| names_read(a).contains(at))
            {
                loads_there = true;
            }
        },
        stmt: &mut |_| {},
        inner: &mut |_| {},
    };
    v.expr(test);
    if !loads_there {
        return None;
    }
    let store = match &**test {
        Expr::Binary(BinOp::Ne, a, b) => match (&**a, &**b) {
            (Expr::Op { name, .. }, Expr::Lit(LitVal::Int(c), _))
            | (Expr::Lit(LitVal::Int(c), _), Expr::Op { name, .. })
                if name.contains(".load8") =>
            {
                format!(" (`i32.store8({}, {c});`)", short(end))
            }
            _ => String::new(),
        },
        _ => String::new(),
    };
    Some(format!(
        "hint: each pass tests `{}` and then the memory at `{at}`. Writing the value the scan stops at just past \
         the end, once before the loop{store}, lets the loop be `while {}`: one test a pass, when the memory past \
         the end is free to write",
        short(bound),
        short(test)
    ))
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
/// needs, and that could move into it without changing what the program does. Each set is the largest one where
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
fn report_needed_in_arm(out: &mut String, l: LoopRef, pad: &str) {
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
            let Some(Expr::If { cond, .. }) = the_if.or(b.tail.as_deref()) else {
                unreachable!()
            };
            let arm = if in_else { " (its else)" } else { "" };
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
    for c in &p.vector_consts {
        out.push_str(&format!(
            "{pad}hint: `{c}` is a vector constant made on every pass (V8 builds one again each time). Set it \
             in a local once before the loop (or pass it in as a param) and it stays in a register\n"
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
    // only for a scan: a small pass whose work is the byte. A big pass that happens to step one byte does
    // its work per byte, which 16-lane compares would not cover
    let scan = p.exprs <= 40 && p.loads <= 3;
    for v in byte_steps(l).into_iter().filter(|_| scan) {
        // a pass that also stores is a copy or a fill, which memory.copy and memory.fill do in one instruction
        if p.stores > 0 {
            out.push_str(&format!(
                "{pad}hint: `{v}` moves on one byte per pass, loading and storing one byte each time: if this \
                 copies or fills bytes, `memory.copy(to, from, count)` or `memory.fill(to, value, count)` does it \
                 in one instruction (memory.copy allows overlap)\n"
            ));
        } else {
            out.push_str(&format!(
                "{pad}hint: `{v}` moves on one byte per pass and each pass loads the byte at it: comparing 16 \
                 bytes at once (i8x16.eq, then i8x16.bitmask and i32.ctz for the first match) covers 16 per pass\n"
            ));
        }
    }
    if let Some((d, last)) = load_chain(l) {
        out.push_str(&format!(
            "{pad}hint: a chain of {d} loads runs through each pass, each address made from the last load's value \
             (it ends at `{last}`), so each waits for the one before. A table entry that also holds what the next \
             table would give (one wider entry, one load) shortens the chain\n"
        ));
    }
    if let Some(h) = sentinel_hint(l) {
        out.push_str(&format!("{pad}{h}\n"));
    }
    report_needed_in_arm(out, l, &pad);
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
