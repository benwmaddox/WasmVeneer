//! Types defined in source (`type Lane { stored int; ... }`): checked here, then replaced by their stored types,
//! so the rest of the compiler and the wasm never see them. A program written with them compiles to the code it
//! would compile to written by hand.
//!
//! The rules, all checked while compiling:
//!
//! - a value of a type is only made from a literal or const (its `from` turns it into the stored value, and its
//!   `check` must hold, both run while compiling), from another value of the type, or by `T.check(x)` (tests
//!   `check` at run time and traps when it fails) or `T.unchecked(x)` (costs nothing, and trusts you);
//! - a value of the type goes back to a plain number only with `as`: `x as int`;
//! - a type has only the operators it lists (`op + = stored;` borrows the stored type's; a written `op` is
//!   code), and `==` and `!=` between two of its values. Anything else is an error;
//! - operators and methods are always inlined, and `check` and `from` run only while compiling (or inside
//!   `T.check`), so none of them is left as a function.
//!
//! `lower` runs before consts are worked out: literals become consts whose check runs with the others.
//! `inline_members` runs after, putting each operator and method call in place and removing the members.

use crate::ast::*;
use std::collections::{HashMap, HashSet};

type R<T> = Result<T, String>;

/// The type of an expression, as far as these rules care.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Vt {
    /// a number or anything else wasm has
    Plain,
    /// a literal, or a const of a plain type: it becomes whatever type it is used as
    Lit,
    User(&'static str),
}

/// Keep the facts at the value of an arm until we know what type its siblings require.
struct ArmValue {
    got: Vt,
    facts: HashMap<String, Span>,
}

/// A function's params and results as written (types defined in source included).
#[derive(Clone)]
struct Sig {
    params: Vec<Ty>,
    results: Vec<Ty>,
}

struct Info {
    stored: Ty,
    has_check: bool,
    /// `from` functions by the param type they take
    froms: Vec<(Ty, String)>,
    ops_stored: HashSet<String>,
    /// written operators: symbol, function name
    ops: Vec<(String, String)>,
    /// `from(text s)`: its function, which takes the text's address and length
    text_from: Option<String>,
    /// What the check's comparisons allow (see `check_range`), and whether that is all the check tests
    range: Option<Span>,
    range_whole: bool,
    /// the type of the check's param
    check_ty: Ty,
}

/// Where a string goes while compiling, for a `from(text s)` to read: the end of the first memory, which the
/// code that runs then is least likely to use. Its size in bytes, or why there is no room.
fn text_room(m: &Module) -> Result<u64, String> {
    let Some(mem) = m.items.iter().find_map(|i| match i {
        Item::Memory(x) => Some(x),
        _ => None,
    }) else {
        return Err(
            "a from(text s) runs while compiling and reads the text from memory: declare a memory"
                .into(),
        );
    };
    if mem.long {
        return Err("a from(text s) needs a memory with 32-bit addresses".into());
    }
    Ok(mem.min << mem.page_size_log2.unwrap_or(16))
}

struct Lower {
    rewrites: Rewrites,
    /// Revisit erased, validated code after inlining, with rewrites enabled.
    optimizing: bool,
    /// What was proved and what was left a test, for the report (see `lower_noting`).
    notes: Vec<String>,
    /// Tests in the source that always come out the same way here, for the report (see `decided`).
    never_fail: Vec<String>,
    /// The loops around the code being checked, innermost last, as text for the report (`while i < n`).
    loops: Vec<String>,
    /// Each read and write of memory at run time, and where it can land when that is known (see `crate::reach`).
    accesses: Vec<Access>,
    /// Loops with a most number of passes the facts give, for the report (see `passes`).
    passes: Vec<String>,
    /// see `text_room`
    text_at: Result<u64, String>,
    /// What is known of each local's value here (see `prove`): from if-guards, early returns and what was
    /// last given to it.
    facts: HashMap<String, Span>,
    /// Functions made to try a check on every value of a range (see `prove`), removed with the members.
    tries: Vec<String>,
    /// Inside a `while`: counters taken to keep the bound they had before it (see `Stmt::While` in `stmt`), with
    /// that bound and whether they only go up; set `broken` when one does not.
    assume: Vec<(String, i128, bool)>,
    broken: HashSet<String>,
    types: HashMap<&'static str, Info>,
    sigs: HashMap<String, Sig>,
    /// consts by name and their type (plain consts are `Vt::Lit`)
    consts: HashMap<String, Vt>,
    /// the value of each plain const set to a whole number (`const int NONE = 7;`), so ranges can use it
    values: HashMap<String, i128>,
    globals: HashMap<String, Ty>,
    record_refs: HashMap<String, String>,
    /// consts made for literals used as a type, to place before the item that uses them
    made: Vec<Item>,
    count: usize,
    /// the function being checked, for errors
    func: String,
    /// its result, when that is of a type or has a range: what `br 'fn v` must give too
    result: Option<Ty>,
}

impl Lower {
    fn new(m: &Module, optimizing: bool) -> Self {
        Self {
            rewrites: Rewrites::default(),
            optimizing,
            types: HashMap::new(),
            sigs: HashMap::new(),
            consts: HashMap::new(),
            values: HashMap::new(),
            globals: HashMap::new(),
            record_refs: HashMap::new(),
            made: vec![],
            count: 0,
            func: String::new(),
            result: None,
            text_at: text_room(m),
            facts: HashMap::new(),
            tries: vec![],
            assume: vec![],
            broken: HashSet::new(),
            notes: vec![],
            never_fail: vec![],
            loops: vec![],
            accesses: vec![],
            passes: vec![],
        }
    }
}

fn user(t: Ty) -> Option<&'static str> {
    match t {
        Ty::User(n) => Some(n),
        _ => None,
    }
}

fn vt(t: Ty) -> Vt {
    match t {
        // (a number with a range is a plain number wherever it is used: the range is only what it is known to be)
        Ty::User(n) if ranged(n).is_some() => Vt::Plain,
        // (a text's first half is its address, a plain number)
        Ty::User(crate::parser::TEXT) => Vt::Plain,
        Ty::User(n) => Vt::User(n),
        _ => Vt::Plain,
    }
}

/// Wasm hosts supply i32 values. Canonicalize once where a bool enters the program.
fn canonical_bool(value: Expr) -> Expr {
    Expr::Unary(UnOp::Not, Box::new(Expr::Unary(UnOp::Not, Box::new(value))))
}

/// The test at the start of a function that callers the compiler cannot see may call: for each param of a type
/// with a check, or with a range, `if !(valid) { unreachable; }`, so a wrong value traps there instead of
/// going on as one that fits. (`wasmveneer report` lists each.)
fn guard(f: &mut Func, types: &HashMap<&'static str, Info>) {
    let mut tests = vec![];
    for p in &f.params {
        let v = || Expr::Var(p.name.clone());
        if p.ty == Ty::Bool {
            tests.push(Stmt::Assign(p.name.clone(), canonical_bool(v())));
            continue;
        }
        let Ty::User(t) = p.ty else { continue };
        let bad = match ranged(t) {
            // `v < lo || v > hi` as one unsigned compare, `!le_u(v - lo, hi - lo)` (a v below lo wraps around to
            // a large number): one test instead of two, in exact builds too, and the form the decompiler reads
            // back as a ranged param
            Some((base, (lo, hi))) => {
                let long = matches!(base, Ty::Long | Ty::ULong);
                let bits = if long { 64 } else { 32 };
                // (as the number type holds it: a span wider than the signed range is written as its bits)
                let wrap = |n: i128| {
                    let m = n.rem_euclid(1i128 << bits);
                    if m >= 1i128 << (bits - 1) {
                        m - (1i128 << bits)
                    } else {
                        m
                    }
                };
                let lit = |n: i128| {
                    Expr::Lit(
                        LitVal::Int(wrap(n)),
                        Some(if long { Ty::Long } else { Ty::Int }),
                    )
                };
                let shifted = if lo == 0 {
                    v()
                } else {
                    Expr::Binary(BinOp::Sub, Box::new(v()), Box::new(lit(lo)))
                };
                Expr::Unary(
                    UnOp::Not,
                    Box::new(Expr::Op {
                        name: if long { "i64.le_u" } else { "i32.le_u" }.into(),
                        imms: vec![],
                        keys: vec![],
                        args: vec![shifted, lit(hi - lo)],
                    }),
                )
            }
            None if types[t].has_check => Expr::Unary(
                UnOp::Not,
                Box::new(Expr::Call(format!("{t}:check"), vec![v()])),
            ),
            None => continue,
        };
        tests.push(Stmt::Expr(Expr::If {
            label: None,
            params: vec![],
            cond: Box::new(bad),
            results: None,
            ty: None,
            then: Block {
                stmts: vec![Stmt::Unreachable],
                tail: None,
            },
            els: None,
        }));
    }
    if tests.is_empty() {
        return;
    }
    // (the locals' values come after the test: they may read the params)
    for l in &mut f.locals {
        if let Some(e) = l.init.take() {
            tests.push(Stmt::Assign(l.name.clone(), e));
        }
    }
    f.body.stmts.splice(0..0, tests);
}

/// `s.byte(i)` or `s.last(k)` (see `parser::TEXT_BYTE`) as code: a load of that byte, inside a test that the
/// place is inside the text (else 0) unless `proved` says it always is.
fn text_byte(e: &mut Expr, proved: bool) {
    let Expr::Call(name, args) = e else { return };
    if name != crate::parser::TEXT_BYTE {
        return;
    }
    let [at, len, k, from_end] = std::mem::take(args).try_into().expect("four args");
    let bin = |op, a: Expr, b: Expr| Expr::Binary(op, Box::new(a), Box::new(b));
    let one = || Expr::Lit(LitVal::Int(1), None);
    // (with no `+ 0` or `- 0` for the first or last byte: the code an optimized build has, in exact builds too,
    // and what the typed decompiler reads back as `s.byte(0)` and `s.last(0)`)
    let zero = matches!(k, Expr::Lit(LitVal::Int(0), _));
    let place = match from_end {
        Expr::Lit(LitVal::Int(1), _) if zero => Some(bin(BinOp::Sub, len.clone(), one())),
        Expr::Lit(LitVal::Int(1), _) => Some(bin(
            BinOp::Sub,
            bin(BinOp::Sub, len.clone(), one()),
            k.clone(),
        )),
        _ if zero => None,
        _ => Some(k.clone()),
    };
    let load = Expr::Op {
        name: "i32.load8_u".into(),
        imms: vec![],
        keys: vec![],
        args: vec![match place {
            Some(p) => bin(BinOp::Add, at, p),
            None => at,
        }],
    };
    *e = if proved {
        load
    } else {
        // (k as unsigned: a negative one is past the end too)
        Expr::If {
            label: None,
            params: vec![],
            cond: Box::new(Expr::Op {
                name: "i32.lt_u".into(),
                imms: vec![],
                keys: vec![],
                args: vec![k, len],
            }),
            results: Some(vec![Ty::Int]),
            ty: None,
            then: Block {
                stmts: vec![],
                tail: Some(Box::new(load)),
            },
            els: Some(Block {
                stmts: vec![],
                tail: Some(Box::new(Expr::Lit(LitVal::Int(0), None))),
            }),
        }
    };
}

/// An expression that can be worked out twice: no calls, stores or tees. (`s.byte(i)` reads i in its test and in
/// its load.)
fn plain_twice(e: &Expr) -> bool {
    match e {
        Expr::Lit(..) | Expr::Var(_) => true,
        Expr::Unary(_, a) | Expr::Cast(a, _) => plain_twice(a),
        Expr::Binary(_, a, b) => plain_twice(a) && plain_twice(b),
        Expr::Op { name, args, .. } => {
            (name.contains(".load")
                || !name.contains('.')
                || name.starts_with("i32.")
                || name.starts_with("i64."))
                && !name.contains("store")
                && args.iter().all(plain_twice)
        }
        _ => false,
    }
}

/// `int(0 to 6)`, as the parser names a number with a range: its number type and its ends.
fn ranged(n: &str) -> Option<(Ty, Span)> {
    let (base, rest) = n.split_once('(')?;
    let (lo, hi) = rest.strip_suffix(')')?.split_once(" to ")?;
    Some((Ty::from_name(base)?, (lo.parse().ok()?, hi.parse().ok()?)))
}

/// The functions that can be called with numbers no proof has seen: exported ones (the host passes anything), the
/// start function, and those in a table or taken with `ref.func` (`call_indirect` and `call_ref` are not checked).
fn reached_from_outside(m: &Module) -> HashMap<String, &'static str> {
    let mut out: HashMap<String, &'static str> = HashMap::new();
    for item in &m.items {
        match item {
            Item::Func(f) if f.export.is_some() => {
                out.insert(
                    f.name.clone(),
                    "is exported, so the host can pass any number",
                );
            }
            Item::Export(x) if x.kind == ExportKind::Func => {
                out.insert(
                    x.target.clone(),
                    "is exported, so the host can pass any number",
                );
            }
            Item::Start(f) => {
                out.insert(f.clone(), "is the start function");
            }
            Item::Elem(Elem {
                items: ElemItems::Funcs(fs),
                ..
            }) => {
                for f in fs {
                    out.entry(f.clone())
                        .or_insert("is in a table, so a call_indirect can pass any number");
                }
            }
            _ => {}
        }
        // `ref.func[f]` anywhere: in code, a table's or global's value, or an element list
        let mut copy = item.clone();
        crate::comptime::each_item_expr_mut(&mut copy, &mut |e| {
            if let Expr::Op { name, imms, .. } = e
                && name == "ref.func"
            {
                for i in imms.iter() {
                    if let Imm::Word(w) = i {
                        out.entry(w.clone())
                            .or_insert("is taken with ref.func, so a call_ref can pass any number");
                    }
                }
            }
        });
    }
    out
}

