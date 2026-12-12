//! Optimizations on the syntax tree, run before compiling:
//!
//! - inlining: a call is replaced by the function's body. Which calls depends on the goal (`Goal`): with no
//!   goal, small functions and functions called from one place; for speed, every function that can be; for
//!   size, those whose inlining does not make the module bigger.
//! - constant folding: `2 * 3 + 1` becomes `7`; `if true { a } else { b }` becomes `a`; a range check
//!   `x >= 1 && x <= 31` becomes one unsigned compare, `i32.le_u(x - 1, 30)`.
//! - merging: functions with the same type, locals and body become one.
//!
//! - range propagation after inlining, specialization of literal calls, and
//!   dense integer dispatch. Speed builds can also hoist invariant arithmetic.
//! - tree shaking: functions, imports, globals and memory that nothing
//!   exported can reach are removed.
//!
//! Every change keeps what the program does. The source has already been
//! type-checked by an exact compile, so these passes can trust the types.

use crate::ast::*;
use crate::reports::{Facts, Finding};
use crate::usertypes::EntryRanges;
use std::collections::{HashMap, HashSet};

mod dispatch;
mod hoist;
mod specialize;

/// Functions up to this many syntax-tree nodes are inlined at every call (with no goal given).
const INLINE_SIZE: usize = 16;

/// What the optimizer aims for when trading code size against runtime work.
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
    optimize_with_ranges(m, goal, &EntryRanges::new())
}

pub(crate) fn optimize_with_ranges(m: &mut Module, goal: Goal, entry: &EntryRanges) -> Notes {
    optimize_impl(m, goal, entry, None)
}

/// The same decisions as a build. Only reports pay to compress trial binaries.
pub(crate) fn optimize_for_report(
    m: &mut Module,
    goal: Goal,
    entry: &EntryRanges,
    facts: &mut Facts,
) -> Notes {
    optimize_impl(m, goal, entry, Some(facts))
}

fn optimize_impl(
    m: &mut Module,
    goal: Goal,
    entry: &EntryRanges,
    mut report: Option<&mut Facts>,
) -> Notes {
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
    let kept = inline(
        m,
        goal,
        &mut trials,
        entry,
        report.as_deref_mut().map(|facts| (&mut notes.size, facts)),
    );
    let saved: Vec<String> = trials
        .iter()
        .filter(|t| *t.1 < 0)
        .map(|(n, d)| format!("{n} ({})", -d))
        .collect();
    let same: Vec<&str> = trials
        .iter()
        .filter(|t| *t.1 == 0)
        .map(|t| t.0.as_str())
        .collect();
    if !saved.is_empty() {
        notes
            .size
            .push(format!("inlined, saving bytes: {}", saved.join(", ")));
    }
    if !same.is_empty() {
        notes
            .size
            .push(format!("inlined, same size: {}", same.join(", ")));
    }
    for (n, d) in trials.iter().filter(|t| *t.1 > 0) {
        notes.size.push(format!(
            "{n} kept as a call: inlining it would add {d} bytes"
        ));
    }
    let before_ranges = report.is_some().then(|| m.clone());
    let rewrites = crate::usertypes::optimize_ranges(m, entry);
    let (merged, data_note) = finish(m);
    if rewrites.tests + rewrites.offsets > 0 {
        let mut line = format!(
            "range proofs after inlining, before dead code removal: simplified conditions {}, address additions folded into offsets {}",
            rewrites.tests, rewrites.offsets
        );
        // Compare at the same stage, after folding and tree shaking on both
        // sides. Specialization, hoisting and dispatch have yet to run.
        if let (Some(mut before), Some(facts)) = (before_ranges, report.as_deref_mut()) {
            let mut finding =
                Finding::new("range", "Simplified code using range proofs", "applied")
                    .metric("simplified_tests", rewrites.tests)
                    .metric("folded_offsets", rewrites.offsets);
            finish(&mut before);
            if let (Some(a), Some(b)) = (shipped_sizes(&before), shipped_sizes(m)) {
                finding = finding.delta(b.0 - a.0, b.1 - a.1);
                line.push_str(&format!(
                    ". Range pass trial {}",
                    size_delta(b.0 - a.0, b.1 - a.1)
                ));
            }
            facts.findings.push(finding);
        }
        if goal == Goal::Size {
            notes.size.push(line);
        } else {
            notes.speed.push(line);
        }
    }
    if goal == Goal::Speed {
        hoist::run(m, &mut notes, report.as_deref_mut());
    } else {
        specialize::run(m, goal, &mut notes, report.as_deref_mut());
    }
    notes.speed.extend(kept_calls(m, goal, &kept));
    dispatch::run(m, goal, &mut notes, report);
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
        .filter(|n| !after.contains(n) && !merged.iter().any(|(dup, _)| dup == n))
        .collect();
    for (dup, kept) in &merged {
        notes.size.push(format!(
            "{dup} merged into {kept}: the same type, locals and body"
        ));
    }
    if !gone.is_empty() {
        notes.size.push(format!(
            "removed (inlined everywhere, or never called from anything exported): {}",
            gone.join(", ")
        ));
    }
    notes.size.extend(data_note);
    notes
}

