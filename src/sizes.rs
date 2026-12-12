//! The size part of the report: where a module's bytes go. Size contests and size tools (twiggy, Bloaty,
//! wasm-opt's metrics) start from the same question, which items hold the bytes, so this lists the code and data
//! split, the largest functions and the data by table.
//!
//! The data is named by the program's own consts: a const used to address memory (in a load, a store, an
//! `offset=`, or a value or function result that ends up there) marks where a table starts, and each data byte
//! belongs to the nearest such const at or below it. Zero bytes are counted too, since a table that is mostly
//! zero may be cheaper to fill while running than to ship.

use crate::ast::*;
use std::collections::{BTreeMap, HashMap, HashSet};

/// Bytes `bytes` take gzipped at the highest level: a deflate stream plus gzip's 18 bytes of header and
/// trailer. Sites and contests that rank gzipped size may use another compressor (zopfli finds a few percent
/// more), so this is close rather than exact.
pub fn gzipped(bytes: &[u8]) -> usize {
    miniz_oxide::deflate::compress_to_vec(bytes, 10).len() + 18
}

/// A module's sizes, for comparing two builds (`report --against`).
pub struct Measures {
    pub shipped: usize,
    pub gzipped: usize,
    pub code: usize,
    pub data: usize,
    /// Each function body's bytes, by debug name, else export name, else `function N`.
    pub funcs: Vec<(String, usize)>,
}

