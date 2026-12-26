//! Work done while compiling: `const` values and `build` blocks.
//!
//! A `const` names a value worked out once, while compiling, so a mask or an address
//! can have a name instead of a bare hex number: `const long DIGITS = mask("dd:dd");`.
//! Every use becomes the value itself, so a const costs nothing at run time and fits
//! anywhere a literal does, `[offset=...]` and data addresses included.
//!
//! A `build { ... }` block is ordinary code run while compiling, on the module's
//! memory. The bytes it changes become data segments, so a table can be written as
//! the loop that fills it rather than as hundreds of bytes.
//!
//! Both run with only what is written above them: functions, globals, data and earlier
//! consts and builds. That keeps the order easy to follow and the errors clear. The code
//! runs in wasmi, a wasm interpreter, on the module as it would be compiled.

use crate::ast::*;
use std::collections::{HashMap, HashSet};

/// The most interpreter steps one const or build may take, so a loop that never ends
/// is an error rather than a hung compiler. About a few seconds of work.
const FUEL: u64 = 2_000_000_000;

/// Works out every `const` and `build` in the module and removes them: uses of a const
/// become its value, and each build becomes the data segments it wrote.
pub fn resolve(m: &mut Module) -> Result<(), String> {
    resolve_keeping(m).map(|_| ())
}

/// Like `resolve`, and gives the integer consts' values and types, in the order they are declared (the size
/// report names data and numbers by them).
pub fn resolve_keeping(m: &mut Module) -> Result<Vec<(String, Ty, i128)>, String> {
    let mut kept = vec![];
    if !m
        .items
        .iter()
        .any(|i| matches!(i, Item::Const(_) | Item::Build(_)))
    {
        return Ok(kept);
    }
    let names = const_names(m)?;
    let mut values: HashMap<String, Expr> = HashMap::new();
    let mut done: Vec<Item> = vec![];
    let mut builds = 0;
    for item in std::mem::take(&mut m.items) {
        match item {
            Item::Const(c) => {
                let mut value = c.value;
                substitute_expr(&mut value, &values);
                crate::opt::fold_expr(&mut value);
                let lit = match &value {
                    Expr::Lit(v, suffix) => {
                        let got = v.ty(*suffix);
                        if got != c.ty {
                            return Err(format!(
                                "const {} is declared {}, but its value is {}",
                                c.name,
                                c.ty.name(),
                                got.name()
                            ));
                        }
                        value
                    }
                    _ => eval_const(&done, &c.name, c.ty, value)?,
                };
                if let Expr::Lit(LitVal::Int(v), _) = &lit
                    && matches!(c.ty, Ty::Int | Ty::UInt | Ty::Long | Ty::ULong)
                {
                    kept.push((c.name.clone(), c.ty, *v));
                }
                values.insert(c.name.clone(), lit);
                if let Some((mut cond, message)) = c.check {
                    substitute_expr(&mut cond, &values);
                    crate::opt::fold_expr(&mut cond);
                    let cond = match cond {
                        lit @ Expr::Lit(..) => lit,
                        other => eval_const(&done, &c.name, Ty::Bool, other)?,
                    };
                    if matches!(cond, Expr::Lit(LitVal::Int(0), _)) {
                        return Err(message);
                    }
                }
            }
            Item::Build(mut body) => {
                substitute_block(&mut body, &values);
                let datas = run_build(&done, body, builds)?;
                builds += 1;
                done.extend(datas.into_iter().map(Item::Data));
            }
            mut other => {
                substitute_item(&mut other, &values);
                done.push(other);
            }
        }
    }
    m.items = done;
    // Anything still naming a const was written above it.
    let mut left = None;
    for item in &m.items {
        each_item_name(item, &mut |n| {
            if left.is_none() && names.contains(n) {
                left = Some(n.to_string());
            }
        });
    }
    if let Some(n) = left {
        return Err(format!(
            "{n} is used above `const {n}`: a const can be used only below where it is declared"
        ));
    }
    check_layout(m, &kept)?;
    Ok(kept)
}