/// The passes after inlining: folding, merging, tree shaking, joining data. Gives the functions merged (each
/// with the one it became) and what happened to the data segments.
fn finish(m: &mut Module) -> (Vec<(String, String)>, Option<String>) {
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
    let merged = merge_same(m);
    shake(m);
    (merged, join_data(m))
}

// ---------------------------------------------------------------------------
// Merging functions that are the same

/// Functions with the same type, params, locals and body become one: calls to the others, their exports and
/// any other reference go to the first. Several exports often return the same number, and inlining can leave
/// two helpers alike. Gives each merged function with the one it became.
fn merge_same(m: &mut Module) -> Vec<(String, String)> {
    let funcs: Vec<&Func> = m
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Func(f) => Some(f),
            _ => None,
        })
        .collect();
    // a function without its name and export, to compare
    let shape = |f: &Func| Func {
        name: String::new(),
        export: None,
        ..f.clone()
    };
    let shapes: Vec<Func> = funcs.iter().map(|f| shape(f)).collect();
    let mut into: HashMap<String, String> = HashMap::new();
    let mut merged = vec![];
    for (i, f) in funcs.iter().enumerate() {
        if let Some(j) =
            (0..i).find(|&j| !into.contains_key(&funcs[j].name) && shapes[j] == shapes[i])
        {
            into.insert(f.name.clone(), funcs[j].name.clone());
            merged.push((f.name.clone(), funcs[j].name.clone()));
        }
    }
    if into.is_empty() {
        return merged;
    }
    // the merged functions' exports now name the function they became
    let mut exports = vec![];
    m.items.retain(|i| match i {
        Item::Func(f) if into.contains_key(&f.name) => {
            if let Some(e) = &f.export {
                exports.push(Item::Export(Export {
                    name: e.clone(),
                    kind: ExportKind::Func,
                    target: into[&f.name].clone(),
                }));
            }
            false
        }
        _ => true,
    });
    m.items.extend(exports);
    let rename = |n: &mut String| {
        if let Some(k) = into.get(n) {
            *n = k.clone();
        }
    };
    let mut fix = |e: &mut Expr| match e {
        Expr::Call(n, _) => rename(n),
        Expr::Op { name, imms, .. }
            if matches!(name.as_str(), "call" | "return_call" | "ref.func") =>
        {
            for i in imms {
                if let Imm::Word(w) = i {
                    rename(w);
                }
            }
        }
        _ => {}
    };
    for item in &mut m.items {
        match item {
            Item::Func(f) => each_func_expr_mut(f, &mut fix),
            Item::Global(g) => g.init.iter_mut().for_each(|e| each_expr_mut(e, &mut fix)),
            Item::Table(t) => t.init.iter_mut().for_each(|e| each_expr_mut(e, &mut fix)),
            Item::Export(e) if e.kind == ExportKind::Func => rename(&mut e.target),
            Item::Start(f) => rename(f),
            Item::Elem(e) => match &mut e.items {
                ElemItems::Funcs(fs) => fs.iter_mut().for_each(&rename),
                ElemItems::Exprs(_, es) => es.iter_mut().for_each(|e| each_expr_mut(e, &mut fix)),
            },
            _ => {}
        }
    }
    merged
}

/// Calls `f` on every expression in a function (locals' initial values and the body), inside first. Does not go
/// into `v128.const`'s arguments, which must stay literals.
fn each_func_expr_mut(func: &mut Func, f: &mut dyn FnMut(&mut Expr)) {
    for l in &mut func.locals {
        if let Some(e) = &mut l.init {
            each_expr_mut(e, f);
        }
    }
    each_block_mut(&mut func.body, f);
}

fn each_block_mut(b: &mut Block, f: &mut dyn FnMut(&mut Expr)) {
    for st in &mut b.stmts {
        match st {
            Stmt::Expr(e)
            | Stmt::Assign(_, e)
            | Stmt::Local(Local { init: Some(e), .. })
            | Stmt::Let(_, e)
            | Stmt::BrIf(_, e)
            | Stmt::Return(Some(e))
            | Stmt::Br(_, Some(e)) => each_expr_mut(e, f),
            Stmt::BrTable(_, _, v, e) => {
                if let Some(v) = v {
                    each_expr_mut(v, f);
                }
                each_expr_mut(e, f);
            }
            Stmt::While { cond, body, .. } => {
                each_expr_mut(cond, f);
                each_block_mut(body, f);
            }
            _ => {}
        }
    }
    if let Some(t) = &mut b.tail {
        each_expr_mut(t, f);
    }
}

