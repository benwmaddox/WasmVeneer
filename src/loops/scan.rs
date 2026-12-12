//! Scan and copy candidates. An index advancing by one is not necessarily
//! a byte stride: a byte load can address one field of a much larger record.
use super::*;

fn integer(e: &Expr) -> Option<u64> {
    match e {
        Expr::Lit(LitVal::Int(n), _) => (*n).try_into().ok(),
        _ => None,
    }
}

/// Change in the address for each unit increase of index. Other terms
/// must be constant over a pass. Reject masks, indirect accesses and calls.
fn stride(e: &Expr, index: &str, changes: &BTreeSet<String>) -> Option<u64> {
    match e {
        Expr::Var(n) if n == index => Some(1),
        Expr::Var(n) if !changes.contains(n) => Some(0),
        Expr::Lit(LitVal::Int(_), _) => Some(0),
        Expr::Binary(BinOp::Add, a, b) => {
            stride(a, index, changes)?.checked_add(stride(b, index, changes)?)
        }
        Expr::Binary(BinOp::Mul, a, b) => {
            if let Some(n) = integer(a) {
                n.checked_mul(stride(b, index, changes)?)
            } else {
                integer(b)?.checked_mul(stride(a, index, changes)?)
            }
        }
        Expr::Binary(BinOp::Shl, a, b) => {
            stride(a, index, changes)?.checked_shl(integer(b)?.try_into().ok()?)
        }
        _ => None,
    }
}

pub(super) fn increment(index: &str, e: &Expr) -> Option<u64> {
    let Expr::Binary(BinOp::Add, a, b) = e else {
        return None;
    };
    match (&**a, &**b) {
        (Expr::Var(n), delta) | (delta, Expr::Var(n)) if n == index => {
            integer(delta).filter(|n| *n > 0)
        }
        _ => None,
    }
}

pub(super) fn byte_scan(l: LoopRef<'_>) -> Option<&str> {
    let (cond, body, label) = counted(l)?;
    let [Stmt::Assign(index, v)] = without_branch(&body.stmts, label)? else {
        return None;
    };
    if body.tail.is_some() || !is_plus_one(index, v) {
        return None;
    }
    let changes = effects_of(Root::Expr(cond));
    if !changes.writes.is_empty() || changes.writes_memory || changes.exits {
        return None;
    }
    let mut load = None;
    Visit {
        arms: None,
        expr: &mut |e| {
            if let Expr::Op { name, args, .. } = e
                && matches!(
                    name.as_str(),
                    "i32.load8_s" | "i32.load8_u" | "i64.load8_s" | "i64.load8_u"
                )
            {
                load = args.first();
            }
        },
        stmt: &mut |_| {},
        inner: &mut |_| {},
    }
    .expr(cond);
    (stride(load?, index, &changes.writes) == Some(1)).then_some(index)
}

/// Only a direct, zero-offset byte comparison at the cursor supports
/// writing the suggested stop byte at the exclusive upper bound.
pub(super) fn sentinel(l: LoopRef, index: &str) -> Option<String> {
    let (Some(Expr::Binary(BinOp::AndAlso, bound, test)), _) = parts(l) else {
        return None;
    };
    let Expr::Binary(BinOp::Lt, x, end) = &**bound else {
        return None;
    };
    if !matches!(&**x, Expr::Var(n) if n == index)
        || !matches!(&**end, Expr::Lit(..) | Expr::Var(_))
    {
        return None;
    }
    if names_read(end).contains(index) {
        return None;
    }
    let Expr::Binary(BinOp::Ne, a, b) = &**test else {
        return None;
    };
    let (load, c) = match (&**a, &**b) {
        (load, Expr::Lit(LitVal::Int(c), _)) | (Expr::Lit(LitVal::Int(c), _), load) => (load, *c),
        _ => return None,
    };
    let Expr::Op {
        name,
        args,
        keys,
        imms,
    } = load
    else {
        return None;
    };
    let representable = match name.as_str() {
        "i32.load8_u" => u8::try_from(c).is_ok(),
        "i32.load8_s" => i8::try_from(c).is_ok(),
        _ => false,
    };
    if !representable
        || !imms.is_empty()
        || !keys.iter().all(|(k, _)| k == "align")
        || !matches!(args.as_slice(), [Expr::Var(n)] if n == index)
    {
        return None;
    }
    Some(format!(
        "hint: each pass tests `{}` and then the memory at `{index}`. Writing the value the scan stops at just past \
         the end, once before the loop (`i32.store8({}, {c});`), lets the loop be `while {}`: one test a pass, \
         when the cursor starts within the range and the memory past the end is free to write",
        short(bound),
        short(end),
        short(test)
    ))
}

pub(super) struct CopyLoop<'a> {
    pub index: &'a str,
    pub width: u64,
    pub total: Option<u64>,
}

fn starts_at_zero(f: &Func, l: LoopRef, index: &str) -> bool {
    let Some(i) = f.body.stmts.iter().position(|s| match (l, s) {
        (LoopRef::While(w), _) => std::ptr::eq(w, s),
        (LoopRef::Loop(e), Stmt::Expr(v)) => std::ptr::eq(e, v),
        _ => false,
    }) else {
        return false;
    };
    match i.checked_sub(1).and_then(|j| f.body.stmts.get(j)) {
        Some(Stmt::Assign(x, v)) => x == index && integer(v) == Some(0),
        Some(Stmt::Local(v)) => v.name == index && v.init.as_ref().and_then(integer) == Some(0),
        None => {
            // Later initializers could have assigned the index already.
            for local in f.locals.iter().rev() {
                if local.name == index {
                    return local.init.as_ref().is_none_or(|e| integer(e) == Some(0));
                }
                if local.init.is_some() {
                    return false;
                }
            }
            false
        }
        _ => false,
    }
}