/// `e as t` as source text, with parentheses only when `e` needs them.
/// "a Offset" to "an Offset" in a message: type names are filled in after the word "a".
fn articles(msg: String) -> String {
    let mut out = String::with_capacity(msg.len());
    let mut rest = msg.as_str();
    while let Some(i) = rest.find(" a ") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 3..];
        // (and "an int(0 to 6)", a number with a range)
        if after.starts_with(['A', 'E', 'I', 'O', 'U']) || after.starts_with("int(") {
            out.push_str(" an ");
        } else {
            out.push_str(" a ");
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

fn cast_text(e: &Expr, t: Ty) -> String {
    let text = crate::print::expr_text(e);
    match e {
        Expr::Var(_) | Expr::Lit(..) | Expr::Call(..) => format!("{text} as {}", t.name()),
        _ => format!("({text}) as {}", t.name()),
    }
}

/// A string used as a number: up to eight bytes, in their order in memory.
fn text_number(bytes: &[u8]) -> Result<Expr, String> {
    crate::parser::string_number(bytes).ok_or_else(|| {
        format!(
            "a string used as a number holds 1 to 8 bytes (an int up to 4, a long up to 8); this one has {}",
            bytes.len()
        )
    })
}

fn is_float_lit(e: &Expr) -> bool {
    match e {
        Expr::Lit(LitVal::Int(_), Some(t)) => t.is_float(),
        Expr::Lit(LitVal::Int(_), None) => false,
        Expr::Lit(..) => true,
        Expr::Unary(UnOp::Neg, x) => is_float_lit(x),
        _ => false,
    }
}

impl Lower {
    fn err<T>(&self, msg: impl Into<String>) -> R<T> {
        Err(articles(match self.func.as_str() {
            "" => msg.into(),
            "build" => format!("in a build block: {}", msg.into()),
            f => format!("in fn {f}: {}", msg.into()),
        }))
    }

    fn info(&self, n: &str) -> &Info {
        &self.types[n]
    }

    /// A string as a value of type `t`: a const made for it, whose value is `t`'s `from(text s)` given the string's
    /// address and length, with the bytes stored there first. That all runs while compiling; then `t`'s check.
    fn literal_text(&mut self, e: &mut Expr, t: &'static str, bytes: &[u8]) -> R<()> {
        let info = &self.types[t];
        let (has_check, stored) = (info.has_check, info.stored);
        let quoted = format!("\"{}\"", String::from_utf8_lossy(bytes));
        let Some(from) = info.text_from.clone() else {
            return self.err(format!(
                "{quoted} cannot be written as a {t}: give {t} a `from(text s) : {} {{ ... }}`",
                stored.name()
            ));
        };
        let room = self.text_at.clone().or_else(|m| self.err(m))?;
        // the bytes, then 16 zero bytes, so a load of up to 16 bytes anywhere in the text stays in memory and
        // reads zeros past its end
        let padded = (bytes.len() as u64).div_ceil(8) * 8 + 16;
        if padded > room {
            return self.err(format!(
                "the memory is too small to hold this text while compiling ({padded} bytes)"
            ));
        }
        let at = room - padded;
        let lit = |v: i128, ty: Option<Ty>| Expr::Lit(LitVal::Int(v), ty);
        let mut stmts = vec![];
        let mut with_zeros = bytes.to_vec();
        with_zeros.resize(padded as usize, 0);
        for (k, chunk) in with_zeros.chunks(8).enumerate() {
            let mut word = [0u8; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            stmts.push(Stmt::Expr(Expr::Op {
                name: "i64.store".into(),
                imms: vec![],
                keys: vec![],
                args: vec![
                    lit((at + 8 * k as u64) as i128, None),
                    lit(i64::from_le_bytes(word) as i128, Some(Ty::Long)),
                ],
            }));
        }
        let value = Expr::Block {
            label: "text".into(),
            params: vec![],
            results: vec![stored],
            ty: None,
            catches: None,
            body: Block {
                stmts,
                tail: Some(Box::new(Expr::Call(
                    from,
                    vec![lit(at as i128, None), lit(bytes.len() as i128, None)],
                ))),
            },
        };
        let name = format!("lit:{t}:{}", self.count);
        self.count += 1;
        let check = has_check.then(|| {
            (
                Expr::Call(format!("{t}:check"), vec![Expr::Var(name.clone())]),
                articles(format!(
                    "{}{quoted} is not a {t}: its check is false",
                    match self.func.as_str() {
                        "" => String::new(),
                        "build" => "in a build block: ".to_string(),
                        f => format!("in fn {f}: "),
                    }
                )),
            )
        });
        self.made.push(Item::Const(Const {
            name: name.clone(),
            ty: stored,
            value,
            check,
        }));
        self.consts.insert(name.clone(), Vt::User(t));
        *e = Expr::Var(name);
        Ok(())
    }

    /// `e`, a literal or plain const (or arithmetic on them), as a value of type `t`: a const made for it whose
    /// value is `t`'s `from` of it and whose check is `t`'s `check`, both worked out while compiling.
    fn literal_as(&mut self, e: &mut Expr, t: &'static str) -> R<()> {
        // When every arm is a literal the choice can still depend on a runtime value.
        // Convert the literals separately and leave the choice in the function.
        if let Expr::If {
            then,
            els: Some(els),
            ..
        } = e
        {
            for b in [then, els] {
                if let Some(value) = &mut b.tail {
                    self.literal_as(value, t)?;
                }
            }
            return Ok(());
        }
        if let Expr::Call(n, args) = e
            && args.is_empty()
            && let Some(bytes) = crate::parser::text_bytes(n)
        {
            return self.literal_text(e, t, &bytes);
        }
        let info = &self.types[t];
        let has_check = info.has_check;
        let stored = info.stored;
        let float = is_float_lit(e);
        let from = info
            .froms
            .iter()
            .find(|(p, _)| p.is_float() == float)
            .map(|f| f.1.clone());
        if from.is_none() && float != info.stored.is_float() && !info.froms.is_empty() {
            return self.err(format!(
                "{} cannot be written as a {t}: its `from` takes {}",
                crate::print::expr_text(e),
                info.froms
                    .iter()
                    .map(|f| f.0.name())
                    .collect::<Vec<_>>()
                    .join(" or ")
            ));
        }
        let text = crate::print::expr_text(e);
        let name = format!("lit:{t}:{}", self.count);
        self.count += 1;
        let value = match from {
            Some(f) => Expr::Call(f, vec![e.clone()]),
            None => e.clone(),
        };
        let check = has_check.then(|| {
            (
                Expr::Call(format!("{t}:check"), vec![Expr::Var(name.clone())]),
                articles(format!(
                    "{}{text} is not a {t}: its check is false",
                    match self.func.as_str() {
                        "" => String::new(),
                        "build" => "in a build block: ".to_string(),
                        f => format!("in fn {f}: "),
                    }
                )),
            )
        });
        self.made.push(Item::Const(Const {
            name: name.clone(),
            ty: stored,
            value,
            check,
        }));
        self.consts.insert(name.clone(), Vt::User(t));
        *e = Expr::Var(name);
        Ok(())
    }

    /// Makes `e`, of type `got`, fit where `want` is expected (None: anything). Gives the type it then has.
    fn fit(&mut self, e: &mut Expr, got: Vt, want: Option<Ty>, env: &HashMap<String, Ty>) -> R<Vt> {
        let Some(want) = want else { return Ok(got) };
        if let Some(n) = user(want)
            && ranged(n).is_some()
        {
            // a number with a range is still a plain number: it only has to be shown to be in its range
            self.prove(e, n, env)?;
            return Ok(Vt::Plain);
        }
        match (got, user(want)) {
            (Vt::User(a), Some(b)) if a == b => Ok(got),
            (Vt::Lit, Some(b)) => {
                self.literal_as(e, b)?;
                Ok(Vt::User(b))
            }
            (Vt::User(a), Some(b)) => self.err(format!(
                "`{}` is a {a}, where a {b} is expected",
                crate::print::expr_text(e)
            )),
            (Vt::Plain, Some(b)) => {
                self.prove(e, b, env)?;
                Ok(Vt::User(b))
            }
            (Vt::User(a), None) => self.err(format!(
                "`{}` is a {a}, where a {} is expected: write `{}`",
                crate::print::expr_text(e),
                want.name(),
                cast_text(e, self.info(a).stored)
            )),
            (_, None) => Ok(Vt::Plain),
        }
    }

    fn expr(&mut self, e: &mut Expr, env: &mut HashMap<String, Ty>, want: Option<Ty>) -> R<Vt> {
        let got = self.expr_inner(e, env, want)?;
        self.fit(e, got, want, env)
    }

    fn expr_inner(
        &mut self,
        e: &mut Expr,
        env: &mut HashMap<String, Ty>,
        want: Option<Ty>,
    ) -> R<Vt> {
        // (for the report's kept tests: the loop they sit in)
        let loop_name = match &*e {
            Expr::Loop { label, .. } => Some(format!("loop '{label}")),
            _ => None,
        };
        if let Expr::Call(n, _) = e
            && n == crate::parser::MATCH
        {
            return self.match_on(e, env, want);
        }
        if let Expr::Call(n, args) = e
            && args.is_empty()
            && let Some(bytes) = crate::parser::text_bytes(n)
        {
            if let Some(Ty::User(t)) = want
                && ranged(t).is_none()
            {
                self.literal_text(e, t, &bytes)?;
                return Ok(Vt::User(t));
            }
            *e = text_number(&bytes).map_err(|m| self.err::<()>(m).unwrap_err())?;
            return Ok(Vt::Lit);
        }
        match e {
            Expr::Lit(..) => Ok(Vt::Lit),
            Expr::Var(n) => Ok(match env.get(n.as_str()) {
                Some(t) => vt(*t),
                None => match self.consts.get(n.as_str()) {
                    Some(t) => *t,
                    None => self.globals.get(n.as_str()).map_or(Vt::Plain, |t| vt(*t)),
                },
            }),
            Expr::Unary(op, x) => {
                let t = self.expr(x, env, None)?;
                match t {
                    Vt::User(n) => {
                        let sym = if *op == UnOp::Neg { "-" } else { "!" };
                        let info = self.info(n);
                        if let Some((_, f)) = info
                            .ops
                            .iter()
                            .find(|(s, f)| s == sym && self.sigs[f].params.len() == 1)
                        {
                            let f = f.clone();
                            let x = std::mem::replace(&mut **x, Expr::Lit(LitVal::Int(0), None));
                            *e = Expr::Call(f.clone(), vec![x]);
                            return Ok(self.sigs[&f].results.first().map_or(Vt::Plain, |t| vt(*t)));
                        }
                        if info.ops_stored.contains(sym) {
                            return Ok(t);
                        }
                        self.err(format!(
                            "{n} has no `{sym}x`: add `op {sym} = stored;` or write one"
                        ))
                    }
                    t => Ok(t),
                }
            }
            Expr::Binary(op, a, b) => {
                let ta = self.expr(a, env, None)?;
                let tb = self.expr(b, env, None)?;
                let n = match (ta, tb) {
                    (Vt::User(n), _) | (_, Vt::User(n)) => n,
                    (Vt::Lit, Vt::Lit) => return Ok(Vt::Lit),
                    _ => return Ok(Vt::Plain),
                };
                let sym = op.symbol();
                let compare = matches!(
                    op,
                    BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
                );
                // a written operator whose params take these operands
                let info = self.info(n);
                let written: Vec<String> = info
                    .ops
                    .iter()
                    .filter(|(s, f)| s == sym && self.sigs[f].params.len() == 2)
                    .map(|o| o.1.clone())
                    .collect();
                for f in written {
                    let ps = self.sigs[&f].params.clone();
                    let takes = |t: Vt, p: Ty| match (t, user(p)) {
                        (Vt::User(a), Some(b)) => a == b,
                        (Vt::Lit, _) => true,
                        (Vt::Plain, None) => true,
                        _ => false,
                    };
                    if takes(ta, ps[0]) && takes(tb, ps[1]) {
                        self.fit(a, ta, Some(ps[0]), env)?;
                        self.fit(b, tb, Some(ps[1]), env)?;
                        let a = std::mem::replace(&mut **a, Expr::Lit(LitVal::Int(0), None));
                        let b = std::mem::replace(&mut **b, Expr::Lit(LitVal::Int(0), None));
                        let result = self.sigs[&f].results.first().map_or(Vt::Plain, |t| vt(*t));
                        *e = Expr::Call(f, vec![a, b]);
                        return Ok(result);
                    }
                }
                let same = |t: Vt| t == Vt::User(n) || t == Vt::Lit;
                let allowed = info.ops_stored.contains(sym) || matches!(op, BinOp::Eq | BinOp::Ne);
                if allowed && same(ta) && same(tb) {
                    let ty = Some(Ty::User(n));
                    self.fit(a, ta, ty, env)?;
                    self.fit(b, tb, ty, env)?;
                    return Ok(if compare { Vt::Plain } else { Vt::User(n) });
                }
                let show = |t: Vt| match t {
                    Vt::User(n) => n.to_string(),
                    _ => "plain number".to_string(),
                };
                self.err(format!(
                    "{n} has no `{sym}` for a {} and a {}{}",
                    show(ta),
                    show(tb),
                    if allowed {
                        String::new()
                    } else {
                        format!(": add `op {sym} = stored;` to the type, or write one")
                    }
                ))
            }
            Expr::Cast(x, t) => {
                if let Some(n) = user(*t) {
                    return self.err(format!(
                        "`as {n}` is not allowed: make a {n} with {n}.check(x), which traps when x is not one, or \
                         {n}.unchecked(x)"
                    ));
                }
                let t = *t;
                match self.expr(x, env, None)? {
                    Vt::User(n) => {
                        // the value already is the stored type: a cast to it is no cast
                        if self.info(n).stored == t {
                            let x = std::mem::replace(&mut **x, Expr::Lit(LitVal::Int(0), None));
                            *e = x;
                        }
                        Ok(Vt::Plain)
                    }
                    _ => Ok(Vt::Plain),
                }
            }
            Expr::Call(_, args) if self.optimizing => {
                for a in args {
                    self.plain(a, env)?;
                }
                Ok(Vt::Plain)
            }
            Expr::Call(..) => self.call(e, env),
            Expr::Op {
                name,
                imms,
                keys,
                args,
            } => {
                for a in args.iter_mut() {
                    self.plain(a, env)?;
                }
                if self.optimizing {
                    if imms.is_empty()
                        && (name.contains(".load") || name.contains(".store"))
                        && !keys.iter().any(|(k, _)| k == "offset")
                        && let Some(Expr::Binary(BinOp::Add, a, b)) = args.first()
                        && let Some((base, offset)) = self.known(env).offset(a, b)
                    {
                        keys.push(("offset".into(), Imm::Num(offset)));
                        args[0] = base;
                        self.rewrites.offsets += 1;
                    }
                } else {
                    self.access(name, imms, keys, args, env);
                }
                Ok(Vt::Plain)
            }
            Expr::Tuple(args) => {
                for a in args {
                    self.plain(a, env)?;
                }
                Ok(Vt::Plain)
            }
            Expr::Tee(n, x) => {
                let t = env.get(n.as_str()).copied();
                let t = t.filter(|t| user(*t).is_some());
                let got = self.expr(x, env, t)?;
                Ok(if t.is_some() { got } else { Vt::Plain })
            }
            Expr::If {
                params,
                cond,
                results,
                then,
                els,
                ..
            } => {
                for p in params.iter_mut() {
                    self.expr(&mut p.init, env, user(p.ty).map(Ty::User))?;
                    env.insert(p.name.clone(), p.ty);
                }
                self.plain(cond, env)?;
                let want = match results.as_deref() {
                    Some([t]) => Some(*t).filter(|t| user(*t).is_some()),
                    _ => want.filter(|t| user(*t).is_some()),
                };
                // each branch knows how the condition came out
                forget(&mut self.facts, &assigned_in_expr(cond));
                let saved = self.facts.clone();
                if params.is_empty() {
                    self.decided(cond, env, false);
                    self.learn(cond, true, env);
                }
                let t1 = self.arm(then, env, want)?;
                self.facts = saved.clone();
                if params.is_empty() {
                    self.learn(cond, false, env);
                }
                let result = if let Some(b) = els {
                    let t2 = self.arm(b, env, want)?;
                    self.join_arms(&mut [(then, t1), (b, t2)], env, want)?
                } else {
                    want.map_or(Vt::Plain, vt)
                };
                self.facts = saved;
                forget(&mut self.facts, &assigned_in(then));
                if let Some(b) = els {
                    forget(&mut self.facts, &assigned_in(b));
                }
                Ok(result)
            }
            Expr::Block {
                params,
                body,
                results,
                ..
            }
            | Expr::Loop {
                params,
                body,
                results,
                ..
            } => {
                for p in params.iter_mut() {
                    self.expr(&mut p.init, env, user(p.ty).map(Ty::User))?;
                    env.insert(p.name.clone(), p.ty);
                }
                let want = match results.as_slice() {
                    [t] => Some(*t).filter(|t| user(*t).is_some()),
                    _ => want.filter(|t| user(*t).is_some()),
                };
                // (a loop's later turns see what its body assigned)
                forget(&mut self.facts, &assigned_in(body));
                let looping = loop_name.is_some();
                if let Some(l) = loop_name {
                    self.loops.push(l);
                }
                let t = self.block(body, env, want);
                if looping {
                    self.loops.pop();
                }
                let t = t?;
                Ok(match want {
                    Some(w) => vt(w),
                    None => t,
                })
            }
            Expr::BrIf { value, cond, .. } => {
                self.plain(value, env)?;
                self.plain(cond, env)?;
                Ok(Vt::Plain)
            }
            Expr::BrOn { value, .. } => {
                self.plain(value, env)?;
                Ok(Vt::Plain)
            }
        }
    }

    /// An expression whose value must be a plain number (a literal is one).
    /// `match d { Sat, Sun => a; Fri => b; else => c; }` (see `parser::MATCH`) as a chain of ifs:
    /// `if d == Weekday.Sat || d == Weekday.Sun { a } else if d == Weekday.Fri { b } else { c }`. With no
    /// `else`, the arms must name every value d's type allows: the last arm then needs no test. Which values
    /// those are comes from the type's check (`v >= 0 && v < 7`); the names' values are known only while
    /// compiling, so a const made here checks there that the names are different and inside that range, and
    /// that there are as many as the range holds.
    fn match_on(&mut self, e: &mut Expr, env: &mut HashMap<String, Ty>, want: Option<Ty>) -> R<Vt> {
        let Expr::Call(_, args) = std::mem::replace(e, Expr::Lit(LitVal::Int(0), None)) else {
            unreachable!()
        };
        let mut args = args.into_iter();
        let mut on = args.next().expect("the value matched");
        let text = crate::print::expr_text(&on);
        let t = match self.expr(&mut on, env, None)? {
            Vt::User(t) if ranged(t).is_none() => t,
            _ => {
                return self.err(format!(
                    "match `{text}`: match takes a value of a type defined with `type`, whose arms name its values"
                ));
            }
        };
        if !plain_twice(&on) {
            return self.err(format!(
                "match `{text}`: each arm tests the value, so it must be one that can be worked out again (no \
                 calls or stores): put it in a local first"
            ));
        }
        let names_of_t = |l: &Self| {
            let mut v: Vec<String> = l
                .consts
                .iter()
                .filter(|(n, vt)| **vt == Vt::User(t) && n.starts_with(&format!("{t}.")))
                .map(|(n, _)| n[t.len() + 1..].to_string())
                .collect();
            v.sort();
            v
        };
        // the arms: the names each tests (none for `else`), and its block
        let mut arms: Vec<(Vec<String>, Block)> = vec![];
        let mut seen: HashSet<String> = HashSet::new();
        let mut has_else = false;
        for arm in args {
            let Expr::Call(_, mut parts) = arm else {
                unreachable!()
            };
            let Some(Expr::If { then, .. }) = parts.pop() else {
                unreachable!()
            };
            let mut names = vec![];
            for p in parts {
                let Expr::Var(n) = p else { unreachable!() };
                if self.consts.get(&format!("{t}.{n}")) != Some(&Vt::User(t)) {
                    return self.err(format!(
                        "match on {t}: {n} is not one of {t}'s names, which are {}",
                        names_of_t(self).join(", ")
                    ));
                }
                if !seen.insert(n.clone()) {
                    return self.err(format!("match on {t}: {n} is in two arms"));
                }
                names.push(n);
            }
            has_else |= names.is_empty();
            arms.push((names, then));
        }
        if !has_else {
            let Some((lo, hi)) = self.info(t).range else {
                return self.err(format!(
                    "match on {t} with no `else`: {t}'s check does not say which values it allows (it is not \
                     comparisons with literals), so the compiler cannot tell the arms cover them all: add an \
                     `else` arm"
                ));
            };
            let missing: Vec<String> = names_of_t(self)
                .into_iter()
                .filter(|n| !seen.contains(n))
                .collect();
            let count = (hi - lo + 1) as usize;
            if missing.is_empty() && count > 256 {
                return self.err(format!(
                    "match on {t} with no `else`: {t}'s check allows {count} values, and the arms name {}: add an \
                     `else` arm",
                    seen.len()
                ));
            }
            if seen.len() < count || !missing.is_empty() {
                return self.err(format!(
                    "match on {t} leaves out {}: add {}, or an `else` arm",
                    if missing.is_empty() {
                        format!(
                            "{} of its {count} values, which have no names",
                            count - seen.len()
                        )
                    } else {
                        missing.join(", ")
                    },
                    if missing.len() == 1 || (missing.is_empty() && count - seen.len() == 1) {
                        "it"
                    } else {
                        "them"
                    }
                ));
            }
            // as many names as values: they cover them all if no two are the same and each is in the range
            let var = |n: &String| Expr::Var(format!("{t}.{n}"));
            let lit = |v: i128| Expr::Lit(LitVal::Int(v), None);
            let bin = |op, a, b| Expr::Binary(op, Box::new(a), Box::new(b));
            let all: Vec<&String> = arms.iter().flat_map(|a| &a.0).collect();
            let mut cond = Expr::Lit(LitVal::Int(1), Some(Ty::Bool));
            for (i, a) in all.iter().enumerate() {
                cond = bin(BinOp::AndAlso, cond, bin(BinOp::Ge, var(a), lit(lo)));
                cond = bin(BinOp::AndAlso, cond, bin(BinOp::Le, var(a), lit(hi)));
                for b in &all[i + 1..] {
                    cond = bin(BinOp::AndAlso, cond, bin(BinOp::Ne, var(a), var(b)));
                }
            }
            let name = format!("match:{t}:{}", self.count);
            self.count += 1;
            self.made.push(Item::Const(Const {
                name,
                ty: Ty::Bool,
                value: Expr::Lit(LitVal::Int(1), Some(Ty::Bool)),
                check: Some((
                    cond,
                    format!(
                        "{}match on {t}: two of its names have the same value, or one is outside {lo} to {hi}, \
                         so the arms do not cover every {t}: add an `else` arm",
                        match self.func.as_str() {
                            "" => String::new(),
                            f => format!("in fn {f}: "),
                        }
                    ),
                )),
            }));
        }
        self.note(if has_else {
            format!("match on {t} `{text}`: has an else, so each named arm is a test")
        } else {
            format!("match on {t} `{text}`: names every {t}, so the last arm needs no test")
        });
        // each arm, as an if's branch is: knowing what was known before the match
        let want = want.filter(|t| user(*t).is_some());
        let saved = self.facts.clone();
        let mut values = Vec::with_capacity(arms.len());
        for (_, b) in arms.iter_mut() {
            self.facts = saved.clone();
            let value = self.arm(b, env, want)?;
            values.push((b, value));
        }
        let result = self.join_arms(&mut values, env, want)?;
        self.facts = saved;
        for (_, b) in &arms {
            forget(&mut self.facts, &assigned_in(b));
        }
        // the chain, from the last arm up: with no else, the last arm is what is left
        let test = |names: &[String]| {
            names
                .iter()
                .map(|n| {
                    Expr::Binary(
                        BinOp::Eq,
                        Box::new(on.clone()),
                        Box::new(Expr::Var(format!("{t}.{n}"))),
                    )
                })
                .reduce(|a, b| Expr::Binary(BinOp::OrElse, Box::new(a), Box::new(b)))
                .expect("an arm with names")
        };
        let (_, mut rest) = arms.pop().expect("an arm");
        for (names, then) in arms.into_iter().rev() {
            rest = Block {
                stmts: vec![],
                tail: Some(Box::new(Expr::If {
                    label: None,
                    params: vec![],
                    cond: Box::new(test(&names)),
                    results: None,
                    ty: None,
                    then,
                    els: Some(rest),
                })),
            };
        }
        // (one arm only: its block, as the tail of an if that is always true)
        *e = match rest.tail.take() {
            Some(t) if rest.stmts.is_empty() && matches!(*t, Expr::If { .. }) => *t,
            tail => {
                rest.tail = tail;
                Expr::If {
                    label: None,
                    params: vec![],
                    cond: Box::new(Expr::Lit(LitVal::Int(1), None)),
                    results: None,
                    ty: None,
                    then: rest,
                    els: Some(Block {
                        stmts: vec![Stmt::Expr(Expr::Op {
                            name: "unreachable".into(),
                            imms: vec![],
                            keys: vec![],
                            args: vec![],
                        })],
                        tail: None,
                    }),
                }
            }
        };
        Ok(result)
    }

    fn plain(&mut self, e: &mut Expr, env: &mut HashMap<String, Ty>) -> R<()> {
        let t = self.expr(e, env, None)?;
        if let Vt::User(n) = t {
            return self.err(format!(
                "`{}` is a {n}, where a plain number is expected: write `{}`",
                crate::print::expr_text(e),
                cast_text(e, self.info(n).stored)
            ));
        }
        Ok(())
    }

    fn call(&mut self, e: &mut Expr, env: &mut HashMap<String, Ty>) -> R<Vt> {
        let Expr::Call(name, args) = e else {
            unreachable!()
        };
        if name == crate::parser::TEXT_BYTE {
            for a in args.iter_mut() {
                self.plain(a, env)?;
            }
            if !plain_twice(&args[2]) {
                return self.err(format!(
                    "`{}`: a text's byte or last takes a place it can read twice (its test and its load): put it \
                     in a local first",
                    crate::print::expr_text(&args[2])
                ));
            }
            // inside the text when 0 <= k and k is below every length the text can have here
            let k = self.known(env);
            let proved = match (
                k.span(&args[2], Width::of(Ty::Int).unwrap()),
                k.span(&args[1], Width::of(Ty::Int).unwrap()),
            ) {
                (Some(i), Some(n)) => i.0 >= 0 && i.1 < n.0,
                _ => false,
            };
            let read = format!(
                "{}.{}({})",
                crate::print::expr_text(&args[0]),
                if matches!(args[3], Expr::Lit(LitVal::Int(1), _)) {
                    "last"
                } else {
                    "byte"
                },
                crate::print::expr_text(&args[2])
            );
            self.note(if proved {
                format!("{read}: proved inside the text, one load")
            } else {
                self.in_loop(format!(
                    "{read}: not proved inside the text, so a length test is kept"
                ))
            });
            text_byte(e, proved);
            return Ok(Vt::Plain);
        }
        if let Some(record) = name.strip_prefix("address:") {
            let mut address = args.pop().unwrap();
            // Keep raw offsets for existing low-level kernels. A typed
            // address, though, must name exactly the requested record.
            if let Vt::User(t) = self.expr(&mut address, env, None)?
                && self.record_refs.get(t).map(String::as_str) != Some(record)
            {
                return self.err(format!("cannot address record {record} with {t}"));
            }
            *e = address;
            return Ok(Vt::Plain);
        }
        // the parser's marks on record fields of a type: a read gives one, a store must be given one
        if let Some(t) = name.strip_prefix("claim:") {
            let t: &'static str = self.types.get_key_value(t).map(|k| *k.0).unwrap();
            let mut x = args.pop().unwrap();
            self.plain(&mut x, env)?;
            *e = x;
            return Ok(Vt::User(t));
        }
        if let Some(t) = name.strip_prefix("expect:") {
            let t: &'static str = self.types.get_key_value(t).map(|k| *k.0).unwrap();
            let mut x = args.pop().unwrap();
            self.expr(&mut x, env, Some(Ty::User(t)))?;
            *e = x;
            return Ok(Vt::Plain);
        }
        if let Some(method) = name.strip_prefix('.') {
            // `(expr).method(...)`: the method of the receiver's type
            let method = method.to_string();
            let t = self.expr(&mut args[0], env, None)?;
            let Vt::User(t) = t else {
                return self.err(format!(
                    "`.{method}(...)` is a method call, and `{}` is a plain number, which has no methods",
                    crate::print::expr_text(&args[0])
                ));
            };
            let full = format!("{t}.{method}");
            let Some(sig) = self.sigs.get(&full).cloned() else {
                return self.err(format!("{t} has no method {method}"));
            };
            *name = full;
            // the receiver is done; the rest as for any call (lowering one twice would see it half changed)
            if sig.params.len() != args.len() {
                return self.err(format!("{t}.{method} takes {} values", sig.params.len()));
            }
            for (a, p) in args.iter_mut().zip(&sig.params).skip(1) {
                if user(*p).is_some() {
                    self.expr(a, env, Some(*p))?;
                } else {
                    self.plain(a, env)?;
                }
            }
            return Ok(match sig.results.as_slice() {
                [t] => vt(*t),
                _ => Vt::Plain,
            });
        } else if let Some((left, right)) = name.split_once('.') {
            // `Lane.check(x)`, `Lane.unchecked(x)`, `Fixed16.floor(x)`
            if let Some((&t, info)) = self.types.get_key_value(left) {
                match right {
                    "check" | "unchecked" => {
                        if args.len() != 1 {
                            return self.err(format!("{name} takes one value"));
                        }
                        if right == "check" && !info.has_check {
                            return self.err(format!(
                                "{t} has no check, so {t}.check(x) has nothing to test: write {t}.unchecked(x)"
                            ));
                        }
                        let mut x = args.pop().unwrap();
                        self.plain(&mut x, env)?;
                        let shown = crate::print::expr_text(&x);
                        self.note(if right == "check" {
                            self.in_loop(format!(
                                "{t}.check({shown}): a test at run time, as written"
                            ))
                        } else {
                            format!(
                                "{t}.unchecked({shown}): trusted, as written; nothing proves it"
                            )
                        });
                        *e = if right == "check" {
                            Expr::Call(format!("{t}:checked"), vec![x])
                        } else {
                            x
                        };
                        return Ok(Vt::User(t));
                    }
                    _ if self.sigs.contains_key(name.as_str()) => {}
                    _ => return self.err(format!("{t} has no method or const {right}")),
                }
            } else if let Some(t) = env.get(left).copied()
                && user(t).is_none()
            {
                return self.err(format!(
                    "`{name}(...)` is a method call, and `{left}` is a plain {}, which has no methods",
                    t.name()
                ));
            } else if let Some(Ty::User(t)) = env.get(left).copied() {
                // `x.floor(a)` is `Fixed16.floor(x, a)`
                let method = format!("{t}.{right}");
                if !self.sigs.contains_key(&method) {
                    return self.err(format!("{t} has no method {right}"));
                }
                args.insert(0, Expr::Var(left.to_string()));
                *name = method;
            }
        }
        let Expr::Call(name, args) = e else {
            unreachable!()
        };
        let Some(sig) = self.sigs.get(name.as_str()).cloned() else {
            if name == "text" {
                return self.err(
                    "text(address, length) makes a text only where a function's text param is given one",
                );
            }
            // an instruction-like name or an unknown function: the compiler says which
            for a in args.iter_mut() {
                self.plain(a, env)?;
            }
            return Ok(Vt::Plain);
        };
        // a text param takes two values: a text param of this function gives its address and length, and
        // `text(address, length)` gives those
        if sig.params.contains(&Ty::User(crate::parser::TEXT)) {
            let mut out = vec![];
            for a in std::mem::take(args) {
                let at_text = sig.params.get(out.len()) == Some(&Ty::User(crate::parser::TEXT));
                match a {
                    Expr::Var(v)
                        if at_text && env.get(&v) == Some(&Ty::User(crate::parser::TEXT)) =>
                    {
                        out.push(Expr::Var(format!("{v}__len")));
                        out.insert(out.len() - 1, Expr::Var(v));
                    }
                    Expr::Call(t, two) if at_text && t == "text" && two.len() == 2 => {
                        out.extend(two)
                    }
                    _ if at_text => {
                        return self.err(format!(
                            "{name} takes a text there: give a text param, or text(address, length)"
                        ));
                    }
                    a => out.push(a),
                }
            }
            let Expr::Call(_, args) = e else {
                unreachable!()
            };
            *args = out;
        }
        let Expr::Call(_, args) = e else {
            unreachable!()
        };
        if sig.params.len() == args.len() {
            for (a, p) in args.iter_mut().zip(&sig.params) {
                if user(*p).is_some_and(|n| n != crate::parser::TEXT) {
                    self.expr(a, env, Some(*p))?;
                } else {
                    self.plain(a, env)?;
                }
            }
        } else {
            for a in args.iter_mut() {
                self.plain(a, env)?;
            }
        }
        Ok(match sig.results.as_slice() {
            [t] => vt(*t),
            _ => Vt::Plain,
        })
    }

    fn block(&mut self, b: &mut Block, env: &mut HashMap<String, Ty>, want: Option<Ty>) -> R<Vt> {
        Ok(self.arm(b, env, want)?.got)
    }

    /// An explicit target was already checked while lowering each arm. Otherwise any named
    /// type determines the target for *every* value, including the arms written before it.
    fn join_arms(
        &mut self,
        arms: &mut [(&mut Block, ArmValue)],
        env: &HashMap<String, Ty>,
        want: Option<Ty>,
    ) -> R<Vt> {
        if let Some(t) = want {
            return Ok(vt(t));
        }
        let target = arms.iter().find_map(|(_, a)| match a.got {
            Vt::User(n) => Some(Ty::User(n)),
            _ => None,
        });
        let mut all_lit = true;
        for (arm, value) in arms {
            all_lit &= value.got == Vt::Lit;
            if target.is_some()
                && let Some(e) = &mut arm.tail
            {
                self.facts = std::mem::take(&mut value.facts);
                self.fit(e, value.got, target, env)?;
            }
        }
        Ok(target.map_or(if all_lit { Vt::Lit } else { Vt::Plain }, vt))
    }

    fn arm(
        &mut self,
        b: &mut Block,
        env: &mut HashMap<String, Ty>,
        want: Option<Ty>,
    ) -> R<ArmValue> {
        // what is learned inside holds only inside: a branch out of the block skips what comes after it
        let saved = self.facts.clone();
        for s in &mut b.stmts {
            self.stmt(s, env)?;
            // (`(x := e)` inside it; an assignment itself says what it gave)
            let mut changed = assigned_in(&Block {
                stmts: vec![s.clone()],
                tail: None,
            });
            if let Stmt::Assign(n, _) = s {
                changed.remove(n.as_str());
            }
            if let Stmt::Local(l) = s {
                changed.remove(l.name.as_str());
            }
            forget(&mut self.facts, &changed);
            // after `if x > 64 { return 0; }`, x is at most 64
            if let Stmt::Expr(Expr::If {
                label: None,
                cond,
                then,
                els,
                params,
                ..
            }) = s
                && params.is_empty()
            {
                // (only when the branch that goes on leaves what the condition reads as it was)
                let then_exits = exits(then);
                let els_exits = els.as_ref().is_some_and(exits);
                let read = names_read(cond);
                let keeps = |b: &Block| assigned_in(b).is_disjoint(&read);
                if then_exits && !els_exits && els.as_ref().is_none_or(keeps) {
                    self.learn(cond, false, env);
                } else if els_exits && !then_exits && keeps(then) {
                    self.learn(cond, true, env);
                }
            }
        }
        let got = match &mut b.tail {
            // An inferred type may supply from(text). Keep the spelling until join_arms
            // has seen its siblings. Plain strings are packed at the end of lowering.
            Some(t)
                if want.is_none()
                    && matches!(&**t, Expr::Call(n, args) if args.is_empty() && crate::parser::text_bytes(n).is_some()) =>
            {
                Ok(Vt::Lit)
            }
            Some(t) => self.expr(t, env, want),
            None => Ok(Vt::Plain),
        };
        let facts = std::mem::replace(&mut self.facts, saved);
        forget(&mut self.facts, &assigned_in(b));
        Ok(ArmValue { got: got?, facts })
    }

    fn stmt(&mut self, s: &mut Stmt, env: &mut HashMap<String, Ty>) -> R<()> {
        match s {
            Stmt::Expr(e) => {
                self.expr(e, env, None)?;
            }
            Stmt::Assign(n, e) => {
                let t = env
                    .get(n.as_str())
                    .or(self.globals.get(n.as_str()))
                    .copied()
                    .filter(|t| user(*t).is_some());
                match t {
                    Some(t) => {
                        self.expr(e, env, Some(t))?;
                    }
                    None => self.plain(e, env)?,
                }
                self.remember(n, e, env);
            }
            Stmt::Let(names, e) => {
                let t = self.expr(e, env, None)?;
                if let ([n], Vt::User(u)) = (names.as_slice(), t) {
                    env.insert(n.clone(), Ty::User(u));
                }
            }
            Stmt::Local(l) => {
                if let Some(e) = &mut l.init {
                    let want = Some(l.ty).filter(|t| user(*t).is_some());
                    match want {
                        Some(_) => {
                            self.expr(e, env, want)?;
                        }
                        None => self.plain(e, env)?,
                    }
                }
                env.insert(l.name.clone(), l.ty);
                match &l.init {
                    Some(e) => self.remember(&l.name.clone(), &e.clone(), env),
                    None => {
                        self.facts.remove(&l.name);
                    }
                }
            }
            Stmt::While { cond, body, .. } => {
                // A later turn sees what the body assigned, so that is forgotten; the condition holds at the start
                // of each turn. A counter the body only adds to (`i = i + 1`) keeps the lower bound it had before
                // the loop, as long as no addition can overflow: the body is walked taking that, and walked again
                // without the counters for which an addition could.
                let before = self.facts.clone();
                let original = body.clone();
                let mut changed = assigned_in(body);
                changed.extend(assigned_in_expr(cond));
                let mut counters = vec![];
                for n in &changed {
                    if let (Some(f), Some(up)) = (before.get(n), counter(body, cond, n)) {
                        counters.push((n.clone(), if up { f.0 } else { f.1 }, up));
                    }
                }
                if !self.optimizing {
                    self.passes(cond, body, env);
                }
                let noted = (
                    self.notes.len(),
                    self.never_fail.len(),
                    self.accesses.len(),
                    self.passes.len(),
                    self.rewrites,
                );
                loop {
                    // (a walk that is tried again says what it found again)
                    self.notes.truncate(noted.0);
                    self.never_fail.truncate(noted.1);
                    self.accesses.truncate(noted.2);
                    self.passes.truncate(noted.3);
                    self.rewrites = noted.4;
                    *body = original.clone();
                    self.facts = before.clone();
                    forget(&mut self.facts, &changed);
                    let outer = (self.assume.len(), std::mem::take(&mut self.broken));
                    for (n, bound, up) in &counters {
                        let w = env
                            .get(n)
                            .and_then(|t| Width::of(*t))
                            .expect("a counter has a width");
                        let r = w.range();
                        self.facts
                            .insert(n.clone(), if *up { (*bound, r.1) } else { (r.0, *bound) });
                        self.assume.push((n.clone(), *bound, *up));
                    }
                    let mut c = cond.clone();
                    self.plain(&mut c, env)?;
                    let saved = self.facts.clone();
                    self.decided(&mut c, env, true);
                    self.learn(&c, true, env);
                    self.loops.push(format!("while {}", short(&c)));
                    let walked = self.block(body, env, None);
                    self.loops.pop();
                    walked?;
                    self.facts = saved;
                    let broken = std::mem::replace(&mut self.broken, outer.1);
                    self.assume.truncate(outer.0);
                    if counters.iter().any(|c| broken.contains(&c.0)) {
                        counters.retain(|c| !broken.contains(&c.0));
                        continue;
                    }
                    *cond = c;
                    break;
                }
                self.facts = before;
                forget(&mut self.facts, &changed);
            }
            Stmt::Return(Some(e)) => {
                let want = self
                    .sigs
                    .get(&self.func)
                    .and_then(|s| match s.results.as_slice() {
                        [t] => Some(*t),
                        _ => None,
                    })
                    .filter(|t| user(*t).is_some());
                match want {
                    Some(_) => {
                        self.expr(e, env, want)?;
                    }
                    None => self.plain(e, env)?,
                }
            }
            Stmt::Br(l, Some(e)) if l == "fn" && self.result.is_some() => {
                // `br 'fn v` returns v
                self.expr(e, env, self.result)?;
            }
            Stmt::Br(_, Some(e)) | Stmt::BrIf(_, e) => self.plain(e, env)?,
            Stmt::BrTable(_, _, v, e) => {
                if let Some(v) = v {
                    self.plain(v, env)?;
                }
                self.plain(e, env)?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Checks a function written outside any type, against the rules in the module comment.
    /// A function whose result is of a type, or has a range, leaves by `return`, its last expression, or
    /// `br 'fn v`, each of which is checked; the other ways to leave with a value are refused rather than trusted.
    fn leaves_typed(&self, body: &Block, t: Ty, results: &[Ty]) -> R<()> {
        let name = match t {
            Ty::User(n) => n,
            _ => unreachable!(),
        };
        let mut bad = None;
        crate::comptime::each_node(body, &mut |node| {
            let why = match node {
                crate::comptime::Node::Expr(Expr::BrIf { label, .. }) if label == "fn" => Some(
                    "`br_if 'fn v if c` leaves it with v unchecked: write `if c { return v; }`",
                ),
                crate::comptime::Node::Stmt(Stmt::BrTable(ls, d, Some(_), _))
                    if d == "fn" || ls.iter().any(|l| l == "fn") =>
                {
                    Some(
                        "a `br_table` to 'fn leaves it with a value unchecked: branch to a block, then return",
                    )
                }
                crate::comptime::Node::Expr(Expr::Op { name, imms, .. })
                    if name.starts_with("return_call") =>
                {
                    // (a tail call to a function that gives the same is fine: that function's result was checked)
                    let same = name == "return_call"
                        && imms.iter().any(|i| matches!(i, Imm::Word(w) if self.sigs.get(w).is_some_and(|s| s.results == results)));
                    (!same).then_some(
                        "a tail call leaves it with what the callee gives, unchecked: call it, then return the value",
                    )
                }
                _ => None,
            };
            if bad.is_none() {
                bad = why;
            }
        });
        match bad {
            Some(why) => self.err(format!("its result is a {name}: {why}")),
            None => Ok(()),
        }
    }

    fn func(&mut self, f: &mut Func, entry: Option<&HashMap<String, Span>>) -> R<()> {
        self.func = f.name.clone();
        self.facts = entry.cloned().unwrap_or_default();
        let mut env: HashMap<String, Ty> = HashMap::new();
        for p in &f.params {
            env.insert(p.name.clone(), p.ty);
        }
        for l in &mut f.locals {
            if let Some(e) = &mut l.init {
                let want = Some(l.ty).filter(|t| user(*t).is_some());
                match want {
                    Some(_) => {
                        self.expr(e, &mut env, want)?;
                    }
                    None => self.plain(e, &mut env)?,
                }
            }
            env.insert(l.name.clone(), l.ty);
            // a local with no value given starts at 0
            let init = l.init.clone().unwrap_or(Expr::Lit(LitVal::Int(0), None));
            self.remember(&l.name, &init, &env);
        }
        let want = match f.results.as_slice() {
            [t] => Some(*t).filter(|t| user(*t).is_some()),
            _ => None,
        };
        if let Some(t) = want {
            self.leaves_typed(&f.body, t, &f.results)?;
        }
        self.result = want;
        let got = self.block(&mut f.body, &mut env, want);
        self.result = None;
        let got = got?;
        if want.is_none()
            && let Vt::User(n) = got
            && f.body.tail.is_some()
        {
            return self.err(format!(
                "the function gives a {n}, but returns a plain number: write `(...) as {}`",
                self.info(n).stored.name()
            ));
        }
        self.func.clear();
        Ok(())
    }
}

/// Every type defined in source replaced by its stored type.
fn erase_ty(t: &mut Ty, types: &HashMap<&'static str, Info>) {
    if let Ty::User(n) = t {
        *t = types[n].stored;
    }
}

fn erase_block(b: &mut Block, types: &HashMap<&'static str, Info>) {
    for s in &mut b.stmts {
        match s {
            Stmt::Local(l) => {
                erase_ty(&mut l.ty, types);
                if let Some(e) = &mut l.init {
                    erase_expr(e, types);
                }
            }
            Stmt::Expr(e)
            | Stmt::Assign(_, e)
            | Stmt::Let(_, e)
            | Stmt::BrIf(_, e)
            | Stmt::Return(Some(e)) => erase_expr(e, types),
            Stmt::Br(_, Some(e)) => erase_expr(e, types),
            Stmt::BrTable(_, _, v, e) => {
                if let Some(v) = v {
                    erase_expr(v, types);
                }
                erase_expr(e, types);
            }
            Stmt::While { cond, body, .. } => {
                erase_expr(cond, types);
                erase_block(body, types);
            }
            _ => {}
        }
    }
    if let Some(t) = &mut b.tail {
        erase_expr(t, types);
    }
}

fn erase_expr(e: &mut Expr, types: &HashMap<&'static str, Info>) {
    match e {
        Expr::Lit(_, Some(t)) => erase_ty(t, types),
        Expr::Lit(..) | Expr::Var(_) => {}
        Expr::Unary(_, x) | Expr::Tee(_, x) => erase_expr(x, types),
        Expr::Cast(x, t) => {
            erase_ty(t, types);
            erase_expr(x, types);
        }
        Expr::Binary(_, a, b) => {
            erase_expr(a, types);
            erase_expr(b, types);
        }
        Expr::Call(_, args) | Expr::Op { args, .. } | Expr::Tuple(args) => {
            args.iter_mut().for_each(|a| erase_expr(a, types))
        }
        Expr::If {
            params,
            cond,
            results,
            then,
            els,
            ..
        } => {
            for p in params.iter_mut() {
                erase_ty(&mut p.ty, types);
                erase_expr(&mut p.init, types);
            }
            if let Some(rs) = results {
                rs.iter_mut().for_each(|t| erase_ty(t, types));
            }
            erase_expr(cond, types);
            erase_block(then, types);
            if let Some(b) = els {
                erase_block(b, types);
            }
        }
        Expr::Block {
            params,
            results,
            body,
            ..
        }
        | Expr::Loop {
            params,
            results,
            body,
            ..
        } => {
            for p in params.iter_mut() {
                erase_ty(&mut p.ty, types);
                erase_expr(&mut p.init, types);
            }
            results.iter_mut().for_each(|t| erase_ty(t, types));
            erase_block(body, types);
        }
        Expr::BrIf { value, cond, .. } => {
            erase_expr(value, types);
            erase_expr(cond, types);
        }
        Expr::BrOn { value, .. } => erase_expr(value, types),
    }
}

fn erase_func(f: &mut Func, types: &HashMap<&'static str, Info>) {
    f.params.iter_mut().for_each(|p| erase_ty(&mut p.ty, types));
    f.results.iter_mut().for_each(|t| erase_ty(t, types));
    for l in &mut f.locals {
        erase_ty(&mut l.ty, types);
        if let Some(e) = &mut l.init {
            erase_expr(e, types);
        }
    }
    erase_block(&mut f.body, types);
}

/// Checks every use of a type defined in source and replaces each type by its stored type (see the module
/// comment). Afterwards the module has no `Ty::User` and no `Item::UserType`; the members are functions named
/// `T:check`, `T:from`, `T:op+`, `T:checked` and `T.method`, for `inline_members` to put in place once consts are
/// worked out.
pub fn lower(m: &mut Module) -> R<HashSet<String>> {
    lower_module(m, false).map(|r| r.0)
}

/// Like `lower`, and says what it proved and what it left a test for, one line each, for the report: each value
/// given a type with no test, each byte read with or without its length test, each match, and each check added
/// where a function starts. It also lists each if or while test that what is known there decides.
pub fn lower_noting(m: &mut Module) -> R<(HashSet<String>, Notes)> {
    lower_module(m, true)
}

pub(crate) fn lower_module(m: &mut Module, reporting: bool) -> R<(HashSet<String>, Notes)> {
    let typed = |f: &Func| {
        f.params
            .iter()
            .map(|p| p.ty)
            .chain(f.results.iter().copied())
            .any(|t| user(t).is_some() || t == Ty::Bool)
    };
    // Ordinary integer code also has useful loop bounds and memory spans.
    if !reporting
        && !m.items.iter().any(|i| match i {
            Item::UserType(_) => true,
            Item::Func(f) => typed(f),
            // (refused below: an import gives plain wasm values)
            Item::Import(i) => i
                .params
                .iter()
                .map(|p| p.ty)
                .chain(i.results.iter().copied())
                .any(|t| user(t).is_some() || t == Ty::Bool),

            _ => false,
        })
    {
        return Ok((
            HashSet::new(),
            Notes {
                entry: EntryRanges::new(),
                proofs: vec![],
                never_fail: vec![],
                accesses: vec![],
                ranges: HashMap::new(),
                passes: vec![],
            },
        ));
    }
    // A param of a type, or with a range, is a promise every caller is held to. A caller the compiler cannot see
    // (the host, a call_indirect) is not, so such a function tests those params when it starts (see `guard`).
    let outside = reached_from_outside(m);
    let mut entry = EntryRanges::new();
    let mut l = Lower::new(m, false);
    // The members become functions where the type was declared, so consts after it can call them.
    let mut items: Vec<Item> = vec![];
    let mut op_count = 0;
    for item in std::mem::take(&mut m.items) {
        let Item::UserType(t) = item else {
            items.push(item);
            continue;
        };
        let name: &'static str = Box::leak(t.name.clone().into_boxed_str());
        if let Some(record) = t.record {
            l.record_refs.insert(t.name.clone(), record);
        }
        let mut info = Info {
            stored: t.stored,
            has_check: false,
            froms: vec![],
            ops_stored: HashSet::new(),
            ops: vec![],
            text_from: None,
            range: None,
            range_whole: false,
            check_ty: t.stored,
        };
        let mut funcs: Vec<Func> = vec![];
        let mut consts: Vec<Const> = vec![];
        for member in t.members {
            match member {
                Member::Check(f) => {
                    if f.params.len() != 1 || f.results != [Ty::Bool] {
                        return Err(format!(
                            "{name}'s check takes one value and gives a bool: check({} v) : bool {{ ... }}",
                            t.stored.name()
                        ));
                    }
                    if info.has_check {
                        return Err(format!("{name} has two checks"));
                    }
                    info.has_check = true;
                    info.check_ty = f.params[0].ty;
                    let (range, whole) = check_range(&f);
                    info.range = range;
                    info.range_whole = whole;
                    // `T.check(x)`: the value, after a test that traps when the check fails
                    funcs.push(Func {
                        export: None,
                        name: format!("{name}:checked"),
                        ty: None,
                        params: vec![Param {
                            ty: t.stored,
                            name: "value".into(),
                        }],
                        results: vec![t.stored],
                        locals: vec![],
                        body: Block {
                            stmts: vec![Stmt::Expr(Expr::If {
                                label: None,
                                params: vec![],
                                cond: Box::new(Expr::Unary(
                                    UnOp::Not,
                                    Box::new(Expr::Call(
                                        format!("{name}:check"),
                                        vec![Expr::Var("value".into())],
                                    )),
                                )),
                                results: None,
                                ty: None,
                                then: Block {
                                    stmts: vec![Stmt::Unreachable],
                                    tail: None,
                                },
                                els: None,
                            })],
                            tail: Some(Box::new(Expr::Var("value".into()))),
                        },
                    });
                    funcs.insert(funcs.len() - 1, f);
                }
                Member::From(f) if f.name.ends_with(":fromtext") => {
                    if f.results.len() != 1 {
                        return Err(format!(
                            "{name}'s from(text s) gives the stored value: from(text s) : {} {{ ... }}",
                            t.stored.name()
                        ));
                    }
                    if info.text_from.is_some() {
                        return Err(format!("{name} has two from(text ...)"));
                    }
                    info.text_from = Some(f.name.clone());
                    funcs.push(f);
                }
                Member::From(mut f) => {
                    if f.params.len() != 1 || f.results.len() != 1 {
                        return Err(format!(
                            "{name}'s from takes one literal value and gives the stored value: from(double d) : {} {{ ... }}",
                            t.stored.name()
                        ));
                    }
                    let k = info.froms.len();
                    f.name = format!("{name}:from{k}");
                    info.froms.push((f.params[0].ty, f.name.clone()));
                    funcs.push(f);
                }
                Member::OpStored(sym) => {
                    info.ops_stored.insert(sym);
                }
                Member::Op(sym, mut f) => {
                    if f.params.is_empty() || f.params.len() > 2 || f.results.len() != 1 {
                        return Err(format!(
                            "{name}'s op {sym} takes one or two values and gives one"
                        ));
                    }
                    f.name = format!("{name}:op{sym}#{op_count}");
                    op_count += 1;
                    info.ops.push((sym, f.name.clone()));
                    funcs.push(f);
                }
                Member::Method(f) => funcs.push(f),
                Member::Const(c) => consts.push(c),
            }
        }
        for f in &funcs {
            l.sigs.insert(
                f.name.clone(),
                Sig {
                    params: f.params.iter().map(|p| p.ty).collect(),
                    results: f.results.clone(),
                },
            );
        }
        l.types.insert(name, info);
        // inside its members a type is its stored value: they are how the type is made
        // check and from first (a const's value goes through them while compiling), then the consts, then the
        // operators and methods, which may use a const: each must come before its uses
        let (making, using): (Vec<Func>, Vec<Func>) = funcs
            .into_iter()
            .partition(|f| f.name.contains(":check") || f.name.contains(":from"));
        items.extend(making.into_iter().map(Item::Func));
        for c in consts {
            items.push(Item::Const(c));
        }
        items.extend(using.into_iter().map(Item::Func));
    }
    // (the signatures so far are the members': the functions written outside types come next)
    let members: HashSet<String> = l.sigs.keys().cloned().collect();
    // A text's address: a plain number with nothing to check
    l.types.insert(
        crate::parser::TEXT,
        Info {
            stored: Ty::Int,
            has_check: false,
            froms: vec![],
            ops_stored: HashSet::new(),
            ops: vec![],
            text_from: None,
            range: None,
            range_whole: false,
            check_ty: Ty::Int,
        },
    );
    // Numbers with a range, `int(0 to 6)`: a type whose check is exactly that range, and nothing else.
    for item in &items {
        if let Item::Func(f) = item {
            for t in f
                .params
                .iter()
                .map(|p| p.ty)
                .chain(f.results.iter().copied())
            {
                if let Ty::User(n) = t
                    && let Some((base, r)) = ranged(n)
                {
                    l.types.entry(n).or_insert(Info {
                        stored: base,
                        has_check: true,
                        froms: vec![],
                        ops_stored: HashSet::new(),
                        ops: vec![],
                        text_from: None,
                        range: Some(r),
                        range_whole: true,
                        check_ty: base,
                    });
                }
            }
        }
    }
    // Signatures and the types of consts and globals, as written.
    let global_exports: HashSet<_> = items
        .iter()
        .filter_map(|item| match item {
            Item::Export(x) if x.kind == ExportKind::Global => Some(x.target.as_str()),
            _ => None,
        })
        .collect();
    let mut bool_imports = HashSet::new();
    for item in &items {
        match item {
            Item::Func(f) if !l.sigs.contains_key(&f.name) => {
                l.sigs.insert(
                    f.name.clone(),
                    Sig {
                        params: f.params.iter().map(|p| p.ty).collect(),
                        results: f.results.clone(),
                    },
                );
            }
            Item::Import(i) => {
                if i.results == [Ty::Bool] {
                    bool_imports.insert(i.name.clone());
                }
                if !l.sigs.contains_key(&i.name) {
                    l.sigs.insert(
                        i.name.clone(),
                        Sig {
                            params: i.params.iter().map(|p| p.ty).collect(),
                            results: i.results.clone(),
                        },
                    );
                }
                if i.params
                    .iter()
                    .map(|p| p.ty)
                    .chain(i.results.iter().copied())
                    .any(|t| user(t).is_some_and(|n| n != crate::parser::TEXT))
                {
                    let ranges = i
                        .params
                        .iter()
                        .map(|p| p.ty)
                        .chain(i.results.iter().copied())
                        .any(|t| matches!(t, Ty::User(n) if ranged(n).is_some()));
                    return Err(if ranges {
                        format!(
                            "import {}: the host can give any number, so an import's params and result have no range",
                            i.name
                        )
                    } else {
                        format!(
                            "import {}: an import takes and gives plain wasm values, not types defined here",
                            i.name
                        )
                    });
                }
            }
            Item::Global(g) => {
                // A host can supply an arbitrary import or overwrite a mutable
                // export without running the type's check.
                if user(g.ty).is_some()
                    && (g.import.is_some()
                        || (g.mutable
                            && (g.export.is_some() || global_exports.contains(g.name.as_str()))))
                {
                    return Err(format!(
                        "global {}: imported globals and mutable exports require a plain wasm type",
                        g.name
                    ));
                }
                l.globals.insert(g.name.clone(), g.ty);
            }
            Item::Const(c) => {
                if let Some(w) = Width::of(c.ty).filter(|_| matches!(c.ty, Ty::Int | Ty::Long))
                    && let Some(v) = fold(&c.value, &l.values)
                    && w.fit((v, v)).is_some()
                {
                    l.values.insert(c.name.clone(), v);
                }
                l.consts.insert(
                    c.name.clone(),
                    match c.ty {
                        Ty::User(n) => Vt::User(n),
                        _ => Vt::Lit,
                    },
                );
            }
            _ => {}
        }
    }
    // Check each item in order, putting the consts made for its literals just before it.
    let mut out: Vec<Item> = vec![];
    for mut item in items {
        // Make the conversion visible to range checking, including in `read() as int`.
        if !bool_imports.is_empty() {
            crate::comptime::each_item_expr_mut(&mut item, &mut |e| {
                if let Expr::Call(n, _) = e
                    && bool_imports.contains(n)
                {
                    let call = std::mem::replace(e, Expr::Lit(LitVal::Int(0), None));
                    *e = canonical_bool(call);
                }
            });
        }
        match &mut item {
            Item::Func(f) if !members.contains(&f.name) => {
                l.func(f, None)?;
                // Only closed, checked numeric signatures are assumptions at
                // entry. External functions must execute their guards first.
                if !outside.contains_key(&f.name) {
                    for p in &f.params {
                        if let Ty::User(n) = p.ty
                            && let Some((_, span)) = ranged(n)
                        {
                            entry
                                .entry(f.name.clone())
                                .or_default()
                                .insert(p.name.clone(), span);
                        }
                    }
                }
                if outside.contains_key(&f.name) {
                    let checked: Vec<String> = f
                        .params
                        .iter()
                        .filter_map(|p| match p.ty {
                            Ty::User(t)
                                if ranged(t).is_some()
                                    || l.types.get(t).is_some_and(|i| i.has_check) =>
                            {
                                Some(format!("{} ({t})", p.name))
                            }
                            _ => None,
                        })
                        .collect();
                    if !checked.is_empty() {
                        l.notes.push(format!(
                            "fn {}: checks {} when it starts, a test that traps (it can be called from outside, \
                             where callers are not checked)",
                            f.name,
                            checked.join(", ")
                        ));
                    }
                    guard(f, &l.types);
                }
            }
            Item::Func(f) => {
                // a member's body works on stored values: it is how the type is made; only its calls that take
                // a text are written out, as in other functions
                let texts: HashSet<String> = f
                    .params
                    .iter()
                    .filter(|p| p.ty == Ty::User(crate::parser::TEXT))
                    .map(|p| p.name.clone())
                    .collect();
                let sigs = &l.sigs;
                let mut bad = None;
                crate::comptime::each_item_expr_mut(&mut item, &mut |e| {
                    if let Expr::Call(name, args) = e
                        && let Some(sig) = sigs.get(name.as_str())
                        && sig.params.contains(&Ty::User(crate::parser::TEXT))
                        && args.len() < sig.params.len()
                    {
                        let mut out = vec![];
                        for a in std::mem::take(args) {
                            let at_text =
                                sig.params.get(out.len()) == Some(&Ty::User(crate::parser::TEXT));
                            match a {
                                Expr::Var(v) if at_text && texts.contains(&v) => {
                                    out.push(Expr::Var(v.clone()));
                                    out.push(Expr::Var(format!("{v}__len")));
                                }
                                Expr::Call(t, two) if at_text && t == "text" && two.len() == 2 => {
                                    out.extend(two)
                                }
                                _ if at_text => {
                                    bad = Some(format!(
                                        "{name} takes a text there: give a text param, or text(address, length)"
                                    ))
                                }
                                a => out.push(a),
                            }
                        }
                        *args = out;
                    }
                });
                if let Some(m) = bad {
                    return Err(m);
                }
            }
            Item::Build(b) => {
                // code run while compiling follows the same rules
                l.func = "build".into();
                let mut env = HashMap::new();
                l.block(b, &mut env, None)?;
                l.func.clear();
            }
            Item::Global(g) => {
                if let Some(e) = &mut g.init {
                    let mut env = HashMap::new();
                    l.func.clear();
                    if user(g.ty).is_some() {
                        l.expr(e, &mut env, Some(g.ty))
                            .map_err(|err| format!("global {}: {err}", g.name))?;
                    } else {
                        l.plain(e, &mut env)?;
                    }
                }
            }
            Item::Const(c) => {
                if let Ty::User(n) = c.ty {
                    // `const Lane L = 70;`: made like a literal used as a Lane
                    let mut v = c.value.clone();
                    l.func.clear();
                    let mut env = HashMap::new();
                    let got = l.expr(&mut v, &mut env, None)?;
                    match got {
                        Vt::User(u) if u == n => c.value = v,
                        Vt::Lit => {
                            let info = l.info(n);
                            let float = is_float_lit(&v);
                            if let Some((_, f)) =
                                info.froms.iter().find(|(p, _)| p.is_float() == float)
                            {
                                v = Expr::Call(f.clone(), vec![v]);
                            }
                            if info.has_check {
                                c.check = Some((
                                    Expr::Call(
                                        format!("{n}:check"),
                                        vec![Expr::Var(c.name.clone())],
                                    ),
                                    format!(
                                        "const {}: the value is not a {n}: its check is false",
                                        c.name
                                    ),
                                ));
                            }
                            c.value = v;
                        }
                        _ => {
                            return Err(format!(
                                "const {}: its value is not a {n} (a literal, a const, or a {n})",
                                c.name
                            ));
                        }
                    }
                    c.ty = l.info(n).stored;
                } else {
                    let mut env = HashMap::new();
                    l.func.clear();
                    l.plain(&mut c.value, &mut env)?;
                }
            }
            _ => {}
        }
        out.append(&mut l.made);
        out.push(item);
    }
    for item in &mut out {
        match item {
            Item::Func(f) => {
                erase_func(f, &l.types);
                // (`s.byte(i)` in a member, which the checks above do not walk: always with its test)
                crate::comptime::each_item_expr_mut(item, &mut |e| text_byte(e, false));
            }
            Item::Import(i) => i
                .params
                .iter_mut()
                .for_each(|p| erase_ty(&mut p.ty, &l.types)),
            Item::Global(g) => {
                erase_ty(&mut g.ty, &l.types);
                if let Some(e) = &mut g.init {
                    erase_expr(e, &l.types);
                }
            }
            Item::Build(b) => erase_block(b, &l.types),
            _ => {}
        }
    }
    // Strings the checks above did not reach (in members, plain consts and the like) are numbers, as always.
    let mut bad = None;
    for item in &mut out {
        crate::comptime::each_item_expr_mut(item, &mut |e| {
            if let Expr::Call(n, args) = e
                && args.is_empty()
                && let Some(bytes) = crate::parser::text_bytes(n)
            {
                match text_number(&bytes) {
                    Ok(x) => *e = x,
                    Err(m) => bad = bad.take().or(Some(m)),
                }
            }
        });
    }
    if let Some(m) = bad {
        return Err(m);
    }
    m.items = out;
    let mut members = members;
    members.extend(l.tries);
    Ok((
        members,
        Notes {
            entry,
            proofs: l.notes,
            never_fail: l.never_fail,
            accesses: l.accesses,
            ranges: l
                .types
                .iter()
                .filter_map(|(n, i)| Some((n.to_string(), i.range?)))
                .collect(),
            passes: l.passes,
        },
    ))
}

#[derive(Default, Clone, Copy)]
pub(crate) struct Rewrites {
    pub tests: usize,
    pub offsets: usize,
}

/// Run the same flow analysis again after constants and inlined arguments
/// have become visible. Only the optimized tree is changed. Entry guards
/// are still present, so their facts apply only after the guard succeeds.
pub(crate) fn optimize_ranges(m: &mut Module, entry: &EntryRanges) -> Rewrites {
    use crate::comptime::{Node, each_expr_node, each_node};
    let mut lower = Lower::new(m, true);
    for item in &mut m.items {
        let Item::Func(f) = item else { continue };
        // Keep stack operands and assignments inside expressions intact.
        // A string-keyed environment also cannot represent shadowed locals.
        let mut names = HashSet::new();
        let mut skip = f
            .params
            .iter()
            .map(|p| &p.name)
            .chain(f.locals.iter().map(|l| &l.name))
            .any(|n| !names.insert(n.clone()));
        let mut candidate = false;
        let mut check = |node: Node| match node {
            Node::Expr(Expr::Tee(..)) | Node::Stmt(Stmt::Let(..)) => skip = true,
            Node::Stmt(Stmt::Local(l)) => skip |= !names.insert(l.name.clone()),
            Node::Expr(
                Expr::Block { params, .. } | Expr::Loop { params, .. } | Expr::If { params, .. },
            ) if !params.is_empty() => skip = true,
            Node::Expr(Expr::If { .. }) | Node::Stmt(Stmt::While { .. }) => candidate = true,
            Node::Expr(Expr::Op { name, .. })
                if name.contains(".load") || name.contains(".store") =>
            {
                candidate = true
            }
            _ => {}
        };
        for e in f.locals.iter().filter_map(|l| l.init.as_ref()) {
            each_expr_node(e, &mut check);
        }
        each_node(&f.body, &mut check);
        if candidate && !skip {
            let initial = entry.get(&f.name);
            lower
                .func(f, initial)
                .expect("validated function with user types erased");
        }
    }
    lower.rewrites
}

pub(crate) type EntryRanges = HashMap<String, HashMap<String, Span>>;

/// What `lower_noting` says for the report.
pub struct Notes {
    pub(crate) entry: EntryRanges,
    /// what was proved, and each test the types kept
    pub proofs: Vec<String>,
    /// tests written in the source that always come out the same way, so they (or part of them) can go
    pub never_fail: Vec<String>,
    /// each read and write of memory at run time (see `crate::reach`)
    pub accesses: Vec<Access>,
    /// each type defined in source that has a range: its range
    pub ranges: HashMap<String, Span>,
    /// loops whose most number of passes the facts give
    pub passes: Vec<String>,
}

/// Puts every member call in place (operators, methods, `T.check`, and any member a member calls) and removes
/// the member functions, which by now have no other use: consts that called `check` and `from` are worked out.
/// A member that cannot be inlined (it calls itself, keeps values on the stack, or gives several values) is an
/// error, since members are always inlined.
pub fn inline_members(m: &mut Module, names: &HashSet<String>) -> R<()> {
    if names.is_empty() {
        return Ok(());
    }
    crate::opt::inline_only(m, names)?;
    m.items
        .retain(|i| !matches!(i, Item::Func(f) if names.contains(&f.name)));
    Ok(())
}

// ---------------------------------------------------------------------------
// Proving a plain number is a value of a type
//
// `Lane l = x & 63;` needs no `Lane.check`: x & 63 is always 0 to 63, and every one of those passes Lane's check.
// Each number gets a range it must be in (a span): from literals, masks, %, shifts, byte loads, what a local was
// last given, and the if-guards and early returns around it. When every value in the span passes the check, the
// number is taken as it is, with no test when it runs.
//
// A check made of comparisons with literals (`v >= 0 && v <= 64`, as Range, Enum and Bits write) says its range
// outright. Any other check is tried on every value of the span while compiling, up to TRY_LIMIT of them.

/// The values a number can have, both ends included.
pub type Span = (i128, i128);

/// The most values a check is tried on while compiling.
const TRY_LIMIT: i128 = 1 << 16;

/// How wide a number is and whether it is signed: what its span must stay within (beyond that it wraps, and the
/// span says nothing).
#[derive(Clone, Copy)]
struct Width {
    bits: u32,
    signed: bool,
}

impl Width {
    fn of(t: Ty) -> Option<Width> {
        Some(match t {
            Ty::Bool | Ty::Int => Width {
                bits: 32,
                signed: true,
            },
            Ty::UInt => Width {
                bits: 32,
                signed: false,
            },
            Ty::Long => Width {
                bits: 64,
                signed: true,
            },
            Ty::ULong => Width {
                bits: 64,
                signed: false,
            },
            _ => return None,
        })
    }

    fn range(self) -> Span {
        if self.signed {
            (-(1i128 << (self.bits - 1)), (1i128 << (self.bits - 1)) - 1)
        } else {
            (0, (1i128 << self.bits) - 1)
        }
    }

    /// `s`, if it stays within this width.
    fn fit(self, s: Span) -> Option<Span> {
        let r = self.range();
        (s.0 >= r.0 && s.1 <= r.1).then_some(s)
    }
}

fn meet(a: Span, b: Span) -> Span {
    (a.0.max(b.0), a.1.min(b.1))
}

/// "a Weekday", "an int(0 to 6)".
fn a_or_an(t: &str) -> String {
    match t.chars().next() {
        Some(c) if "aeiouAEIOU".contains(c) => format!("an {t}"),
        _ => format!("a {t}"),
    }
}

/// `if x < 0 || x > 6 { return ...; }`: the test that leaves a local `text` (now `span`) inside `r`, as a hint.
fn guard_hint(text: &str, span: Span, r: Span) -> Option<String> {
    let local = text
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !local {
        return None;
    }
    let mut sides = vec![];
    if span.0 < r.0 {
        sides.push(format!("{text} < {}", r.0));
    }
    if span.1 > r.1 {
        sides.push(format!("{text} > {}", r.1));
    }
    Some(format!(
        "`if {} {{ return ...; }}` above it",
        sides.join(" || ")
    ))
}

fn show_span(s: Span) -> String {
    if s.0 == s.1 {
        format!("{}", s.0)
    } else {
        format!("from {} to {}", s.0, s.1)
    }
}

/// A const's value worked out from numbers and the consts above it, with `+`, `-`, `*`, `&`, `|`, `^` and `-x`:
/// these agree with wasm's wrapping arithmetic on the low 32 (or 64) bits, so when the whole result fits the
/// const's type it is the value comptime gives (the caller checks that). Layout regions are written this way.
fn fold(e: &Expr, values: &HashMap<String, i128>) -> Option<i128> {
    Some(match e {
        Expr::Lit(LitVal::Int(v), _) => *v,
        Expr::Var(n) => *values.get(n)?,
        Expr::Unary(UnOp::Neg, x) => fold(x, values)?.checked_neg()?,
        Expr::Binary(op, a, b) => {
            let (x, y) = (fold(a, values)?, fold(b, values)?);
            // (kept far from i128's ends, so nothing here overflows)
            if x.abs() > 1 << 64 || y.abs() > 1 << 64 {
                return None;
            }
            match op {
                BinOp::Add => x + y,
                BinOp::Sub => x - y,
                BinOp::Mul => x * y,
                BinOp::And => x & y,
                BinOp::Or => x | y,
                BinOp::Xor => x ^ y,
                _ => return None,
            }
        }
        _ => return None,
    })
}

/// A read or write of memory at run time (see `Lower::access`).
#[derive(Clone, Debug)]
pub struct Access {
    pub func: String,
    /// None denotes the default (first) memory.
    pub memory: Option<String>,
    /// the address, with any `offset=` added in
    pub addr: Expr,
    /// the first and last byte it can touch, when that is known
    pub span: Option<Span>,
    /// the instruction, as text
    pub what: String,
}

enum Len<'a> {
    Bytes(i128),
    Expr(&'a Expr),
}

/// Visit each memory operand, including both sides of a copy. Natural alignment in the
/// opcode table gives the actual width, independent of the instruction's alignment hint.
fn access_of(
    name: &str,
    keys: &[(String, Imm)],
    args: &[Expr],
    mut visit: impl FnMut(Option<String>, Expr, Len<'_>),
) {
    let Some(row) = crate::instr::row(name).filter(|r| r.mem) else {
        return;
    };
    let memory = |key: &str| {
        keys.iter().find_map(|(k, v)| match v {
            Imm::Word(m) if k == key => Some(m.clone()),
            _ => None,
        })
    };
    match (name, args) {
        ("memory.copy", [dst, src, len]) => {
            visit(memory("dst_mem"), dst.clone(), Len::Expr(len));
            visit(memory("src_mem"), src.clone(), Len::Expr(len));
            return;
        }
        ("memory.fill" | "memory.init", [dst, _, len]) | ("memory.discard", [dst, len]) => {
            visit(memory("mem"), dst.clone(), Len::Expr(len));
            return;
        }
        ("memory.size" | "memory.grow", _) => return,
        _ => {}
    }
    let Some(first) = args.first().cloned() else {
        return;
    };
    let addr = match keys.iter().find(|k| k.0 == "offset").map(|k| &k.1) {
        None | Some(Imm::Num(0)) => first,
        Some(Imm::Num(n)) => Expr::Binary(
            BinOp::Add,
            Box::new(first),
            Box::new(Expr::Lit(LitVal::Int(*n), None)),
        ),
        Some(Imm::Word(w)) => {
            Expr::Binary(BinOp::Add, Box::new(first), Box::new(Expr::Var(w.clone())))
        }
    };
    visit(memory("mem"), addr, Len::Bytes(1i128 << row.align));
}

/// An expression as one line of text for the report, cut short when long.
fn short(e: &Expr) -> String {
    let t = crate::print::expr_text(e)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if t.chars().count() > 70 {
        format!("{}...", t.chars().take(67).collect::<String>())
    } else {
        t
    }
}

/// The parts a condition joins with `&&`, `||` and `!`.
fn logic_parts<'a>(e: &'a Expr, out: &mut Vec<&'a Expr>) {
    match e {
        Expr::Unary(UnOp::Not, x) => logic_parts(x, out),
        Expr::Binary(BinOp::AndAlso | BinOp::OrElse, a, b) => {
            logic_parts(a, out);
            logic_parts(b, out);
        }
        _ => out.push(e),
    }
}

/// How `x op y` comes out for every x in one span and y in the other; None when it can go either way.
fn cmp_spans(op: BinOp, x: Span, y: Span) -> Option<bool> {
    let lt = |x: Span, y: Span| {
        if x.1 < y.0 {
            Some(true)
        } else if x.0 >= y.1 {
            Some(false)
        } else {
            None
        }
    };
    let le = |x: Span, y: Span| {
        if x.1 <= y.0 {
            Some(true)
        } else if x.0 > y.1 {
            Some(false)
        } else {
            None
        }
    };
    let eq = || {
        if x.0 == x.1 && y.0 == y.1 && x.0 == y.0 {
            Some(true)
        } else if x.1 < y.0 || y.1 < x.0 {
            Some(false)
        } else {
            None
        }
    };
    match op {
        BinOp::Lt => lt(x, y),
        BinOp::Le => le(x, y),
        BinOp::Gt => lt(y, x),
        BinOp::Ge => le(y, x),
        BinOp::Eq => eq(),
        BinOp::Ne => eq().map(|b| !b),
        _ => None,
    }
}

/// A known result alone does not license removing evaluation. In particular
/// a load, conversion, division or call can trap even when its result is bounded.
fn discardable(e: &Expr) -> bool {
    match e {
        Expr::Lit(..) | Expr::Var(_) => true,
        Expr::Unary(_, x) => discardable(x),
        Expr::Binary(op, a, b) => {
            !matches!(op, BinOp::Div | BinOp::Rem) && discardable(a) && discardable(b)
        }
        Expr::Op { name, args, .. } => {
            matches!(
                name.as_str(),
                "i32.lt_u" | "i32.le_u" | "i64.lt_u" | "i64.le_u" | "i32.and" | "i64.and"
            ) && args.iter().all(discardable)
        }
        _ => false,
    }
}

/// The block always ends by leaving: a return, a branch out, or a trap.
fn exits(b: &Block) -> bool {
    b.tail.is_none()
        && matches!(
            b.stmts
                .iter()
                .rev()
                .find(|s| !matches!(s, Stmt::Comment(_))),
            Some(
                Stmt::Return(_)
                    | Stmt::Br(..)
                    | Stmt::BrTable(..)
                    | Stmt::Break(_)
                    | Stmt::Continue(_)
                    | Stmt::Unreachable
            )
        )
}

/// The names given a new value anywhere in a block: assigned, or declared again.
fn assigned_in(b: &Block) -> HashSet<String> {
    let mut out = HashSet::new();
    crate::comptime::each_node(b, &mut |node| note_assigned(node, &mut out));
    out
}

fn assigned_in_expr(e: &Expr) -> HashSet<String> {
    let mut out = HashSet::new();
    crate::comptime::each_expr_node(e, &mut |node| note_assigned(node, &mut out));
    out
}

fn note_assigned(node: crate::comptime::Node, out: &mut HashSet<String>) {
    use crate::comptime::Node;
    match node {
        Node::Stmt(Stmt::Assign(n, _)) | Node::Expr(Expr::Tee(n, _)) => {
            out.insert(n.clone());
        }
        Node::Stmt(Stmt::Local(l)) => {
            out.insert(l.name.clone());
        }
        Node::Stmt(Stmt::Let(ns, _)) => out.extend(ns.iter().cloned()),
        Node::Expr(
            Expr::If { params, .. } | Expr::Block { params, .. } | Expr::Loop { params, .. },
        ) => out.extend(params.iter().map(|p| p.name.clone())),
        _ => {}
    }
}

fn forget(facts: &mut HashMap<String, Span>, names: &HashSet<String>) {
    facts.retain(|n, _| !names.contains(n));
}

/// The range a check's comparisons allow, and whether they are all it tests. `v >= 0 && v <= 64` is 0 to 64,
/// whole; `v >= 0 && v % 4 == 0` is 0 and up, not whole (the rest is tried value by value).
/// (Also used by glue.rs, to tell when a type's names cover every value it allows.)
pub fn check_range(f: &Func) -> (Option<Span>, bool) {
    let [param] = f.params.as_slice() else {
        return (None, false);
    };
    let Some(w) = Width::of(param.ty) else {
        return (None, false);
    };
    let Some(tail) = &f.body.tail else {
        return (None, false);
    };
    let p = &f.params[0].name;
    // Only a check that is one expression says its range: statements, a branch or a return inside, or a change to
    // v, could let through values the comparisons do not.
    let mut plain = f.body.stmts.is_empty() && f.locals.is_empty();
    crate::comptime::each_expr_node(tail, &mut |node| {
        if matches!(
            node,
            crate::comptime::Node::Stmt(_)
                | crate::comptime::Node::Expr(
                    Expr::If { .. }
                        | Expr::Block { .. }
                        | Expr::Loop { .. }
                        | Expr::BrIf { .. }
                        | Expr::BrOn { .. }
                        | Expr::Tee(..)
                )
        ) {
            plain = false;
        }
    });
    if !plain {
        return (None, false);
    }
    let mut range = w.range();
    let mut whole = true;
    let mut parts = vec![&**tail];
    while let Some(e) = parts.pop() {
        match e {
            Expr::Binary(BinOp::AndAlso, a, b) => {
                parts.push(a);
                parts.push(b);
            }
            Expr::Lit(LitVal::Int(1), Some(Ty::Bool)) => {}
            Expr::Binary(op, a, b) => {
                let (op, c) = match (&**a, &**b) {
                    (Expr::Var(n), c) if n == p => (*op, c),
                    (c, Expr::Var(n)) if n == p => (flip(*op), c),
                    _ => {
                        whole = false;
                        continue;
                    }
                };
                let Some((c, c2)) = literal_span(c, w) else {
                    whole = false;
                    continue;
                };
                if c != c2 {
                    whole = false;
                    continue;
                }
                match op {
                    BinOp::Lt => range.1 = range.1.min(c - 1),
                    BinOp::Le => range.1 = range.1.min(c),
                    BinOp::Gt => range.0 = range.0.max(c + 1),
                    BinOp::Ge => range.0 = range.0.max(c),
                    BinOp::Eq => range = meet(range, (c, c)),
                    _ => whole = false,
                }
            }
            Expr::Op { name, args, .. }
                if matches!(
                    name.as_str(),
                    "i32.lt_u" | "i32.le_u" | "i64.lt_u" | "i64.le_u"
                ) && matches!(args.as_slice(), [Expr::Var(n), _] if n == p) =>
            {
                match literal_span(&args[1], w) {
                    Some((c, c2)) if c == c2 && c >= 0 => {
                        let top = if name.ends_with("lt_u") { c - 1 } else { c };
                        range = meet(range, (0, top));
                    }
                    _ => whole = false,
                }
            }
            _ => whole = false,
        }
    }
    (Some(range), whole)
}

/// `a op b` written the other way round: `c < v` is `v > c`.
fn flip(op: BinOp) -> BinOp {
    match op {
        BinOp::Lt => BinOp::Gt,
        BinOp::Le => BinOp::Ge,
        BinOp::Gt => BinOp::Lt,
        BinOp::Ge => BinOp::Le,
        o => o,
    }
}

/// The negation of a comparison: !(x < c) is x >= c.
fn negate(op: BinOp) -> Option<BinOp> {
    Some(match op {
        BinOp::Lt => BinOp::Ge,
        BinOp::Le => BinOp::Gt,
        BinOp::Gt => BinOp::Le,
        BinOp::Ge => BinOp::Lt,
        BinOp::Eq => BinOp::Ne,
        BinOp::Ne => BinOp::Eq,
        _ => return None,
    })
}

/// The span of arithmetic on literals alone.
fn literal_span(e: &Expr, w: Width) -> Option<Span> {
    let facts = HashMap::new();
    let env = HashMap::new();
    let types = HashMap::new();
    let sigs = HashMap::new();
    let values = HashMap::new();
    Known {
        facts: &facts,
        values: &values,
        env: &env,
        types: &types,
        sigs: &sigs,
    }
    .span(e, w)
}

/// What `span` reads: the facts and types of locals, and the types defined in source.
/// `Lower::learn`, on a set of facts of its own (Known::span uses it for each branch of an if's value).
fn learn_into(
    facts: &mut HashMap<String, Span>,
    values: &HashMap<String, i128>,
    cond: &Expr,
    holds: bool,
    env: &HashMap<String, Ty>,
    types: &HashMap<&'static str, Info>,
    sigs: &HashMap<String, Sig>,
) {
    let span_of = |facts: &HashMap<String, Span>, e: &Expr, w: Width| {
        Known {
            facts,
            values,
            env,
            types,
            sigs,
        }
        .span(e, w)
    };
    match cond {
        Expr::Unary(UnOp::Not, x) => learn_into(facts, values, x, !holds, env, types, sigs),
        Expr::Binary(BinOp::AndAlso, a, b) if holds => {
            learn_into(facts, values, a, true, env, types, sigs);
            learn_into(facts, values, b, true, env, types, sigs);
        }
        Expr::Binary(BinOp::OrElse, a, b) if !holds => {
            learn_into(facts, values, a, false, env, types, sigs);
            learn_into(facts, values, b, false, env, types, sigs);
        }
        Expr::Binary(op, a, b) => {
            let Some(op) = (if holds { Some(*op) } else { negate(*op) }) else {
                return;
            };
            // `n op e` holds: narrow what n can be
            let mut narrow = |n: &str, op: BinOp, e: &Expr| {
                let Some(w) = env.get(n).and_then(|t| Width::of(*t)) else {
                    return;
                };
                let Some(c) = span_of(facts, e, w) else {
                    return;
                };
                let r = facts.get(n).copied().unwrap_or(w.range());
                let r = match op {
                    BinOp::Lt => meet(r, (r.0, c.1 - 1)),
                    BinOp::Le => meet(r, (r.0, c.1)),
                    BinOp::Gt => meet(r, (c.0 + 1, r.1)),
                    BinOp::Ge => meet(r, (c.0, r.1)),
                    BinOp::Eq => meet(r, c),
                    _ => return,
                };
                facts.insert(n.to_string(), r);
            };
            if let Expr::Var(n) = &**a {
                narrow(n, op, b);
            }
            if let Expr::Var(n) = &**b {
                narrow(n, flip(op), a);
            }
        }
        // `i32.lt_u(x, 65)`: x is 0 to 64, since a negative x is a large unsigned one
        Expr::Op { name, args, .. }
            if holds
                && matches!(
                    name.as_str(),
                    "i32.lt_u" | "i32.le_u" | "i64.lt_u" | "i64.le_u"
                ) =>
        {
            let [x, limit] = args.as_slice() else { return };
            // A ranged parameter with a nonzero lower bound uses
            // le_u(x - lo, hi - lo). Only learn a single, nonwrapping span.
            let (n, lo) = match x {
                Expr::Var(n) => (n, 0),
                Expr::Binary(BinOp::Sub, a, b) => match (&**a, &**b) {
                    (Expr::Var(n), Expr::Lit(LitVal::Int(lo), _)) => (n, *lo),
                    _ => return,
                },
                _ => return,
            };
            if let Some(w) = env.get(n).and_then(|t| Width::of(*t))
                && w.fit((lo, lo)).is_some()
                && let Some(c) = span_of(facts, limit, w)
                && c.0 >= 0
            {
                let top = lo + c.1 - i128::from(name.ends_with("lt_u"));
                if top > w.range().1 {
                    return;
                }
                let r = facts.get(n).copied().unwrap_or(w.range());
                facts.insert(n.clone(), meet(r, (lo, top)));
            }
        }
        _ => {}
    }
}

struct Known<'a> {
    facts: &'a HashMap<String, Span>,
    values: &'a HashMap<String, i128>,
    env: &'a HashMap<String, Ty>,
    types: &'a HashMap<&'static str, Info>,
    sigs: &'a HashMap<String, Sig>,
}

impl Known<'_> {
    /// An i32 addition wraps where a memory offset traps. Move it only
    /// when the base is nonnegative and the full sum fits an unsigned i32.
    fn offset(&self, a: &Expr, b: &Expr) -> Option<(Expr, i128)> {
        let (x, c) = match (a, b) {
            (Expr::Lit(LitVal::Int(n), None | Some(Ty::Int)), x)
            | (x, Expr::Lit(LitVal::Int(n), None | Some(Ty::Int))) => (x, *n),
            _ => return None,
        };
        if c <= 0
            || matches!(x, Expr::Lit(..))
            || self.ty_of(x) != Some(Ty::Int)
            || !assigned_in_expr(x).is_empty()
        {
            return None;
        }
        let (lo, hi) = self.span(x, Width::of(Ty::Int)?)?;
        (lo >= 0 && c <= u32::MAX as i128 - hi).then(|| (x.clone(), c))
    }

    fn simplify(&self, e: &mut Expr) -> usize {
        if !discardable(e) {
            return 0;
        }
        if let Some(b) = self.decide(e) {
            *e = Expr::Lit(LitVal::Int(i128::from(b)), Some(Ty::Bool));
            1
        } else if let Expr::Binary(op @ (BinOp::AndAlso | BinOp::OrElse), a, b) = e {
            let changed = self.simplify(a) + self.simplify(b);
            // The neutral right operand may be dropped while preserving
            // evaluation of the left. fold_expr handles a literal on the left.
            if let Expr::Lit(LitVal::Int(n), Some(Ty::Bool)) = **b
                && (n != 0) == (*op == BinOp::AndAlso)
            {
                *e = (**a).clone();
            }
            changed
        } else {
            0
        }
    }

    /// The type of a plain expression, where it can be seen without working it all out.
    fn ty_of(&self, e: &Expr) -> Option<Ty> {
        let t = match e {
            Expr::Lit(LitVal::Int(_), t) => t.unwrap_or(Ty::Int),
            Expr::Var(n) => *self.env.get(n)?,
            Expr::Cast(_, t) => *t,
            Expr::Unary(UnOp::Not, _) => Ty::Bool,
            Expr::Unary(_, a) | Expr::Tee(_, a) => self.ty_of(a)?,
            Expr::Binary(op, a, b) => match op {
                BinOp::Eq
                | BinOp::Ne
                | BinOp::Lt
                | BinOp::Le
                | BinOp::Gt
                | BinOp::Ge
                | BinOp::AndAlso
                | BinOp::OrElse => Ty::Bool,
                _ => self.ty_of(a).or_else(|| self.ty_of(b))?,
            },
            Expr::Op { name, .. } => match name.split_once('.')?.0 {
                "i32" => Ty::Int,
                "i64" => Ty::Long,
                _ => return None,
            },
            Expr::Call(n, _) => match self.sigs.get(n)?.results.as_slice() {
                [t] => *t,
                _ => return None,
            },
            _ => return None,
        };
        Some(match t {
            Ty::User(n) => self.types.get(n)?.stored,
            t => t,
        })
    }

    /// How condition `e` comes out every time, when what is known here decides it; None when it can go either
    /// way, or nothing is known.
    fn decide(&self, e: &Expr) -> Option<bool> {
        match e {
            Expr::Unary(UnOp::Not, x) => self.decide(x).map(|b| !b),
            Expr::Binary(BinOp::AndAlso, a, b) => match (self.decide(a), self.decide(b)) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), Some(true)) => Some(true),
                _ => None,
            },
            Expr::Binary(BinOp::OrElse, a, b) => match (self.decide(a), self.decide(b)) {
                (Some(true), _) | (_, Some(true)) => Some(true),
                (Some(false), Some(false)) => Some(false),
                _ => None,
            },
            Expr::Binary(op, a, b) => {
                let w = Width::of(self.ty_of(a).or_else(|| self.ty_of(b))?)?;
                cmp_spans(*op, self.span(a, w)?, self.span(b, w)?)
            }
            // unsigned: the same as signed when neither side can be negative
            Expr::Op { name, args, .. } if args.len() == 2 => {
                let (w, op) = match name.as_str() {
                    "i32.lt_u" => (Width::of(Ty::Int)?, BinOp::Lt),
                    "i32.le_u" => (Width::of(Ty::Int)?, BinOp::Le),
                    "i64.lt_u" => (Width::of(Ty::Long)?, BinOp::Lt),
                    "i64.le_u" => (Width::of(Ty::Long)?, BinOp::Le),
                    _ => return None,
                };
                let (x, y) = (self.span(&args[0], w)?, self.span(&args[1], w)?);
                if x.0 < 0 || y.0 < 0 {
                    return None;
                }
                cmp_spans(op, x, y)
            }
            _ => None,
        }
    }

    /// The values `e` can have, worked out as a number of width `w`; None: anything.
    fn span(&self, e: &Expr, w: Width) -> Option<Span> {
        let two = |a: &Expr, b: &Expr| (self.span(a, w), self.span(b, w));
        let s = match e {
            Expr::Lit(LitVal::Int(v), _) => (*v, *v),
            Expr::Var(n) if !self.env.contains_key(n) => {
                let v = *self.values.get(n)?;
                (v, v)
            }
            Expr::Var(n) => {
                let s = match self.env.get(n)? {
                    // (what is known of it here, within what its type allows)
                    Ty::User(t) => {
                        let r = self.types.get(t)?.range?;
                        self.facts.get(n).map_or(r, |f| meet(*f, r))
                    }
                    Ty::Bool => (0, 1),
                    t => {
                        let r = Width::of(*t)?.range();
                        self.facts.get(n).map_or(r, |f| meet(*f, r))
                    }
                };
                // (an empty span, from guards that cannot all hold, marks code that never runs: the arithmetic
                // below needs lo <= hi, and claiming nothing is always safe)
                if s.0 > s.1 {
                    return None;
                }
                s
            }
            Expr::Tee(_, x) => self.span(x, w)?,
            // a function whose result is of a type, or has a range, gives only those values: its body was shown to
            Expr::Call(n, _) => match self.sigs.get(n)?.results.as_slice() {
                [Ty::User(t)] => self.types.get(t)?.range?,
                _ => return None,
            },
            Expr::Unary(UnOp::Not, _) => (0, 1),
            Expr::Unary(UnOp::Neg, x) => {
                let a = self.span(x, w)?;
                (-a.1, -a.0)
            }
            Expr::Cast(x, t) => {
                let from = Width::of(self.ty_of(x)?)?;
                let a = self.span(x, from)?;
                // a long made an int keeps its value only when it fits; an int made a uint only when not negative
                Width::of(*t)?.fit(a)?
            }
            Expr::Binary(op, a, b) => match op {
                BinOp::Eq
                | BinOp::Ne
                | BinOp::Lt
                | BinOp::Le
                | BinOp::Gt
                | BinOp::Ge
                | BinOp::AndAlso
                | BinOp::OrElse => (0, 1),
                BinOp::Add => {
                    let (a, b) = two(a, b);
                    let (a, b) = (a?, b?);
                    (a.0 + b.0, a.1 + b.1)
                }
                BinOp::Sub => {
                    let (a, b) = two(a, b);
                    let (a, b) = (a?, b?);
                    (a.0 - b.1, a.1 - b.0)
                }
                BinOp::Mul => {
                    let (a, b) = two(a, b);
                    let (a, b) = (a?, b?);
                    let c = [
                        a.0.checked_mul(b.0)?,
                        a.0.checked_mul(b.1)?,
                        a.1.checked_mul(b.0)?,
                        a.1.checked_mul(b.1)?,
                    ];
                    (*c.iter().min().unwrap(), *c.iter().max().unwrap())
                }
                BinOp::And => match two(a, b) {
                    (Some(a), Some(b)) if a.0 >= 0 && b.0 >= 0 => (0, a.1.min(b.1)),
                    (Some(a), _) if a.0 >= 0 => (0, a.1),
                    (_, Some(b)) if b.0 >= 0 => (0, b.1),
                    _ => return None,
                },
                BinOp::Or | BinOp::Xor => match two(a, b) {
                    (Some(a), Some(b)) if a.0 >= 0 && b.0 >= 0 => {
                        let top = ((a.1.max(b.1) + 1) as u128).next_power_of_two() as i128 - 1;
                        (0, top)
                    }
                    _ => return None,
                },
                BinOp::Rem => {
                    let (a, b) = two(a, b);
                    let b = b?;
                    if b.0 <= 0 {
                        return None;
                    }
                    let m = b.1 - 1;
                    match a {
                        Some(a) if a.0 >= 0 => (0, a.1.min(m)),
                        _ if !w.signed => (0, m),
                        _ => (-m, m),
                    }
                }
                BinOp::Div => {
                    let (a, b) = two(a, b);
                    let (a, b) = (a?, b?);
                    if b.0 <= 0 {
                        return None;
                    }
                    let c = [a.0 / b.0, a.0 / b.1, a.1 / b.0, a.1 / b.1];
                    (*c.iter().min().unwrap(), *c.iter().max().unwrap())
                }
                BinOp::Shl | BinOp::Shr => {
                    let (a, k) = two(a, b);
                    let (a, k) = (a?, k?);
                    if k.0 != k.1 || k.0 < 0 || k.0 >= w.bits as i128 {
                        return None;
                    }
                    let k = k.0 as u32;
                    if *op == BinOp::Shl {
                        (a.0 << k, a.1 << k)
                    } else {
                        (a.0 >> k, a.1 >> k)
                    }
                }
            },
            Expr::Op { name, args, .. } => {
                let (pre, op) = name.split_once('.')?;
                let bits: u32 = match pre {
                    "i32" => 32,
                    "i64" => 64,
                    _ => return None,
                };
                match op {
                    "load8_u" => (0, 255),
                    "load8_s" => (-128, 127),
                    "load16_u" => (0, 65535),
                    "load16_s" => (-32768, 32767),
                    "load32_u" => (0, (1 << 32) - 1),
                    "load32_s" => (-(1 << 31), (1 << 31) - 1),
                    "clz" | "ctz" | "popcnt" => (0, bits as i128),
                    "eqz" | "eq" | "ne" | "lt_s" | "lt_u" | "le_s" | "le_u" | "gt_s" | "gt_u"
                    | "ge_s" | "ge_u" => (0, 1),
                    "and" if args.len() == 2 => self.span(
                        &Expr::Binary(
                            BinOp::And,
                            Box::new(args[0].clone()),
                            Box::new(args[1].clone()),
                        ),
                        w,
                    )?,
                    "rem_u" if args.len() == 2 => {
                        let b = self.span(&args[1], w)?;
                        if b.0 <= 0 {
                            return None;
                        }
                        match self.span(&args[0], w) {
                            Some(a) if a.0 >= 0 => (0, a.1.min(b.1 - 1)),
                            _ => (0, b.1 - 1),
                        }
                    }
                    "shr_u" if args.len() == 2 => {
                        let k = self.span(&args[1], w)?;
                        if k.0 != k.1 || k.0 <= 0 || k.0 >= bits as i128 {
                            return None;
                        }
                        let k = k.0 as u32;
                        match self.span(&args[0], w) {
                            Some(a) if a.0 >= 0 => (a.0 >> k, a.1 >> k),
                            _ => (0, ((1i128 << bits) - 1) >> k),
                        }
                    }
                    _ => return None,
                }
            }
            Expr::If {
                label: None,
                cond,
                then,
                els: Some(els),
                params,
                ..
            } if params.is_empty() => {
                // each branch knows how the condition came out, when nothing in it runs before its value and the
                // condition sets nothing (as an if statement's branches do: see `learn`); proofs/Ranges.lean proves
                // this rule with the others (`span`'s ite case)
                let plain = then.stmts.is_empty()
                    && els.stmts.is_empty()
                    && assigned_in_expr(cond).is_empty();
                let branch = |holds: bool, tail: &Expr| {
                    if !plain {
                        return self.span(tail, w);
                    }
                    let mut facts = self.facts.clone();
                    learn_into(
                        &mut facts,
                        self.values,
                        cond,
                        holds,
                        self.env,
                        self.types,
                        self.sigs,
                    );
                    Known {
                        facts: &facts,
                        values: self.values,
                        env: self.env,
                        types: self.types,
                        sigs: self.sigs,
                    }
                    .span(tail, w)
                };
                let a = branch(true, then.tail.as_deref()?)?;
                let b = branch(false, els.tail.as_deref()?)?;
                (a.0.min(b.0), a.1.max(b.1))
            }
            _ => return None,
        };
        w.fit(s)
    }
}