fn each_expr_mut(e: &mut Expr, f: &mut dyn FnMut(&mut Expr)) {
    match e {
        Expr::Lit(..) | Expr::Var(_) => {}
        Expr::Unary(_, x) | Expr::Cast(x, _) | Expr::Tee(_, x) => each_expr_mut(x, f),
        Expr::Binary(_, a, b) => {
            each_expr_mut(a, f);
            each_expr_mut(b, f);
        }
        Expr::Op { name, .. } if name == "v128.const" => {}
        Expr::Call(_, args) | Expr::Op { args, .. } | Expr::Tuple(args) => {
            args.iter_mut().for_each(|a| each_expr_mut(a, f))
        }
        Expr::BrIf { value, cond, .. } => {
            each_expr_mut(value, f);
            each_expr_mut(cond, f);
        }
        Expr::BrOn { value, .. } => each_expr_mut(value, f),
        Expr::If {
            params,
            cond,
            then,
            els,
            ..
        } => {
            params
                .iter_mut()
                .for_each(|p| each_expr_mut(&mut p.init, f));
            each_expr_mut(cond, f);
            each_block_mut(then, f);
            if let Some(b) = els {
                each_block_mut(b, f);
            }
        }
        Expr::Block { params, body, .. } | Expr::Loop { params, body, .. } => {
            params
                .iter_mut()
                .for_each(|p| each_expr_mut(&mut p.init, f));
            each_block_mut(body, f);
        }
    }
    f(e);
}

// ---------------------------------------------------------------------------
// Numbers written many times (a size suggestion)

/// Bytes a signed LEB128 number takes, as wasm writes `i32.const` and `i64.const`.
fn leb_bytes(mut v: i128) -> usize {
    let mut n = 1;
    while !(-64..64).contains(&v) {
        v >>= 7;
        n += 1;
    }
    n
}

/// A constant result may encode part of the external contract. Equal code
/// can share a body, but distinct capacities cannot just be made equal.
pub fn export_hints(m: &Module) -> Vec<String> {
    let mut numbers = vec![];
    for item in &m.items {
        if let Item::Func(f) = item
            && let Some(e) = &f.export
            && f.params.is_empty()
            && f.locals.is_empty()
            && f.body.stmts.is_empty()
            && let Some(Expr::Lit(LitVal::Int(v), _)) = f.body.tail.as_deref()
        {
            numbers.push((e, *v));
        }
    }
    let distinct: HashSet<i128> = numbers.iter().map(|n| n.1).collect();
    if numbers.len() < 2 || distinct.len() < 2 {
        return vec![];
    }
    let list: Vec<String> = numbers
        .iter()
        .map(|(e, v)| format!("{e} returns {v}"))
        .collect();
    vec![format!(
        "suggestion: {}: exported functions that only return a number. Only matching signatures and bodies can merge. \
         Keep capacities and other fixed results unchanged. Check whether a relocatable address can match a fixed value.",
        list.join(", ")
    )]
}

/// Suggestions for numbers written many times in an optimized module. Each use costs the number's full width
/// (`i32.const 16777215` is 5 bytes), where reading an immutable global costs 2 (`global.get 0`) after a few
/// bytes to declare it. Only suggested, not done: gzip already shrinks repeated bytes, so the change can make
/// the compressed module bigger, and an engine turns a literal into the instruction itself where a global is a
/// load. Each suggestion is measured: a trial module with the global, raw and gzipped. `consts`: the source's
/// integer consts, to name a number by the const it came from.
pub fn number_hints(m: &Module, consts: &[(String, Ty, i128)]) -> Vec<String> {
    number_report(m, consts, &mut Facts::default())
}

