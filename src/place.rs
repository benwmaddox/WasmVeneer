//! Where the decompiler declares each local: right before its first use, in
//! the innermost block that holds every use.
//!
//! Wasm locals belong to the whole function, so where a declaration sits
//! changes no bytes, with two rules that keep the round trip exact:
//! - locals are numbered in source order, so declarations must come in index
//!   order; one that would come too late moves up to where it fits;
//! - `int x = e;` is the same code as `x = e;`, so the first use folds into
//!   the declaration when it is that assignment.
//!
//! And one rule for readers: a declaration with no value never sits inside a
//! loop, where it would look like a reset on each pass (wasm keeps the value).

use crate::ast::*;
use std::collections::HashMap;

/// A block, by the path to it: for each step, the statement index and which
/// of that statement's blocks. The function body is `[]`.
type Path = Vec<(usize, usize)>;

#[derive(Default)]
struct Scan {
    /// Every statement's place in source order, by block and index (the
    /// block's final value counts as index `stmts.len()`).
    order: HashMap<(Path, usize), u32>,
    /// Blocks that run again and again: loop and while bodies.
    loops: HashMap<Path, bool>,
    /// For each name, where it is read or written.
    uses: HashMap<String, Vec<(Path, usize)>>,
}

/// Declares `locals` (in index order, without values) inside `body`.
pub fn place_locals(body: &mut Block, locals: Vec<Local>) {
    let mut scan = Scan::default();
    let mut counter = 0;
    scan_block(body, &mut vec![], false, &mut counter, &mut scan);

    // (block, statement, folds into `int x = e;`)
    let mut at: Vec<(Path, usize, bool)> = Vec::with_capacity(locals.len());
    // Locals nothing uses go as late as they can: at the end of the body, or
    // just before the next local's declaration (see below).
    let mut unused = vec![false; locals.len()];
    for (i, l) in locals.iter().enumerate() {
        let Some(uses) = scan.uses.get(&l.name) else {
            unused[i] = true;
            at.push((vec![], body.stmts.len(), false));
            continue;
        };
        let mut block: Path = uses[0].0.clone();
        for (p, _) in uses {
            let n = block.iter().zip(p).take_while(|(a, b)| a == b).count();
            block.truncate(n);
        }
        let first = uses
            .iter()
            .map(|(p, k)| {
                if p.len() > block.len() {
                    p[block.len()].0
                } else {
                    *k
                }
            })
            .min()
            .unwrap();
        let fold = matches!(
            stmt_at(body, &block, first),
            Some(Stmt::Assign(n, e)) if *n == l.name && !mentions(e, &l.name)
        );
        if fold {
            at.push((block, first, true));
        } else {
            let (block, first) = out_of_loops(&scan, block, first);
            at.push((block, first, false));
        }
    }

    // Declarations must come in index order: move one up when it would come
    // after the next local's.
    // (An empty body has no statements: its start comes first.)
    // An unused local at the end of the body comes after everything, unless
    // the body ends in a value: then it sits just before that value.
    let end = scan
        .order
        .get(&(vec![], body.stmts.len()))
        .copied()
        .unwrap_or(u32::MAX);
    let key = |a: &(Path, usize, bool), last: bool| {
        if last {
            return (end, false);
        }
        (
            scan.order.get(&(a.0.clone(), a.1)).copied().unwrap_or(0),
            a.2,
        )
    };
    for i in (0..at.len().saturating_sub(1)).rev() {
        if key(&at[i], unused[i]) <= key(&at[i + 1], unused[i + 1]) {
            continue;
        }
        unused[i] = false;
        let (next_block, next_first, _) = at[i + 1].clone();
        let n = at[i]
            .0
            .iter()
            .zip(&next_block)
            .take_while(|(a, b)| a == b)
            .count();
        let first = if next_block.len() > n {
            next_block[n].0
        } else {
            next_first
        };
        let (block, first) = out_of_loops(&scan, next_block[..n].to_vec(), first);
        at[i] = (block, first, false);
    }

    // Deepest blocks first, so paths into a block stay right while its parents
    // change; within a block, from the end.
    let mut order: Vec<usize> = (0..locals.len()).collect();
    order.sort_by(|&a, &b| {
        at[b]
            .0
            .len()
            .cmp(&at[a].0.len())
            .then(at[b].1.cmp(&at[a].1))
            // A fold replaces its statement in place, before inserts push it along.
            .then(at[b].2.cmp(&at[a].2))
            .then(b.cmp(&a))
    });
    let mut locals: Vec<Option<Local>> = locals.into_iter().map(Some).collect();
    for i in order {
        let (path, k, fold) = &at[i];
        let mut l = locals[i].take().unwrap();
        let b = block_at(body, path);
        if *fold {
            let Stmt::Assign(_, e) = std::mem::replace(&mut b.stmts[*k], Stmt::Nop) else {
                unreachable!("fold checked above")
            };
            l.init = Some(e);
            b.stmts[*k] = Stmt::Local(l);
        } else {
            b.stmts.insert(*k, Stmt::Local(l));
        }
    }
}

/// A declaration with no value, moved out of any loop around it: before the
/// statement that holds the outermost loop.
fn out_of_loops(scan: &Scan, mut block: Path, first: usize) -> (Path, usize) {
    match (1..=block.len()).find(|j| scan.loops[&block[..*j].to_vec()]) {
        Some(j) => {
            let first = block[j - 1].0;
            block.truncate(j - 1);
            (block, first)
        }
        None => (block, first),
    }
}

