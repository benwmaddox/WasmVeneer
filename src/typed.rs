//! The typed decompile: decompiled code given back the types wasm erased, where the code's shape shows them.
//!
//! Wasm keeps only numbers, so a decompiled function says `int p, int n` where its source said `text s`, and
//! `if !i32.le_u(day, 6) { unreachable; }` where it said `int(0 to 6) day`. These are recognized from what the
//! code does, not from names (a module built with `--strip-names` has none):
//!
//! - an address and a length used only to read bytes of a text (`i32.load8_u(p + k)`, `p + (n - 1 - k)`, and the
//!   tested form a byte read the compiler could not prove keeps) is a `text` param, its reads `s.byte(k)` and
//!   `s.last(k)`;
//! - an exported function that starts by trapping when a param is outside lo to hi takes an `int(lo to hi)`:
//!   that is the check the compiler adds for one, so the source says it once, in the signature;
//! - an exported function whose every result is a comparison gives a `bool`;
//! - a number compared with, or taken from, a byte is written as its character: `b - '0'`, `s.last(2) != ':'`;
//! - loads and stores at fixed offsets from `i * 4` are fields of a record 4 bytes long, `R4[p].at2`, its fields
//!   typed by the loads (`uint16` for `i32.load16_u`), declared once at the top.
//!
//! Every change is checked the strict way: the typed source is compiled and each function must come out as the
//! same bytes as the plain decompile does. A function whose types change its code (a byte read the compiler
//! cannot prove gains a test, say) or that does not compile keeps its plain form, and the output says how many.

use crate::ast::*;
use std::collections::{HashMap, HashSet};

/// The typed decompile of a wasm binary (or wat text): plain decompiled code with types put back where the
/// recompiled bytes stay the same, and a closing comment saying how many functions were typed.
pub fn decompile_typed(bytes: &[u8]) -> Result<String, String> {
    let wasm = wat::parse_bytes(bytes).map_err(|e| e.to_string())?;
    let plain = crate::decompile::decompile(&wasm)?;
    let plain_text = crate::print::print(&plain);
    // what the typed source must compile to: the plain decompile's own bytes (the original may differ, as when it
    // pads numbers the way LLVM does)
    let Ok(base) = crate::compile_source(&plain_text, crate::Mode::Exact) else {
        return Ok(plain_text);
    };
    let base_bodies = bodies(&base)?;

    let funcs: Vec<&Func> = plain
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Func(f) => Some(f),
            _ => None,
        })
        .collect();
    let called = called_names(&plain);
    let exported = exported_names(&plain);
    let mut records = find_records(&funcs);
    // a record's name is R and its size, unless the module already has that name: then R4_, R4__, ...
    let taken: HashSet<String> = plain
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Func(f) => Some(f.name.clone()),
            Item::Global(g) => Some(g.name.clone()),
            Item::Import(i) => Some(i.name.clone()),
            _ => None,
        })
        .collect();
    for r in &mut records {
        while taken.contains(&r.name) {
            r.name.push('_');
        }
    }
    // (declared at the top, used or not: a record is only names, no code)
    let declared: String = records
        .iter()
        .map(|r| {
            let fs: Vec<String> = r
                .fields
                .iter()
                .map(|f| format!("{} at{};", f.kind, f.offset))
                .collect();
            format!("record {} {{ {} }}\n", r.name, fs.join(" "))
        })
        .collect();
    let declared = if declared.is_empty() {
        declared
    } else {
        format!("{declared}\n")
    };
    // each function's typed form, when it has one, and the text params it now takes (by position in the plain
    // params: the address's place, the length after it)
    let mut typed: HashMap<String, (Func, Vec<usize>)> = HashMap::new();
    for f in &funcs {
        if let Some(t) = type_func(f, &called, &exported, &records) {
            typed.insert(f.name.clone(), t);
        }
    }
    let tried = typed.len();
    let mut on: HashSet<String> = typed.keys().cloned().collect();
    let mut left: Vec<String> = vec![];
    loop {
        let m = assemble(&plain, &typed, &on);
        let text = format!("{declared}{}", crate::print::print(&m));
        match crate::compile_source(&text, crate::Mode::Exact) {
            Err(e) => {
                // the function the error is in goes back to plain; a plain one there is held up by a typed
                // function it calls, which goes back instead
                let at = e
                    .strip_prefix("in fn ")
                    .and_then(|r| r.split_once(':'))
                    .map(|(n, _)| n.to_string());
                let back: Vec<String> = match at {
                    Some(n) if on.contains(&n) => vec![n],
                    Some(n) => callees(&plain, &n)
                        .into_iter()
                        .filter(|c| on.contains(c))
                        .collect(),
                    None => vec![],
                };
                if back.is_empty() {
                    if on.is_empty() {
                        // nothing typed, and still an error: the record declarations themselves (a name already
                        // taken, say), so the plain decompile, as it is
                        return Ok(plain_text);
                    }
                    // (no one function to blame: none stays typed)
                    left.extend(on.drain());
                    continue;
                }
                for n in back {
                    on.remove(&n);
                    left.push(n);
                }
            }
            Ok(wasm) => {
                let got = bodies(&wasm)?;
                // (a different number of functions would pair the wrong ones: then every typed one counts as
                // changed)
                let changed: Vec<String> =
                    if got.len() != base_bodies.len() || got.len() != funcs.len() {
                        on.iter().cloned().collect()
                    } else {
                        funcs
                            .iter()
                            .zip(base_bodies.iter().zip(&got))
                            .filter(|(f, (a, b))| on.contains(&f.name) && a != b)
                            .map(|(f, _)| f.name.clone())
                            .collect()
                    };
                if changed.is_empty() {
                    // the whole module once more, every section: anything else that changed means the plain form
                    if crate::without_custom_sections(&wasm)?
                        != crate::without_custom_sections(&base)?
                    {
                        return Ok(plain_text);
                    }
                    let mut out = text;
                    if tried > 0 {
                        out.push_str(&format!(
                            "\n// typed: {} function{} given types",
                            on.len(),
                            if on.len() == 1 { "" } else { "s" }
                        ));
                        if !left.is_empty() {
                            left.sort();
                            out.push_str(&format!(
                                "; {} left as decompiled, as typed they would not compile to the same code: {}",
                                left.len(),
                                left.join(", ")
                            ));
                        }
                        out.push('\n');
                    }
                    return Ok(out);
                }
                for n in changed {
                    on.remove(&n);
                    left.push(n);
                }
            }
        }
    }
}