pub(crate) fn number_report(
    m: &Module,
    consts: &[(String, Ty, i128)],
    facts: &mut Facts,
) -> Vec<String> {
    let mut uses: Vec<((i128, Ty), usize)> = vec![];
    for item in &m.items {
        if let Item::Func(f) = item {
            walk_func(f, &mut |n| {
                if let Node::Expr(Expr::Lit(LitVal::Int(v), s)) = n {
                    let t = LitVal::Int(0).ty(*s);
                    if matches!(t, Ty::Int | Ty::UInt | Ty::Long | Ty::ULong) {
                        match uses.iter_mut().find(|u| u.0 == (*v, t)) {
                            Some(u) => u.1 += 1,
                            None => uses.push(((*v, t), 1)),
                        }
                    }
                }
            });
        }
    }
    // (bytes saved, value, type, uses, width)
    let mut found: Vec<(usize, i128, Ty, usize, usize)> = uses
        .into_iter()
        .filter_map(|((v, t), n)| {
            let bits = match t {
                Ty::UInt => v as u32 as i32 as i128,
                Ty::ULong => v as u64 as i64 as i128,
                _ => v,
            };
            let width = 1 + leb_bytes(bits);
            // type, mutability, the const instruction, end; then two bytes a use
            let shared = 3 + width + n * 2;
            let inline = n * width;
            (inline >= shared + 4).then(|| (inline - shared, v, t, n, width))
        })
        .collect();
    if found.is_empty() {
        return vec![];
    }
    found.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    // (raw, gzipped) bytes of a module as shipped
    let Some(before) = shipped_sizes(m) else {
        return vec![];
    };
    // a name no function, param, local or global uses
    let mut taken: HashSet<String> = HashSet::new();
    for item in &m.items {
        match item {
            Item::Func(f) => {
                taken.insert(f.name.clone());
                taken.extend(f.params.iter().map(|p| p.name.clone()));
                taken.extend(all_locals(f).into_iter().map(|l| l.name.clone()));
            }
            Item::Global(g) => {
                taken.insert(g.name.clone());
            }
            _ => {}
        }
    }
    let free = (0..)
        .map(|k| format!("number_{k}"))
        .find(|n| !taken.contains(n))
        .unwrap_or_default();
    // what the change does, measured: the module with this number read from a new global
    let measured = |v: i128, t: Ty| -> Option<(i64, i64)> {
        let mut trial = m.clone();
        for item in &mut trial.items {
            if let Item::Func(f) = item {
                each_func_expr_mut(f, &mut |e| {
                    if let Expr::Lit(LitVal::Int(x), s) = e
                        && *x == v
                        && LitVal::Int(0).ty(*s) == t
                    {
                        *e = Expr::Var(free.clone());
                    }
                });
            }
        }
        trial.items.push(Item::Global(Global {
            export: None,
            import: None,
            mutable: false,
            ty: t,
            name: free.clone(),
            init: Some(int_lit(v, t)),
        }));
        let after = shipped_sizes(&trial)?;
        Some((after.0 - before.0, after.1 - before.1))
    };
    // Separate recommendations from trials where gzip already compresses the repeats.
    let mut skipped = vec![];
    let mut shown: Vec<String> = found
        .into_iter()
        .take(5)
        .filter_map(|(_, v, t, n, width)| {
            let (raw, gzip) = measured(v, t)?;
            let from = consts.iter().find(|c| c.1 == t && c.2 == v).map(|c| c.0.as_str());
            let label = from.map(str::to_string).unwrap_or_else(|| v.to_string());
            facts.findings.push(
                Finding::new("global", format!("Use an immutable global for {label}"), "measured")
                    .delta(raw, gzip)
                    .metric("uses", n)
                    .metric("literal", v.to_string())
                    .warn("Each use adds a global read."),
            );
            if gzip >= 0 {
                let label = from.map(|name| format!("{name} = ")).unwrap_or_default();
                skipped.push(format!("{label}{v}: {}", size_delta(raw, gzip)));
                return None;
            }
            let (name, origin) = match from {
                Some(c) => (c.to_string(), format!(" (const {c})")),
                None => (format!("NUMBER_{}", v.unsigned_abs()), String::new()),
            };
            let suffix = match t {
                Ty::Long => "L",
                Ty::ULong => "UL",
                Ty::UInt => "U",
                _ => "",
            };
            // the smallest number of a type has no literal (its negation does not fit), so it is written as a sum
            let literal = if (t == Ty::Long && v == i64::MIN as i128) || (t == Ty::Int && v == i32::MIN as i128) {
                format!("{}{suffix} - 1{suffix}", v + 1)
            } else {
                format!("{v}{suffix}")
            };
            format!(
                "suggestion: {v}{origin} is written {n} times, {width} bytes each. Declared once as an \
                 immutable global, `global {} {name} = {literal};`{}. Measured: {}. In a hot loop this \
                 replaces a literal with a global read",
                t.name(),
                if from.is_some() { " in place of the const" } else { "" },
                size_delta(raw, gzip),
            )
            .into()
        })
        .collect();
    if !skipped.is_empty() {
        shown.push(format!(
            "{} number(s) written many times were measured as immutable globals without gzip savings. {}",
            skipped.len(),
            skipped.join("; ")
        ));
    }
    shown
}

/// Loads and stores whose address is `x + C`: the memory instructions carry an offset of their own, so
/// `i32.load[offset=C](x)` drops the constant and the add (smaller, and one instruction fewer each time).
/// Only suggested: with the add, an address that passes 4 GiB wraps around to a small one; with `offset=` it
/// traps, so the two differ for very large `x`.
pub fn offset_hints(m: &Module) -> Vec<String> {
    offset_report(m, &mut Facts::default())
}