fn scan_block(b: &mut Block, path: &mut Path, is_loop: bool, counter: &mut u32, scan: &mut Scan) {
    scan.loops.insert(path.clone(), is_loop);
    let n = b.stmts.len();
    for k in 0..=n {
        let (names, kids) = if k < n {
            stmt_parts(&mut b.stmts[k])
        } else if let Some(t) = &mut b.tail {
            let (mut names, mut kids) = (vec![], vec![]);
            expr_parts(t, &mut names, &mut kids);
            (names, kids)
        } else {
            break;
        };
        scan.order.insert((path.clone(), k), *counter);
        *counter += 1;
        for name in names {
            scan.uses
                .entry(name.clone())
                .or_default()
                .push((path.clone(), k));
        }
        for (c, (kid, l)) in kids.into_iter().enumerate() {
            path.push((k, c));
            scan_block(kid, path, l, counter, scan);
            path.pop();
        }
    }
}

/// The names a statement reads or writes itself, and the blocks inside it
/// (each marked when it is a loop body), in source order.
pub(crate) fn stmt_parts(s: &mut Stmt) -> (Vec<&mut String>, Vec<(&mut Block, bool)>) {
    let (mut names, mut kids) = (vec![], vec![]);
    match s {
        Stmt::Assign(n, e) => {
            names.push(n);
            expr_parts(e, &mut names, &mut kids);
        }
        Stmt::Local(Local { name, init, .. }) => {
            names.push(name);
            if let Some(e) = init {
                expr_parts(e, &mut names, &mut kids);
            }
        }
        Stmt::Expr(e)
        | Stmt::Let(_, e)
        | Stmt::BrIf(_, e)
        | Stmt::Return(Some(e))
        | Stmt::Br(_, Some(e)) => expr_parts(e, &mut names, &mut kids),
        Stmt::BrTable(_, _, v, i) => {
            if let Some(v) = v {
                expr_parts(v, &mut names, &mut kids);
            }
            expr_parts(i, &mut names, &mut kids);
        }
        Stmt::While { cond, body, .. } => {
            expr_parts(cond, &mut names, &mut kids);
            kids.push((body, true));
        }
        _ => {}
    }
    (names, kids)
}

pub(crate) fn expr_parts<'a>(
    e: &'a mut Expr,
    names: &mut Vec<&'a mut String>,
    kids: &mut Vec<(&'a mut Block, bool)>,
) {
    match e {
        Expr::Lit(..) => {}
        Expr::Var(n) => names.push(n),
        Expr::Tee(n, x) => {
            names.push(n);
            expr_parts(x, names, kids);
        }
        Expr::Unary(_, x) | Expr::Cast(x, _) => expr_parts(x, names, kids),
        Expr::Binary(_, a, b) => {
            expr_parts(a, names, kids);
            expr_parts(b, names, kids);
        }
        Expr::Call(_, xs) | Expr::Op { args: xs, .. } | Expr::Tuple(xs) => {
            xs.iter_mut().for_each(|x| expr_parts(x, names, kids))
        }
        Expr::BrIf { value, cond, .. } => {
            expr_parts(value, names, kids);
            expr_parts(cond, names, kids);
        }
        Expr::BrOn { value, .. } => expr_parts(value, names, kids),
        Expr::If {
            params,
            cond,
            then,
            els,
            ..
        } => {
            params
                .iter_mut()
                .for_each(|p| expr_parts(&mut p.init, names, kids));
            expr_parts(cond, names, kids);
            kids.push((then, false));
            if let Some(b) = els {
                kids.push((b, false));
            }
        }
        Expr::Block { params, body, .. } => {
            params
                .iter_mut()
                .for_each(|p| expr_parts(&mut p.init, names, kids));
            kids.push((body, false));
        }
        Expr::Loop { params, body, .. } => {
            params
                .iter_mut()
                .for_each(|p| expr_parts(&mut p.init, names, kids));
            kids.push((body, true));
        }
    }
}

fn block_at<'a>(b: &'a mut Block, path: &[(usize, usize)]) -> &'a mut Block {
    let Some(&(k, c)) = path.first() else {
        return b;
    };
    let n = b.stmts.len();
    let kids = if k < n {
        stmt_parts(&mut b.stmts[k]).1
    } else {
        let mut kids = vec![];
        expr_parts(
            b.tail.as_mut().expect("path into the tail"),
            &mut vec![],
            &mut kids,
        );
        kids
    };
    let kid = kids.into_iter().nth(c).expect("path into a block").0;
    block_at(kid, &path[1..])
}

fn stmt_at<'a>(b: &'a mut Block, path: &[(usize, usize)], k: usize) -> Option<&'a Stmt> {
    block_at(b, path).stmts.get(k).map(|s| &*s)
}

fn mentions(e: &Expr, name: &str) -> bool {
    let mut e = e.clone();
    let (mut names, mut kids) = (vec![], vec![]);
    expr_parts(&mut e, &mut names, &mut kids);
    if names.iter().any(|n| n.as_str() == name) {
        return true;
    }
    // Names inside nested blocks count too.
    kids.into_iter().any(|(b, _)| {
        let mut scan = Scan::default();
        scan_block(b, &mut vec![], false, &mut 0, &mut scan);
        scan.uses.contains_key(name)
    })
}