/// A layout's regions, once their addresses are known: each fits in the first memory, and no data (written
/// with `data` or by a `build` block) that starts in a region runs on into bytes no region holds.
fn check_layout(m: &Module, kept: &[(String, Ty, i128)]) -> Result<(), String> {
    let value = |n: &str| kept.iter().find(|k| k.0 == n).map(|k| k.2);
    let regions: Vec<(&str, i128, i128)> = kept
        .iter()
        .filter_map(|(n, _, start)| {
            let end = value(&format!("{n}.end"))?;
            value(&format!("{n}.size"))?;
            Some((n.as_str(), *start, end))
        })
        .collect();
    // Each layout block has its own placement cursor. Validate all
    // occupied ranges together, even when they came from separate files.
    let mut occupied = Vec::new();
    for &(name, start, end) in &regions {
        let size = value(&format!("{name}.size")).unwrap();
        if start < 0 || size < 0 || start + size != end {
            return Err(format!(
                "layout: {name} has a negative or overflowing address or size"
            ));
        }
        if size > 0 {
            occupied.push((start, end, name));
        }
    }
    occupied.sort_unstable();
    for pair in occupied.windows(2) {
        let (_, end, earlier) = pair[0];
        let (start, _, later) = pair[1];
        if start < end {
            return Err(format!(
                "layout: {later} at {start} overlaps {earlier}, which ends at {end}"
            ));
        }
    }
    if regions.is_empty() {
        return Ok(());
    }
    let memory = m.items.iter().find_map(|i| match i {
        Item::Memory(mem) => Some(mem),
        _ => None,
    });
    if let Some(mem) = memory {
        // (as large as it can grow, when a max is given: the code or the host may grow it to fit)
        let page = 1i128 << mem.page_size_log2.unwrap_or(16);
        let pages = mem.max.unwrap_or(mem.min);
        let bytes = pages as i128 * page;
        for (n, start, end) in &regions {
            if *end > bytes {
                return Err(format!(
                    "layout: {n} is {start} to {end}, past the memory's {bytes} bytes ({pages} page{}): make the \
                     memory larger (or give it a max it can grow to), or the region smaller",
                    if pages == 1 { "" } else { "s" }
                ));
            }
        }
    }
    let first = memory.map(|mem| mem.name.as_str());
    for item in &m.items {
        let Item::Data(d) = item else { continue };
        let Some((mem, Expr::Lit(LitVal::Int(at), _))) = &d.active else {
            continue;
        };
        if Some(mem.as_str()) != first || d.bytes.is_empty() {
            continue;
        }
        // (one build block may fill regions that follow one another, so data may run on into the next region,
        // but not into bytes no region holds)
        let (at, end) = (*at, *at + d.bytes.len() as i128);
        let inside = |p: i128| regions.iter().find(|r| p >= r.1 && p < r.2);
        let Some(&(first, start, stop)) = inside(at) else {
            continue;
        };
        let mut p = stop;
        let mut last = (first, start, stop);
        while p < end {
            match inside(p) {
                Some(&r) => {
                    last = r;
                    p = r.2;
                }
                None => {
                    let (n, s, e) = last;
                    return Err(format!(
                        "layout: data at {at} to {end} runs past the end of {n} ({s} to {e}), into bytes no region \
                         holds"
                    ));
                }
            }
        }
    }
    Ok(())
}