pub(crate) fn offset_report(m: &Module, facts: &mut Facts) -> Vec<String> {
    let mut sites: Vec<(String, String, usize)> = vec![];
    for item in &m.items {
        let Item::Func(f) = item else { continue };
        walk_func(f, &mut |n| {
            let Node::Expr(Expr::Op {
                name,
                keys,
                args,
                imms,
            }) = n
            else {
                return;
            };
            let memory =
                (name.contains(".load") || name.contains(".store")) && !name.contains("lane");
            if !memory || keys.iter().any(|(k, _)| k == "offset") || !imms.is_empty() {
                return;
            }
            let Some(Expr::Binary(BinOp::Add, a, b)) = args.first() else {
                return;
            };
            let (x, c) = match (&**a, &**b) {
                (Expr::Lit(LitVal::Int(c), _), x) | (x, Expr::Lit(LitVal::Int(c), _)) => (x, *c),
                _ => return,
            };
            if !(1..=u32::MAX as i128).contains(&c) || matches!(x, Expr::Lit(..)) {
                return;
            }
            // the const (opcode and number) and the add go; the offset grows from 1 byte to its unsigned size
            let unsigned = (128 - (c as u128).leading_zeros() as usize)
                .div_ceil(7)
                .max(1);
            let saved = (1 + leb_bytes(c) + 1).saturating_sub(unsigned - 1);
            let rest: Vec<String> = args[1..].iter().map(crate::print::expr_text).collect();
            let with = |addr: String, key: &str| {
                let mut all = vec![addr];
                all.extend(rest.iter().cloned());
                format!("{name}{key}({})", all.join(", "))
            };
            sites.push((
                with(crate::print::expr_text(&args[0]), ""),
                with(crate::print::expr_text(x), &format!("[offset={c}]")),
                saved,
            ));
        });
    }
    if sites.is_empty() {
        return vec![];
    }
    // measured: the module with every one of them moved into offset=
    let mut trial = m.clone();
    for item in &mut trial.items {
        if let Item::Func(f) = item {
            each_func_expr_mut(f, &mut |e| {
                let Expr::Op {
                    name,
                    keys,
                    args,
                    imms,
                } = e
                else {
                    return;
                };
                let memory =
                    (name.contains(".load") || name.contains(".store")) && !name.contains("lane");
                if !memory || keys.iter().any(|(k, _)| k == "offset") || !imms.is_empty() {
                    return;
                }
                let Some(Expr::Binary(BinOp::Add, a, b)) = args.first() else {
                    return;
                };
                let (x, c) = match (&**a, &**b) {
                    (Expr::Lit(LitVal::Int(c), _), x) | (x, Expr::Lit(LitVal::Int(c), _)) => {
                        (x.clone(), *c)
                    }
                    _ => return,
                };
                if !(1..=u32::MAX as i128).contains(&c) || matches!(x, Expr::Lit(..)) {
                    return;
                }
                keys.push(("offset".to_string(), Imm::Num(c)));
                args[0] = x;
            });
        }
    }
    let action = match sites.len() {
        1 => "Fold an address addition into a memory offset".to_string(),
        n => format!("Fold {n} address additions into memory offsets"),
    };
    let (measured, finding) = match (shipped_sizes(m), shipped_sizes(&trial)) {
        (Some((raw0, gz0)), Some((raw1, gz1))) => {
            let (raw, gzip) = (raw1 - raw0, gz1 - gz0);
            (
                format!("measured, {}", size_delta(raw, gzip)),
                Finding::new("offset", action, "measured").delta(raw, gzip),
            )
        }
        _ => {
            let saved: usize = sites.iter().map(|s| s.2).sum();
            (
                format!("about {saved} bytes smaller raw"),
                Finding::new("offset", action, "estimated").metric("estimated_bytes_saved", saved),
            )
        }
    };
    facts.findings.push(
        finding
            .metric("sites", sites.len())
            .warn("Check for address overflow. An offset can trap where addition wraps."),
    );
    let short = |t: &str| {
        if t.chars().count() > 60 {
            format!("{}...", t.chars().take(57).collect::<String>())
        } else {
            t.to_string()
        }
    };
    vec![format!(
        "suggestion: {} load(s) and store(s) add a number to the address, as in `{}`. Written \
         `{}`, the number rides in the instruction: {measured}. This saves one add per execution. Check for overflow first: with the add, an address past 4 GiB wraps around to a small one, and with \
         offset= it traps",
        sites.len(),
        short(&sites[0].0),
        short(&sites[0].1),
    )]
}

/// Compile the current stage, dropping custom sections just as the size report does.
fn shipped_bytes(m: &Module) -> Option<Vec<u8>> {
    let wasm = crate::compile::compile_with(m, true).ok()?;
    crate::without_custom_sections(&wasm).ok()
}

fn shipped_sizes(m: &Module) -> Option<(i64, i64)> {
    let w = shipped_bytes(m)?;
    Some((w.len() as i64, crate::sizes::gzipped(&w) as i64))
}

/// Signed changes always describe the candidate relative to its baseline.
pub(crate) fn size_delta(raw: i64, gzip: i64) -> String {
    let tradeoff = match (raw.signum(), gzip.signum()) {
        (-1, 1) => " (smaller raw, larger compressed)",
        (1, -1) => " (larger raw, smaller compressed)",
        _ => "",
    };
    format!("{raw:+} raw bytes, {gzip:+} gzipped bytes{tradeoff}")
}

/// Size trials use shipped bytes for the decision. For reports only, measure
/// compression of those same bytes before later trials change the baseline.
fn finished_size(m: &Module, entry: &EntryRanges, gzip: bool) -> Option<(i64, Option<i64>)> {
    let mut t = m.clone();
    crate::usertypes::optimize_ranges(&mut t, entry);
    finish(&mut t);
    let w = shipped_bytes(&t)?;
    Some((
        w.len() as i64,
        gzip.then(|| crate::sizes::gzipped(&w) as i64),
    ))
}

