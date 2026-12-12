//! Which bytes of each layout region the module's own code can reach at run time, for the report: a table
//! larger than any index into it can reach (`YEARS: 10240 * 4` when the year is at most 9999) is memory, and
//! when it holds data, module bytes, that nothing uses.
//!
//! Each read and write the type checks saw (`usertypes::Access`) has the bytes it can touch when the range facts
//! say. Each is counted for the regions it lands in; one whose bytes are not known is counted against every
//! region its address is made from: by name, through locals and params it was given to, and through results of
//! functions that return one. Unknown accesses with no identifiable region suppress all shrink suggestions.

use crate::ast::*;
use crate::comptime::{Node, each_expr_node, each_node};
use crate::usertypes::Access;
use std::collections::{HashMap, HashSet};

/// The regions each name can hold an address in, worked out on the module as `usertypes::lower` leaves it
/// (before consts become numbers, so region names are still there to find).
pub struct Mentions {
    memory: Option<String>,
    regions: HashSet<String>,
    consts: HashMap<String, HashSet<String>>,
    /// (function, local or param)
    locals: HashMap<(String, String), HashSet<String>>,
    results: HashMap<String, HashSet<String>>,
}

impl Mentions {
    pub fn of_module(m: &Module) -> Mentions {
        let names: HashSet<&str> = m
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Const(c) => Some(c.name.as_str()),
                _ => None,
            })
            .collect();
        // a layout region is a const with a `.size` and an `.end` beside it
        let regions = names
            .iter()
            .filter(|n| {
                names.contains(format!("{n}.size").as_str())
                    && names.contains(format!("{n}.end").as_str())
            })
            .map(|n| n.to_string())
            .collect();
        let mut out = Mentions {
            memory: m.items.iter().find_map(|item| match item {
                Item::Memory(mem) => Some(mem.name.clone()),
                _ => None,
            }),
            regions,
            consts: HashMap::new(),
            locals: HashMap::new(),
            results: HashMap::new(),
        };
        let params: HashMap<&str, Vec<&str>> = m
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Func(f) => Some((
                    f.name.as_str(),
                    f.params.iter().map(|p| p.name.as_str()).collect(),
                )),
                _ => None,
            })
            .collect();
        // until nothing more is learned: each pass can only add, and there are finitely many names
        loop {
            let mut changed = false;
            let mut add = |set: &mut HashSet<String>, more: HashSet<String>| {
                for r in more {
                    changed |= set.insert(r);
                }
            };
            for item in &m.items {
                match item {
                    Item::Const(c) => {
                        let more = out.expr("", &c.value);
                        add(out.consts.entry(c.name.clone()).or_default(), more);
                    }
                    Item::Func(f) => {
                        let mut found: Vec<(Target, HashSet<String>)> = vec![];
                        for l in &f.locals {
                            if let Some(e) = &l.init {
                                found.push((Target::Local(l.name.clone()), out.expr(&f.name, e)));
                            }
                        }
                        if let Some(t) = &f.body.tail {
                            found.push((Target::Result, out.expr(&f.name, t)));
                        }
                        each_node(&f.body, &mut |node| match node {
                            Node::Stmt(Stmt::Assign(n, e)) => {
                                found.push((Target::Local(n.clone()), out.expr(&f.name, e)))
                            }
                            Node::Stmt(Stmt::Let(ns, e)) => {
                                for n in ns {
                                    found.push((Target::Local(n.clone()), out.expr(&f.name, e)));
                                }
                            }
                            Node::Stmt(Stmt::Local(l)) => {
                                if let Some(e) = &l.init {
                                    found.push((
                                        Target::Local(l.name.clone()),
                                        out.expr(&f.name, e),
                                    ));
                                }
                            }
                            Node::Stmt(Stmt::Return(Some(e))) => {
                                found.push((Target::Result, out.expr(&f.name, e)))
                            }
                            Node::Stmt(Stmt::Br(l, Some(e))) if l == "fn" => {
                                found.push((Target::Result, out.expr(&f.name, e)))
                            }
                            Node::Expr(Expr::Tee(n, e)) => {
                                found.push((Target::Local(n.clone()), out.expr(&f.name, e)))
                            }
                            Node::Expr(Expr::Call(g, args)) => {
                                if let Some(ps) = params.get(g.as_str()) {
                                    for (p, a) in ps.iter().zip(args) {
                                        found.push((
                                            Target::Param(g.clone(), p.to_string()),
                                            out.expr(&f.name, a),
                                        ));
                                    }
                                }
                            }
                            _ => {}
                        });
                        for (t, more) in found {
                            let set = match t {
                                Target::Local(n) => {
                                    out.locals.entry((f.name.clone(), n)).or_default()
                                }
                                Target::Param(g, p) => out.locals.entry((g, p)).or_default(),
                                Target::Result => out.results.entry(f.name.clone()).or_default(),
                            };
                            add(set, more);
                        }
                    }
                    _ => {}
                }
            }
            if !changed {
                return out;
            }
        }
    }

    /// The regions an expression in function `func` can hold an address in.
    fn expr(&self, func: &str, e: &Expr) -> HashSet<String> {
        let mut out = HashSet::new();
        let mut name = |n: &str| {
            // (a region is itself only: its value is written from the region before it)
            if self.regions.contains(n) {
                out.insert(n.to_string());
                return;
            }
            for set in [
                self.consts.get(n),
                self.locals.get(&(func.to_string(), n.to_string())),
            ]
            .into_iter()
            .flatten()
            {
                out.extend(set.iter().cloned());
            }
        };
        each_expr_node(e, &mut |node| match node {
            Node::Expr(Expr::Var(n)) => name(n),
            Node::Expr(Expr::Call(g, _)) => {
                if let Some(set) = self.results.get(g) {
                    for r in set {
                        name(r);
                    }
                }
            }
            _ => {}
        });
        out
    }
}