impl Lower {
    fn known<'a>(&'a self, env: &'a HashMap<String, Ty>) -> Known<'a> {
        Known {
            facts: &self.facts,
            values: &self.values,
            env,
            types: &self.types,
            sigs: &self.sigs,
        }
    }

    /// After `n = e`: n holds what e can hold.
    fn remember(&mut self, n: &str, e: &Expr, env: &HashMap<String, Ty>) {
        let span = env
            .get(n)
            .and_then(|t| Width::of(*t))
            .and_then(|w| self.known(env).span(e, w));
        // (every bound taken for n, an outer loop's too: proofs/Ranges.lean proves the rule this way)
        for (_, bound, up) in self.assume.iter().filter(|a| a.0 == n) {
            let kept = span.is_some_and(|s| if *up { s.0 >= *bound } else { s.1 <= *bound });
            if !kept {
                self.broken.insert(n.to_string());
            }
        }
        match span {
            Some(s) => self.facts.insert(n.to_string(), s),
            None => self.facts.remove(n),
        };
    }

    /// What holds when `cond` came out `holds`: `x >= 0 && x <= 64` true, or `x < 0 || x > 64` false, says x is
    /// 0 to 64. Only comparisons of a local with something whose span is known count.
    fn learn(&mut self, cond: &Expr, holds: bool, env: &HashMap<String, Ty>) {
        // An assignment later in the condition may invalidate an earlier test.
        if !assigned_in_expr(cond).is_empty() {
            return;
        }
        learn_into(
            &mut self.facts,
            &self.values,
            cond,
            holds,
            env,
            &self.types,
            &self.sigs,
        );
    }