/// One note for each function still called after inlining: who calls it, how often, and why it stayed.
/// `kept`: the reason an inlining trial kept a call.
fn kept_calls(m: &Module, goal: Goal, kept: &HashMap<String, String>) -> Vec<String> {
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
        let refusal = match kept.get(&callee.name) {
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

/// The smallest and largest values of an integer type, as literals hold them.
fn int_range(t: Ty) -> (i128, i128) {
    match t {
        Ty::Int => (i32::MIN as i128, i32::MAX as i128),
        Ty::UInt => (0, u32::MAX as i128),
        Ty::Long => (i64::MIN as i128, i64::MAX as i128),
        _ => (0, u64::MAX as i128),
    }
}

/// One side of a range check: `x >= 3`, `x < 10`, `3 <= x` and the like, as (x, its type, whether it is the lower
/// bound, the bound counted inclusively).
fn range_bound(e: &Expr) -> Option<(&Expr, Ty, bool, i128)> {
    let Expr::Binary(op, l, r) = e else {
        return None;
    };
    let lit = |e: &Expr| match e {
        Expr::Lit(LitVal::Int(v), s) if LitVal::Int(0).ty(*s).is_integer() => {
            Some((*v, LitVal::Int(0).ty(*s)))
        }
        _ => None,
    };
    // (x, bound, type, lower, strict)
    let (x, v, t, lower, strict) = match (lit(l), lit(r)) {
        (None, Some((v, t))) => match op {
            BinOp::Ge => (&**l, v, t, true, false),
            BinOp::Gt => (&**l, v, t, true, true),
            BinOp::Le => (&**l, v, t, false, false),
            BinOp::Lt => (&**l, v, t, false, true),
            _ => return None,
        },
        (Some((v, t)), None) => match op {
            BinOp::Le => (&**r, v, t, true, false),
            BinOp::Lt => (&**r, v, t, true, true),
            BinOp::Ge => (&**r, v, t, false, false),
            BinOp::Gt => (&**r, v, t, false, true),
            _ => return None,
        },
        _ => return None,
    };
    let v = match (strict, lower) {
        (false, _) => v,
        (true, true) => v + 1,
        (true, false) => v - 1,
    };
    let (min, max) = int_range(t);
    (min..=max).contains(&v).then_some((x, t, lower, v))
}

/// Reading `e` twice gives what reading it once does, and it changes nothing: names, literals, arithmetic and
/// loads, without calls, stores or assignments.
fn reads_only(e: &Expr) -> bool {
    match e {
        Expr::Lit(..) | Expr::Var(_) => true,
        Expr::Unary(_, x) | Expr::Cast(x, _) => reads_only(x),
        Expr::Binary(_, a, b) => reads_only(a) && reads_only(b),
        Expr::Op { name, args, .. } => {
            ![
                "store",
                "call",
                "memory.",
                "table.",
                "global.set",
                "grow",
                "atomic",
            ]
            .iter()
            .any(|w| name.contains(w))
                && args.iter().all(reads_only)
        }
        _ => false,
    }
}

/// `x >= lo && x <= hi` (either order, with `<` or `>`, the bound on either side) as one unsigned compare:
/// `le_u(x - lo, hi - lo)`. Values below `lo` wrap around to large unsigned numbers, so one compare checks both
/// ends: smaller code, and no branch between the two tests.
fn range_check(a: &Expr, b: &Expr) -> Option<Expr> {
    let (xa, ta, lower_a, va) = range_bound(a)?;
    let (xb, tb, lower_b, vb) = range_bound(b)?;
    if xa != xb || ta != tb || lower_a == lower_b || !reads_only(xa) {
        return None;
    }
    let (lo, hi) = if lower_a { (va, vb) } else { (vb, va) };
    if lo > hi {
        return None;
    }
    let width = if ta.val() == Val::I32 { "i32" } else { "i64" };
    let shifted = if lo == 0 {
        xa.clone()
    } else {
        Expr::Binary(BinOp::Sub, Box::new(xa.clone()), Box::new(int_lit(lo, ta)))
    };
    Some(Expr::Op {
        name: format!("{width}.le_u"),
        imms: vec![],
        keys: vec![],
        args: vec![shifted, int_lit(hi - lo, ta)],
    })
}

/// A chain `a && b && c` (or `&`) with range checks next to each other folded (see `range_check`). `&&` groups
/// to the left, so the two halves of `x > 6 && x < 19` in a longer chain are not one node's two sides. Only
/// neighbors join: moving a test past another could skip one that traps.
fn fold_range_chain(e: &Expr) -> Option<Expr> {
    let Expr::Binary(op @ (BinOp::AndAlso | BinOp::And), ..) = e else {
        return None;
    };
    fn terms<'a>(e: &'a Expr, op: BinOp, out: &mut Vec<&'a Expr>) {
        match e {
            Expr::Binary(o, a, b) if *o == op => {
                terms(a, op, out);
                terms(b, op, out);
            }
            _ => out.push(e),
        }
    }
    let mut parts = vec![];
    terms(e, *op, &mut parts);
    let mut out: Vec<Expr> = vec![];
    let mut changed = false;
    let mut i = 0;
    while i < parts.len() {
        if i + 1 < parts.len()
            && let Some(r) = range_check(parts[i], parts[i + 1])
        {
            out.push(r);
            changed = true;
            i += 2;
        } else {
            out.push(parts[i].clone());
            i += 1;
        }
    }
    if !changed {
        return None;
    }
    let mut it = out.into_iter();
    let first = it.next()?;
    Some(it.fold(first, |acc, t| {
        Expr::Binary(*op, Box::new(acc), Box::new(t))
    }))
}

fn try_fold(e: &Expr) -> Option<Expr> {
    if let Some(r) = fold_range_chain(e) {
        return Some(r);
    }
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
    entry: &EntryRanges,
    mut report: Option<(&mut Vec<String>, &mut Facts)>,
) -> HashMap<String, String> {
    // Functions an inlining trial kept as calls. They stay kept: they are leaves when tried, so their bodies do not
    // change later, and their callers must be able to become leaves in turn.
    let mut kept: HashMap<String, String> = HashMap::new();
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
                !kept.contains_key(*n)
                    && inline_refusal(
                        f,
                        recursive(n),
                        count.get(n.as_str()).copied().unwrap_or(0),
                        goal,
                    )
                    .is_none()
            })
            .map(|(n, f)| (n.clone(), (f.clone(), global_uses(f))))
            .collect();
        // Leaves first: a function that calls another candidate waits for a later round, so its size is
        // judged with those calls already in place. Otherwise a small helper would make its caller look
        // small too, and the caller would be copied into every call site.
        let cands: HashMap<String, (Func, HashSet<String>)> = cands
            .iter()
            .filter(|(n, _)| graph[n].iter().all(|c| !cands.contains_key(c)))
            .map(|(n, v)| (n.clone(), v.clone()))
            .collect();
        if goal == Goal::Size && !cands.is_empty() {
            // Trial against the last accepted build. Two independent savings
            // can overlap (e.g. through merging or dead function removal).
            let mut before = finished_size(m, entry, report.is_some());
            let mut accepted = false;
            let previously_kept = kept.len();
            // (a function nothing calls has nothing to inline)
            let mut names: Vec<String> = cands
                .keys()
                .filter(|n| count.contains_key(n.as_str()))
                .cloned()
                .collect();
            names.sort();
            for n in names {
                let one: HashMap<String, (Func, HashSet<String>)> =
                    [(n.clone(), cands[&n].clone())].into_iter().collect();
                let mut trial = m.clone();
                if !inline_round(&mut trial, &one, &globals) {
                    continue;
                }
                let after = finished_size(&trial, entry, report.is_some());
                match (before, after) {
                    (Some((b, gz0)), Some((a, gz1))) => {
                        let raw = a - b;
                        trials.insert(n.clone(), raw);
                        if let (Some((lines, facts)), Some(gz0), Some(gz1)) =
                            (report.as_mut(), gz0, gz1)
                        {
                            let (action, evidence) = if raw <= 0 {
                                (format!("Inlined {n}"), "applied")
                            } else {
                                (format!("Inline {n} (rejected on size)"), "measured")
                            };
                            facts.findings.push(
                                Finding::new("inline", action, evidence)
                                    .delta(raw, gz1 - gz0)
                                    .metric("accepted", raw <= 0)
                                    .metric("callee", n.as_str()),
                            );
                            if (raw <= 0 && gz1 > gz0) || (raw > 0 && gz1 < gz0) {
                                let decision = if raw <= 0 { "accepted" } else { "rejected" };
                                lines.push(format!(
                                    "inlining trial for {n} ({decision} on shipped size): {} against the previous accepted build",
                                    size_delta(raw, gz1 - gz0)
                                ));
                            }
                        }
                        if raw <= 0 {
                            *m = trial;
                            before = after;
                            accepted = true;
                        } else {
                            kept.insert(
                                n.clone(),
                                format!("kept as a call: inlining it would add {raw} bytes"),
                            );
                        }
                    }
                    _ => {
                        kept.insert(n.clone(), "kept as a call: its trial build failed".into());
                    }
                }
            }
            if !accepted && kept.len() == previously_kept {
                return kept;
            }
            continue;
        }
        if cands.is_empty() {
            return kept;
        }
        // Even a small helper can grow the binary when copied at many sites.
        // Trial the helpers that exceed the normal node budget in aggregate.
        // One comparison per round bounds the cost on large modules.
        let mut ordinary = cands;
        let mut repeated = HashMap::new();
        if goal == Goal::Balanced {
            repeated.extend(ordinary.extract_if(|name, (f, _)| {
                let sites = count.get(name.as_str()).copied().unwrap_or_default();
                size(f) * sites.saturating_sub(1) > INLINE_SIZE
            }));
        }
        let changed = !ordinary.is_empty() && inline_round(m, &ordinary, &globals);
        if !repeated.is_empty() {
            let mut trial = m.clone();
            if inline_round(&mut trial, &repeated, &globals) {
                if let (Some((a, Some(ga))), Some((b, Some(gb)))) = (
                    finished_size(m, entry, true),
                    finished_size(&trial, entry, true),
                ) && b > a
                    && gb > ga
                {
                    let reason = format!(
                        "inlining repeated helpers together would add {} shipped and {} gzipped bytes",
                        b - a,
                        gb - ga
                    );
                    for name in repeated.keys() {
                        kept.insert(name.clone(), reason.clone());
                    }
                } else {
                    *m = trial;
                }
                continue;
            }
        }
        if !changed {
            return kept;
        }
    }
    kept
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