/// The code of each function defined in the module, in order (what the typed and plain forms are compared by).
fn bodies(wasm: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    let mut out = vec![];
    for p in wasmparser::Parser::new(0).parse_all(wasm) {
        if let wasmparser::Payload::CodeSectionEntry(body) = p.map_err(|e| e.to_string())? {
            let r = body.range();
            out.push(wasm[r.start as usize..r.end as usize].to_vec());
        }
    }
    Ok(out)
}

/// The module with the functions in `on` in their typed form, and calls to a function that now takes a text
/// passing one: the caller's own text param, or `text(address, length)`.
fn assemble(
    plain: &Module,
    typed: &HashMap<String, (Func, Vec<usize>)>,
    on: &HashSet<String>,
) -> Module {
    let mut m = plain.clone();
    let texts: HashMap<&str, &Vec<usize>> = typed
        .iter()
        .filter(|(n, (_, t))| on.contains(*n) && !t.is_empty())
        .map(|(n, (_, t))| (n.as_str(), t))
        .collect();
    for item in &mut m.items {
        let Item::Func(f) = item else { continue };
        if on.contains(&f.name) {
            *f = typed[&f.name].0.clone();
        }
        let own: HashSet<String> = f
            .params
            .iter()
            .filter(|p| p.ty == Ty::User(crate::parser::TEXT))
            .map(|p| p.name.clone())
            .collect();
        each_func_expr_mut(f, &mut |e| {
            let Expr::Call(name, args) = e else { return };
            let Some(at) = texts.get(name.as_str()) else {
                return;
            };
            let old = std::mem::take(args);
            let mut i = 0;
            while i < old.len() {
                if at.contains(&i) && i + 1 < old.len() {
                    args.push(match (&old[i], &old[i + 1]) {
                        (Expr::Var(p), Expr::Var(n))
                            if own.contains(p) && *n == format!("{p}.len") =>
                        {
                            Expr::Var(p.clone())
                        }
                        (a, n) => Expr::Call("text".into(), vec![a.clone(), n.clone()]),
                    });
                    i += 2;
                } else {
                    args.push(old[i].clone());
                    i += 1;
                }
            }
        });
    }
    m
}

/// `f` with its types put back, and where its text params are, when there is anything to put back.
fn type_func(
    f: &Func,
    called: &HashSet<String>,
    exported: &HashSet<String>,
    records: &Records,
) -> Option<(Func, Vec<usize>)> {
    let mut f = f.clone();
    let mut changed = false;
    // a ranged param or bool result changes what a caller in this module must give or gets, so only where the
    // host is the caller
    let outside_only = exported.contains(&f.name) && !called.contains(&f.name);
    let texts = text_params(&mut f);
    changed |= !texts.is_empty();
    if outside_only {
        changed |= ranged_params(&mut f);
        changed |= bool_result(&mut f);
    }
    changed |= characters(&mut f);
    // (after characters, which looks for byte loads)
    changed |= use_records(&mut f, records);
    changed.then_some((f, texts))
}

// ---------------------------------------------------------------------------------------------------------------
// text params

/// Turns each param pair (address, length) used only to read bytes into a `text` param: its reads become
/// `s.byte(k)` and `s.last(k)` and its length `s.len`. Gives where each was, in the old params.
fn text_params(f: &mut Func) -> Vec<usize> {
    let mut found = vec![];
    let mut i = 0;
    while i + 1 < f.params.len() {
        let (p, n) = (f.params[i].name.clone(), f.params[i + 1].name.clone());
        if f.params[i].ty == Ty::Int && f.params[i + 1].ty == Ty::Int {
            let mut g = f.clone();
            if as_text(&mut g, &p, &n) {
                // (the place in the params as they were: each text found before this one took two)
                found.push(i + found.len());
                *f = g;
                f.params[i].ty = Ty::User(crate::parser::TEXT);
                f.params.remove(i + 1);
            }
        }
        i += 1;
    }
    found
}