    /// Notes the most passes a counting loop can make each time it starts, when the facts before it give that:
    /// `while i < n` where i only ever goes up by a fixed step, at least once a pass (a statement of the body
    /// itself, with no `continue` to skip it), and n is not changed in the loop. From i's lowest start to n's
    /// highest value, at that step. Nothing is changed: the report says it.
    fn passes(&mut self, cond: &Expr, body: &Block, env: &HashMap<String, Ty>) {
        if self.func.is_empty() || self.func == "build" || self.func.contains(':') {
            return;
        }
        let (i, bound, inclusive) = match cond {
            Expr::Binary(op @ (BinOp::Lt | BinOp::Le), a, b) => match &**a {
                Expr::Var(i) => (i, &**b, *op == BinOp::Le),
                _ => return,
            },
            Expr::Binary(op @ (BinOp::Gt | BinOp::Ge), a, b) => match &**b {
                Expr::Var(i) => (i, &**a, *op == BinOp::Ge),
                _ => return,
            },
            _ => return,
        };
        let changed = assigned_in(body);
        if !names_read(bound).is_disjoint(&changed) || !assigned_in_expr(cond).is_empty() {
            return;
        }
        // Require exactly one update, directly in the body.
        let step_of = |e: &Expr| match e {
            Expr::Binary(BinOp::Add, a, b) if matches!(&**a, Expr::Var(v) if v == i) => {
                match &**b {
                    Expr::Lit(LitVal::Int(c), _) if *c > 0 => Some(*c as i128),
                    _ => None,
                }
            }
            _ => None,
        };
        let mut steps = vec![];
        let mut other = false;
        let mut skips = false;
        crate::comptime::each_node(body, &mut |node| {
            use crate::comptime::Node;
            match node {
                Node::Stmt(Stmt::Assign(m, e)) if m == i => match step_of(e) {
                    Some(c) => steps.push(c),
                    None => other = true,
                },
                Node::Stmt(Stmt::Continue(_)) => skips = true,
                node => {
                    let mut one = HashSet::new();
                    note_assigned(node, &mut one);
                    if one.contains(i.as_str()) {
                        other = true;
                    }
                }
            }
        });
        let top = body
            .stmts
            .iter()
            .any(|s| matches!(s, Stmt::Assign(m, e) if m == i && step_of(e).is_some()));
        let Some(&step) = steps.first() else { return };
        // Multiple updates can wrap even when the first one cannot. A single
        // top-level update also rules out extra steps in nested loops.
        if other || skips || !top || steps.len() != 1 {
            return;
        }
        let Some(w) = env.get(i).and_then(|t| Width::of(*t)) else {
            return;
        };
        let known = self.known(env);
        let (Some(start), Some(end)) = (known.span(&Expr::Var(i.clone()), w), known.span(bound, w))
        else {
            return;
        };
        // (i + step must not wrap past the top before the test fails)
        let last = if inclusive { end.1 } else { end.1 - 1 };
        if last + step > w.range().1 {
            return;
        }
        let most = if last < start.0 {
            0
        } else {
            (last - start.0) / step + 1
        };
        let from = if start.0 == start.1 {
            format!("{} starts at {}", i, start.0)
        } else {
            format!("{} starts at {} or more", i, start.0)
        };
        let limit = match bound {
            Expr::Lit(..) => String::new(),
            b => format!(", and {} is at most {}", short(b), end.1),
        };
        let line = if most == 0 {
            format!(
                "fn {}: `while {}` never runs ({from}{limit})",
                self.func,
                short(cond)
            )
        } else {
            format!(
                "fn {}: `while {}` makes at most {most} pass{} each time it starts ({from}, adds {step}{limit})",
                self.func,
                short(cond),
                if most == 1 { "" } else { "es" },
            )
        };
        let line = self.in_loop(line);
        if !self.passes.contains(&line) {
            self.passes.push(line);
        }
    }