/// For a module someone else built (which this compiler does not optimize again): small functions that loops
/// call, each measured inlined everywhere it is called. A call costs more than its body when the body is a few
/// instructions, and in a loop it costs that on every pass. Only functions inlining can take (see
/// `inline_refusal`) of at most 40 syntax-tree nodes, the five called most per pass.
pub fn loop_call_hints(m: &Module) -> Vec<String> {
    loop_call_report(m, &mut Facts::default())
}

pub(crate) fn loop_call_report(m: &Module, facts: &mut Facts) -> Vec<String> {
    const SMALL: usize = 40;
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
    let graph: HashMap<&String, Vec<String>> = funcs.iter().map(|(n, f)| (n, calls(f))).collect();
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
    // callee -> (calls per pass over all loops, where)
    let mut by_callee: std::collections::BTreeMap<String, (usize, Vec<String>)> =
        Default::default();
    for (caller, n, callee, k) in crate::loops::calls_in_loops(m) {
        let e = by_callee.entry(callee).or_default();
        e.0 += k;
        e.1.push(format!("{caller} loop {n} x{k}"));
    }
    let mut ranked: Vec<(String, usize, Vec<String>)> = by_callee
        .into_iter()
        .filter(|(c, _)| {
            funcs.get(c).is_some_and(|f| {
                size(f) <= SMALL && inline_refusal(f, recursive(c), 0, Goal::Speed).is_none()
            })
        })
        .map(|(c, (k, w))| (c, k, w))
        .collect();
    ranked.sort_by_key(|r| std::cmp::Reverse(r.1));
    let mut base = m.clone();
    shake(&mut base);
    let Some((raw0, gz0)) = shipped_sizes(&base) else {
        return vec![];
    };
    let mut out = vec![];
    for (callee, _, wheres) in ranked.into_iter().take(5) {
        let one: HashMap<String, (Func, HashSet<String>)> = [(
            callee.clone(),
            (funcs[&callee].clone(), global_uses(&funcs[&callee])),
        )]
        .into_iter()
        .collect();
        let mut trial = base.clone();
        inline_round(&mut trial, &one, &globals);
        shake(&mut trial);
        let Some((raw, gz)) = shipped_sizes(&trial) else {
            continue;
        };
        let said = |d: i64| {
            if d <= 0 {
                format!("{} bytes smaller", -d)
            } else {
                format!("{d} bytes bigger")
            }
        };
        facts.findings.push(
            Finding::new(
                "loop_inline",
                format!("Inline {callee} at loop call sites and other uses"),
                "measured",
            )
            .delta(raw - raw0, gz - gz0)
            .metric("callee", callee.as_str()),
        );
        let shown: Vec<&str> = wheres.iter().take(4).map(|s| s.as_str()).collect();
        out.push(format!(
            "suggestion: `{callee}` ({} nodes) is called in loops ({}{}): inlining it everywhere it is called \
             measured {} raw and {} gzipped, and saves a call on each pass",
            size(&funcs[&callee]),
            shown.join(", "),
            if wheres.len() > 4 { format!(", and {} more", wheres.len() - 4) } else { String::new() },
            said(raw - raw0),
            said(gz - gz0)
        ));
    }
    out
}