/// The names of the consts, checked: each is new, and no other name in the module is the
/// same, so putting values in place of names never changes a local or a function.
fn const_names(m: &Module) -> Result<HashSet<String>, String> {
    let mut consts = HashSet::new();
    for item in &m.items {
        if let Item::Const(c) = item {
            if !matches!(
                c.ty,
                Ty::Bool | Ty::Int | Ty::UInt | Ty::Long | Ty::ULong | Ty::Float | Ty::Double
            ) {
                return Err(format!(
                    "const {} is {}: a const is a number or a bool",
                    c.name,
                    c.ty.name()
                ));
            }
            if !consts.insert(c.name.clone()) {
                return Err(format!("const {} is declared twice", c.name));
            }
        }
    }
    let mut clash = None;
    let mut see = |n: &str| {
        if clash.is_none() && consts.contains(n) {
            clash = Some(n.to_string());
        }
    };
    for item in &m.items {
        match item {
            Item::Type(t) => see(&t.name),
            Item::Rec(ts) => ts.iter().for_each(|t| see(&t.name)),
            Item::Memory(x) => see(&x.name),
            Item::Table(x) => see(&x.name),
            Item::Global(x) => see(&x.name),
            Item::Tag(x) => see(&x.name),
            Item::Import(x) => see(&x.name),
            Item::Data(x) => see(&x.name),
            Item::Elem(x) => see(&x.name),
            Item::Func(f) => {
                see(&f.name);
                f.params.iter().for_each(|p| see(&p.name));
                f.locals.iter().for_each(|l| see(&l.name));
                each_node(&f.body, &mut |n| bound_names(n, &mut see));
            }
            Item::Build(b) => each_node(b, &mut |n| bound_names(n, &mut see)),
            _ => {}
        }
    }
    if let Some(n) = clash {
        return Err(format!(
            "{n} is a const and also names something else; give one of them another name"
        ));
    }
    // Assigning to a const is an error, not a new local.
    let mut assigned = None;
    for item in &m.items {
        let body = match item {
            Item::Func(f) => &f.body,
            Item::Build(b) => b,
            _ => continue,
        };
        each_node(body, &mut |node| {
            let target = match node {
                Node::Expr(Expr::Tee(n, _)) | Node::Stmt(Stmt::Assign(n, _)) => n,
                _ => return,
            };
            if consts.contains(target) {
                assigned.get_or_insert(target.clone());
            }
        });
    }
    if let Some(n) = assigned {
        return Err(format!("{n} is a const, so it cannot be assigned"));
    }
    Ok(consts)
}

