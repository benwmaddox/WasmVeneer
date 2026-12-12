//! Look for unused edges of fixed-stride records in initialized layout regions.
//! This is source evidence only. Numeric aliases and host accesses are invisible.
use super::*;
use crate::comptime::{Node, each_expr_node, each_node};

type Values<'a> = HashMap<&'a str, i128>;

fn number(e: &Expr, values: &Values) -> Option<usize> {
    match e {
        Expr::Lit(LitVal::Int(n), _) => (*n).try_into().ok(),
        Expr::Var(n) => (*values.get(n.as_str())?).try_into().ok(),
        _ => None,
    }
}

#[derive(Default)]
struct Table {
    size: usize,
    mentions: usize,
    reads: Vec<(usize, usize, usize)>, // stride, first byte, exclusive end
}

// Exactly one region, one scaled index and constant displacements.
fn address<'a>(
    e: &'a Expr,
    tables: &BTreeMap<&str, Table>,
    values: &Values,
) -> Option<(&'a str, usize, usize)> {
    let (mut base, mut stride, mut off) = (None, None, 0usize);
    let mut parts = vec![e];
    while let Some(e) = parts.pop() {
        match e {
            Expr::Binary(BinOp::Add, a, b) => parts.extend([a.as_ref(), b.as_ref()]),
            Expr::Var(n) if base.is_none() && tables.contains_key(n.as_str()) => {
                base = Some(n.as_str())
            }
            Expr::Binary(BinOp::Mul, a, b) if stride.is_none() => {
                stride = match (number(a, values), number(b, values)) {
                    (Some(s), None) | (None, Some(s)) if s > 1 => Some(s),
                    _ => return None,
                };
            }
            _ => off = off.checked_add(number(e, values)?)?,
        }
    }
    Some((base?, stride?, off))
}

#[derive(Default)]
struct Cursor {
    mentions: usize,
    advances: usize,
    invalid: bool,
    loads: Vec<(usize, usize)>,
}

fn inspect<'a>(f: &'a Func, tables: &mut BTreeMap<&str, Table>, values: &Values) {
    let mut cursors: HashMap<&str, Cursor> = HashMap::new();
    let mut locals: Vec<&Local> = f.locals.iter().collect();
    let mut visit = |node: Node<'a>| match node {
        Node::Stmt(Stmt::Local(l)) => locals.push(l),
        Node::Stmt(Stmt::Assign(n, e)) => {
            let c = cursors.entry(n).or_default();
            if let Expr::Binary(BinOp::Add, a, b) = e
                && matches!(a.as_ref(), Expr::Var(x) if x == n)
                && number(b, values) == Some(1)
            {
                c.advances += 1;
            } else {
                c.invalid = true;
            }
        }
        Node::Expr(Expr::Tee(n, _)) => cursors.entry(n).or_default().invalid = true,
        Node::Expr(Expr::Var(n)) => {
            cursors.entry(n).or_default().mentions += 1;
            if let Some(t) = tables.get_mut(n.as_str()) {
                t.mentions += 1;
            }
        }
        Node::Expr(Expr::Op {
            name, keys, args, ..
        }) => {
            let mut offset = 0;
            for (key, imm) in keys {
                if key == "offset" {
                    offset = match imm {
                        Imm::Num(v) => usize::try_from(*v).unwrap_or(usize::MAX),
                        Imm::Word(n) => {
                            if let Some(t) = tables.get_mut(n.as_str()) {
                                t.mentions += 1;
                            }
                            values
                                .get(n.as_str())
                                .and_then(|v| usize::try_from(*v).ok())
                                .unwrap_or(usize::MAX)
                        }
                    };
                }
            }
            let Some(row) = crate::instr::row(name).filter(|r| r.mem && name.contains(".load"))
            else {
                return;
            };
            let Some(addr) = args.first() else { return };
            let width = 1usize << row.align;
            if let Expr::Var(n) = addr {
                cursors.entry(n).or_default().loads.push((offset, width));
            } else if let Some((base, stride, start)) = address(addr, tables, values) {
                let first = start.saturating_add(offset);
                tables.get_mut(base).unwrap().reads.push((
                    stride,
                    first,
                    first.saturating_add(width),
                ));
            }
        }
        _ => {}
    };
    for l in &f.locals {
        if let Some(e) = &l.init {
            each_expr_node(e, &mut visit);
        }
    }
    each_node(&f.body, &mut visit);
    for l in locals {
        let Some((base, stride, start)) = l.init.as_ref().and_then(|e| address(e, tables, values))
        else {
            continue;
        };
        let Some(c) = cursors.get(l.name.as_str()) else {
            continue;
        };
        // Account for every use. For a forward scan reserve the entire remainder of the row.
        if c.invalid || c.loads.is_empty() || c.mentions != c.loads.len() + c.advances {
            continue;
        }
        let first = c
            .loads
            .iter()
            .map(|&(o, _)| start.saturating_add(o))
            .min()
            .unwrap();
        let mut end = c
            .loads
            .iter()
            .map(|&(o, w)| start.saturating_add(o).saturating_add(w))
            .max()
            .unwrap();
        if c.advances > 0 {
            end = end.max(stride);
        }
        tables
            .get_mut(base)
            .unwrap()
            .reads
            .push((stride, first, end));
    }
}