/// Recognize both a source while and a decompiled top-tested loop.
fn counted(l: LoopRef<'_>) -> Option<(&Expr, &Block, Option<&str>)> {
    match l {
        LoopRef::While(Stmt::While { cond, body, .. }) => Some((cond, body, None)),
        LoopRef::Loop(Expr::Loop {
            body,
            label,
            params,
            ..
        }) if params.is_empty() => {
            let test = match (body.stmts.as_slice(), body.tail.as_deref()) {
                ([Stmt::Expr(e)], None) | ([], Some(e)) => e,
                _ => return None,
            };
            let Expr::If {
                cond,
                then,
                els: None,
                params,
                ..
            } = test
            else {
                return None;
            };
            params
                .is_empty()
                .then_some((cond, then, Some(label.as_str())))
        }
        _ => None,
    }
}

/// A decompiled bounds guard may split the load from the store. Require
/// the same index and limit as the loop and an unconditional trap on failure.
fn after_guard<'a>(stmts: &'a [Stmt], index: &Expr, end: &Expr) -> Option<&'a [Stmt]> {
    let [
        Stmt::Expr(Expr::If {
            cond,
            then,
            els: Some(other),
            params,
            ..
        }),
        Stmt::Unreachable,
    ] = stmts
    else {
        return Some(stmts);
    };
    if !params.is_empty()
        || then.tail.is_some()
        || other.tail.is_some()
        || !matches!(then.stmts.as_slice(), [Stmt::Unreachable])
    {
        return None;
    }
    let Expr::Op { name, args, .. } = &**cond else {
        return None;
    };
    (name == "i32.ge_u" && matches!(args.as_slice(), [i,n] if i == index && n == end))
        .then_some(&other.stmts)
}

fn scalar(e: &Expr) -> Option<(&str, &[Expr])> {
    let Expr::Op {
        name,
        imms,
        keys,
        args,
    } = e
    else {
        return None;
    };
    (imms.is_empty()
        && keys
            .iter()
            .all(|(k, _)| matches!(k.as_str(), "offset" | "align")))
    .then_some((name, args))
}

fn without_branch<'a>(stmts: &'a [Stmt], label: Option<&str>) -> Option<&'a [Stmt]> {
    match (label, stmts) {
        (None, _) => Some(stmts),
        (Some(label), [rest @ .., Stmt::Br(to, None)]) if to == label => Some(rest),
        _ => None,
    }
}

pub(super) fn copy<'a>(f: &Func, l: LoopRef<'a>) -> Option<CopyLoop<'a>> {
    let (Expr::Binary(BinOp::Lt, i, end), body, label) = counted(l)? else {
        return None;
    };
    let Expr::Var(index) = &**i else { return None };
    if body.tail.is_some()
        || !matches!(&**end, Expr::Var(_) | Expr::Lit(..))
        || !LOCAL_NAMES.with(|n| n.borrow().contains(index))
    {
        return None;
    }
    let (temp, rest) = match body.stmts.as_slice() {
        [Stmt::Assign(x, e), rest @ ..]
        | [
            Stmt::Local(Local {
                name: x,
                init: Some(e),
                ..
            }),
            rest @ ..,
        ] if x != index => (Some((x, e)), rest),
        other => (None, other),
    };
    let rest = after_guard(rest, i, end)?;
    let rest = without_branch(rest, label)?;
    let [Stmt::Expr(store), Stmt::Assign(x, step)] = rest else {
        return None;
    };
    let advance = increment(index, step)?;
    if x != index {
        return None;
    }
    let (store_name, [dst, value]) = scalar(store)? else {
        return None;
    };
    let mut changes = BTreeSet::from([index.clone()]);
    let load = match temp {
        None => value,
        Some((t, e))
            if matches!(value, Expr::Var(n) if n == t)
                && LOCAL_NAMES.with(|n| n.borrow().contains(t)) =>
        {
            changes.insert(t.clone());
            e
        }
        _ => return None,
    };
    if !names_read(end).is_disjoint(&changes) {
        return None;
    }
    let (load_name, [src]) = scalar(load)? else {
        return None;
    };
    let (ty, read) = load_name.split_once('.')?;
    let (to, write) = store_name.split_once('.')?;
    if ty != to {
        return None;
    }
    let width = match (ty, read, write) {
        ("i32" | "i64", "load8_u" | "load8_s", "store8") => 1,
        ("i32" | "i64", "load16_u" | "load16_s", "store16") => 2,
        ("i64", "load32_u" | "load32_s", "store32") | ("i32" | "f32", "load", "store") => 4,
        ("i64" | "f64", "load", "store") => 8,
        _ => return None,
    };
    if stride(src, index, &changes)?.checked_mul(advance)? != width
        || stride(dst, index, &changes)?.checked_mul(advance)? != width
    {
        return None;
    }
    let total = integer(end)
        .filter(|n| *n > 0 && n.is_multiple_of(advance) && starts_at_zero(f, l, index))
        .and_then(|n| (n / advance).checked_mul(width));
    Some(CopyLoop {
        index,
        width,
        total,
    })
}