/// Inlines every call to the functions in `names`, in every function, until none is left: the members of types
/// defined in source, which are always inlined whatever the mode or goal (see usertypes.rs). An error when one
/// cannot be.
pub fn inline_only(m: &mut Module, names: &HashSet<String>) -> Result<(), String> {
    let globals: HashSet<String> = m
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Global(g) => Some(g.name.clone()),
            _ => None,
        })
        .collect();
    for _ in 0..16 {
        let funcs: HashMap<String, Func> = m
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Func(f) if names.contains(&f.name) => Some((f.name.clone(), f.clone())),
                _ => None,
            })
            .collect();
        let mut cands: HashMap<String, (Func, HashSet<String>)> = HashMap::new();
        for (n, f) in &funcs {
            let calls_itself = calls(f).iter().any(|c| c == n);
            if let Some(why) = inline_refusal(f, calls_itself, 0, Goal::Speed) {
                return Err(format!("{n} is always inlined, and cannot be: {why}"));
            }
            cands.insert(n.clone(), (f.clone(), global_uses(f)));
        }
        // leaves first, as `inline` does
        let leaves: HashMap<String, (Func, HashSet<String>)> = cands
            .iter()
            .filter(|(_, (f, _))| calls(f).iter().all(|c| !cands.contains_key(c)))
            .map(|(n, v)| (n.clone(), v.clone()))
            .collect();
        if leaves.is_empty() {
            return Err(
                "type members call one another in a circle, so they cannot all be inlined".into(),
            );
        }
        inline_round(m, &leaves, &globals);
        let left = m.items.iter().any(|i| match i {
            Item::Func(f) if !names.contains(&f.name) => calls(f).iter().any(|c| names.contains(c)),
            _ => false,
        });
        if !left {
            return Ok(());
        }
    }
    Err("type members are inlined too deep (16 levels)".into())
}