    /// Notes a read or write of memory at run time, with the bytes it can reach when what is known here says.
    fn access(
        &mut self,
        name: &str,
        imms: &[Imm],
        keys: &[(String, Imm)],
        args: &[Expr],
        env: &HashMap<String, Ty>,
    ) {
        if self.func.is_empty()
            || self.func == "build"
            || self.func.starts_with(crate::parser::TEST_PREFIX)
        {
            return;
        }
        access_of(name, keys, args, |memory, addr, len| {
            let known = self.known(env);
            let w = Width::of(Ty::Int).expect("int has a width");
            let n = match len {
                Len::Bytes(n) => Some((n, n)),
                Len::Expr(e) => known.span(e, w),
            };
            if n == Some((0, 0)) {
                return;
            }
            // Lengths and addresses are unsigned, so a negative lower bound is unknown.
            let span = n
                .zip(known.span(&addr, w))
                .and_then(|(n, a)| (n.0 >= 0 && a.0 >= 0).then_some((a.0, a.1 + n.1 - 1)));
            self.accesses.push(Access {
                func: self.func.clone(),
                memory,
                what: short(&Expr::Op {
                    name: name.to_string(),
                    imms: imms.to_vec(),
                    keys: keys.to_vec(),
                    args: args.to_vec(),
                }),
                addr,
                span,
            });
        });
    }