/// Rewrites `f`'s uses of address `p` and length `n` as a text's, when every use of `p` is a byte read or a call
/// passing it with `n` after it, and neither is changed: whether it did.
fn as_text(f: &mut Func, p: &str, n: &str) -> bool {
    if assigned(f).iter().any(|a| a == p || a == n) {
        return false;
    }
    let mut reads = 0;
    each_func_expr_mut(f, &mut |e| {
        if let Some(read) = byte_read(e, p, n) {
            *e = read;
            reads += 1;
        }
    });
    if reads == 0 {
        return false;
    }
    let len = format!("{p}.len");
    each_func_expr_mut(f, &mut |e| {
        if let Expr::Var(v) = e
            && v == n
        {
            *e = Expr::Var(len.clone());
        }
    });
    // what is left of p: only a call's argument with its length after it
    let is = |x: &Expr| matches!(x, Expr::Var(v) if v == p);
    let mut stray = stmts_use(&f.body.stmts, p)
        || f.body.tail.as_deref().is_some_and(is)
        || f.locals.iter().any(|l| l.init.as_ref().is_some_and(is));
    each_func_expr_mut(f, &mut |e| match e {
        Expr::Call(_, args) => {
            for (k, a) in args.iter().enumerate() {
                if matches!(a, Expr::Var(v) if v == p)
                    && !matches!(args.get(k + 1), Some(Expr::Var(v)) if *v == len)
                {
                    stray = true;
                }
            }
        }
        Expr::Var(_) => {}
        other => {
            if direct_var(other, p) {
                stray = true;
            }
        }
    });
    !stray
}

/// Whether `e` has `Var(p)` as one of its direct parts (not as a call's argument: those are checked apart).
fn direct_var(e: &Expr, p: &str) -> bool {
    let is = |x: &Expr| matches!(x, Expr::Var(v) if v == p);
    match e {
        Expr::Unary(_, a) | Expr::Cast(a, _) | Expr::Tee(_, a) => is(a),
        Expr::Binary(_, a, b) => is(a) || is(b),
        Expr::Op { args, .. } | Expr::Tuple(args) => args.iter().any(is),
        Expr::If {
            cond, then, els, ..
        } => {
            is(cond)
                || then.tail.as_deref().is_some_and(is)
                || els.as_ref().and_then(|b| b.tail.as_deref()).is_some_and(is)
                || stmts_use(&then.stmts, p)
                || els.as_ref().is_some_and(|b| stmts_use(&b.stmts, p))
        }
        Expr::Block { body, .. } | Expr::Loop { body, .. } => {
            body.tail.as_deref().is_some_and(is) || stmts_use(&body.stmts, p)
        }
        Expr::BrIf { value, cond, .. } => is(value) || is(cond),
        Expr::BrOn { value, .. } => is(value),
        _ => false,
    }
}

/// Whether a statement here has `Var(p)` directly as its value (a deeper use is an expression's).
fn stmts_use(stmts: &[Stmt], p: &str) -> bool {
    let is = |x: &Expr| matches!(x, Expr::Var(v) if v == p);
    stmts.iter().any(|s| match s {
        Stmt::Expr(e) | Stmt::Assign(_, e) | Stmt::Let(_, e) | Stmt::BrIf(_, e) => is(e),
        Stmt::Local(l) => l.init.as_ref().is_some_and(is),
        Stmt::While { cond, body, .. } => {
            is(cond) || stmts_use(&body.stmts, p) || body.tail.as_deref().is_some_and(is)
        }
        Stmt::Return(Some(e)) | Stmt::Br(_, Some(e)) => is(e),
        Stmt::BrTable(_, _, v, i) => is(i) || v.as_ref().is_some_and(is),
        _ => false,
    })
}

/// `e` as `p.byte(k)` or `p.last(k)`, when it is a byte read of text (`p`, `n`) as the compiler writes one: a
/// load, or, where the place was not proved inside the text, `if i32.lt_u(k, n) { load } else { 0 }`.
fn byte_read(e: &Expr, p: &str, n: &str) -> Option<Expr> {
    if let Expr::If {
        cond,
        then,
        els: Some(els),
        params,
        label: None,
        ..
    } = e
        && params.is_empty()
        && then.stmts.is_empty()
        && els.stmts.is_empty()
        && matches!(els.tail.as_deref(), Some(Expr::Lit(LitVal::Int(0), _)))
        && let Expr::Op { name, args, .. } = &**cond
        && name == "i32.lt_u"
        && matches!(&args[1], Expr::Var(v) if v == n)
        && let Some(read) = then.tail.as_deref().and_then(|t| load_place(t, p, n))
    {
        // the test is on the place counted from its end: k for byte(k) and for last(k) alike
        let (method, k) = &read;
        if args[0] == *k {
            return Some(method_call(p, method, k.clone()));
        }
        return None;
    }
    let (method, k) = load_place(e, p, n)?;
    Some(method_call(p, &method, k))
}

fn method_call(p: &str, method: &str, k: Expr) -> Expr {
    Expr::Call(format!("{p}.{method}"), vec![k])
}

