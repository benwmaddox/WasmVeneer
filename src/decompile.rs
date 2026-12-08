//! A wasm binary back to the source syntax tree.
//!
//! Wasm code runs on a value stack. To get expressions back, the decompiler
//! replays the instructions with a pretend stack that holds expression trees
//! instead of values: `local.get a; local.get b; i32.mul` builds `a * b`.
//!
//! The result must compile back to the same instructions, so anything that
//! does not fit the source syntax exactly is an error, not a guess.

use crate::ast::*;
use crate::instr;
use crate::parser::is_keyword;
use std::collections::{HashMap, HashSet};
use wasmparser::{
    BlockType as WBlockType, ExternalKind, FunctionBody, KnownCustom, Name, Operator, Parser,
    Payload, TypeRef, ValType,
};

type R<T> = Result<T, String>;

pub fn decompile(bytes: &[u8]) -> R<Module> {
    wasmparser::Validator::new()
        .validate_all(bytes)
        .map_err(|e| format!("invalid wasm: {e}"))?;

    let mut types: Vec<(Vec<Val>, Vec<Val>)> = Vec::new();
    let mut imports: Vec<(String, String, u32)> = Vec::new();
    let mut func_types: Vec<u32> = Vec::new();
    let mut memories: Vec<(u64, Option<u64>, bool)> = Vec::new();
    let mut globals: Vec<(Ty, bool, Expr)> = Vec::new();
    let mut exports: HashMap<(u8, u32), String> = HashMap::new();
    let mut bodies: Vec<FunctionBody> = Vec::new();
    let mut fn_names: HashMap<u32, String> = HashMap::new();
    let mut local_names: HashMap<u32, HashMap<u32, String>> = HashMap::new();
    let mut global_names: HashMap<u32, String> = HashMap::new();

    for payload in Parser::new(0).parse_all(bytes) {
        match payload.map_err(|e| e.to_string())? {
            Payload::Version { .. } | Payload::End(_) | Payload::CodeSectionStart { .. } => {}
            Payload::TypeSection(r) => {
                for ft in r.into_iter_err_on_gc_types() {
                    let ft = ft.map_err(|e| e.to_string())?;
                    let p = ft.params().iter().map(|v| val(*v)).collect::<R<Vec<_>>>()?;
                    let rs = ft
                        .results()
                        .iter()
                        .map(|v| val(*v))
                        .collect::<R<Vec<_>>>()?;
                    if rs.len() > 1 {
                        return Err(
                            "functions with more than one result are not supported yet".into()
                        );
                    }
                    types.push((p, rs));
                }
            }
            Payload::ImportSection(r) => {
                for imp in r.into_imports() {
                    let imp = imp.map_err(|e| e.to_string())?;
                    match imp.ty {
                        TypeRef::Func(t) => {
                            imports.push((imp.module.to_string(), imp.name.to_string(), t))
                        }
                        other => {
                            return Err(format!(
                                "import {}.{}: only function imports are supported yet (found {other:?})",
                                imp.module, imp.name
                            ));
                        }
                    }
                }
            }
            Payload::FunctionSection(r) => {
                for t in r {
                    func_types.push(t.map_err(|e| e.to_string())?);
                }
            }
            Payload::MemorySection(r) => {
                for m in r {
                    let m = m.map_err(|e| e.to_string())?;
                    if m.memory64 || m.page_size_log2.is_some() {
                        return Err(
                            "64-bit memories and custom page sizes are not supported yet".into(),
                        );
                    }
                    memories.push((m.initial, m.maximum, m.shared));
                }
            }
            Payload::GlobalSection(r) => {
                for g in r {
                    let g = g.map_err(|e| e.to_string())?;
                    let ty = Ty::from_val(val(g.ty.content_type)?);
                    let mut ops = g.init_expr.get_operators_reader();
                    let op = ops.read().map_err(|e| e.to_string())?;
                    let init = match &op {
                        Operator::V128Const { .. } => {
                            let (_, imms, _) = instr::describe(&op, 0).ok_or("bad v128.const")?;
                            Expr::Op {
                                name: "v128.const".into(),
                                imms,
                                keys: vec![],
                                args: vec![],
                            }
                        }
                        _ => const_lit(&op).ok_or(
                            "global initial values other than a constant are not supported yet",
                        )?,
                    };
                    if !matches!(ops.read().map_err(|e| e.to_string())?, Operator::End) {
                        return Err(
                            "global initial values other than a constant are not supported yet"
                                .into(),
                        );
                    }
                    globals.push((ty, g.ty.mutable, init));
                }
            }
            Payload::ExportSection(r) => {
                for e in r {
                    let e = e.map_err(|e| e.to_string())?;
                    let kind = match e.kind {
                        ExternalKind::Func => 0,
                        ExternalKind::Memory => 1,
                        ExternalKind::Global => 2,
                        other => {
                            return Err(format!(
                                "export '{}': {other:?} exports are not supported yet",
                                e.name
                            ));
                        }
                    };
                    if exports
                        .insert((kind, e.index), e.name.to_string())
                        .is_some()
                    {
                        return Err(format!(
                            "export '{}': exporting one item under two names is not supported yet",
                            e.name
                        ));
                    }
                }
            }
            Payload::CodeSectionEntry(body) => bodies.push(body),
            Payload::CustomSection(r) => {
                if let KnownCustom::Name(nr) = r.as_known() {
                    for n in nr {
                        // Names are optional; a malformed name section is ignored, not fatal.
                        let Ok(n) = n else { break };
                        match n {
                            Name::Function(map) => {
                                for x in map.into_iter().flatten() {
                                    fn_names.insert(x.index, x.name.to_string());
                                }
                            }
                            Name::Global(map) => {
                                for x in map.into_iter().flatten() {
                                    global_names.insert(x.index, x.name.to_string());
                                }
                            }
                            Name::Local(imap) => {
                                for f in imap.into_iter().flatten() {
                                    let m = local_names.entry(f.index).or_default();
                                    for x in f.names.flatten() {
                                        m.insert(x.index, x.name.to_string());
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            Payload::TableSection(_) => return Err("tables are not supported yet".into()),
            Payload::ElementSection(_) => {
                return Err("element segments are not supported yet".into());
            }
            Payload::DataSection(_) | Payload::DataCountSection { .. } => {
                return Err("data segments are not supported yet".into());
            }
            Payload::StartSection { .. } => {
                return Err("a start function is not supported yet".into());
            }
            Payload::TagSection(_) => return Err("exception tags are not supported yet".into()),
            other => return Err(format!("unsupported section: {other:?}")),
        }
    }

    // Function names, imports first.
    let mut fnamer = Namer::default();
    let sigs: Vec<u32> = imports
        .iter()
        .map(|i| i.2)
        .chain(func_types.iter().copied())
        .collect();
    let mut funcs: Vec<FnSig> = Vec::new();
    for (idx, t) in sigs.iter().enumerate() {
        let idx = idx as u32;
        let wanted = fn_names
            .get(&idx)
            .cloned()
            .or_else(|| exports.get(&(0, idx)).cloned())
            .or_else(|| (idx < imports.len() as u32).then(|| imports[idx as usize].1.clone()))
            .unwrap_or_else(|| format!("f{idx}"));
        let (p, r) = &types[*t as usize];
        funcs.push(FnSig {
            name: fnamer.fresh(&wanted),
            params: p.clone(),
            result: r.first().copied(),
        });
    }

    let mut gnamer = Namer::default();
    let mut gnames = Vec::new();
    for idx in 0..globals.len() as u32 {
        let wanted = global_names
            .get(&idx)
            .cloned()
            .or_else(|| exports.get(&(2, idx)).cloned())
            .unwrap_or_else(|| format!("g{idx}"));
        gnames.push(gnamer.fresh(&wanted));
    }

    let gtys: Vec<Ty> = globals.iter().map(|g| g.0).collect();
    let mut items = Vec::new();
    for (idx, (min, max, shared)) in memories.into_iter().enumerate() {
        items.push(Item::Memory(Memory {
            export: exports.get(&(1, idx as u32)).cloned(),
            min,
            max,
            shared,
        }));
    }
    for (idx, (ty, mutable, init)) in globals.into_iter().enumerate() {
        let name = gnames[idx].clone();
        items.push(Item::Global(Global {
            export: exports.get(&(2, idx as u32)).cloned(),
            mutable,
            ty,
            name,
            init,
        }));
    }
    let no_names = HashMap::new();
    for (idx, (module, field, _)) in imports.iter().enumerate() {
        if let Some(e) = exports.get(&(0, idx as u32)) {
            return Err(format!(
                "export '{e}': exporting an imported function is not supported yet"
            ));
        }
        let sig = &funcs[idx];
        let names = local_names.get(&(idx as u32)).unwrap_or(&no_names);
        let mut vnamer = gnamer.clone();
        let params = sig
            .params
            .iter()
            .enumerate()
            .map(|(k, v)| Param {
                ty: Ty::from_val(*v),
                name: vnamer.fresh(names.get(&(k as u32)).map_or(&format!("p{k}"), |s| s)),
            })
            .collect();
        items.push(Item::Import(Import {
            module: module.clone(),
            field: field.clone(),
            name: sig.name.clone(),
            params,
            result: sig.result.map(Ty::from_val),
        }));
    }
    let ctx = Ctx {
        funcs,
        globals: gnames.iter().cloned().zip(gtys).collect(),
    };
    for (k, body) in bodies.iter().enumerate() {
        let idx = (imports.len() + k) as u32;
        let names = local_names.get(&idx).unwrap_or(&no_names);
        let f = decompile_func(&ctx, idx, body, names, gnamer.clone())?;
        items.push(Item::Func(Func {
            export: exports.get(&(0, idx)).cloned(),
            ..f
        }));
    }
    Ok(Module { items })
}

fn val(v: ValType) -> R<Val> {
    Ok(match v {
        ValType::I32 => Val::I32,
        ValType::I64 => Val::I64,
        ValType::F32 => Val::F32,
        ValType::F64 => Val::F64,
        ValType::V128 => Val::V128,
        other => return Err(format!("value type {other:?} is not supported yet")),
    })
}

fn const_lit(op: &Operator) -> Option<Expr> {
    Some(match op {
        Operator::I32Const { value } => Expr::Lit(LitVal::Int(*value as i128), None),
        Operator::I64Const { value } => Expr::Lit(LitVal::Int(*value as i128), Some(Ty::Long)),
        Operator::F32Const { value } => Expr::Lit(f32_lit(value.bits()), Some(Ty::Float)),
        Operator::F64Const { value } => Expr::Lit(f64_lit(value.bits()), None),
        _ => return None,
    })
}

fn f32_lit(bits: u32) -> LitVal {
    let f = f32::from_bits(bits);
    if f.is_finite() {
        return LitVal::Float(format!("{f:?}"));
    }
    let mant = bits & 0x7f_ffff;
    let kind = match mant {
        0 => Special::Inf,
        0x40_0000 => Special::Nan(None),
        m => Special::Nan(Some(m as u64)),
    };
    LitVal::Special {
        neg: bits >> 31 == 1,
        kind,
    }
}

fn f64_lit(bits: u64) -> LitVal {
    let f = f64::from_bits(bits);
    if f.is_finite() {
        return LitVal::Float(format!("{f:?}"));
    }
    let mant = bits & ((1 << 52) - 1);
    let kind = match mant {
        0 => Special::Inf,
        m if m == 1 << 51 => Special::Nan(None),
        m => Special::Nan(Some(m)),
    };
    LitVal::Special {
        neg: bits >> 63 == 1,
        kind,
    }
}

/// Hands out valid, unique source names.
#[derive(Default, Clone)]
struct Namer {
    used: HashSet<String>,
}

impl Namer {
    fn fresh(&mut self, wanted: &str) -> String {
        let mut base: String = wanted
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        if base.is_empty() || base.starts_with(|c: char| c.is_ascii_digit()) {
            base.insert(0, '_');
        }
        if is_keyword(&base) {
            base.push('_');
        }
        let mut name = base.clone();
        let mut n = 2;
        while self.used.contains(&name) {
            name = format!("{base}_{n}");
            n += 1;
        }
        self.used.insert(name.clone());
        name
    }
}

struct FnSig {
    name: String,
    params: Vec<Val>,
    result: Option<Val>,
}

struct Ctx {
    funcs: Vec<FnSig>,
    globals: Vec<(String, Ty)>,
}

#[derive(PartialEq, Clone, Copy)]
enum DK {
    Func,
    Block,
    Loop,
    If,
    Else,
}

struct DFrame {
    kind: DK,
    label: String,
    ty: Option<Ty>,
    stmts: Vec<Stmt>,
    /// Expressions waiting to be used, each with its source type.
    stack: Vec<(Expr, Ty)>,
    /// After br, return or unreachable: the rest of the block cannot run.
    dead: bool,
    cond: Option<Expr>,
    then: Option<Block>,
    /// The source type of the then-branch's value, before any `as int`.
    then_ty: Option<Ty>,
    /// The same for the block's own final value.
    tail_ty: Option<Ty>,
}

impl DFrame {
    fn new(kind: DK, label: String, ty: Option<Ty>) -> Self {
        DFrame {
            kind,
            label,
            ty,
            stmts: vec![],
            stack: vec![],
            dead: false,
            cond: None,
            then: None,
            then_ty: None,
            tail_ty: None,
        }
    }
}

struct FnDec<'a> {
    ctx: &'a Ctx,
    fname: String,
    vars: Vec<(String, Ty)>,
    result: Option<Ty>,
    frames: Vec<DFrame>,
    labels: u32,
    done: Option<Block>,
    /// While skipping code that can never run: blocks opened inside it, and
    /// how many instructions were skipped.
    skip_depth: u32,
    skipped: u32,
}

fn decompile_func(
    ctx: &Ctx,
    idx: u32,
    body: &FunctionBody,
    names: &HashMap<u32, String>,
    mut namer: Namer,
) -> R<Func> {
    let sig = &ctx.funcs[idx as usize];
    let fname = sig.name.clone();
    let wrap = |e: wasmparser::BinaryReaderError| format!("in fn {fname}: {e}");

    let mut local_tys = Vec::new();
    for l in body.get_locals_reader().map_err(wrap)? {
        let (n, t) = l.map_err(wrap)?;
        let v = val(t).map_err(|e| format!("in fn {fname}: {e}"))?;
        local_tys.extend(std::iter::repeat_n(Ty::from_val(v), n as usize));
    }
    let np = sig.params.len();
    let mut vars = Vec::new();
    let mut params = Vec::new();
    for (k, v) in sig.params.iter().enumerate() {
        let name = namer.fresh(names.get(&(k as u32)).map_or(&format!("p{k}"), |s| s));
        vars.push((name.clone(), Ty::from_val(*v)));
        params.push(Param {
            ty: Ty::from_val(*v),
            name,
        });
    }
    let mut locals = Vec::new();
    for (k, ty) in local_tys.iter().enumerate() {
        let i = (np + k) as u32;
        let name = namer.fresh(names.get(&i).map_or(&format!("l{k}"), |s| s));
        vars.push((name.clone(), *ty));
        locals.push(Local {
            ty: *ty,
            name,
            init: None,
        });
    }

    let result = sig.result.map(Ty::from_val);
    let mut d = FnDec {
        ctx,
        fname: fname.clone(),
        vars,
        result,
        frames: vec![DFrame::new(DK::Func, String::new(), result)],
        labels: 0,
        done: None,
        skip_depth: 0,
        skipped: 0,
    };
    let mut reader = body.get_operators_reader().map_err(wrap)?;
    while !reader.eof() {
        let op = reader.read().map_err(wrap)?;
        d.op(op)?;
    }
    let mut body = d
        .done
        .ok_or_else(|| format!("in fn {fname}: missing end"))?;

    // The compiler turns `int x = e;` into a `local.set` at the start of the
    // body, in declaration order. Fold those back into declarations.
    let mut next = 0;
    let mut folded = 0;
    for s in &body.stmts {
        let Stmt::Assign(name, e) = s else { break };
        let Some(k) = locals.iter().position(|l| &l.name == name) else {
            break;
        };
        if k < next {
            break;
        }
        locals[k].init = Some(e.clone());
        next = k + 1;
        folded += 1;
    }
    body.stmts.drain(..folded);
    Ok(Func {
        export: None,
        name: fname,
        params,
        result,
        locals,
        body,
    })
}

/// A value for an integer slot: bools need an explicit `as int` there.
fn to_int(e: Expr, t: Ty) -> Expr {
    if t == Ty::Bool {
        Expr::Cast(Box::new(e), Ty::Int)
    } else {
        e
    }
}

/// A value for a slot of source type `want`.
fn fit(e: Expr, t: Ty, want: Ty) -> Expr {
    if t == Ty::Bool && want != Ty::Bool {
        Expr::Cast(Box::new(e), want)
    } else {
        e
    }
}

fn zero(t: Ty) -> Expr {
    Expr::Lit(
        LitVal::Int(0),
        if t == Ty::Long { Some(Ty::Long) } else { None },
    )
}

fn is_zero_lit(e: &Expr) -> bool {
    matches!(e, Expr::Lit(LitVal::Int(0), None | Some(Ty::Long)))
}

/// A bool used where the compiler shortens things: as a condition, or under
/// `!`. There `x != 0` compiles to just `x`, so a real `i32.ne(x, 0)` in the
/// binary has to stay written as the instruction.
fn keep_ne(e: Expr) -> Expr {
    match e {
        Expr::Binary(BinOp::Ne, x, z) if matches!(*z, Expr::Lit(LitVal::Int(0), None)) => {
            Expr::Op {
                name: "i32.ne".into(),
                imms: vec![],
                keys: vec![],
                args: vec![*x, *z],
            }
        }
        e => e,
    }
}

/// A value used as a condition: bools as they are, integers compared with 0.
fn cond(e: Expr, t: Ty) -> Expr {
    if t == Ty::Bool {
        keep_ne(e)
    } else {
        Expr::Binary(BinOp::Ne, Box::new(e), Box::new(zero(Ty::Int)))
    }
}

impl<'a> FnDec<'a> {
    fn err<T>(&self, msg: impl AsRef<str>) -> R<T> {
        Err(format!("in fn {}: {}", self.fname, msg.as_ref()))
    }

    fn top(&mut self) -> &mut DFrame {
        self.frames.last_mut().expect("frame")
    }

    fn push(&mut self, e: Expr, t: Ty) {
        self.top().stack.push((e, t));
    }

    fn pop(&mut self) -> R<(Expr, Ty)> {
        match self.top().stack.pop() {
            Some(e) => Ok(e),
            None => {
                self.err("a value comes from outside its block; this shape is not supported yet")
            }
        }
    }

    fn pop_n(&mut self, n: usize) -> R<Vec<(Expr, Ty)>> {
        let mut v = Vec::with_capacity(n);
        for _ in 0..n {
            v.push(self.pop()?);
        }
        v.reverse();
        Ok(v)
    }

    /// Adds a statement. Values still waiting on the stack would run before it
    /// in wasm but after it in source, so that is refused.
    fn stmt(&mut self, s: Stmt) -> R<()> {
        if !self.top().stack.is_empty() {
            return self.err(
                "a value is left on the stack across a statement, so the code is not tree-shaped; not supported yet",
            );
        }
        self.top().stmts.push(s);
        Ok(())
    }

    fn produce(&mut self, e: Expr, ty: Option<Ty>) -> R<()> {
        match ty {
            Some(t) => {
                self.push(e, t);
                Ok(())
            }
            None => self.stmt(Stmt::Expr(e)),
        }
    }

    fn block_ty(&self, bt: WBlockType) -> R<Option<Ty>> {
        match bt {
            WBlockType::Empty => Ok(None),
            WBlockType::Type(v) => Ok(Some(Ty::from_val(val(v).or_else(|e| self.err(e))?))),
            WBlockType::FuncType(_) => self.err("blocks with parameters are not supported yet"),
        }
    }

    fn new_label(&mut self) -> String {
        let l = format!("L{}", self.labels);
        self.labels += 1;
        l
    }

    fn target(&self, depth: u32) -> R<(String, Option<Ty>)> {
        let i = self.frames.len() - 1 - depth as usize;
        let f = &self.frames[i];
        match f.kind {
            DK::Block => Ok((f.label.clone(), f.ty)),
            DK::Loop => Ok((f.label.clone(), None)),
            DK::Func => self.err("a branch to the function body itself is not supported yet"),
            DK::If | DK::Else => self.err("a branch to an if block is not supported yet"),
        }
    }

    fn finish(&self, f: &mut DFrame) -> R<Block> {
        let stmts = std::mem::take(&mut f.stmts);
        let tail = match f.ty {
            Some(want) if f.stack.len() == 1 => {
                let (e, t) = f.stack.pop().unwrap();
                f.tail_ty = Some(t);
                Some(Box::new(fit(e, t, want)))
            }
            Some(_) if f.stack.is_empty() && f.dead => None,
            None if f.stack.is_empty() => None,
            _ => {
                return self
                    .err("a block ends with an unexpected number of values; not supported yet");
            }
        };
        f.dead = false;
        Ok(Block { stmts, tail })
    }

    /// Skips code after an unconditional branch. Returns true while skipping.
    fn skip_dead(&mut self, op: &Operator) -> bool {
        if !self.top().dead {
            return false;
        }
        match op {
            Operator::Block { .. }
            | Operator::Loop { .. }
            | Operator::If { .. }
            | Operator::Try { .. } => self.skip_depth += 1,
            Operator::End | Operator::Else | Operator::Delegate { .. } if self.skip_depth == 0 => {
                if self.skipped > 0 {
                    let n = self.skipped;
                    let s = if n == 1 { "" } else { "s" };
                    self.top().stmts.push(Stmt::Comment(format!(
                        "dropped {n} instruction{s} here that could never run (after a jump that always leaves)"
                    )));
                    self.skipped = 0;
                }
                return false;
            }
            Operator::End | Operator::Delegate { .. } => self.skip_depth -= 1,
            _ => {}
        }
        self.skipped += 1;
        true
    }

    fn op(&mut self, op: Operator) -> R<()> {
        if self.skip_dead(&op) {
            return Ok(());
        }
        match op {
            Operator::Block { blockty } | Operator::Loop { blockty } => {
                let ty = self.block_ty(blockty)?;
                let kind = if matches!(op, Operator::Loop { .. }) {
                    DK::Loop
                } else {
                    DK::Block
                };
                let label = self.new_label();
                self.frames.push(DFrame::new(kind, label, ty));
            }
            Operator::If { blockty } => {
                let ty = self.block_ty(blockty)?;
                let (c, t) = self.pop()?;
                let mut f = DFrame::new(DK::If, String::new(), ty);
                f.cond = Some(cond(c, t));
                self.frames.push(f);
            }
            Operator::Else => {
                let mut f = self.frames.pop().unwrap();
                let then = self.finish(&mut f)?;
                f.then = Some(then);
                f.then_ty = f.tail_ty.take();
                f.kind = DK::Else;
                self.frames.push(f);
            }
            Operator::End => {
                let mut f = self.frames.pop().unwrap();
                let body = self.finish(&mut f)?;
                let expr = match f.kind {
                    DK::Func => {
                        self.done = Some(body);
                        return Ok(());
                    }
                    DK::Block => {
                        if f.ty.is_none()
                            && let Some(w) = try_while(&f.label, &body)
                        {
                            return self.stmt(w);
                        }
                        Expr::Block {
                            label: f.label,
                            ty: f.ty,
                            body,
                        }
                    }
                    DK::Loop => Expr::Loop {
                        label: f.label,
                        ty: f.ty,
                        body,
                    },
                    DK::If | DK::Else => {
                        let cond = Box::new(f.cond.take().unwrap());
                        let (then, els) = match f.then.take() {
                            Some(then) => (then, Some(body)),
                            None => (body, None),
                        };
                        // A branch may end in a jump instead of a value, but the type has
                        // to come from somewhere: at least one branch must give a value.
                        if f.ty.is_some()
                            && then.tail.is_none()
                            && els.as_ref().is_none_or(|b| b.tail.is_none())
                        {
                            return self.err("an if with a value where neither branch has one is not supported yet");
                        }
                        if let Some(e) = logical(&cond, &then, els.as_ref(), f.then_ty, f.tail_ty) {
                            return self.produce(e, Some(Ty::Bool));
                        }
                        Expr::If { cond, then, els }
                    }
                };
                self.produce(expr, f.ty)?;
            }
            Operator::Br { relative_depth } => {
                let (l, ty) = self.target(relative_depth)?;
                let v = match ty {
                    Some(want) => {
                        let (e, t) = self.pop()?;
                        Some(fit(e, t, want))
                    }
                    None => None,
                };
                self.stmt(Stmt::Br(l, v))?;
                self.top().dead = true;
            }
            Operator::BrIf { relative_depth } => {
                let (l, ty) = self.target(relative_depth)?;
                if ty.is_some() {
                    return self.err("br_if to a block with a value is not supported yet");
                }
                let (c, t) = self.pop()?;
                self.stmt(Stmt::BrIf(l, cond(c, t)))?;
            }
            Operator::BrTable { targets } => {
                let mut ls = Vec::new();
                for t in targets.targets() {
                    let t = t.map_err(|e| e.to_string())?;
                    ls.push(self.target(t)?);
                }
                let (def, dty) = self.target(targets.default())?;
                if dty.is_some() || ls.iter().any(|(_, t)| t.is_some()) {
                    return self.err("br_table to a block with a value is not supported yet");
                }
                let (idx, t) = self.pop()?;
                self.stmt(Stmt::BrTable(
                    ls.into_iter().map(|x| x.0).collect(),
                    def,
                    to_int(idx, t),
                ))?;
                self.top().dead = true;
            }
            Operator::Return => {
                let v = match self.result {
                    Some(want) => {
                        let (e, t) = self.pop()?;
                        Some(fit(e, t, want))
                    }
                    None => None,
                };
                self.stmt(Stmt::Return(v))?;
                self.top().dead = true;
            }
            Operator::Unreachable => {
                self.stmt(Stmt::Unreachable)?;
                self.top().dead = true;
            }
            Operator::Nop => self.stmt(Stmt::Nop)?,
            Operator::Drop => {
                let (e, _) = self.pop()?;
                self.stmt(Stmt::Expr(e))?;
            }
            Operator::Select => {
                let mut v = self.pop_n(3)?;
                let (c, ct) = v.pop().unwrap();
                let (b, bt) = v.pop().unwrap();
                let (a, at) = v.pop().unwrap();
                let (a, b, t) = if at == bt {
                    (a, b, at)
                } else {
                    (to_int(a, at), to_int(b, bt), Ty::Int)
                };
                let args = vec![a, b, cond(c, ct)];
                self.push(
                    Expr::Op {
                        name: "select".into(),
                        imms: vec![],
                        keys: vec![],
                        args,
                    },
                    t,
                );
            }
            Operator::LocalGet { local_index } => {
                let (n, t) = self.vars[local_index as usize].clone();
                self.push(Expr::Var(n), t);
            }
            Operator::LocalSet { local_index } => {
                let (n, want) = self.vars[local_index as usize].clone();
                let (e, t) = self.pop()?;
                self.stmt(Stmt::Assign(n, fit(e, t, want)))?;
            }
            Operator::LocalTee { local_index } => {
                let (n, want) = self.vars[local_index as usize].clone();
                let (e, t) = self.pop()?;
                self.push(Expr::Tee(n, Box::new(fit(e, t, want))), want);
            }
            Operator::GlobalGet { global_index } => {
                let (n, t) = self.ctx.globals[global_index as usize].clone();
                self.push(Expr::Var(n), t);
            }
            Operator::GlobalSet { global_index } => {
                let (n, want) = self.ctx.globals[global_index as usize].clone();
                let (e, t) = self.pop()?;
                self.stmt(Stmt::Assign(n, fit(e, t, want)))?;
            }
            Operator::Call { function_index } => {
                let f = &self.ctx.funcs[function_index as usize];
                let (name, ps, res) =
                    (f.name.clone(), f.params.clone(), f.result.map(Ty::from_val));
                let args = self.pop_n(ps.len())?;
                let args = args
                    .into_iter()
                    .zip(ps)
                    .map(|((e, t), p)| fit(e, t, Ty::from_val(p)))
                    .collect();
                self.produce(Expr::Call(name, args), res)?;
            }
            ref other => {
                if let Some(lit) = const_lit(other) {
                    let t = match other {
                        Operator::I32Const { .. } => Ty::Int,
                        Operator::I64Const { .. } => Ty::Long,
                        Operator::F32Const { .. } => Ty::Float,
                        _ => Ty::Double,
                    };
                    self.push(lit, t);
                } else if let Some(row) = instr::row_of(other) {
                    let Some((_, imms, keys)) = instr::describe(other, row.align) else {
                        return self.err(format!("instruction {other:?} is not supported yet"));
                    };
                    let args = self.pop_n(row.params.len())?;
                    let scalar = matches!(
                        row.name.split('.').next(),
                        Some("i32" | "i64" | "f32" | "f64")
                    );
                    if imms.is_empty()
                        && keys.is_empty()
                        && scalar
                        && row.results.len() == 1
                        && !row.mem
                    {
                        let (e, t) = simple_expr(row.name, row.results[0], args);
                        self.push(e, t);
                    } else {
                        if row.results.len() > 1 {
                            return self.err(format!(
                                "{} gives more than one value, which is not supported yet",
                                row.name
                            ));
                        }
                        let args = args.into_iter().map(|(e, t)| to_int(e, t)).collect();
                        let ty = row.results.first().map(|v| {
                            if instr::returns_bool(row.name) {
                                Ty::Bool
                            } else {
                                Ty::from_val(*v)
                            }
                        });
                        self.produce(
                            Expr::Op {
                                name: row.name.into(),
                                imms,
                                keys,
                                args,
                            },
                            ty,
                        )?;
                    }
                } else {
                    return self.err(format!("instruction {other:?} is not supported yet"));
                }
            }
        }
        Ok(())
    }
}

/// Recognizes the shapes the compiler gives `&&` and `||`:
/// `if a { b } else { 0 }` and `if a { 1 } else { b }` with b a bool.
fn logical(
    cond: &Expr,
    then: &Block,
    els: Option<&Block>,
    then_ty: Option<Ty>,
    else_ty: Option<Ty>,
) -> Option<Expr> {
    let els = els?;
    if !then.stmts.is_empty() || !els.stmts.is_empty() {
        return None;
    }
    let (t, e) = (then.tail.as_deref()?, els.tail.as_deref()?);
    let unwrap = |x: &Expr| match x {
        Expr::Cast(inner, Ty::Int) => (**inner).clone(),
        other => other.clone(),
    };
    let lit = |x: &Expr, v: i128| matches!(x, Expr::Lit(LitVal::Int(n), None) if *n == v);
    if then_ty == Some(Ty::Bool) && lit(e, 0) {
        return Some(Expr::Binary(
            BinOp::AndAlso,
            Box::new(cond.clone()),
            Box::new(unwrap(t)),
        ));
    }
    if else_ty == Some(Ty::Bool) && lit(t, 1) {
        return Some(Expr::Binary(
            BinOp::OrElse,
            Box::new(cond.clone()),
            Box::new(unwrap(e)),
        ));
    }
    None
}

/// Turns an instruction call into infix, unary or cast syntax when the
/// compiler would pick that same instruction back; otherwise keeps the call.
fn simple_expr(name: &str, result: Val, mut args: Vec<(Expr, Ty)>) -> (Expr, Ty) {
    let (prefix, op) = name.split_once('.').unwrap();
    let float = prefix.starts_with('f');
    let result = if instr::returns_bool(name) {
        Ty::Bool
    } else {
        Ty::from_val(result)
    };
    let bin = match (float, op) {
        (_, "add") => Some(BinOp::Add),
        (_, "sub") => Some(BinOp::Sub),
        (_, "mul") => Some(BinOp::Mul),
        (_, "eq") => Some(BinOp::Eq),
        (_, "ne") => Some(BinOp::Ne),
        (false, "div_s") | (true, "div") => Some(BinOp::Div),
        (false, "rem_s") => Some(BinOp::Rem),
        (false, "and") => Some(BinOp::And),
        (false, "or") => Some(BinOp::Or),
        (false, "xor") => Some(BinOp::Xor),
        (false, "shl") => Some(BinOp::Shl),
        (false, "shr_s") => Some(BinOp::Shr),
        (false, "lt_s") | (true, "lt") => Some(BinOp::Lt),
        (false, "le_s") | (true, "le") => Some(BinOp::Le),
        (false, "gt_s") | (true, "gt") => Some(BinOp::Gt),
        (false, "ge_s") | (true, "ge") => Some(BinOp::Ge),
        _ => None,
    };
    if let Some(b) = bin {
        let (r, rt) = args.pop().unwrap();
        let (l, lt) = args.pop().unwrap();
        // Two bools stay bools for the operators bools support.
        if lt == Ty::Bool
            && rt == Ty::Bool
            && matches!(
                b,
                BinOp::And | BinOp::Or | BinOp::Xor | BinOp::Eq | BinOp::Ne
            )
        {
            let t = if matches!(b, BinOp::And | BinOp::Or | BinOp::Xor) {
                Ty::Bool
            } else {
                result
            };
            return (Expr::Binary(b, Box::new(l), Box::new(r)), t);
        }
        let (l, r) = (to_int(l, lt), to_int(r, rt));
        // `x == 0` compiles to eqz, so a real eq-with-zero stays an instruction call.
        if b == BinOp::Eq && is_zero_lit(&r) {
            return (
                Expr::Op {
                    name: name.into(),
                    imms: vec![],
                    keys: vec![],
                    args: vec![l, r],
                },
                result,
            );
        }
        return (Expr::Binary(b, Box::new(l), Box::new(r)), result);
    }
    match name {
        "i32.eqz" | "i64.eqz" => {
            let (x, t) = args.pop().unwrap();
            let e = if t == Ty::Bool {
                Expr::Unary(UnOp::Not, Box::new(keep_ne(x)))
            } else {
                Expr::Binary(BinOp::Eq, Box::new(x), Box::new(zero(t)))
            };
            return (e, Ty::Bool);
        }
        "f32.neg" | "f64.neg" => {
            let (x, _) = args.pop().unwrap();
            return (Expr::Unary(UnOp::Neg, Box::new(x)), result);
        }
        _ => {}
    }
    let cast = match name {
        "i64.extend_i32_s" | "i64.trunc_f32_s" | "i64.trunc_f64_s" => Some(Ty::Long),
        "i32.wrap_i64" | "i32.trunc_f32_s" | "i32.trunc_f64_s" => Some(Ty::Int),
        "f32.convert_i32_s" | "f32.convert_i64_s" | "f32.demote_f64" => Some(Ty::Float),
        "f64.convert_i32_s" | "f64.convert_i64_s" | "f64.promote_f32" => Some(Ty::Double),
        _ => None,
    };
    if let Some(t) = cast {
        let (x, xt) = args.pop().unwrap();
        return (Expr::Cast(Box::new(to_int(x, xt)), t), t);
    }
    let args = args.into_iter().map(|(e, t)| to_int(e, t)).collect();
    (
        Expr::Op {
            name: name.into(),
            imms: vec![],
            keys: vec![],
            args,
        },
        result,
    )
}

/// Recognizes the shape the compiler gives `while`:
/// `block L1 { loop L2 { br_if L1 !cond; ...; br L2 } }`.
fn try_while(l1: &str, body: &Block) -> Option<Stmt> {
    if body.tail.is_some() || body.stmts.len() != 1 {
        return None;
    }
    let Stmt::Expr(Expr::Loop {
        label: l2,
        ty: None,
        body: lb,
    }) = &body.stmts[0]
    else {
        return None;
    };
    if lb.tail.is_some() || lb.stmts.len() < 2 {
        return None;
    }
    // The compiler emits `cond; i32.eqz; br_if`. That reads back as `!c` for a
    // bool and `x == 0` for an int, whose while condition is `x != 0`.
    let Stmt::BrIf(t, exit) = &lb.stmts[0] else {
        return None;
    };
    let cond: Box<Expr> = match exit {
        Expr::Unary(UnOp::Not, c) => c.clone(),
        Expr::Binary(BinOp::Eq, x, z) if matches!(**z, Expr::Lit(LitVal::Int(0), None)) => {
            Box::new(Expr::Binary(BinOp::Ne, x.clone(), z.clone()))
        }
        _ => return None,
    };
    let cond = &cond;
    let Some(Stmt::Br(t2, None)) = lb.stmts.last() else {
        return None;
    };
    if t != l1 || t2 != l2 {
        return None;
    }
    let mentions = |s: &Stmt| match s {
        Stmt::Br(t, _) | Stmt::BrIf(t, _) => t == l1 || t == l2,
        Stmt::BrTable(ts, d, _) => d == l1 || d == l2 || ts.iter().any(|t| t == l1 || t == l2),
        _ => false,
    };
    let mut cond_block = Block {
        stmts: vec![Stmt::Expr((**cond).clone())],
        tail: None,
    };
    if !visit(&mut cond_block, &mut |s| !mentions(s)) {
        return None;
    }
    let mut inner = Block {
        stmts: lb.stmts[1..lb.stmts.len() - 1].to_vec(),
        tail: None,
    };
    let ok = visit(&mut inner, &mut |s| {
        match s {
            Stmt::Br(t, None) if t == l1 => *s = Stmt::Break(Some(l1.to_string())),
            Stmt::Br(t, None) if t == l2 => *s = Stmt::Continue(Some(l1.to_string())),
            other => return !mentions(other),
        }
        true
    });
    ok.then(|| Stmt::While {
        label: Some(l1.to_string()),
        cond: (**cond).clone(),
        body: inner,
    })
}

/// Calls `f` on every statement, nested ones included. Stops at the first `false`.
fn visit(b: &mut Block, f: &mut dyn FnMut(&mut Stmt) -> bool) -> bool {
    for s in &mut b.stmts {
        if !f(s) {
            return false;
        }
        let ok = match s {
            Stmt::Expr(e) | Stmt::Assign(_, e) | Stmt::BrIf(_, e) | Stmt::BrTable(_, _, e) => {
                visit_expr(e, f)
            }
            Stmt::Return(Some(e)) | Stmt::Br(_, Some(e)) => visit_expr(e, f),
            Stmt::While { cond, body, .. } => visit_expr(cond, f) && visit(body, f),
            _ => true,
        };
        if !ok {
            return false;
        }
    }
    match &mut b.tail {
        Some(t) => visit_expr(t, f),
        None => true,
    }
}

fn visit_expr(e: &mut Expr, f: &mut dyn FnMut(&mut Stmt) -> bool) -> bool {
    match e {
        Expr::Lit(..) | Expr::Var(_) => true,
        Expr::Unary(_, x) | Expr::Cast(x, _) | Expr::Tee(_, x) => visit_expr(x, f),
        Expr::Binary(_, a, b) => visit_expr(a, f) && visit_expr(b, f),
        Expr::Call(_, args) | Expr::Op { args, .. } => args.iter_mut().all(|a| visit_expr(a, f)),
        Expr::If { cond, then, els } => {
            visit_expr(cond, f) && visit(then, f) && els.as_mut().is_none_or(|b| visit(b, f))
        }
        Expr::Block { body, .. } | Expr::Loop { body, .. } => visit(body, f),
    }
}