/// The sizes `compare` looks at.
pub fn measure(wasm: &[u8]) -> Result<Measures, String> {
    let stripped = crate::without_custom_sections(wasm)?;
    let mut imported_funcs = 0u32;
    let mut bodies: Vec<(u32, usize)> = vec![];
    let mut names: HashMap<u32, String> = HashMap::new();
    let mut exports: HashMap<u32, String> = HashMap::new();
    let mut data = 0;
    for p in wasmparser::Parser::new(0).parse_all(wasm) {
        match p.map_err(|e| e.to_string())? {
            wasmparser::Payload::ImportSection(r) => {
                for imp in r.into_imports() {
                    if let wasmparser::TypeRef::Func(_) = imp.map_err(|e| e.to_string())?.ty {
                        imported_funcs += 1;
                    }
                }
            }
            wasmparser::Payload::ExportSection(r) => {
                for e in r.into_iter().flatten() {
                    if e.kind == wasmparser::ExternalKind::Func {
                        exports.entry(e.index).or_insert_with(|| e.name.to_string());
                    }
                }
            }
            wasmparser::Payload::DataSection(r) => {
                data += (r.range().end - r.range().start) as usize
            }
            wasmparser::Payload::CodeSectionEntry(body) => bodies.push((
                imported_funcs + bodies.len() as u32,
                (body.range().end - body.range().start) as usize,
            )),
            wasmparser::Payload::CustomSection(c) if c.name() == "name" => {
                if let wasmparser::KnownCustom::Name(r) = c.as_known() {
                    for sub in r.into_iter().flatten() {
                        if let wasmparser::Name::Function(map) = sub {
                            for n in map.into_iter().flatten() {
                                names.insert(n.index, n.name.to_string());
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok(Measures {
        shipped: stripped.len(),
        gzipped: gzipped(&stripped),
        code: bodies.iter().map(|b| b.1).sum(),
        data,
        funcs: bodies
            .iter()
            .map(|(i, n)| {
                let name = names
                    .get(i)
                    .or(exports.get(i))
                    .cloned()
                    .unwrap_or_else(|| format!("function {i}"));
                (name, *n)
            })
            .collect(),
    })
}

/// Count operators in the final binaries, including instructions inserted or removed after inlining.
fn static_work(wasm: &[u8]) -> Result<(usize, usize), String> {
    use wasmparser::Operator as Op;
    let (mut ops, mut calls) = (0, 0);
    for payload in wasmparser::Parser::new(0).parse_all(wasm) {
        if let wasmparser::Payload::CodeSectionEntry(body) = payload.map_err(|e| e.to_string())? {
            for op in body.get_operators_reader().map_err(|e| e.to_string())? {
                ops += 1;
                if matches!(
                    op.map_err(|e| e.to_string())?,
                    Op::Call { .. }
                        | Op::CallIndirect { .. }
                        | Op::CallRef { .. }
                        | Op::ReturnCall { .. }
                        | Op::ReturnCallIndirect { .. }
                        | Op::ReturnCallRef { .. }
                ) {
                    calls += 1;
                }
            }
        }
    }
    Ok((ops, calls))
}

/// Ask for each build once, keeping only the balanced totals for the next comparison.
pub(crate) fn compare_goals(
    mut build: impl FnMut(crate::Goal) -> Result<Vec<u8>, String>,
) -> Result<String, String> {
    use crate::Goal;
    let mut out =
        String::from("\ngoal comparison (bytes without custom sections, changes from balanced):\n");
    let mut baseline = None;
    out.push_str(
        "  goal       shipped   change     gzip   change     code     data      ops    calls\n",
    );
    for goal in [Goal::Balanced, Goal::Size, Goal::Speed] {
        let name = goal.name();
        let wasm = build(goal)?;
        let m = measure(&wasm)?;
        let (shipped, gzipped) = *baseline.get_or_insert((m.shipped, m.gzipped));
        let (ops, calls) = static_work(&wasm)?;
        out.push_str(&format!(
            "  {name:<8} {:>9} {:+8} {:>8} {:+8} {:>8} {:>8} {ops:>8} {calls:>8}\n",
            m.shipped,
            m.shipped as i64 - shipped as i64,
            m.gzipped,
            m.gzipped as i64 - gzipped as i64,
            m.code,
            m.data
        ));
    }
    out.push_str("  Code counts function body bytes. Gzip uses the same deflate estimate as the size report.\n");
    out.push_str("  Ops and call sites are static counts across all branches. Benchmark each build for timing.\n");
    Ok(out)
}

/// What changed from `old` to `new`: the totals, then the functions that grew or shrank most, matched by name
/// (a stripped module names only its exports, so the rest are matched by number, which is a guess).
pub fn compare(old: &Measures, new: &Measures) -> Vec<String> {
    let change = |a: usize, b: usize| {
        let d = b as i64 - a as i64;
        let pct = if a == 0 {
            String::new()
        } else {
            format!(", {:+.1}%", d as f64 * 100.0 / a as f64)
        };
        format!("{a} -> {b} ({d:+}{pct})")
    };
    let mut out = vec![
        format!("shipped bytes: {}", change(old.shipped, new.shipped)),
        format!("gzipped: {}", change(old.gzipped, new.gzipped)),
        format!(
            "function bodies: {}; data: {}",
            change(old.code, new.code),
            change(old.data, new.data)
        ),
    ];
    let old_funcs: BTreeMap<&str, usize> =
        old.funcs.iter().map(|(n, s)| (n.as_str(), *s)).collect();
    let new_funcs: BTreeMap<&str, usize> =
        new.funcs.iter().map(|(n, s)| (n.as_str(), *s)).collect();
    let mut moved: Vec<(i64, String)> = vec![];
    for (name, &b) in &new_funcs {
        match old_funcs.get(name) {
            Some(&a) if a != b => moved.push((b as i64 - a as i64, format!("{name} {a} -> {b}"))),
            None => moved.push((b as i64, format!("{name} new, {b}"))),
            _ => {}
        }
    }
    for (name, &a) in &old_funcs {
        if !new_funcs.contains_key(name) {
            moved.push((-(a as i64), format!("{name} gone, was {a}")));
        }
    }
    moved.sort_by_key(|m| std::cmp::Reverse(m.0.abs()));
    if !moved.is_empty() {
        out.push(format!(
            "functions that changed most (bytes): {}{}",
            moved
                .iter()
                .take(8)
                .map(|m| m.1.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            if moved.len() > 8 {
                format!(", and {} more", moved.len() - 8)
            } else {
                String::new()
            }
        ));
    } else {
        out.push("no function body changed size".to_string());
    }
    out
}

/// The kind of a hint or suggestion line, for counting them across two reports: the text with code in
/// backticks and numbers left out, so `l3` and `line_end`, or 24 and 25 bytes, count as one kind.
fn hint_kind(line: &str) -> String {
    let mut kind = String::new();
    let mut in_code = false;
    let mut last_digit = false;
    for c in line.trim().chars() {
        if c == '`' {
            if !in_code {
                kind.push_str("`…`");
            }
            in_code = !in_code;
        } else if !in_code {
            if c.is_ascii_digit() {
                if !last_digit {
                    kind.push('N');
                }
                last_digit = true;
                continue;
            }
            kind.push(c);
        }
        last_digit = false;
    }
    kind.chars().take(90).collect()
}

/// How the hints and suggestions of two reports differ, counted by kind.
pub fn compare_hints(old_report: &str, new_report: &str) -> Vec<String> {
    let count = |r: &str| {
        let mut m: BTreeMap<String, (usize, String)> = BTreeMap::new();
        for l in r.lines().map(str::trim) {
            if l.starts_with("hint:") || l.starts_with("suggestion:") {
                let e = m.entry(hint_kind(l)).or_insert((0, l.to_string()));
                e.0 += 1;
            }
        }
        m
    };
    let (old, new) = (count(old_report), count(new_report));
    let mut out = vec![];
    let kinds: std::collections::BTreeSet<&String> = old.keys().chain(new.keys()).collect();
    for k in kinds {
        let a = old.get(k).map_or(0, |e| e.0);
        let b = new.get(k).map_or(0, |e| e.0);
        if a != b {
            let example = new
                .get(k)
                .or(old.get(k))
                .map(|e| e.1.as_str())
                .unwrap_or("");
            let short: String = example.chars().take(110).collect();
            let more = if example.chars().count() > 110 {
                "..."
            } else {
                ""
            };
            out.push(format!("{a} -> {b}: {short}{more}"));
        }
    }
    if out.is_empty() {
        out.push("the same hints and suggestions, in the same numbers".to_string());
    }
    out
}

pub fn breakdown(
    wasm: &[u8],
    consts: &[(String, Ty, i128)],
    addresses: &HashSet<String>,
) -> Result<Vec<String>, String> {
    let stripped = crate::without_custom_sections(wasm)?;
    let shipped = stripped.len();
    // the code and data sections' bytes, to compress each alone
    let mut code_section: &[u8] = &[];
    let mut data_section: &[u8] = &[];
    let mut names_bytes = 0;
    let mut data_bytes = 0;
    let mut imported_funcs = 0u32;
    let mut bodies: Vec<(u32, usize)> = vec![];
    let mut func_names: HashMap<u32, String> = HashMap::new();
    let mut export_names: HashMap<u32, String> = HashMap::new();
    // active segments at a fixed address: (address, bytes)
    let mut segments: Vec<(i128, Vec<u8>)> = vec![];
    for p in wasmparser::Parser::new(0).parse_all(wasm) {
        match p.map_err(|e| e.to_string())? {
            wasmparser::Payload::ImportSection(r) => {
                for imp in r.into_imports() {
                    if let wasmparser::TypeRef::Func(_) = imp.map_err(|e| e.to_string())?.ty {
                        imported_funcs += 1;
                    }
                }
            }
            // exported functions may have no debug name; their export name will do
            wasmparser::Payload::ExportSection(r) => {
                for e in r {
                    let e = e.map_err(|e| e.to_string())?;
                    if e.kind == wasmparser::ExternalKind::Func {
                        export_names
                            .entry(e.index)
                            .or_insert_with(|| e.name.to_string());
                    }
                }
            }
            wasmparser::Payload::CodeSectionStart {
                unchecked_range: r, ..
            } => code_section = wasm.get(r.start as usize..r.end as usize).unwrap_or(&[]),
            wasmparser::Payload::DataSection(r) => {
                data_bytes += (r.range().end - r.range().start) as usize;
                data_section = &wasm[r.range().start as usize..r.range().end as usize];
                for d in r {
                    let d = d.map_err(|e| e.to_string())?;
                    if let wasmparser::DataKind::Active { offset_expr, .. } = d.kind {
                        let mut ops = offset_expr.get_operators_reader();
                        if let Ok(wasmparser::Operator::I32Const { value }) = ops.read() {
                            segments.push((value as u32 as i128, d.data.to_vec()));
                        }
                    }
                }
            }
            wasmparser::Payload::CodeSectionEntry(body) => bodies.push((
                imported_funcs + bodies.len() as u32,
                (body.range().end - body.range().start) as usize,
            )),
            wasmparser::Payload::CustomSection(c) if c.name() == "name" => {
                names_bytes += (c.range().end - c.range().start) as usize;
                if let wasmparser::KnownCustom::Name(r) = c.as_known() {
                    for sub in r.into_iter().flatten() {
                        if let wasmparser::Name::Function(map) = sub {
                            for n in map.into_iter().flatten() {
                                func_names.insert(n.index, n.name.to_string());
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let code: usize = bodies.iter().map(|b| b.1).sum();
    let mut out = vec![
        format!(
            "{shipped} bytes as shipped: {code} in function bodies, {data_bytes} in data, the rest in types, \
             imports, exports and the like"
        ),
        format!(
            "{} bytes gzipped (deflate at its highest level): code alone {}, data alone {}. Gzip shrinks \
             repeated byte runs, so a change can save raw bytes and still cost gzipped ones",
            gzipped(&stripped),
            if code_section.is_empty() {
                0
            } else {
                gzipped(code_section)
            },
            if data_section.is_empty() {
                0
            } else {
                gzipped(data_section)
            },
        ),
    ];
    if names_bytes > 0 {
        out.push(format!(
            "plus {names_bytes} bytes of debug names ({} gzipped), which build --strip-names leaves out",
            gzipped(wasm).saturating_sub(gzipped(&stripped))
        ));
    }
    bodies.sort_by(|a, b| b.1.cmp(&a.1));
    let largest: Vec<String> = bodies
        .iter()
        .take(5)
        .map(|(i, n)| match func_names.get(i).or(export_names.get(i)) {
            Some(name) => format!("{name} {n}"),
            None => format!("function {i} {n}"),
        })
        .collect();
    if !largest.is_empty() {
        out.push(format!(
            "largest function bodies (bytes): {}",
            largest.join(", ")
        ));
    }
    out.extend(data_by_table(&segments, consts, addresses));
    Ok(out)
}

/// The data bytes of each table, largest first, with how many are zero.
fn data_by_table(
    segments: &[(i128, Vec<u8>)],
    consts: &[(String, Ty, i128)],
    addresses: &HashSet<String>,
) -> Vec<String> {
    let total: usize = segments.iter().map(|s| s.1.len()).sum();
    if total == 0 {
        return vec![];
    }
    // A const names a table when it lies in a segment, or a little below one: a segment leaves out the zero
    // bytes at its start, so a table beginning with zeros starts its segment after its const.
    let names_data = |v: i128| {
        segments
            .iter()
            .any(|(at, b)| v >= at - 16 && v < at + b.len() as i128)
    };
    // table starts in address order; where two consts share an address, the first declared names it
    let mut starts: BTreeMap<i128, &str> = BTreeMap::new();
    for (name, _, v) in consts {
        if addresses.contains(name) && names_data(*v) {
            starts.entry(*v).or_insert(name);
        }
    }
    if starts.is_empty() {
        return vec![];
    }
    // name -> (bytes, zero bytes), in first-seen order for ties
    let mut tables: Vec<(String, usize, usize)> = vec![];
    let mut zeros = 0;
    for (at, bytes) in segments {
        for (i, b) in bytes.iter().enumerate() {
            let addr = at + i as i128;
            let name = starts
                .range(..=addr)
                .next_back()
                .map(|(_, n)| *n)
                .unwrap_or("(below every named table)");
            let row = match tables.iter().position(|t| t.0 == name) {
                Some(r) => r,
                None => {
                    tables.push((name.to_string(), 0, 0));
                    tables.len() - 1
                }
            };
            tables[row].1 += 1;
            if *b == 0 {
                tables[row].2 += 1;
                zeros += 1;
            }
        }
    }
    tables.sort_by(|a, b| b.1.cmp(&a.1));
    let shown: Vec<String> = tables
        .iter()
        .take(8)
        .map(|(n, k, z)| {
            if *z == 0 {
                format!("{n} {k}")
            } else {
                format!("{n} {k} ({z} zero)")
            }
        })
        .collect();
    let mut out = vec![format!(
        "data by table (named by the const at its start; bytes): {}{}",
        shown.join(", "),
        if tables.len() > 8 {
            format!(", and {} more", tables.len() - 8)
        } else {
            String::new()
        }
    )];
    if zeros * 4 >= total {
        out.push(format!(
            "{zeros} of the {total} data bytes are zero: a table that is mostly zero, or that a short loop could \
             fill, may cost fewer bytes made at start-up than shipped"
        ));
    }
    out
}

/// The consts that address memory: those in the address of a load or store (or a `memory.` op), in an
/// `offset=`, or in a local or function result that ends up in one. Read from the source before consts are
/// replaced by their values. Call arguments are not followed, so a const passed to a function that adds it to
/// an address (a weekday number, say) does not count as a table.
pub fn address_consts(m: &Module) -> HashSet<String> {
    let consts: HashSet<&str> = m
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Const(c) => Some(c.name.as_str()),
            _ => None,
        })
        .collect();
    let mut values: HashMap<&str, Vec<&Expr>> = HashMap::new();
    let mut results: HashMap<&str, &Expr> = HashMap::new();
    let mut seeds: Vec<&Expr> = vec![];
    let mut found: HashSet<String> = HashSet::new();
    let mut blocks: Vec<&Block> = vec![];
    for item in &m.items {
        match item {
            Item::Func(f) => {
                for l in &f.locals {
                    if let Some(e) = &l.init {
                        values.entry(&l.name).or_default().push(e);
                    }
                }
                if let Some(t) = &f.body.tail {
                    results.insert(&f.name, t);
                }
                blocks.push(&f.body);
            }
            Item::Build(b) => blocks.push(b),
            _ => {}
        }
    }
    // (each closure keeps its own list; they are merged after)
    let mut set_values: Vec<(&str, &Expr)> = vec![];
    for b in blocks {
        walk_block(
            b,
            &mut |e| match e {
                Expr::Tee(x, v) => values.entry(x).or_default().push(v),
                Expr::Op {
                    name,
                    args,
                    keys,
                    imms,
                } => {
                    let memory = name.contains(".load")
                        || name.contains(".store")
                        || name.starts_with("memory.");
                    if memory {
                        seeds.extend(args.first());
                        if name == "memory.copy" {
                            seeds.extend(args.get(1));
                        }
                        for i in imms.iter().chain(keys.iter().map(|k| &k.1)) {
                            if let Imm::Word(w) = i {
                                found.insert(w.clone());
                            }
                        }
                    }
                }
                _ => {}
            },
            &mut |s| match s {
                Stmt::Assign(x, v)
                | Stmt::Local(Local {
                    name: x,
                    init: Some(v),
                    ..
                }) => set_values.push((x, v)),
                _ => {}
            },
        );
    }
    for (x, v) in set_values {
        values.entry(x).or_default().push(v);
    }
    let mut seen_names: HashSet<&str> = HashSet::new();
    // (expression, whether its local names are followed). Locals are looked up by name across the module, so a
    // function's result is not followed through its own names: those are its params and locals, and the same
    // name elsewhere is another value.
    let mut work: Vec<(&Expr, bool)> = seeds.into_iter().map(|e| (e, true)).collect();
    while let Some((e, follow)) = work.pop() {
        let mut names: Vec<&str> = vec![];
        let mut calls: Vec<&str> = vec![];
        address_parts(e, &mut names, &mut calls);
        for n in names {
            if consts.contains(n) {
                found.insert(n.to_string());
            } else if follow
                && seen_names.insert(n)
                && let Some(vs) = values.get(n)
            {
                work.extend(vs.iter().map(|v| (*v, true)));
            }
        }
        for c in calls {
            if seen_names.insert(c)
                && let Some(r) = results.get(c)
            {
                work.push((r, false));
            }
        }
    }
    found
}

/// The names an address expression is made from, and the functions whose results it uses (not their arguments).
fn address_parts<'a>(e: &'a Expr, names: &mut Vec<&'a str>, calls: &mut Vec<&'a str>) {
    match e {
        Expr::Var(n) => names.push(n),
        Expr::Call(f, _) => calls.push(f),
        Expr::Unary(_, x) | Expr::Cast(x, _) | Expr::Tee(_, x) => address_parts(x, names, calls),
        Expr::Binary(_, a, b) => {
            address_parts(a, names, calls);
            address_parts(b, names, calls);
        }
        Expr::Op { name, args, .. } if !name.starts_with("call") => {
            args.iter().for_each(|a| address_parts(a, names, calls))
        }
        Expr::If { then, els, .. } => {
            if let Some(t) = &then.tail {
                address_parts(t, names, calls);
            }
            if let Some(t) = els.as_ref().and_then(|b| b.tail.as_ref()) {
                address_parts(t, names, calls);
            }
        }
        Expr::Block { body, .. } => {
            if let Some(t) = &body.tail {
                address_parts(t, names, calls);
            }
        }
        _ => {}
    }
}

/// Calls `f` on every expression and `s` on every statement in `b`, loops included.
fn walk_block<'a>(b: &'a Block, f: &mut dyn FnMut(&'a Expr), s: &mut dyn FnMut(&'a Stmt)) {
    for st in &b.stmts {
        walk_stmt(st, f, s);
    }
    if let Some(t) = &b.tail {
        walk_expr(t, f, s);
    }
}

fn walk_stmt<'a>(st: &'a Stmt, f: &mut dyn FnMut(&'a Expr), s: &mut dyn FnMut(&'a Stmt)) {
    s(st);
    match st {
        Stmt::Expr(e)
        | Stmt::Assign(_, e)
        | Stmt::Local(Local { init: Some(e), .. })
        | Stmt::Let(_, e)
        | Stmt::BrIf(_, e)
        | Stmt::Return(Some(e))
        | Stmt::Br(_, Some(e)) => walk_expr(e, f, s),
        Stmt::BrTable(_, _, v, e) => {
            if let Some(v) = v {
                walk_expr(v, f, s);
            }
            walk_expr(e, f, s);
        }
        Stmt::While { cond, body, .. } => {
            walk_expr(cond, f, s);
            walk_block(body, f, s);
        }
        _ => {}
    }
}

fn walk_expr<'a>(e: &'a Expr, f: &mut dyn FnMut(&'a Expr), s: &mut dyn FnMut(&'a Stmt)) {
    f(e);
    match e {
        Expr::Lit(..) | Expr::Var(_) => {}
        Expr::Unary(_, x) | Expr::Cast(x, _) | Expr::Tee(_, x) => walk_expr(x, f, s),
        Expr::Binary(_, a, b) => {
            walk_expr(a, f, s);
            walk_expr(b, f, s);
        }
        Expr::Call(_, args) | Expr::Op { args, .. } | Expr::Tuple(args) => {
            args.iter().for_each(|a| walk_expr(a, f, s))
        }
        Expr::BrIf { value, cond, .. } => {
            walk_expr(value, f, s);
            walk_expr(cond, f, s);
        }
        Expr::BrOn { value, .. } => walk_expr(value, f, s),
        Expr::If {
            params,
            cond,
            then,
            els,
            ..
        } => {
            params.iter().for_each(|p| walk_expr(&p.init, f, s));
            walk_expr(cond, f, s);
            walk_block(then, f, s);
            if let Some(b) = els {
                walk_block(b, f, s);
            }
        }
        Expr::Block { params, body, .. } | Expr::Loop { params, body, .. } => {
            params.iter().for_each(|p| walk_expr(&p.init, f, s));
            walk_block(body, f, s);
        }
    }
}

/// The module as Binaryen's wasm-opt leaves it at `-Oz` (smallest) and `-O3` (fastest), each compared with
/// `wasm` the way `report --against` compares two builds: the totals and the functions that changed most.
/// wasm-opt is found as `WASM_OPT`, else on the PATH; it is only run when asked for, and a missing tool is an
/// error, not a silent skip. Functions are matched by debug name (kept with -g); in a stripped module only the
/// exports have names, and the rest are matched by number, which wasm-opt's removals can shift.
pub fn wasm_opt_lines(wasm: &[u8]) -> Result<Vec<String>, String> {
    let tool = std::env::var("WASM_OPT").unwrap_or_else(|_| "wasm-opt".to_string());
    let version = std::process::Command::new(&tool)
        .arg("--version")
        .output()
        .map_err(|e| {
            format!("--wasm-opt: could not run `{tool}` ({e}); put wasm-opt on the PATH or set WASM_OPT to it")
        })?;
    let version = String::from_utf8_lossy(&version.stdout).trim().to_string();
    let dir = std::env::temp_dir().join(format!("wasmveneer-wasm-opt-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let input = dir.join("in.wasm");
    std::fs::write(&input, wasm).map_err(|e| e.to_string())?;
    let ours = measure(wasm)?;
    let mut out = vec![format!(
        "{version}; each line is this module -> wasm-opt's (bytes)"
    )];
    for level in ["-Oz", "-O3"] {
        let output = dir.join(format!("out{level}.wasm"));
        let run = std::process::Command::new(&tool)
            .arg(&input)
            .arg(level)
            .args(["--all-features", "-g", "-o"])
            .arg(&output)
            .output()
            .map_err(|e| format!("--wasm-opt: {e}"))?;
        if !run.status.success() {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(format!(
                "--wasm-opt: {tool} {level} failed: {}",
                String::from_utf8_lossy(&run.stderr).trim()
            ));
        }
        let theirs = measure(&std::fs::read(&output).map_err(|e| e.to_string())?)?;
        out.push(format!("wasm-opt {level}:"));
        out.extend(
            compare(&ours, &theirs)
                .into_iter()
                .map(|l| format!("  {l}")),
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
    Ok(out)
}

/// The function bodies that cost the most gzipped: for each, how much smaller the gzipped code gets without it.
/// Raw size alone misleads here: a body much like others costs little once gzipped, and a body of unlike bytes
/// (tables of numbers written as instructions, say) costs nearly its raw size. Only the 30 largest bodies are
/// tried, since each try compresses the whole code again. None for fewer than two bodies.
pub fn gzip_cost(wasm: &[u8]) -> Result<Option<String>, String> {
    let names = measure(wasm)?.funcs;
    let mut bodies: Vec<&[u8]> = vec![];
    for p in wasmparser::Parser::new(0).parse_all(wasm) {
        if let wasmparser::Payload::CodeSectionEntry(b) = p.map_err(|e| e.to_string())? {
            let r = b.range();
            bodies.push(&wasm[r.start as usize..r.end as usize]);
        }
    }
    if bodies.len() < 2 {
        return Ok(None);
    }
    let all: Vec<u8> = bodies.concat();
    let whole = gzipped(&all);
    let mut order: Vec<usize> = (0..bodies.len()).collect();
    order.sort_by_key(|k| std::cmp::Reverse(bodies[*k].len()));
    let mut costs: Vec<(usize, usize, usize)> = vec![];
    for k in order.into_iter().take(30) {
        let without: Vec<u8> = bodies
            .iter()
            .enumerate()
            .filter(|(j, _)| *j != k)
            .flat_map(|(_, b)| b.iter().copied())
            .collect();
        costs.push((k, bodies[k].len(), whole.saturating_sub(gzipped(&without))));
    }
    costs.sort_by_key(|c| std::cmp::Reverse(c.2));
    let shown: Vec<String> = costs
        .iter()
        .take(6)
        .map(|(k, raw, gz)| {
            let pct = if *raw == 0 { 0 } else { gz * 100 / raw };
            format!("{} {gz} ({raw} raw, {pct}%)", names[*k].0)
        })
        .collect();
    Ok(Some(format!(
        "function bodies by what each adds to the gzipped code (bytes; the share of its raw size that survives \
         gzip): {}",
        shown.join(", ")
    )))
}