/// `i32.load8_u(p)`, `i32.load8_u(p + k)` or `i32.load8_u(p + (n - 1 - k))`: which method it is, and k.
fn load_place(e: &Expr, p: &str, n: &str) -> Option<(String, Expr)> {
    // (a load inside the tested form is met first, the walk going from the inside out: it is already a read)
    if let Expr::Call(c, args) = e
        && let Some(method) = c.strip_prefix(&format!("{p}."))
        && matches!(method, "byte" | "last")
    {
        // (its length is written `p.len` by now, or still n)
        let _ = n;
        return Some((method.to_string(), args[0].clone()));
    }
    let Expr::Op {
        name,
        args,
        keys,
        imms,
    } = e
    else {
        return None;
    };
    if name != "i32.load8_u" || !keys.is_empty() || !imms.is_empty() {
        return None;
    }
    let is = |x: &Expr, v: &str| matches!(x, Expr::Var(w) if w == v);
    let zero = || Expr::Lit(LitVal::Int(0), None);
    match &args[0] {
        a if is(a, p) => Some(("byte".into(), zero())),
        Expr::Binary(BinOp::Add, a, place) if is(a, p) => match &**place {
            // n - 1: the last byte
            Expr::Binary(BinOp::Sub, l, one)
                if is(l, n) && matches!(**one, Expr::Lit(LitVal::Int(1), _)) =>
            {
                Some(("last".into(), zero()))
            }
            // n - 1 - k
            Expr::Binary(BinOp::Sub, l, k)
                if matches!(&**l, Expr::Binary(BinOp::Sub, ll, one)
                    if is(ll, n) && matches!(**one, Expr::Lit(LitVal::Int(1), _))) =>
            {
                Some(("last".into(), (**k).clone()))
            }
            k if !mentions(k, p) => Some(("byte".into(), k.clone())),
            _ => None,
        },
        _ => None,
    }
}

fn mentions(e: &Expr, v: &str) -> bool {
    let mut found = false;
    crate::comptime::each_expr_node(e, &mut |n| {
        if let crate::comptime::Node::Expr(Expr::Var(w)) = n
            && w == v
        {
            found = true;
        }
    });
    found
}

// ---------------------------------------------------------------------------------------------------------------
// ranged params

/// The checks an exported function starts with, `if !i32.le_u(v - lo, hi - lo) { unreachable; }` (or written
/// `v < lo || v > hi`), as `int(lo to hi)` params: the compiler adds exactly that check for one.
fn ranged_params(f: &mut Func) -> bool {
    let mut changed = false;
    while let Some(Stmt::Expr(Expr::If {
        cond,
        then,
        els: None,
        params,
        label: None,
        ..
    })) = f.body.stmts.first()
    {
        if !params.is_empty()
            || !matches!(then.stmts[..], [Stmt::Unreachable])
            || then.tail.is_some()
        {
            break;
        }
        let Some((v, lo, hi, long)) = range_test(cond) else {
            break;
        };
        let Some(param) = f.params.iter_mut().find(|p| p.name == v) else {
            break;
        };
        if param.ty != if long { Ty::Long } else { Ty::Int } {
            break;
        }
        param.ty = Ty::User(intern(&format!(
            "{}({lo} to {hi})",
            if long { "long" } else { "int" }
        )));
        f.body.stmts.remove(0);
        changed = true;
    }
    changed
}