enum Target {
    Local(String),
    Param(String, String),
    Result,
}

/// The report's lines: each region whose known reads and writes leave bytes unreached. `kept` gives each
/// const's value once worked out (`comptime::resolve_keeping`).
pub fn lines(
    mentions: &Mentions,
    accesses: &[Access],
    kept: &[(String, Ty, i128)],
    facts: &mut crate::Facts,
) -> Vec<String> {
    let value = |n: &str| kept.iter().find(|k| k.0 == n).map(|k| k.2);
    let mut regions: Vec<(&str, i128, i128)> = mentions
        .regions
        .iter()
        .filter_map(|r| Some((r.as_str(), value(r)?, value(&format!("{r}.end"))?)))
        .filter(|r| r.2 > r.1)
        .collect();
    regions.sort_by_key(|r| r.1);
    // per region: the lowest and highest byte reached, and the access that reaches furthest; or unknown
    let mut reach: HashMap<&str, Option<(i128, i128, &Access)>> = HashMap::new();
    for a in accesses {
        if a.memory.is_some() && a.memory != mentions.memory {
            continue;
        }
        match a.span {
            Some((lo, hi)) => {
                for (r, start, end) in &regions {
                    if lo < *end && hi >= *start {
                        let (lo, hi) = (lo.max(*start), hi.min(end - 1));
                        match reach.entry(r).or_insert(Some((lo, hi, a))) {
                            Some(got) => {
                                got.0 = got.0.min(lo);
                                if hi > got.1 {
                                    got.1 = hi;
                                    got.2 = a;
                                }
                            }
                            None => {}
                        }
                    }
                }
            }
            None => {
                let possible = mentions.expr(&a.func, &a.addr);
                if possible.is_empty() {
                    // A dynamic pointer without a known origin could address any region.
                    return Vec::new();
                }
                for r in possible {
                    if let Some((r, ..)) = regions.iter().find(|x| x.0 == r) {
                        reach.insert(r, None);
                    }
                }
            }
        }
    }
    let mut out = vec![];
    for (r, start, end) in &regions {
        let Some(Some((lo, hi, a))) = reach.get(r) else {
            continue;
        };
        let size = end - start;
        let unused = size - (hi - lo + 1);
        // (a few bytes of padding are not worth a line)
        if unused < 8 {
            continue;
        }
        let (lo, hi) = (lo - start, hi - start);
        let ends = match (lo > 0, hi < size - 1) {
            (true, true) => format!("the first {lo} and last {} bytes", size - 1 - hi),
            (true, false) => format!("the first {lo} bytes"),
            _ => format!("the last {} bytes", size - 1 - hi),
        };
        let rebase = if lo > 0 {
            format!(" Removing the prefix requires adjusting addresses by {lo} bytes.")
        } else {
            String::new()
        };
        facts.findings.push(
            crate::Finding::new("region", format!("Trim {ends} of {r}"), "estimated")
                .metric("layout_bytes_saved", unused as u64)
                .warn("Check host access and rebase offsets."),
        );
        out.push(format!(
            "{r} is {size} bytes, but every read and write of it reaches only bytes {lo} to {hi} (the furthest: \
             `{}` in fn {}), so {ends} are never used by the tracked accesses. Potential layout saving: \
             {unused} bytes.{rebase}",
            a.what, a.func
        ));
    }
    if !out.is_empty() {
        out.push(
            "(assumes pointers derived from other regions stay in them. Check host use, data and offsets \
             before shrinking. Layout savings do not directly measure wasm bytes.)"
                .into(),
        );
    }
    out
}