    /// Nesting tells us where a check can run. A branch, short circuit or
    /// early exit may skip it on any particular pass.
    fn in_loop(&self, what: String) -> String {
        match self.loops.last() {
            Some(l) => format!("{what}; inside `{l}`, frequency depends on control flow"),
            None => what,
        }
    }

    /// Notes an if or while test (`looping`) written in the source that always comes out the same way here, or a
    /// comparison inside its `&&` and `||` that does: the facts that decide it hold (they are the ones the range
    /// proofs use). Only the pass on the validated, inlined tree may rewrite it.
    fn decided(&mut self, cond: &mut Expr, env: &HashMap<String, Ty>, looping: bool) {
        if self.optimizing {
            self.rewrites.tests += self.known(env).simplify(cond);
            return;
        }
        // (code the compiler made itself: members, tries, tests and the like have a `:` in their name)
        if self.func.is_empty() || self.func == "build" || self.func.contains(':') {
            return;
        }
        let reads_local = |e: &Expr| names_read(e).iter().any(|n| env.contains_key(n));
        if !reads_local(cond) || !discardable(cond) {
            return;
        }
        let known = self.known(env);
        let why = |e: &Expr| {
            let mut names: Vec<String> = names_read(e).into_iter().collect();
            names.sort();
            let parts: Vec<String> = names
                .iter()
                .filter_map(|n| {
                    let w = Width::of(match *env.get(n)? {
                        Ty::User(t) => self.types.get(t)?.stored,
                        t => t,
                    })?;
                    let s = known.span(&Expr::Var(n.clone()), w)?;
                    (s != w.range()).then(|| format!("{n} is {}", show_span(s)))
                })
                .collect();
            if parts.is_empty() {
                String::new()
            } else {
                format!(" ({})", parts.join(", "))
            }
        };
        let text = short(cond);
        let mut lines = vec![];
        match known.decide(cond) {
            Some(b) => lines.push(match (looping, b) {
                (false, true) => format!(
                    "`{text}` is always true here{}: the test can go, and the else branch never runs",
                    why(cond)
                ),
                (false, false) => format!(
                    "`{text}` is always false here{}: the test and what it guards can go",
                    why(cond)
                ),
                (true, true) => format!(
                    "`while {text}`: always true here{}, so the loop ends only by a break or return",
                    why(cond)
                ),
                (true, false) => format!("`while {text}`: always false here{}, so the loop never runs", why(cond)),
            }),
            None => {
                let mut parts = vec![];
                logic_parts(cond, &mut parts);
                if parts.len() > 1 {
                    for p in parts {
                        if reads_local(p)
                            && let Some(b) = known.decide(p)
                        {
                            lines.push(format!(
                                "in `{text}`, `{}` is always {b} here{}, so that part can go",
                                short(p),
                                why(p)
                            ));
                        }
                    }
                }
            }
        }
        for l in lines {
            let l = format!("fn {}: {}", self.func, self.in_loop(l));
            if !self.never_fail.contains(&l) {
                self.never_fail.push(l);
            }
        }
    }

