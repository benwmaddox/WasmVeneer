//! Label anonymous parameters by the operations that consume them. Only
//! direct addresses qualify, so an index in base + index is never a pointer.
use crate::ast::*;
use crate::comptime::{Node, each_node};
use std::collections::{HashMap, HashSet};

pub(super) fn name_parameters(
    f: &mut Func,
    taken: &mut HashSet<String>,
    original: &HashMap<u32, String>,
) {
    let mut roles = HashMap::new();
    each_node(&f.body, &mut |node| match node {
        Node::Expr(Expr::Op { name, args, .. }) => {
            let Some(Expr::Var(addr)) = args.first() else {
                return;
            };
            let Some((_, op)) = name.split_once('.') else {
                return;
            };
            let role = if op.starts_with("load") {
                "src"
            } else if op.starts_with("store") {
                "dst"
            } else {
                return;
            };
            roles
                .entry(addr.clone())
                .and_modify(|old| {
                    if *old != role {
                        *old = "ptr";
                    }
                })
                .or_insert(role);
        }
        Node::Stmt(Stmt::While {
            cond: Expr::Binary(BinOp::Ne, lhs, zero),
            body,
            ..
        }) => {
            if let Expr::Var(n) = &**lhs
                && matches!(&**zero, Expr::Lit(LitVal::Int(0), _))
                && let Some(Stmt::Assign(to, Expr::Binary(BinOp::Sub, from, one))) =
                    body.stmts.last()
                && n == to
                && matches!(&**from, Expr::Var(v) if v == n)
                && matches!(&**one, Expr::Lit(LitVal::Int(1), _))
            {
                roles.entry(n.clone()).or_insert("count");
            }
        }
        _ => {}
    });
    let mut rename = HashMap::new();
    for (i, p) in f.params.iter_mut().enumerate() {
        if original.contains_key(&(i as u32)) {
            continue;
        }
        if let Some(role) = roles.get(&p.name) {
            let mut name = role.to_string();
            let mut suffix = 2;
            while !taken.insert(name.clone()) {
                name = format!("{role}_{suffix}");
                suffix += 1;
            }
            rename.insert(std::mem::replace(&mut p.name, name.clone()), name);
        }
    }
    if !rename.is_empty() {
        super::lifetimes::visit_block(&mut f.body, &mut |name| {
            if let Some(new) = rename.get(name) {
                name.clone_from(new);
            }
        });
    }
}