/// The report's lines for record fields of a type with a range kept in more bytes than the range needs:
/// `record Month { int name; MonthNumber month; }` with MonthNumber 1 to 12 in 4 bytes, where 1 would do.
/// Only what the types say is used, so nothing has to be seen at run time; the writer decides (a narrower
/// field moves the fields after it, and the record's size, which tables are laid out by).
pub fn field_lines(
    records: &[crate::parser::RecordInfo],
    ranges: &HashMap<String, crate::usertypes::Span>,
    facts: &mut crate::Facts,
) -> Vec<String> {
    let mut out = vec![];
    for r in records {
        let size: u32 = r.fields.iter().map(|f| f.1).sum();
        let mut seen = HashSet::new();
        for (field, bytes, user) in &r.fields {
            let Some(t) = user else { continue };
            if !seen.insert((t, bytes)) {
                continue;
            }
            let Some(&(lo, hi)) = ranges.get(*t) else {
                continue;
            };
            // the narrowest word that holds lo to hi
            if let Some((word, need)) = crate::parser::narrow_word((lo, hi))
                && need < *bytes
            {
                let fields: Vec<_> = r
                    .fields
                    .iter()
                    .filter(|(_, width, ty)| ty == user && width == bytes)
                    .map(|(name, _, _)| name.as_str())
                    .collect();
                let description = if fields.len() == 1 {
                    format!("field {field} is a {t}")
                } else {
                    format!("fields {} each use a {t}", fields.join(", "))
                };
                let saving = (bytes - need) * fields.len() as u32;
                facts.findings.push(
                    crate::Finding::new(
                        "field",
                        format!("Store {}.{} as {word}", r.name, fields.join(", ")),
                        "estimated",
                    )
                    .metric("bytes_per_record_saved", saving)
                    .warn("Check offsets, strides and host layout."),
                );
                out.push(format!(
                    "record {}: {description} ({lo} to {hi}) kept in {bytes} bytes, where {word} would hold \
                     it in {need}: {} would be {} bytes instead of {size}. Changing the stored word affects every field of that type. Check later field offsets, array strides and the host layout before changing it.",
                    r.name,
                    r.name,
                    size - saving
                ));
            }
        }
    }
    out
}