    fn note(&mut self, what: String) {
        let at = match self.func.as_str() {
            "" => String::new(),
            "build" => "build block: ".into(),
            f => format!("fn {f}: "),
        };
        self.notes.push(format!("{at}{what}"));
    }

    fn prove(&mut self, e: &mut Expr, t: &'static str, env: &HashMap<String, Ty>) -> R<()> {
        let text = crate::print::expr_text(e);
        let info = &self.types[t];
        let how = match ranged(t) {
            Some((_, r)) => format!(
                "test it first, with an `if` that leaves only {} to {} (returning or branching away otherwise)",
                r.0, r.1
            ),
            None => format!(
                "write {t}.check(x), which traps when x is not one, or {t}.unchecked(x), which trusts you"
            ),
        };
        if !info.has_check {
            return self.err(format!(
                "`{text}` is a plain number, where a {t} is expected: {how}"
            ));
        }
        let (range, whole, check_ty) = (info.range, info.range_whole, info.check_ty);
        let Some(w) = Width::of(check_ty) else {
            return self.err(format!(
                "`{text}` is a plain number, where a {t} is expected: {how}"
            ));
        };
        let Some(span) = self.known(env).span(e, w) else {
            return self.err(format!(
                "`{text}` is a plain number, where a {t} is expected, and what values it has is not known here: {how}"
            ));
        };
        if let Some(r) = range
            && (span.0 < r.0 || span.1 > r.1)
        {
            // a test that would prove it, written out, when the value is a local
            let hint = guard_hint(&text, span, r);
            if ranged(t).is_some() {
                return self.err(if span.0 != span.1 {
                    format!(
                        "`{text}` can be any number {}, and only {} to {} can be given here: test it first, with \
                         {}",
                        show_span(span),
                        r.0,
                        r.1,
                        hint.unwrap_or_else(|| "an `if` that returns or branches away for the rest".into())
                    )
                } else if text == span.0.to_string() {
                    format!("{text} is outside {} to {}, the range given here", r.0, r.1)
                } else {
                    format!("`{text}` is {}, outside {} to {}, the range given here", span.0, r.0, r.1)
                });
            }
            return self.err(format!(
                "`{text}` can be any number {}, and a {t} is {}{}: {how}{}",
                show_span(span),
                if whole { "" } else { "within " },
                show_span(r),
                match hint {
                    Some(h) if whole => format!("; or prove it with {h}"),
                    _ => String::new(),
                }
            ));
        }
        if whole {
            // (a literal proves itself: no line for it)
            if span.0 != span.1 || text != span.0.to_string() {
                self.note(format!(
                    "`{text}` as {}: proved, it is {} here; no test",
                    a_or_an(t),
                    show_span(span)
                ));
            }
            return Ok(());
        }
        let count = span.1 - span.0 + 1;
        if count > TRY_LIMIT {
            return self.err(format!(
                "`{text}` can be any number {}: too many values to try {t}'s check on while compiling \
                 (at most {TRY_LIMIT}); {how}",
                show_span(span)
            ));
        }
        // Try the check on each value, while compiling: a function that does, and a const whose check calls it.
        let k = self.count;
        self.count += 1;
        let fname = format!("{t}:try{k}");
        let ty = check_ty;
        let lit = |v: i128| Expr::Lit(LitVal::Int(v), Some(ty));
        let var = |n: &str| Expr::Var(n.to_string());
        let bin = |op, a: Expr, b: Expr| Expr::Binary(op, Box::new(a), Box::new(b));
        let try_all = Func {
            export: None,
            name: fname.clone(),
            ty: None,
            params: vec![],
            results: vec![Ty::Bool],
            locals: vec![
                Local {
                    ty,
                    name: "v".into(),
                    init: Some(lit(span.0)),
                },
                Local {
                    ty: Ty::Int,
                    name: "left".into(),
                    init: Some(Expr::Lit(LitVal::Int(count), None)),
                },
            ],
            body: Block {
                stmts: vec![Stmt::While {
                    label: None,
                    cond: bin(BinOp::Gt, var("left"), Expr::Lit(LitVal::Int(0), None)),
                    body: Block {
                        stmts: vec![
                            Stmt::Expr(Expr::If {
                                label: None,
                                params: vec![],
                                cond: Box::new(Expr::Unary(
                                    UnOp::Not,
                                    Box::new(Expr::Call(format!("{t}:check"), vec![var("v")])),
                                )),
                                results: None,
                                ty: None,
                                then: Block {
                                    stmts: vec![Stmt::Return(Some(Expr::Lit(
                                        LitVal::Int(0),
                                        Some(Ty::Bool),
                                    )))],
                                    tail: None,
                                },
                                els: None,
                            }),
                            Stmt::Assign("v".into(), bin(BinOp::Add, var("v"), lit(1))),
                            Stmt::Assign(
                                "left".into(),
                                bin(BinOp::Sub, var("left"), Expr::Lit(LitVal::Int(1), None)),
                            ),
                        ],
                        tail: None,
                    },
                }],
                tail: Some(Box::new(Expr::Lit(LitVal::Int(1), Some(Ty::Bool)))),
            },
        };
        let name = format!("lit:{t}:{k}");
        let message = format!(
            "{}`{text}` can be any number {}, and not all of those are {t}s: {how}",
            match self.func.as_str() {
                "" => String::new(),
                "build" => "in a build block: ".to_string(),
                f => format!("in fn {f}: "),
            },
            show_span(span)
        );
        self.made.push(Item::Func(try_all));
        self.made.push(Item::Const(Const {
            name: name.clone(),
            ty: Ty::Bool,
            value: Expr::Call(fname.clone(), vec![]),
            check: Some((Expr::Var(name), articles(message))),
        }));
        self.tries.push(fname);
        self.note(format!(
            "`{text}` as {}: {t}'s check tried on each of its {count} values while compiling; no test",
            a_or_an(t)
        ));
        Ok(())
    }
}