/// A test that is true when local `v` is outside lo to hi: `!le_u(v, hi)`, `!le_u(v - lo, hi - lo)`, or
/// `v < lo || v > hi`. Gives v, lo, hi and whether it is a long.
fn range_test(e: &Expr) -> Option<(String, i128, i128, bool)> {
    let lit = |x: &Expr| match x {
        Expr::Lit(LitVal::Int(n), _) => Some(*n),
        _ => None,
    };
    match e {
        Expr::Unary(UnOp::Not, inner) => {
            let Expr::Op { name, args, .. } = &**inner else {
                return None;
            };
            let long = match name.as_str() {
                "i32.le_u" => false,
                "i64.le_u" => true,
                _ => return None,
            };
            let width = lit(&args[1])?;
            let (v, lo) = match &args[0] {
                Expr::Var(v) => (v.clone(), 0),
                Expr::Binary(BinOp::Sub, a, b) => match (&**a, lit(b)) {
                    (Expr::Var(v), Some(lo)) => (v.clone(), lo),
                    _ => return None,
                },
                Expr::Binary(BinOp::Add, a, b) => match (&**a, lit(b)) {
                    (Expr::Var(v), Some(c)) => (v.clone(), -c),
                    _ => return None,
                },
                _ => return None,
            };
            // (the width as an unsigned number)
            let bits = if long { 64 } else { 32 };
            let width = width.rem_euclid(1i128 << bits);
            let hi = lo + width;
            let max = (1i128 << (bits - 1)) - 1;
            (lo >= -max - 1 && hi <= max).then_some((v, lo, hi, long))
        }
        Expr::Binary(BinOp::OrElse, a, b) => {
            let (Expr::Binary(BinOp::Lt, v1, lo), Expr::Binary(BinOp::Gt, v2, hi)) = (&**a, &**b)
            else {
                return None;
            };
            match (&**v1, &**v2) {
                (Expr::Var(x), Expr::Var(y)) if x == y => {
                    let long = matches!(**lo, Expr::Lit(_, Some(Ty::Long)));
                    Some((x.clone(), lit(lo)?, lit(hi)?, long))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------------------------
// bool results

/// An exported function whose every result is a comparison (or 0 or 1) gives a `bool`.
fn bool_result(f: &mut Func) -> bool {
    if f.results != [Ty::Int] {
        return false;
    }
    let mut g = f.clone();
    let mut ok = true;
    if let Some(t) = &mut g.body.tail {
        ok &= as_bool(t);
    } else {
        // (a body that ends in a return has no tail)
        ok &= ends_leaving(&g.body);
    }
    let mut returns = vec![];
    each_return(&mut g.body, &mut |e| returns.push(as_bool(e)));
    // (only 0s and 1s is a status code as often as a bool: a comparison among them says which)
    let mut compares = false;
    each_return(&mut g.body, &mut |e| compares |= is_boolish(e));
    if let Some(t) = &g.body.tail {
        compares |= any_boolish(t);
    }
    if !ok || returns.contains(&false) || has_fn_br(&g.body) || !compares {
        return false;
    }
    g.results = vec![Ty::Bool];
    *f = g;
    true
}

/// `e` rewritten as a bool, when it is one already: a comparison, `x as int` of one, 0 or 1, or an if or
/// block whose results all are.
fn as_bool(e: &mut Expr) -> bool {
    match e {
        Expr::Binary(op, ..) if is_compare(*op) => true,
        Expr::Unary(UnOp::Not, _) => true,
        Expr::Cast(inner, Ty::Int) if is_boolish(inner) => {
            *e = (**inner).clone();
            true
        }
        Expr::Lit(LitVal::Int(v @ (0 | 1)), None) => {
            *e = Expr::Lit(LitVal::Int(*v), Some(Ty::Bool));
            true
        }
        Expr::If {
            then,
            els: Some(els),
            results,
            ..
        } if matches!(results.as_deref(), None | Some([Ty::Int])) => {
            let ok = then.tail.as_deref_mut().is_some_and(as_bool)
                && els.tail.as_deref_mut().is_some_and(as_bool);
            if ok && results.is_some() {
                *results = Some(vec![Ty::Bool]);
            }
            ok
        }
        Expr::Block {
            label,
            results,
            body,
            params,
            catches: None,
            ..
        } if results == &[Ty::Int] && params.is_empty() && !branches_to(body, label) => {
            let ok = body.tail.as_deref_mut().is_some_and(as_bool);
            if ok {
                *results = vec![Ty::Bool];
            }
            ok
        }
        _ => false,
    }
}

fn is_compare(op: BinOp) -> bool {
    matches!(
        op,
        BinOp::Eq
            | BinOp::Ne
            | BinOp::Lt
            | BinOp::Le
            | BinOp::Gt
            | BinOp::Ge
            | BinOp::AndAlso
            | BinOp::OrElse
    )
}

fn is_boolish(e: &Expr) -> bool {
    matches!(e, Expr::Binary(op, ..) if is_compare(*op)) || matches!(e, Expr::Unary(UnOp::Not, _))
}

/// Whether a result, after the bool rewrite, has a comparison in it (an if's or block's results included).
fn any_boolish(e: &Expr) -> bool {
    match e {
        Expr::If { then, els, .. } => {
            then.tail.as_deref().is_some_and(any_boolish)
                || els
                    .as_ref()
                    .and_then(|b| b.tail.as_deref())
                    .is_some_and(any_boolish)
        }
        Expr::Block { body, .. } => body.tail.as_deref().is_some_and(any_boolish),
        e => is_boolish(e),
    }
}

fn ends_leaving(b: &Block) -> bool {
    matches!(b.stmts.last(), Some(Stmt::Return(_) | Stmt::Unreachable))
}

/// Each `return e` in the body (not in nested functions: there are none).
fn each_return(b: &mut Block, f: &mut dyn FnMut(&mut Expr)) {
    for s in &mut b.stmts {
        match s {
            Stmt::Return(Some(e)) => f(e),
            Stmt::While { body, .. } => each_return(body, f),
            Stmt::Expr(e) | Stmt::Assign(_, e) | Stmt::Local(Local { init: Some(e), .. }) => {
                each_return_in(e, f)
            }
            _ => {}
        }
    }
    if let Some(t) = &mut b.tail {
        each_return_in(t, f);
    }
}

fn each_return_in(e: &mut Expr, f: &mut dyn FnMut(&mut Expr)) {
    match e {
        Expr::If { then, els, .. } => {
            each_return(then, f);
            if let Some(b) = els {
                each_return(b, f);
            }
        }
        Expr::Block { body, .. } | Expr::Loop { body, .. } => each_return(body, f),
        _ => {}
    }
}

/// Whether anything in the body branches to the function's own end with a value (`br 'fn v`), which the bool
/// rewrite does not follow.
fn has_fn_br(b: &Block) -> bool {
    let mut found = false;
    crate::comptime::each_node(b, &mut |n| {
        if let crate::comptime::Node::Stmt(Stmt::Br(l, Some(_)) | Stmt::BrTable(_, l, Some(_), _)) =
            n
            && l == "fn"
        {
            found = true;
        }
    });
    found
}

/// Whether anything inside branches to `label` (so the block has results other than its tail).
fn branches_to(b: &Block, label: &str) -> bool {
    let mut found = false;
    crate::comptime::each_node(b, &mut |n| match n {
        crate::comptime::Node::Stmt(Stmt::Br(l, _) | Stmt::BrIf(l, _)) if l == label => {
            found = true
        }
        crate::comptime::Node::Stmt(Stmt::BrTable(ls, d, ..))
            if d == label || ls.iter().any(|l| l == label) =>
        {
            found = true
        }
        crate::comptime::Node::Expr(Expr::BrIf { label: l, .. } | Expr::BrOn { label: l, .. })
            if l == label =>
        {
            found = true
        }
        _ => {}
    });
    found
}

// ---------------------------------------------------------------------------------------------------------------
// characters

/// Numbers compared with, or taken from, a byte written as the character they are: `b - '0'`, `s.last(2) != ':'`.
fn characters(f: &mut Func) -> bool {
    // locals that only ever hold a byte
    let mut bytes: HashSet<String> = HashSet::new();
    loop {
        let mut writes: HashMap<String, bool> = HashMap::new();
        let mut note = |name: &str, e: &Expr, bytes: &HashSet<String>| {
            let b = is_byte(e, bytes);
            *writes.entry(name.to_string()).or_insert(true) &= b;
        };
        for l in &f.locals {
            match &l.init {
                Some(e) => note(&l.name, e, &bytes),
                None => {}
            }
        }
        crate::comptime::each_node(&f.body, &mut |n| match n {
            crate::comptime::Node::Stmt(Stmt::Assign(v, e)) => note(v, e, &bytes),
            crate::comptime::Node::Stmt(Stmt::Local(Local {
                name,
                init: Some(e),
                ..
            })) => note(name, e, &bytes),
            crate::comptime::Node::Stmt(Stmt::Let(vs, e)) => vs
                .iter()
                .for_each(|v| note(v, &Expr::Tuple(vec![e.clone()]), &bytes)),
            crate::comptime::Node::Expr(Expr::Tee(v, e)) => note(v, e, &bytes),
            _ => {}
        });
        // a param is never only a byte: the caller gives it
        let next: HashSet<String> = writes
            .into_iter()
            .filter(|(n, b)| *b && !f.params.iter().any(|p| &p.name == n))
            .map(|(n, _)| n)
            .collect();
        if next == bytes {
            break;
        }
        bytes = next;
    }
    let mut changed = false;
    each_func_expr_mut(f, &mut |e| {
        let Expr::Binary(op, a, b) = e else { return };
        let fits = matches!(
            op,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Sub
        );
        if !fits || !is_byte(a, &bytes) {
            return;
        }
        if let Expr::Lit(LitVal::Int(c), None) = &**b
            && let Some(ch) = char_text(*c)
        {
            **b = Expr::Var(ch);
            changed = true;
        }
    });
    changed
}

/// Whether `e` is a byte: a byte load, a text's byte, or a local that only holds one.
fn is_byte(e: &Expr, bytes: &HashSet<String>) -> bool {
    match e {
        Expr::Op { name, .. } => name == "i32.load8_u",
        Expr::Call(n, _) => n.ends_with(".byte") || n.ends_with(".last"),
        Expr::Var(v) => bytes.contains(v),
        _ => false,
    }
}

/// `'0'` for 48: the character literal of a printable ASCII byte. (It is written as a name, which prints as it
/// is; the lexer reads it back as the number.)
fn char_text(c: i128) -> Option<String> {
    let c = u8::try_from(c).ok()?;
    match c {
        b'\'' => Some("'\\''".into()),
        b'\\' => Some("'\\\\'".into()),
        b' '..=b'~' => Some(format!("'{}'", c as char)),
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------------------------
// records

/// A field found at a fixed offset: its record type word (`uint16`), offset and size in bytes.
#[derive(Clone, Debug, PartialEq)]
struct Field {
    kind: &'static str,
    offset: i128,
    size: i128,
}

/// A record found: its name, size (the stride the addresses step by), and fields in order, filling it.
struct Record {
    name: String,
    size: i128,
    fields: Vec<Field>,
}

type Records = Vec<Record>;

/// A load or store's field kind and size: what a record field of that kind compiles to. A store of 8 or 16 bits
/// does not say whether it is signed: None, for a load at the same place to tell.
fn access_kind(op: &str) -> Option<(Option<&'static str>, i128, bool)> {
    Some(match op {
        "i32.load" => (Some("int"), 4, false),
        "i64.load" => (Some("long"), 8, false),
        "f32.load" => (Some("float"), 4, false),
        "f64.load" => (Some("double"), 8, false),
        "i32.load8_u" => (Some("uint8"), 1, false),
        "i32.load8_s" => (Some("int8"), 1, false),
        "i32.load16_u" => (Some("uint16"), 2, false),
        "i32.load16_s" => (Some("int16"), 2, false),
        "i32.store" => (Some("int"), 4, true),
        "i64.store" => (Some("long"), 8, true),
        "f32.store" => (Some("float"), 4, true),
        "f64.store" => (Some("double"), 8, true),
        "i32.store8" => (None, 1, true),
        "i32.store16" => (None, 2, true),
        _ => return None,
    })
}

/// The stride locals in `f`: those only ever set to `x * S`, S a literal of 2 or more, with their S.
fn stride_locals(f: &Func) -> HashMap<String, i128> {
    let stride = |e: &Expr| match e {
        Expr::Binary(BinOp::Mul, _, k) => match **k {
            Expr::Lit(LitVal::Int(s), None) if s >= 2 => Some(s),
            _ => None,
        },
        _ => None,
    };
    let mut seen: HashMap<String, Option<i128>> = HashMap::new();
    let mut note = |n: &str, s: Option<i128>| {
        let e = seen.entry(n.to_string()).or_insert(s);
        if *e != s {
            *e = None;
        }
    };
    for l in &f.locals {
        if let Some(e) = &l.init {
            note(&l.name, stride(e));
        }
    }
    crate::comptime::each_node(&f.body, &mut |n| match n {
        crate::comptime::Node::Stmt(Stmt::Assign(v, e)) => note(v, stride(e)),
        crate::comptime::Node::Stmt(Stmt::Local(Local {
            name,
            init: Some(e),
            ..
        })) => note(name, stride(e)),
        crate::comptime::Node::Stmt(Stmt::Let(vs, _)) => vs.iter().for_each(|v| note(v, None)),
        crate::comptime::Node::Expr(Expr::Tee(v, e)) => note(v, stride(e)),
        _ => {}
    });
    seen.into_iter()
        .filter(|(n, _)| !f.params.iter().any(|p| &p.name == n))
        .filter_map(|(n, s)| Some((n, s?)))
        .collect()
}

/// A load or store as a record access: its stride, field offset, kind, size, and whether it is a store.
fn record_access(
    e: &Expr,
    strides: &HashMap<String, i128>,
) -> Option<(i128, i128, Option<&'static str>, i128, bool)> {
    let Expr::Op {
        name,
        imms,
        keys,
        args,
    } = e
    else {
        return None;
    };
    let (kind, size, store) = access_kind(name)?;
    if !imms.is_empty() {
        return None;
    }
    let offset = match &keys[..] {
        [] => 0,
        [(k, Imm::Num(o))] if k == "offset" => *o,
        _ => return None,
    };
    let stride = match &args[0] {
        Expr::Var(v) => *strides.get(v)?,
        Expr::Binary(BinOp::Mul, _, k) => match **k {
            Expr::Lit(LitVal::Int(s), None) if s >= 2 => s,
            _ => return None,
        },
        _ => return None,
    };
    (offset + size <= stride).then_some((stride, offset, kind, size, store))
}

/// The records the functions' loads and stores show: for each stride, the fields at the offsets used, when they
/// agree (one kind at each place, none overlapping), with `uint8` bytes filling the gaps so the record is exactly
/// the stride long.
fn find_records(funcs: &[&Func]) -> Records {
    let mut by: HashMap<i128, Option<Vec<(i128, Option<&'static str>, i128)>>> = HashMap::new();
    for f in funcs {
        let strides = stride_locals(f);
        let mut item = Item::Func((*f).clone());
        crate::comptime::each_item_expr_mut(&mut item, &mut |e| {
            if let Some((s, o, k, size, _)) = record_access(e, &strides) {
                let Some(list) = by.entry(s).or_insert(Some(vec![])) else {
                    return;
                };
                match list.iter_mut().find(|x| x.0 == o) {
                    Some(x) if x.2 != size => *by.get_mut(&s).unwrap() = None,
                    Some(x) => match (x.1, k) {
                        (None, k) => x.1 = k,
                        (Some(a), Some(b)) if a != b => *by.get_mut(&s).unwrap() = None,
                        _ => {}
                    },
                    None => list.push((o, k, size)),
                }
            }
        });
    }
    let mut out: Records = vec![];
    for (stride, list) in by {
        let Some(mut list) = list else { continue };
        list.sort_by_key(|x| x.0);
        if list.windows(2).any(|w| w[0].0 + w[0].2 > w[1].0) {
            continue;
        }
        let mut fields = vec![];
        let mut at = 0;
        for (o, k, size) in list {
            while at < o {
                fields.push(Field {
                    kind: "uint8",
                    offset: at,
                    size: 1,
                });
                at += 1;
            }
            let kind = k.unwrap_or(if size == 1 { "uint8" } else { "uint16" });
            fields.push(Field {
                kind,
                offset: o,
                size,
            });
            at = o + size;
        }
        while at < stride {
            fields.push(Field {
                kind: "uint8",
                offset: at,
                size: 1,
            });
            at += 1;
        }
        out.push(Record {
            name: format!("R{stride}"),
            size: stride,
            fields,
        });
    }
    out.sort_by_key(|r| r.size);
    out
}

/// Loads and stores at a record's fields written as the field: `R4[p].at2`, and `R4[p].at2 = v;`.
fn use_records(f: &mut Func, records: &Records) -> bool {
    if records.is_empty() {
        return false;
    }
    let strides = stride_locals(f);
    let known: HashSet<i128> = records.iter().map(|r| r.size).collect();
    let names: HashMap<i128, &str> = records.iter().map(|r| (r.size, r.name.as_str())).collect();
    let place = |s: i128, o: i128, addr: &Expr| {
        format!("{}[{}].at{o}", names[&s], crate::print::expr_text(addr))
    };
    let mut changed = false;
    // stores first: a statement `R4[p].at2 = v;` (the walk below would see only the expression)
    fn stores(
        b: &mut Block,
        strides: &HashMap<String, i128>,
        known: &HashSet<i128>,
        place: &dyn Fn(i128, i128, &Expr) -> String,
        changed: &mut bool,
    ) {
        for st in &mut b.stmts {
            if let Stmt::Expr(e) = st
                && let Some((s, o, _, _, true)) = record_access(e, strides)
                && known.contains(&s)
                && let Expr::Op { args, .. } = e
                && args.len() == 2
            {
                *st = Stmt::Assign(place(s, o, &args[0]), args[1].clone());
                *changed = true;
            }
            match st {
                Stmt::While { body, .. } => stores(body, strides, known, place, changed),
                Stmt::Expr(e) | Stmt::Assign(_, e) | Stmt::Local(Local { init: Some(e), .. }) => {
                    stores_in(e, strides, known, place, changed)
                }
                _ => {}
            }
        }
        if let Some(t) = &mut b.tail {
            stores_in(t, strides, known, place, changed);
        }
    }
    fn stores_in(
        e: &mut Expr,
        strides: &HashMap<String, i128>,
        known: &HashSet<i128>,
        place: &dyn Fn(i128, i128, &Expr) -> String,
        changed: &mut bool,
    ) {
        match e {
            Expr::If { then, els, .. } => {
                stores(then, strides, known, place, changed);
                if let Some(b) = els {
                    stores(b, strides, known, place, changed);
                }
            }
            Expr::Block { body, .. } | Expr::Loop { body, .. } => {
                stores(body, strides, known, place, changed)
            }
            _ => {}
        }
    }
    stores(&mut f.body, &strides, &known, &place, &mut changed);
    each_func_expr_mut(f, &mut |e| {
        if let Some((s, o, _, _, false)) = record_access(e, &strides)
            && known.contains(&s)
            && let Expr::Op { args, .. } = e
        {
            *e = Expr::Var(place(s, o, &args[0]));
            changed = true;
        }
    });
    changed
}

// ---------------------------------------------------------------------------------------------------------------
// walking the module

fn each_func_expr_mut(f: &mut Func, g: &mut dyn FnMut(&mut Expr)) {
    let mut item = Item::Func(std::mem::replace(
        f,
        Func {
            export: None,
            name: String::new(),
            ty: None,
            params: vec![],
            results: vec![],
            locals: vec![],
            body: Block {
                stmts: vec![],
                tail: None,
            },
        },
    ));
    crate::comptime::each_item_expr_mut(&mut item, g);
    let Item::Func(back) = item else {
        unreachable!()
    };
    *f = back;
}

/// The locals and params a function assigns to.
fn assigned(f: &Func) -> Vec<String> {
    let mut out = vec![];
    crate::comptime::each_node(&f.body, &mut |n| match n {
        crate::comptime::Node::Stmt(Stmt::Assign(v, _)) => out.push(v.clone()),
        crate::comptime::Node::Stmt(Stmt::Let(vs, _)) => out.extend(vs.iter().cloned()),
        crate::comptime::Node::Expr(Expr::Tee(v, _)) => out.push(v.clone()),
        _ => {}
    });
    out
}

/// The functions called by name anywhere (a function called here has callers its new types would bind).
fn called_names(m: &Module) -> HashSet<String> {
    let mut out = HashSet::new();
    for item in &m.items {
        if let Item::Func(f) = item {
            crate::comptime::each_node(&f.body, &mut |n| {
                if let crate::comptime::Node::Expr(Expr::Call(c, _)) = n {
                    out.insert(c.clone());
                }
            });
            for l in &f.locals {
                if let Some(e) = &l.init {
                    crate::comptime::each_expr_node(e, &mut |n| {
                        if let crate::comptime::Node::Expr(Expr::Call(c, _)) = n {
                            out.insert(c.clone());
                        }
                    });
                }
            }
        }
    }
    out
}

/// The functions `name` calls.
fn callees(m: &Module, name: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    for item in &m.items {
        if let Item::Func(f) = item
            && f.name == name
        {
            crate::comptime::each_node(&f.body, &mut |n| {
                if let crate::comptime::Node::Expr(Expr::Call(c, _)) = n {
                    out.insert(c.clone());
                }
            });
        }
    }
    out
}

fn exported_names(m: &Module) -> HashSet<String> {
    let mut out = HashSet::new();
    for item in &m.items {
        match item {
            Item::Func(f) if f.export.is_some() => {
                out.insert(f.name.clone());
            }
            Item::Export(e) if e.kind == ExportKind::Func => {
                out.insert(e.target.clone());
            }
            _ => {}
        }
    }
    out
}
