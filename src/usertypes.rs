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
    /// see `text_room`
    text_at: Result<u64, String>,
    types: HashMap<&'static str, Info>,
    sigs: HashMap<String, Sig>,
    /// consts by name and their type (plain consts are `Vt::Lit`)
    consts: HashMap<String, Vt>,
    globals: HashMap<String, Ty>,
    /// consts made for literals used as a type, to place before the item that uses them
    made: Vec<Item>,
    count: usize,
    /// the function being checked, for errors
    func: String,
}

fn user(t: Ty) -> Option<&'static str> {
    match t {
        Ty::User(n) => Some(n),
        _ => None,
    }
}

fn vt(t: Ty) -> Vt {
    match t {
        Ty::User(n) => Vt::User(n),
        _ => Vt::Plain,
    }
}

/// `e as t` as source text, with parentheses only when `e` needs them.
/// "a Offset" to "an Offset" in a message: type names are filled in after the word "a".
fn articles(msg: String) -> String {
    let mut out = String::with_capacity(msg.len());
    let mut rest = msg.as_str();
    while let Some(i) = rest.find(" a ") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 3..];
        if after.starts_with(['A', 'E', 'I', 'O', 'U']) {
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
        let from = info.text_from.clone().expect("checked by the caller");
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
        let quoted = format!("\"{}\"", String::from_utf8_lossy(bytes));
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
    fn fit(&mut self, e: &mut Expr, got: Vt, want: Option<Ty>) -> R<Vt> {
        let Some(want) = want else { return Ok(got) };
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
            (Vt::Plain, Some(b)) => self.err(format!(
                "`{}` is a plain number, where a {b} is expected: write {b}.check(x), which traps when x is not \
                 one, or {b}.unchecked(x), which trusts you",
                crate::print::expr_text(e)
            )),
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
        self.fit(e, got, want)
    }

    fn expr_inner(
        &mut self,
        e: &mut Expr,
        env: &mut HashMap<String, Ty>,
        want: Option<Ty>,
    ) -> R<Vt> {
        if let Expr::Call(n, args) = e
            && args.is_empty()
            && let Some(bytes) = crate::parser::text_bytes(n)
        {
            let quoted = format!("\"{}\"", String::from_utf8_lossy(&bytes));
            if let Some(Ty::User(t)) = want {
                if self.info(t).text_from.is_some() {
                    self.literal_text(e, t, &bytes)?;
                    return Ok(Vt::User(t));
                }
                return self.err(format!(
                    "{quoted} cannot be written as a {t}: give {t} a `from(text s) : {} {{ ... }}`",
                    self.info(t).stored.name()
                ));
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
                        self.fit(a, ta, Some(ps[0]))?;
                        self.fit(b, tb, Some(ps[1]))?;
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
                    self.fit(a, ta, ty)?;
                    self.fit(b, tb, ty)?;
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
            Expr::Call(..) => self.call(e, env),
            Expr::Op { args, .. } | Expr::Tuple(args) => {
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
                let t1 = self.block(then, env, want)?;
                let want = want.or(match t1 {
                    Vt::User(n) => Some(Ty::User(n)),
                    _ => None,
                });
                let t2 = match els {
                    Some(b) => self.block(b, env, want)?,
                    None => Vt::Plain,
                };
                Ok(match want {
                    Some(t) => vt(t),
                    None if t1 == Vt::Lit && t2 == Vt::Lit => Vt::Lit,
                    None => Vt::Plain,
                })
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
                let t = self.block(body, env, want)?;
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
            // an instruction-like name or an unknown function: the compiler says which
            for a in args.iter_mut() {
                self.plain(a, env)?;
            }
            return Ok(Vt::Plain);
        };
        if sig.params.len() == args.len() {
            for (a, p) in args.iter_mut().zip(&sig.params) {
                if user(*p).is_some() {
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
        for s in &mut b.stmts {
            self.stmt(s, env)?;
        }
        match &mut b.tail {
            Some(t) => {
                if want.is_some() {
                    self.expr(t, env, want)
                } else {
                    self.expr(t, env, None)
                }
            }
            None => Ok(Vt::Plain),
        }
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
            }
            Stmt::While { cond, body, .. } => {
                self.plain(cond, env)?;
                self.block(body, env, None)?;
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
    fn func(&mut self, f: &mut Func) -> R<()> {
        self.func = f.name.clone();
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
        }
        let want = match f.results.as_slice() {
            [t] => Some(*t).filter(|t| user(*t).is_some()),
            _ => None,
        };
        let got = self.block(&mut f.body, &mut env, want)?;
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
    if !m.items.iter().any(|i| matches!(i, Item::UserType(_))) {
        return Ok(HashSet::new());
    }
    let mut l = Lower {
        types: HashMap::new(),
        sigs: HashMap::new(),
        consts: HashMap::new(),
        globals: HashMap::new(),
        made: vec![],
        count: 0,
        func: String::new(),
        text_at: text_room(m),
    };
    // The members become functions where the type was declared, so consts after it can call them.
    let mut items: Vec<Item> = vec![];
    let mut op_count = 0;
    for item in std::mem::take(&mut m.items) {
        let Item::UserType(t) = item else {
            items.push(item);
            continue;
        };
        let name: &'static str = Box::leak(t.name.clone().into_boxed_str());
        let mut info = Info {
            stored: t.stored,
            has_check: false,
            froms: vec![],
            ops_stored: HashSet::new(),
            ops: vec![],
            text_from: None,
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
    // Signatures and the types of consts and globals, as written.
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
                if i.params
                    .iter()
                    .map(|p| p.ty)
                    .chain(i.results.iter().copied())
                    .any(|t| user(t).is_some())
                {
                    return Err(format!(
                        "import {}: an import takes and gives plain wasm values, not types defined here",
                        i.name
                    ));
                }
            }
            Item::Global(g) => {
                if user(g.ty).is_some() {
                    return Err(format!(
                        "global {}: a global of a type defined here is not supported yet",
                        g.name
                    ));
                }
                l.globals.insert(g.name.clone(), g.ty);
            }
            Item::Const(c) => {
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
        match &mut item {
            Item::Func(f) if !members.contains(&f.name) => l.func(f)?,
            Item::Func(_) => {
                // a member's body works on stored values: it is how the type is made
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
                    l.plain(e, &mut env)?;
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
            Item::Func(f) => erase_func(f, &l.types),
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
    Ok(members)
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