/// Whether a loop's changes to `n` look like counting up (`n = n + 1`, Some(true)) or down (`n = n - 1`,
/// Some(false)), and so which bound from before the loop to try keeping. Any assignment can stay; whether each
/// keeps the bound (and cannot overflow) is checked as the body is walked (see `remember`). None: n is also
/// changed some other way, such as `(n := e)`.
fn counter(body: &Block, cond: &Expr, n: &str) -> Option<bool> {
    if assigned_in_expr(cond).contains(n) {
        return None;
    }
    let (mut downs, mut assigns, mut other) = (0, 0, 0);
    crate::comptime::each_node(body, &mut |node| {
        use crate::comptime::Node;
        match node {
            Node::Stmt(Stmt::Assign(m, e)) if m == n => {
                assigns += 1;
                if matches!(e, Expr::Binary(BinOp::Sub, a, _) if matches!(&**a, Expr::Var(v) if v == n))
                {
                    downs += 1;
                }
            }
            node => {
                let mut one = HashSet::new();
                note_assigned(node, &mut one);
                if one.contains(n) {
                    other += 1;
                }
            }
        }
    });
    match (assigns, downs, other) {
        (0, _, _) | (_, _, 1..) => None,
        (a, d, _) if d == a => Some(false),
        (_, 0, _) => Some(true),
        _ => None,
    }
}

/// The locals an expression reads.
fn names_read(e: &Expr) -> HashSet<String> {
    let mut out = HashSet::new();
    crate::comptime::each_expr_node(e, &mut |node| {
        if let crate::comptime::Node::Expr(Expr::Var(n)) = node {
            out.insert(n.clone());
        }
    });
    out
}