/// Names a statement or expression declares: locals, `let` values, and block params.
fn bound_names(node: Node, see: &mut dyn FnMut(&str)) {
    match node {
        Node::Stmt(Stmt::Local(l)) => see(&l.name),
        Node::Stmt(Stmt::Let(ns, _)) => ns.iter().for_each(|n| see(n)),
        Node::Expr(
            Expr::If { params, .. } | Expr::Block { params, .. } | Expr::Loop { params, .. },
        ) => params.iter().for_each(|p| see(&p.name)),
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Running code while compiling

/// A module of the items above a const or build, with nothing exported, plus `extra`.
/// Exports and the start function go, so the optimizer keeps only what `extra` reaches.
fn scratch_module(done: &[Item], extra: Vec<Item>) -> Module {
    let mut items: Vec<Item> = done
        .iter()
        .filter(|i| !matches!(i, Item::Export(_) | Item::Start(_)))
        .cloned()
        .collect();
    for item in &mut items {
        match item {
            Item::Func(x) => x.export = None,
            Item::Memory(x) => x.export = None,
            Item::Table(x) => x.export = None,
            Item::Global(x) => x.export = None,
            Item::Tag(x) => x.export = None,
            _ => {}
        }
    }
    items.extend(extra);
    Module { items }
}

/// Compiles a scratch module (type-checking it as written first) and starts it in wasmi.
fn instantiate(m: &mut Module, what: &str) -> Result<(wasmi::Store<()>, wasmi::Instance), String> {
    // The scratch function's name means nothing to the reader, so errors leave it out.
    crate::compile::compile(m).map_err(|e| {
        format!(
            "{what}: {}",
            e.replace("in fn __const_value: ", "")
                .replace("in fn __build: ", "")
        )
    })?;
    crate::opt::optimize(m);
    let wasm = crate::compile::compile_with(m, true)
        .map_err(|e| format!("{what}: internal error in the optimizer: {e}"))?;
    let engine = engine();
    let module = wasmi::Module::new(&engine, &wasm[..]).map_err(|e| format!("{what}: {e}"))?;
    if let Some(i) = module.imports().next() {
        return Err(format!(
            "{what} needs the import {} {}, which is not there while compiling; \
             it can use only what the module itself defines",
            i.module(),
            i.name()
        ));
    }
    let mut store = wasmi::Store::new(&engine, ());
    store.set_fuel(FUEL).map_err(|e| e.to_string())?;
    let linker = wasmi::Linker::<()>::new(&engine);
    let inst = linker
        .instantiate_and_start(&mut store, &module)
        .map_err(|e| format!("{what}: {e}"))?;
    Ok((store, inst))
}

/// Runs test function `func` of `wasm` in a fresh instance: what it returns, or why it stopped (a trap,
/// running out of steps, or a call to an import, which has nothing to answer it). The outer error is for a
/// module that could not be set up at all.
pub fn run_test(wasm: &[u8], func: &str) -> Result<Result<i32, String>, String> {
    let engine = engine();
    let module = wasmi::Module::new(&engine, wasm).map_err(|e| e.to_string())?;
    let mut linker = wasmi::Linker::<()>::new(&engine);
    for i in module.imports() {
        let (m, n) = (i.module().to_string(), i.name().to_string());
        match i.ty() {
            wasmi::ExternType::Func(ty) => {
                let what = format!("called the import {m} {n}, which is not there in a test");
                linker
                    .func_new(&m, &n, ty.clone(), move |_, _, _| {
                        Err(wasmi::Error::new(what.clone()))
                    })
                    .map_err(|e| e.to_string())?;
            }
            _ => {
                return Err(format!(
                    "tests cannot run yet in a module that imports a memory, table or global ({m} {n})"
                ));
            }
        }
    }
    let mut store = wasmi::Store::new(&engine, ());
    store.set_fuel(FUEL).map_err(|e| e.to_string())?;
    let inst = match linker.instantiate_and_start(&mut store, &module) {
        Ok(i) => i,
        Err(e) => return Ok(Err(format!("setting up the module failed: {e}"))),
    };
    let f = inst
        .get_typed_func::<(), i32>(&store, func)
        .map_err(|e| e.to_string())?;
    Ok(f.call(&mut store, ()).map_err(|e| {
        let text = e.to_string();
        if text.contains("fuel") {
            format!("ran for more than {FUEL} steps; is there a loop that never ends?")
        } else {
            format!("trapped: {text}")
        }
    }))
}

/// The engine compile-time code runs in, with every proposal the compiler can write turned on.
fn engine() -> wasmi::Engine {
    let mut config = wasmi::Config::default();
    config
        .wasm_simd(true)
        .wasm_relaxed_simd(true)
        .wasm_memory64(true)
        .wasm_multi_memory(true)
        .wasm_tail_call(true)
        .wasm_extended_const(true)
        .wasm_custom_page_sizes(true)
        .wasm_wide_arithmetic(true)
        .consume_fuel(true);
    wasmi::Engine::new(&config)
}

/// Error text for a trap or for running out of steps.
fn run_error(what: &str, e: wasmi::Error) -> String {
    let text = e.to_string();
    if text.contains("fuel") {
        format!("{what} ran for more than {FUEL} steps; is there a loop that never ends?")
    } else {
        format!("{what} failed while compiling: {text}")
    }
}

/// Runs a const's value as a function and gives the result as a literal.
fn eval_const(done: &[Item], name: &str, ty: Ty, value: Expr) -> Result<Expr, String> {
    // (a const made for a literal of a type defined in source has a name the reader never wrote)
    let what = match name.strip_prefix("lit:").and_then(|r| r.split_once(':')) {
        Some((t, _)) => format!("working out a {t}"),
        None => format!("const {name}"),
    };
    let f = Func {
        export: Some("value".into()),
        name: "__const_value".into(),
        ty: None,
        params: vec![],
        results: vec![ty],
        locals: vec![],
        body: Block {
            stmts: vec![],
            tail: Some(Box::new(value)),
        },
    };
    let mut m = scratch_module(done, vec![Item::Func(f)]);
    let (mut store, inst) = instantiate(&mut m, &what)?;
    let func = inst
        .get_func(&store, "value")
        .expect("the value function is exported");
    let mut out = [wasmi::Val::I32(0)];
    func.call(&mut store, &[], &mut out)
        .map_err(|e| run_error(&what, e))?;
    Ok(literal(ty, &out[0]))
}

/// A value from wasmi as a literal of the const's type.
fn literal(ty: Ty, v: &wasmi::Val) -> Expr {
    let int = |x: i128, suffix| Expr::Lit(LitVal::Int(x), suffix);
    match (ty, v) {
        (Ty::Bool, wasmi::Val::I32(x)) => int((*x != 0) as i128, Some(Ty::Bool)),
        (Ty::Int, wasmi::Val::I32(x)) => int(*x as i128, None),
        (Ty::UInt, wasmi::Val::I32(x)) => int(*x as u32 as i128, Some(Ty::UInt)),
        (Ty::Long, wasmi::Val::I64(x)) => int(*x as i128, Some(Ty::Long)),
        (Ty::ULong, wasmi::Val::I64(x)) => int(*x as u64 as i128, Some(Ty::ULong)),
        (Ty::Float, wasmi::Val::F32(x)) => float(x.to_bits() as u64, 32, Ty::Float),
        (Ty::Double, wasmi::Val::F64(x)) => float(x.to_bits(), 64, Ty::Double),
        _ => unreachable!("the value function gives the const's type"),
    }
}

/// A float literal from its bits: the shortest decimal that reads back the same,
/// or `inf` or `nan` with its payload.
fn float(bits: u64, width: u32, ty: Ty) -> Expr {
    let mantissa_bits = if width == 32 { 23 } else { 52 };
    let neg = bits >> (width - 1) & 1 == 1;
    let exp_mask = if width == 32 { 0xFF } else { 0x7FF };
    let exp = (bits >> mantissa_bits) & exp_mask;
    let mantissa = bits & ((1u64 << mantissa_bits) - 1);
    let lit = if exp == exp_mask {
        let kind = if mantissa == 0 {
            Special::Inf
        } else if mantissa == 1 << (mantissa_bits - 1) {
            Special::Nan(None)
        } else {
            Special::Nan(Some(mantissa))
        };
        LitVal::Special { neg, kind }
    } else if width == 32 {
        LitVal::Float(format!("{:?}", f32::from_bits(bits as u32)))
    } else {
        LitVal::Float(format!("{:?}", f64::from_bits(bits)))
    };
    Expr::Lit(lit, Some(ty))
}

/// Runs a build block on the memory as the items above leave it, and gives what it
/// changed as data segments. Nearby changes (8 bytes apart or less) share a segment,
/// since each segment costs a few bytes of its own.
fn run_build(done: &[Item], body: Block, k: usize) -> Result<Vec<Data>, String> {
    let what = "build block".to_string();
    let memories: Vec<&Memory> = done
        .iter()
        .filter_map(|i| {
            if let Item::Memory(x) = i {
                Some(x)
            } else {
                None
            }
        })
        .collect();
    let memory = match memories[..] {
        [one] => one.clone(),
        [] => {
            return Err("a build block fills memory, so a memory must be declared above it".into());
        }
        _ => {
            return Err(
                "a build block needs exactly one memory above it, to know which to fill".into(),
            );
        }
    };
    if memory.import.is_some() {
        return Err(
            "a build block cannot fill an imported memory: its bytes are not known while compiling"
                .into(),
        );
    }
    let f = Func {
        export: Some("build".into()),
        name: "__build".into(),
        ty: None,
        params: vec![],
        results: vec![],
        locals: vec![],
        body,
    };
    let mut m = scratch_module(done, vec![Item::Func(f)]);
    for item in &mut m.items {
        if let Item::Memory(x) = item {
            x.export = Some("memory".into());
        }
    }
    let (mut store, inst) = instantiate(&mut m, &what)?;
    let mem = inst
        .get_memory(&store, "memory")
        .expect("the memory is exported");
    let before = mem.data(&store).to_vec();
    let func = inst
        .get_func(&store, "build")
        .expect("the build function is exported");
    func.call(&mut store, &[], &mut [])
        .map_err(|e| run_error(&what, e))?;
    let after = mem.data(&store);
    if after.len() != before.len() {
        return Err("a build block cannot grow memory: data segments fill only the memory the module starts with".into());
    }
    // Runs of changed bytes, joined when the gap between them is small.
    let mut runs: Vec<(usize, usize)> = vec![];
    let mut i = 0;
    while i < after.len() {
        if after[i] == before[i] {
            i += 1;
            continue;
        }
        let start = i;
        let mut end = i + 1;
        while end < after.len() {
            if after[end] != before[end] {
                end += 1;
                continue;
            }
            let next = (end..after.len().min(end + 9)).find(|&j| after[j] != before[j]);
            match next {
                Some(j) => end = j + 1,
                None => break,
            }
        }
        runs.push((start, end));
        i = end;
    }
    let count = runs.len();
    Ok(runs
        .into_iter()
        .enumerate()
        .map(|(j, (a, b))| {
            let offset = if memory.long {
                Expr::Lit(LitVal::Int(a as i128), Some(Ty::Long))
            } else {
                Expr::Lit(LitVal::Int(a as i128), None)
            };
            let name = if count == 1 {
                format!("build{k}")
            } else {
                format!("build{k}_{j}")
            };
            Data {
                name,
                active: Some((memory.name.clone(), offset)),
                bytes: after[a..b].to_vec(),
            }
        })
        .collect())
}

// ---------------------------------------------------------------------------
// Putting values in place of names

fn substitute_item(item: &mut Item, values: &HashMap<String, Expr>) {
    if values.is_empty() {
        return;
    }
    each_item_expr_mut(item, &mut |e| substitute_one(e, values));
}

fn substitute_block(b: &mut Block, values: &HashMap<String, Expr>) {
    each_block_mut(b, &mut |e| substitute_one(e, values));
}

fn substitute_expr(e: &mut Expr, values: &HashMap<String, Expr>) {
    each_expr_mut(e, &mut |e| substitute_one(e, values));
}

/// One expression: a name becomes its const's value, and so does a name used as an
/// immediate (`i32.load[offset=TABLE](p)`).
fn substitute_one(e: &mut Expr, values: &HashMap<String, Expr>) {
    match e {
        Expr::Var(n) => {
            if let Some(v) = values.get(n) {
                *e = v.clone();
            }
        }
        Expr::Op { imms, keys, .. } => {
            let imm = |i: &mut Imm| {
                if let Imm::Word(w) = i {
                    if let Some(Expr::Lit(LitVal::Int(v), _)) = values.get(w) {
                        *i = Imm::Num(*v);
                    }
                }
            };
            imms.iter_mut().for_each(imm);
            keys.iter_mut().for_each(|(_, i)| imm(i));
        }
        _ => {}
    }
}

/// Every name an item still uses, as a variable or an immediate.
fn each_item_name(item: &Item, f: &mut dyn FnMut(&str)) {
    let mut item = item.clone();
    each_item_expr_mut(&mut item, &mut |e| match e {
        Expr::Var(n) => f(n),
        Expr::Op { imms, keys, .. } => {
            for i in imms.iter().chain(keys.iter().map(|(_, i)| i)) {
                if let Imm::Word(w) = i {
                    f(w);
                }
            }
        }
        _ => {}
    });
}

// ---------------------------------------------------------------------------
// Walking every expression

pub(crate) fn each_item_expr_mut(item: &mut Item, f: &mut dyn FnMut(&mut Expr)) {
    match item {
        Item::Func(x) => {
            for l in &mut x.locals {
                if let Some(e) = &mut l.init {
                    each_expr_mut(e, f);
                }
            }
            each_block_mut(&mut x.body, f);
        }
        Item::Global(x) => {
            if let Some(e) = &mut x.init {
                each_expr_mut(e, f);
            }
        }
        Item::Table(x) => {
            if let Some(e) = &mut x.init {
                each_expr_mut(e, f);
            }
        }
        Item::Data(x) => {
            if let Some((_, e)) = &mut x.active {
                each_expr_mut(e, f);
            }
        }
        Item::Elem(x) => {
            if let ElemMode::Active { offset, .. } = &mut x.mode {
                each_expr_mut(offset, f);
            }
            if let ElemItems::Exprs(_, es) = &mut x.items {
                es.iter_mut().for_each(|e| each_expr_mut(e, f));
            }
        }
        Item::Const(c) => each_expr_mut(&mut c.value, f),
        Item::Build(b) => each_block_mut(b, f),
        _ => {}
    }
}

fn each_block_mut(b: &mut Block, f: &mut dyn FnMut(&mut Expr)) {
    for s in &mut b.stmts {
        each_stmt_mut(s, f);
    }
    if let Some(t) = &mut b.tail {
        each_expr_mut(t, f);
    }
}

fn each_stmt_mut(s: &mut Stmt, f: &mut dyn FnMut(&mut Expr)) {
    match s {
        Stmt::Expr(e) | Stmt::Assign(_, e) | Stmt::Let(_, e) | Stmt::BrIf(_, e) => {
            each_expr_mut(e, f)
        }
        Stmt::Local(l) => {
            if let Some(e) = &mut l.init {
                each_expr_mut(e, f);
            }
        }
        Stmt::While { cond, body, .. } => {
            each_expr_mut(cond, f);
            each_block_mut(body, f);
        }
        Stmt::Return(Some(e)) | Stmt::Br(_, Some(e)) => each_expr_mut(e, f),
        Stmt::BrTable(_, _, v, i) => {
            if let Some(v) = v {
                each_expr_mut(v, f);
            }
            each_expr_mut(i, f);
        }
        _ => {}
    }
}

/// Children first, then the expression itself.
fn each_expr_mut(e: &mut Expr, f: &mut dyn FnMut(&mut Expr)) {
    match e {
        Expr::Lit(..) | Expr::Var(_) => {}
        Expr::Unary(_, a) | Expr::Cast(a, _) | Expr::Tee(_, a) => each_expr_mut(a, f),
        Expr::Binary(_, a, b) => {
            each_expr_mut(a, f);
            each_expr_mut(b, f);
        }
        Expr::Call(_, args) | Expr::Op { args, .. } | Expr::Tuple(args) => {
            args.iter_mut().for_each(|a| each_expr_mut(a, f))
        }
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
        Expr::BrIf { value, cond, .. } => {
            each_expr_mut(value, f);
            each_expr_mut(cond, f);
        }
        Expr::BrOn { value, .. } => each_expr_mut(value, f),
        Expr::Block { params, body, .. } | Expr::Loop { params, body, .. } => {
            params
                .iter_mut()
                .for_each(|p| each_expr_mut(&mut p.init, f));
            each_block_mut(body, f);
        }
    }
    f(e);
}

pub(crate) enum Node<'a> {
    Stmt(&'a Stmt),
    Expr(&'a Expr),
}

/// Read-only walk for the name checks: every statement and expression in a block.
pub(crate) fn each_node<'a>(b: &'a Block, f: &mut dyn FnMut(Node<'a>)) {
    for s in &b.stmts {
        f(Node::Stmt(s));
        match s {
            Stmt::Expr(e) | Stmt::Assign(_, e) | Stmt::Let(_, e) | Stmt::BrIf(_, e) => {
                each_expr_node(e, f)
            }
            Stmt::Local(l) => {
                if let Some(e) = &l.init {
                    each_expr_node(e, f);
                }
            }
            Stmt::While { cond, body, .. } => {
                each_expr_node(cond, f);
                each_node(body, f);
            }
            Stmt::Return(Some(e)) | Stmt::Br(_, Some(e)) => each_expr_node(e, f),
            Stmt::BrTable(_, _, v, i) => {
                if let Some(v) = v {
                    each_expr_node(v, f);
                }
                each_expr_node(i, f);
            }
            _ => {}
        }
    }
    if let Some(t) = &b.tail {
        each_expr_node(t, f);
    }
}

pub(crate) fn each_expr_node<'a>(e: &'a Expr, f: &mut dyn FnMut(Node<'a>)) {
    f(Node::Expr(e));
    match e {
        Expr::Lit(..) | Expr::Var(_) => {}
        Expr::Unary(_, a) | Expr::Cast(a, _) | Expr::Tee(_, a) => each_expr_node(a, f),
        Expr::Binary(_, a, b) => {
            each_expr_node(a, f);
            each_expr_node(b, f);
        }
        Expr::Call(_, args) | Expr::Op { args, .. } | Expr::Tuple(args) => {
            args.iter().for_each(|a| each_expr_node(a, f))
        }
        Expr::If {
            params,
            cond,
            then,
            els,
            ..
        } => {
            params.iter().for_each(|p| each_expr_node(&p.init, f));
            each_expr_node(cond, f);
            each_node(then, f);
            if let Some(b) = els {
                each_node(b, f);
            }
        }
        Expr::BrIf { value, cond, .. } => {
            each_expr_node(value, f);
            each_expr_node(cond, f);
        }
        Expr::BrOn { value, .. } => each_expr_node(value, f),
        Expr::Block { params, body, .. } | Expr::Loop { params, body, .. } => {
            params.iter().for_each(|p| each_expr_node(&p.init, f));
            each_node(body, f);
        }
    }
}