pub(crate) fn record_hints(
    m: &Module,
    consts: &[(String, Ty, i128)],
    facts: &mut crate::Facts,
) -> Vec<String> {
    let mut memories = m.items.iter().filter_map(|i| {
        if let Item::Memory(mem) = i {
            Some(mem)
        } else {
            None
        }
    });
    if memories.next().is_none_or(|mem| mem.long) || memories.next().is_some() {
        return vec![];
    }
    let values: Values = consts.iter().map(|(n, _, v)| (n.as_str(), *v)).collect();
    let mut tables = BTreeMap::new();
    for (n, _, start) in consts {
        let Some(&size) = values.get(format!("{n}.size").as_str()) else {
            continue;
        };
        let Some(&end) = values.get(format!("{n}.end").as_str()) else {
            continue;
        };
        if *start < 0 || size <= 0 || start.checked_add(size) != Some(end) {
            continue;
        }
        if m.items.iter().any(|i| {
            let Item::Data(d) = i else { return false };
            let Some((_, addr)) = &d.active else {
                return false;
            };
            number(addr, &values)
                .is_some_and(|a| a as i128 <= *start && a as i128 + d.bytes.len() as i128 >= end)
        }) {
            tables.insert(
                n.as_str(),
                Table {
                    size: size as usize,
                    ..Default::default()
                },
            );
        }
    }
    if tables.is_empty() {
        return vec![];
    }
    for item in &m.items {
        let mut other = |node: Node| {
            if let Node::Expr(Expr::Var(n)) = node
                && let Some(t) = tables.get_mut(n.as_str())
            {
                t.mentions += 1;
            }
        };
        match item {
            Item::Func(f) => inspect(f, &mut tables, &values),
            Item::Build(b) => each_node(b, &mut other),
            Item::Global(Global { init: Some(e), .. }) => each_expr_node(e, &mut other),
            Item::Const(c)
                if !c.name.ends_with(".end")
                    && !values.contains_key(format!("{}.size", c.name).as_str()) =>
            {
                each_expr_node(&c.value, &mut other)
            }
            _ => {}
        }
    }
    let mut hints = vec![];
    for (name, t) in tables {
        let Some(&(stride, _, _)) = t.reads.first() else {
            continue;
        };
        if t.mentions != t.reads.len()
            || t.size % stride != 0
            || t.size / stride < 2
            || t.reads
                .iter()
                .any(|&(s, _, end)| s != stride || end > stride)
        {
            continue;
        }
        let first = t.reads.iter().map(|&(_, a, _)| a).min().unwrap();
        let end = t.reads.iter().map(|&(_, _, b)| b).max().unwrap();
        let rows = t.size / stride;
        let packed = end - first;
        if packed == stride {
            continue;
        }
        let trailing = stride - end;
        let bytes = |n| if n == 1 { "byte" } else { "bytes" };
        let edges = match (first, trailing) {
            (0, n) => format!("last {n} {}", bytes(n)),
            (n, 0) => format!("first {n} {}", bytes(n)),
            (a, b) => format!("first {a} {} and last {b} {}", bytes(a), bytes(b)),
        };
        let savings = rows * (stride - packed);
        facts.findings.push(
            crate::Finding::new(
                "packing",
                format!("Pack {name} (stride {stride} -> {packed})"),
                "estimated",
            )
            .metric("data_bytes_saved", savings)
            .metric("rows", rows)
            .metric("table", name)
            .metric("stride", stride)
            .metric("packed_stride", packed)
            .metric("prefix", first)
            .metric("suffix", trailing)
            .warn(format!("Check host and alias reads of {edges}.")),
        );
        hints.push(format!(
            "{name}: {rows} rows, stride {stride}. Named reads start at +{first}. \
             Check whether you can omit the {edges} of each row. \
             Packing to stride {packed} could save {savings} data bytes. \
             Verify row bounds, aliases and host reads before updating the data and index calculation."
        ));
    }
    hints
}
