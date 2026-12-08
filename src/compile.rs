//! Source syntax tree to a wasm binary, through wasm-encoder.
//!
//! Types are worked out while emitting. Each expression is emitted with an
//! optional expected type; literals take their type from that or from the
//! other operand, so `x * 2` with `x: long` emits `i64.const 2; i64.mul`.

use crate::ast::*;
use crate::instr;
use std::borrow::Cow;
use std::collections::HashMap;
use wasm_encoder::{
    BlockType, CodeSection, ConstExpr, EntityType, ExportKind, ExportSection, Function,
    FunctionSection, GlobalSection, GlobalType, Ieee32, Ieee64, ImportSection, IndirectNameMap,
    Instruction as I, MemorySection, MemoryType, NameMap, NameSection, TypeSection, ValType,
};

type R<T> = Result<T, String>;

pub fn compile(m: &Module) -> R<Vec<u8>> {
    let bytes = Compiler::default().module(m)?;
    // Catch anything the type pass missed with wasm's own rules.
    wasmparser::Validator::new()
        .validate_all(&bytes)
        .map_err(|e| format!("internal error: produced invalid wasm: {e}"))?;
    Ok(bytes)
}

/// The source type of an instruction's result: comparisons give bool.
fn op_result(name: &str, row: &instr::Row) -> R<Option<Ty>> {
    match row.results {
        [] => Ok(None),
        [v] if instr::returns_bool(name) && *v == Val::I32 => Ok(Some(Ty::Bool)),
        [v] => Ok(Some(Ty::from_val(*v))),
        _ => Err(format!(
            "{name} gives more than one value, which is not supported yet"
        )),
    }
}

/// Local names other than the decompiler's defaults (`p0` for parameter 0,
/// `l0` for the first local), and how many there are.
fn local_name_map(params: &[Param], locals: &[Local]) -> (NameMap, u32) {
    let mut names = NameMap::new();
    let mut n = 0;
    for (k, p) in params.iter().enumerate() {
        if p.name != format!("p{k}") {
            names.append(k as u32, &p.name);
            n += 1;
        }
    }
    for (k, l) in locals.iter().enumerate() {
        if l.name != format!("l{k}") {
            names.append((params.len() + k) as u32, &l.name);
            n += 1;
        }
    }
    (names, n)
}

pub fn val_type(v: Val) -> ValType {
    match v {
        Val::I32 => ValType::I32,
        Val::I64 => ValType::I64,
        Val::F32 => ValType::F32,
        Val::F64 => ValType::F64,
        Val::V128 => ValType::V128,
    }
}

struct FuncInfo {
    index: u32,
    params: Vec<Ty>,
    result: Option<Ty>,
}

struct GlobalInfo {
    index: u32,
    ty: Ty,
    mutable: bool,
}

#[derive(Default)]
struct Compiler {
    funcs: HashMap<String, FuncInfo>,
    globals: HashMap<String, GlobalInfo>,
    memories: u32,
    types: Vec<(Vec<Val>, Vec<Val>)>,
}

impl Compiler {
    fn type_index(&mut self, params: &[Param], result: Option<Ty>) -> u32 {
        let sig = (
            params.iter().map(|p| p.ty.val()).collect::<Vec<_>>(),
            result.map(|t| t.val()).into_iter().collect::<Vec<_>>(),
        );
        if let Some(i) = self.types.iter().position(|t| *t == sig) {
            return i as u32;
        }
        self.types.push(sig);
        (self.types.len() - 1) as u32
    }

    fn module(mut self, m: &Module) -> R<Vec<u8>> {
        let imports: Vec<&Import> = m
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Import(x) => Some(x),
                _ => None,
            })
            .collect();
        let funcs: Vec<&Func> = m
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Func(x) => Some(x),
                _ => None,
            })
            .collect();
        let globals: Vec<&Global> = m
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Global(x) => Some(x),
                _ => None,
            })
            .collect();
        let memories: Vec<&Memory> = m
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Memory(x) => Some(x),
                _ => None,
            })
            .collect();
        self.memories = memories.len() as u32;

        // Function index space: imports first, then definitions.
        let sigs = imports
            .iter()
            .map(|i| (&i.name, &i.params, i.result))
            .chain(funcs.iter().map(|f| (&f.name, &f.params, f.result)));
        for (index, (name, params, result)) in sigs.enumerate() {
            let info = FuncInfo {
                index: index as u32,
                params: params.iter().map(|p| p.ty).collect(),
                result,
            };
            if self.funcs.insert(name.clone(), info).is_some() {
                return Err(format!("function '{name}' is defined twice"));
            }
        }
        for (index, g) in globals.iter().enumerate() {
            let info = GlobalInfo {
                index: index as u32,
                ty: g.ty,
                mutable: g.mutable,
            };
            if self.globals.insert(g.name.clone(), info).is_some() {
                return Err(format!("global '{}' is defined twice", g.name));
            }
        }

        let mut import_sec = ImportSection::new();
        for i in &imports {
            let t = self.type_index(&i.params, i.result);
            import_sec.import(&i.module, &i.field, EntityType::Function(t));
        }
        let mut func_sec = FunctionSection::new();
        for f in &funcs {
            let t = self.type_index(&f.params, f.result);
            func_sec.function(t);
        }

        let mut mem_sec = MemorySection::new();
        for mm in &memories {
            mem_sec.memory(MemoryType {
                minimum: mm.min,
                maximum: mm.max,
                memory64: false,
                shared: mm.shared,
                page_size_log2: None,
            });
        }

        let mut global_sec = GlobalSection::new();
        for g in &globals {
            let init = match &g.init {
                Expr::Lit(v, suffix) => {
                    let lt = v.ty(*suffix);
                    if lt != g.ty {
                        return Err(format!(
                            "global '{}' is {}, but its value is {}{}",
                            g.name,
                            g.ty.name(),
                            lt.name(),
                            literal_hint(&g.init, g.ty)
                        ));
                    }
                    match lit_instr(v, g.ty)? {
                        I::I32Const(x) => ConstExpr::i32_const(x),
                        I::I64Const(x) => ConstExpr::i64_const(x),
                        I::F32Const(x) => ConstExpr::f32_const(x),
                        I::F64Const(x) => ConstExpr::f64_const(x),
                        _ => unreachable!(),
                    }
                }
                Expr::Op {
                    name,
                    imms,
                    keys,
                    args,
                } if name == "v128.const" && args.is_empty() => {
                    if g.ty != Ty::V128 {
                        return Err(format!(
                            "global '{}' is {}, but its value is v128",
                            g.name,
                            g.ty.name()
                        ));
                    }
                    match instr::build(name, imms, keys)
                        .map_err(|e| format!("global '{}': {e}", g.name))?
                    {
                        I::V128Const(x) => ConstExpr::v128_const(x),
                        _ => unreachable!(),
                    }
                }
                _ => {
                    return Err(format!(
                        "global '{}': the initial value must be a literal",
                        g.name
                    ));
                }
            };
            global_sec.global(
                GlobalType {
                    val_type: val_type(g.ty.val()),
                    mutable: g.mutable,
                    shared: false,
                },
                &init,
            );
        }

        let mut exports = ExportSection::new();
        for (i, mm) in memories.iter().enumerate() {
            if let Some(e) = &mm.export {
                exports.export(e, ExportKind::Memory, i as u32);
            }
        }
        for (i, g) in globals.iter().enumerate() {
            if let Some(e) = &g.export {
                exports.export(e, ExportKind::Global, i as u32);
            }
        }
        for f in &funcs {
            if let Some(e) = &f.export {
                exports.export(e, ExportKind::Func, self.funcs[&f.name].index);
            }
        }

        let mut code = CodeSection::new();
        // The name section leaves out names the decompiler would give anyway
        // (p0, l3, f7, g2, export and import names), so it holds only chosen names.
        let mut local_names = IndirectNameMap::new();
        let mut any_names = false;
        for i in &imports {
            let (names, n) = local_name_map(&i.params, &[]);
            if n > 0 {
                local_names.append(self.funcs[&i.name].index, &names);
                any_names = true;
            }
        }
        for f in &funcs {
            let body = FnCompiler::new(&self, f)?.run(f)?;
            code.function(&body);
            let (names, n) = local_name_map(&f.params, &f.locals);
            if n > 0 {
                local_names.append(self.funcs[&f.name].index, &names);
                any_names = true;
            }
        }

        let mut types = TypeSection::new();
        for (p, r) in &self.types {
            types.ty().function(
                p.iter().map(|v| val_type(*v)),
                r.iter().map(|v| val_type(*v)),
            );
        }

        let mut func_names = NameMap::new();
        let defaults = imports
            .iter()
            .map(|i| (&i.name, Some(i.field.clone())))
            .chain(funcs.iter().map(|f| (&f.name, f.export.clone())));
        let mut n_funcs = 0;
        for (k, (name, given)) in defaults.enumerate() {
            if given.as_deref() != Some(name.as_str()) && *name != format!("f{k}") {
                func_names.append(k as u32, name);
                n_funcs += 1;
            }
        }
        let mut global_names = NameMap::new();
        let mut n_globals = 0;
        for (k, g) in globals.iter().enumerate() {
            if g.export.as_deref() != Some(g.name.as_str()) && g.name != format!("g{k}") {
                global_names.append(k as u32, &g.name);
                n_globals += 1;
            }
        }
        let mut names = NameSection::new();
        if n_funcs > 0 {
            names.functions(&func_names);
        }
        if any_names {
            names.locals(&local_names);
        }
        if n_globals > 0 {
            names.globals(&global_names);
        }
        let any_names = n_funcs > 0 || any_names || n_globals > 0;

        let mut module = wasm_encoder::Module::new();
        if !self.types.is_empty() {
            module.section(&types);
        }
        if !imports.is_empty() {
            module.section(&import_sec);
        }
        if !funcs.is_empty() {
            module.section(&func_sec);
        }
        if !memories.is_empty() {
            module.section(&mem_sec);
        }
        if !globals.is_empty() {
            module.section(&global_sec);
        }
        if !exports.is_empty() {
            module.section(&exports);
        }
        if !funcs.is_empty() {
            module.section(&code);
        }
        if any_names {
            module.section(&names);
        }
        Ok(module.finish())
    }
}

/// The encoded form of a literal for a given type.
pub fn lit_instr(v: &LitVal, t: Ty) -> R<I<'static>> {
    Ok(match v {
        LitVal::Int(n) => {
            let n = *n;
            match t {
                Ty::Bool | Ty::Int | Ty::UInt => {
                    if n < i32::MIN as i128 || n > u32::MAX as i128 {
                        return Err(format!("{n} does not fit in {}", t.name()));
                    }
                    I::I32Const(n as u32 as i32)
                }
                Ty::Long | Ty::ULong => {
                    if n < i64::MIN as i128 || n > u64::MAX as i128 {
                        return Err(format!("{n} does not fit in {}", t.name()));
                    }
                    I::I64Const(n as u64 as i64)
                }
                Ty::Float => I::F32Const(Ieee32::from(n as f32)),
                Ty::Double => I::F64Const(Ieee64::from(n as f64)),
                Ty::V128 => return Err("v128 has no plain literal; write v128.const[...]".into()),
            }
        }
        LitVal::Float(text) => match t {
            Ty::Float => I::F32Const(Ieee32::from(
                text.parse::<f32>()
                    .map_err(|_| format!("bad float '{text}'"))?,
            )),
            Ty::Double => I::F64Const(Ieee64::from(
                text.parse::<f64>()
                    .map_err(|_| format!("bad float '{text}'"))?,
            )),
            _ => {
                return Err(format!(
                    "float literal {text} used where {} is expected",
                    t.name()
                ));
            }
        },
        LitVal::Special { neg, kind } => match t {
            Ty::Float => {
                let mant: u32 = match kind {
                    Special::Inf => 0,
                    Special::Nan(None) => 0x40_0000,
                    Special::Nan(Some(p)) if *p != 0 && *p <= 0x7f_ffff => *p as u32,
                    Special::Nan(Some(_)) => {
                        return Err("float NaN payload must be 1..0x7fffff".into());
                    }
                };
                I::F32Const(Ieee32::new(((*neg as u32) << 31) | (0xff << 23) | mant))
            }
            Ty::Double => {
                let mant: u64 = match kind {
                    Special::Inf => 0,
                    Special::Nan(None) => 1 << 51,
                    Special::Nan(Some(p)) if *p != 0 && *p < (1 << 52) => *p,
                    Special::Nan(Some(_)) => {
                        return Err("double NaN payload must be 1..0xfffffffffffff".into());
                    }
                };
                I::F64Const(Ieee64::new(((*neg as u64) << 63) | (0x7ff << 52) | mant))
            }
            _ => return Err(format!("float literal used where {} is expected", t.name())),
        },
    })
}

/// A suggestion for fixing a literal of the wrong type, e.g. "; write 2L".
pub fn literal_hint(e: &Expr, want: Ty) -> String {
    let Expr::Lit(LitVal::Int(n), None) = e else {
        return String::new();
    };
    let fix = match want {
        Ty::UInt => format!("{n}u"),
        Ty::Long => format!("{n}L"),
        Ty::ULong => format!("{n}uL"),
        Ty::Float => format!("{n}.0f"),
        Ty::Double => format!("{n}.0"),
        Ty::Bool if *n == 0 || *n == 1 => (if *n == 1 { "true" } else { "false" }).to_string(),
        _ => return String::new(),
    };
    format!("; write {fix}")
}

fn is_zero(e: &Expr, t: Ty) -> bool {
    matches!(e, Expr::Lit(LitVal::Int(0), s) if LitVal::Int(0).ty(*s) == t)
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Block,
    Loop,
    If,
    WhileBreak,
    WhileContinue,
}

struct Frame {
    kind: Kind,
    label: Option<String>,
    ty: Option<Ty>,
}

struct FnCompiler<'a> {
    m: &'a Compiler,
    fname: String,
    vars: HashMap<String, (u32, Ty)>,
    result: Option<Ty>,
    frames: Vec<Frame>,
    out: Vec<I<'static>>,
}

impl<'a> FnCompiler<'a> {
    fn new(m: &'a Compiler, f: &Func) -> R<Self> {
        let mut vars = HashMap::new();
        let all = f
            .params
            .iter()
            .map(|p| (&p.name, p.ty))
            .chain(f.locals.iter().map(|l| (&l.name, l.ty)));
        for (i, (name, ty)) in all.enumerate() {
            if vars.insert(name.clone(), (i as u32, ty)).is_some() {
                return Err(format!("in fn {}: '{name}' is declared twice", f.name));
            }
        }
        Ok(FnCompiler {
            m,
            fname: f.name.clone(),
            vars,
            result: f.result,
            frames: vec![],
            out: vec![],
        })
    }

    fn err<T>(&self, msg: impl AsRef<str>) -> R<T> {
        Err(format!("in fn {}: {}", self.fname, msg.as_ref()))
    }

    fn run(mut self, f: &Func) -> R<Function> {
        for l in &f.locals {
            if let Some(init) = &l.init {
                self.emit_as(init, l.ty)?;
                self.out.push(I::LocalSet(self.vars[&l.name].0));
            }
        }
        self.block(&f.body, f.result)?;

        let mut runs: Vec<(u32, ValType)> = Vec::new();
        for l in &f.locals {
            let v = val_type(l.ty.val());
            match runs.last_mut() {
                Some((n, t)) if *t == v => *n += 1,
                _ => runs.push((1, v)),
            }
        }
        let mut func = Function::new(runs);
        for i in &self.out {
            func.instruction(i);
        }
        func.instruction(&I::End);
        Ok(func)
    }

    /// (is local, index, type, mutable)
    fn var(&self, name: &str) -> R<(bool, u32, Ty, bool)> {
        if let Some((i, t)) = self.vars.get(name) {
            return Ok((true, *i, *t, true));
        }
        if let Some(g) = self.m.globals.get(name) {
            return Ok((false, g.index, g.ty, g.mutable));
        }
        self.err(format!("unknown name '{name}'"))
    }

    // ---- types, worked out without emitting ----

    /// The type of an expression; None when it produces no value.
    fn infer(&self, e: &Expr) -> R<Option<Ty>> {
        Ok(match e {
            Expr::Lit(v, s) => Some(v.ty(*s)),
            Expr::Var(n) | Expr::Tee(n, _) => Some(self.var(n)?.2),
            Expr::Unary(UnOp::Neg, x) => self.infer(x)?,
            Expr::Unary(UnOp::Not, _) => Some(Ty::Bool),
            Expr::Binary(op, a, _) => {
                if op.is_compare() || op.is_logical() {
                    Some(Ty::Bool)
                } else {
                    self.infer(a)?
                }
            }
            Expr::Cast(_, t) => Some(*t),
            Expr::Call(n, _) => match self.m.funcs.get(n) {
                Some(f) => f.result,
                None => return self.err(format!("unknown function '{n}'")),
            },
            Expr::Op { name, args, .. } => match name.as_str() {
                "select" if !args.is_empty() => self.infer(&args[0])?,
                _ => match instr::row(name) {
                    Some(row) => op_result(name, row).or_else(|e| self.err(e))?,
                    None => return self.err(format!("unknown instruction '{name}'")),
                },
            },
            Expr::If { then, els, .. } => match els {
                None => None,
                Some(els) => self.if_type(then, els)?,
            },
            Expr::Block { ty, .. } | Expr::Loop { ty, .. } => *ty,
        })
    }

    /// The type of an if/else that gives a value. A branch with no value
    /// must end in a jump, so the other branch decides.
    fn if_type(&self, then: &Block, els: &Block) -> R<Option<Ty>> {
        let t = match &then.tail {
            Some(x) => self.infer(x)?,
            None => None,
        };
        let e = match &els.tail {
            Some(x) => self.infer(x)?,
            None => None,
        };
        match (t, e) {
            (Some(a), Some(b)) if a != b => self.err(format!(
                "the branches of this if give different types: {} and {}",
                a.name(),
                b.name()
            )),
            (a, b) => Ok(a.or(b)),
        }
    }

    fn value_ty(&self, e: &Expr) -> R<Ty> {
        match self.infer(e)? {
            Some(t) => Ok(t),
            None => self.err("this expression gives no value"),
        }
    }

    // ---- emission ----

    /// Emits `e`, which must be exactly type `t`.
    fn emit_as(&mut self, e: &Expr, t: Ty) -> R<()> {
        match self.infer(e)? {
            Some(got) if got == t => {}
            Some(got) => {
                // An operator with mismatched sides explains itself better.
                if matches!(e, Expr::Binary(..)) {
                    self.emit(e)?;
                }
                return self.err(format!(
                    "expected {}, found {}{}",
                    t.name(),
                    got.name(),
                    match literal_hint(e, t) {
                        h if h.is_empty() => " (convert with `as`)".to_string(),
                        h => h,
                    }
                ));
            }
            None => return self.err(format!("expected {}, but this gives no value", t.name())),
        }
        self.emit(e)?;
        Ok(())
    }

    /// Emits an instruction argument of wasm type `v`. Signed and unsigned
    /// both fit, since the instruction's name says how the bits are read.
    fn emit_arg(&mut self, name: &str, e: &Expr, v: Val) -> R<()> {
        let t = self.value_ty(e)?;
        if t == Ty::Bool {
            return self.err(format!(
                "{name} takes numbers, found bool (convert with `as int`)"
            ));
        }
        if t.val() != v {
            let want = match v {
                Val::I32 => "int or uint",
                Val::I64 => "long or ulong",
                Val::F32 => "float",
                Val::F64 => "double",
                Val::V128 => "v128",
            };
            return self.err(format!(
                "{name} takes {want}, found {}{}",
                t.name(),
                literal_hint(e, Ty::from_val(v))
            ));
        }
        self.emit(e)?;
        Ok(())
    }

    /// Emits a condition, which must be bool. wasm treats any nonzero i32 as
    /// true, so `x != 0` on an int or uint emits just `x`.
    fn emit_cond(&mut self, e: &Expr) -> R<()> {
        match self.infer(e)? {
            Some(Ty::Bool) => {}
            Some(t) => {
                return self.err(format!(
                    "a condition must be bool, found {}; compare instead, e.g. x != 0",
                    t.name()
                ));
            }
            None => return self.err("a condition must be bool, but this gives no value"),
        }
        if let Expr::Binary(BinOp::Ne, x, z) = e
            && let Some(t @ (Ty::Int | Ty::UInt)) = self.infer(x)?
            && is_zero(z, t)
        {
            self.emit(x)?;
            return Ok(());
        }
        self.emit(e)?;
        Ok(())
    }

    fn emit(&mut self, e: &Expr) -> R<Option<Ty>> {
        match e {
            Expr::Lit(v, s) => {
                let t = v.ty(*s);
                let i = lit_instr(v, t).or_else(|m| self.err(m))?;
                self.out.push(i);
                Ok(Some(t))
            }
            Expr::Var(n) => {
                let (local, i, t, _) = self.var(n)?;
                self.out.push(if local {
                    I::LocalGet(i)
                } else {
                    I::GlobalGet(i)
                });
                Ok(Some(t))
            }
            Expr::Tee(n, x) => {
                let (local, i, t, _) = self.var(n)?;
                if !local {
                    return self.err(format!("':=' needs a local, and '{n}' is a global"));
                }
                self.emit_as(x, t)?;
                self.out.push(I::LocalTee(i));
                Ok(Some(t))
            }
            Expr::Unary(UnOp::Neg, x) => {
                let t = self.value_ty(x)?;
                match t {
                    Ty::Float | Ty::Double => {
                        self.emit(x)?;
                        self.out
                            .push(if t == Ty::Float { I::F32Neg } else { I::F64Neg });
                    }
                    Ty::Int | Ty::UInt => {
                        self.out.push(I::I32Const(0));
                        self.emit(x)?;
                        self.out.push(I::I32Sub);
                    }
                    Ty::Long | Ty::ULong => {
                        self.out.push(I::I64Const(0));
                        self.emit(x)?;
                        self.out.push(I::I64Sub);
                    }
                    Ty::Bool => return self.err("'-' does not work on bool; use !"),
                    Ty::V128 => {
                        return self.err(
                            "'-' does not work on v128; call a lane instruction such as i32x4.neg",
                        );
                    }
                }
                Ok(Some(t))
            }
            Expr::Unary(UnOp::Not, x) => {
                let t = self.value_ty(x)?;
                if t != Ty::Bool {
                    return self.err(format!(
                        "'!' needs a bool, found {}; compare instead, e.g. x == 0",
                        t.name()
                    ));
                }
                self.emit_cond(x)?;
                self.out.push(I::I32Eqz);
                Ok(Some(Ty::Bool))
            }
            Expr::Binary(op @ (BinOp::AndAlso | BinOp::OrElse), a, b) => {
                for side in [a, b] {
                    let t = self.value_ty(side)?;
                    if t != Ty::Bool {
                        return self.err(format!(
                            "'{}' needs bool on both sides, found {}",
                            op.symbol(),
                            t.name()
                        ));
                    }
                }
                // a && b  is  if a { b } else { false }
                // a || b  is  if a { true } else { b }
                self.emit_cond(a)?;
                self.out.push(I::If(BlockType::Result(ValType::I32)));
                self.frames.push(Frame {
                    kind: Kind::If,
                    label: None,
                    ty: Some(Ty::Bool),
                });
                if *op == BinOp::AndAlso {
                    self.emit(b)?;
                    self.out.push(I::Else);
                    self.out.push(I::I32Const(0));
                } else {
                    self.out.push(I::I32Const(1));
                    self.out.push(I::Else);
                    self.emit(b)?;
                }
                self.frames.pop();
                self.out.push(I::End);
                Ok(Some(Ty::Bool))
            }
            Expr::Binary(op, a, b) => {
                let lt = self.value_ty(a)?;
                let rt = self.value_ty(b)?;
                if lt != rt {
                    return self.err(format!(
                        "'{}' needs both sides the same type, found {} and {}{}",
                        op.symbol(),
                        lt.name(),
                        rt.name(),
                        match literal_hint(b, lt) {
                            h if h.is_empty() => " (convert one with `as`)".to_string(),
                            h => h,
                        }
                    ));
                }
                let Some(name) = binop_instr(*op, lt) else {
                    return self.err(format!("'{}' does not work on {}", op.symbol(), lt.name()));
                };
                self.emit(a)?;
                // `x == 0` on an integer is wasm's shorter eqz instruction.
                if *op == BinOp::Eq && lt.is_integer() && is_zero(b, lt) {
                    self.out.push(if lt.val() == Val::I32 {
                        I::I32Eqz
                    } else {
                        I::I64Eqz
                    });
                } else {
                    self.emit(b)?;
                    self.out
                        .push(instr::build(&name, &[], &[]).expect("binop table"));
                }
                Ok(Some(if op.is_compare() { Ty::Bool } else { lt }))
            }
            Expr::Cast(x, to) => {
                let from = self.value_ty(x)?;
                let instr = cast_instr(from, *to).or_else(|m| self.err(m))?;
                self.emit(x)?;
                if let Some(name) = instr {
                    self.out
                        .push(instr::build(name, &[], &[]).expect("cast table"));
                }
                Ok(Some(*to))
            }
            Expr::Call(n, args) => {
                let Some(f) = self.m.funcs.get(n) else {
                    return self.err(format!("unknown function '{n}'"));
                };
                if f.params.len() != args.len() {
                    return self.err(format!(
                        "{n} takes {} arguments, given {}",
                        f.params.len(),
                        args.len()
                    ));
                }
                let (index, params, result) = (f.index, f.params.clone(), f.result);
                for (a, t) in args.iter().zip(params) {
                    self.emit_as(a, t)?;
                }
                self.out.push(I::Call(index));
                Ok(result)
            }
            Expr::Op {
                name,
                imms,
                keys,
                args,
            } => self.emit_op(name, imms, keys, args),
            Expr::If { cond, then, els } => {
                let ty = match els {
                    None => None,
                    Some(els) => self.if_type(then, els)?,
                };
                self.emit_cond(cond)?;
                self.out.push(I::If(block_type(ty)));
                self.frames.push(Frame {
                    kind: Kind::If,
                    label: None,
                    ty,
                });
                self.block(then, ty)?;
                if let Some(els) = els {
                    self.out.push(I::Else);
                    self.block(els, ty)?;
                }
                self.frames.pop();
                self.out.push(I::End);
                Ok(ty)
            }
            Expr::Block { label, ty, body } | Expr::Loop { label, ty, body } => {
                let is_loop = matches!(e, Expr::Loop { .. });
                self.out.push(if is_loop {
                    I::Loop(block_type(*ty))
                } else {
                    I::Block(block_type(*ty))
                });
                let kind = if is_loop { Kind::Loop } else { Kind::Block };
                self.frames.push(Frame {
                    kind,
                    label: Some(label.clone()),
                    ty: *ty,
                });
                self.block(body, *ty)?;
                self.frames.pop();
                self.out.push(I::End);
                Ok(*ty)
            }
        }
    }

    fn emit_op(
        &mut self,
        name: &str,
        imms: &[Imm],
        keys: &[(String, u64)],
        args: &[Expr],
    ) -> R<Option<Ty>> {
        if name == "select" {
            if !imms.is_empty() || !keys.is_empty() {
                return self.err("select takes no [...] immediates");
            }
            if args.len() != 3 {
                return self.err(format!("select takes 3 arguments, given {}", args.len()));
            }
            let t = self.value_ty(&args[0])?;
            self.emit_as(&args[0], t)?;
            self.emit_as(&args[1], t)?;
            self.emit_cond(&args[2])?;
            self.out.push(I::Select);
            return Ok(Some(t));
        }
        let Some(row) = instr::row(name) else {
            return self.err(if instr::is_special(name) {
                format!("{name} cannot be written as an instruction call yet")
            } else {
                format!("unknown instruction '{name}'")
            });
        };
        if args.len() != row.params.len() {
            return self.err(format!(
                "{name} takes {} arguments, given {}",
                row.params.len(),
                args.len()
            ));
        }
        if row.mem {
            for (k, v) in keys {
                if matches!(k.as_str(), "mem" | "dst_mem" | "src_mem")
                    && *v >= self.m.memories as u64
                {
                    return self.err(format!(
                        "{name}: {k}={v}, but the module has {} memories",
                        self.m.memories
                    ));
                }
            }
            if self.m.memories == 0 {
                return self.err(format!("{name} needs a memory; add `memory 1;`"));
            }
        }
        let instr = instr::build(name, imms, keys).or_else(|e| self.err(e))?;
        for (a, p) in args.iter().zip(row.params) {
            self.emit_arg(name, a, *p)?;
        }
        self.out.push(instr);
        op_result(name, row).or_else(|e| self.err(e))
    }

    /// Emits a block's statements, then its tail as a value of type `want`.
    fn block(&mut self, b: &Block, want: Option<Ty>) -> R<()> {
        for s in &b.stmts {
            self.stmt(s)?;
        }
        match (&b.tail, want) {
            (Some(t), Some(ty)) => self.emit_as(t, ty),
            (Some(t), None) => {
                if self.emit(t)?.is_some() {
                    self.out.push(I::Drop);
                }
                Ok(())
            }
            (None, _) => Ok(()),
        }
    }

    fn find_frame(&self, pred: impl Fn(&Frame) -> bool, what: &str) -> R<(u32, Option<Ty>, Kind)> {
        for (i, f) in self.frames.iter().enumerate().rev() {
            if pred(f) {
                return Ok(((self.frames.len() - 1 - i) as u32, f.ty, f.kind));
            }
        }
        self.err(format!("no enclosing {what}"))
    }

    fn label_depth(&self, l: &str) -> R<(u32, Option<Ty>, Kind)> {
        self.find_frame(
            |f| matches!(f.kind, Kind::Block | Kind::Loop) && f.label.as_deref() == Some(l),
            &format!("block or loop labeled '{l}"),
        )
    }

    fn stmt(&mut self, s: &Stmt) -> R<()> {
        match s {
            Stmt::Expr(e) => {
                if self.emit(e)?.is_some() {
                    self.out.push(I::Drop);
                }
            }
            Stmt::Assign(n, e) => {
                let (local, i, t, mutable) = self.var(n)?;
                if !mutable {
                    return self.err(format!(
                        "global '{n}' is not mutable; declare it `global mut`"
                    ));
                }
                self.emit_as(e, t)?;
                self.out.push(if local {
                    I::LocalSet(i)
                } else {
                    I::GlobalSet(i)
                });
            }
            Stmt::While { label, cond, body } => {
                self.out.push(I::Block(BlockType::Empty));
                self.frames.push(Frame {
                    kind: Kind::WhileBreak,
                    label: label.clone(),
                    ty: None,
                });
                self.out.push(I::Loop(BlockType::Empty));
                self.frames.push(Frame {
                    kind: Kind::WhileContinue,
                    label: label.clone(),
                    ty: None,
                });
                self.emit_cond(cond)?;
                self.out.push(I::I32Eqz);
                self.out.push(I::BrIf(1));
                self.block(body, None)?;
                self.out.push(I::Br(0));
                self.frames.pop();
                self.frames.pop();
                self.out.push(I::End);
                self.out.push(I::End);
            }
            Stmt::Break(label) | Stmt::Continue(label) => {
                let kind = if matches!(s, Stmt::Break(_)) {
                    Kind::WhileBreak
                } else {
                    Kind::WhileContinue
                };
                let word = if kind == Kind::WhileBreak {
                    "break"
                } else {
                    "continue"
                };
                let (d, _, _) = self.find_frame(
                    |f| f.kind == kind && (label.is_none() || f.label == *label),
                    &match label {
                        Some(l) => format!("while labeled '{l} for {word}"),
                        None => format!("while loop for {word}"),
                    },
                )?;
                self.out.push(I::Br(d));
            }
            Stmt::Return(v) => {
                match (v, self.result) {
                    (Some(e), Some(t)) => self.emit_as(e, t)?,
                    (None, None) => {}
                    (Some(_), None) => {
                        return self.err("return with a value in a function with no result");
                    }
                    (None, Some(t)) => {
                        return self.err(format!("return needs a {} value", t.name()));
                    }
                }
                self.out.push(I::Return);
            }
            Stmt::Br(l, v) => {
                let (d, ty, kind) = self.label_depth(l)?;
                let ty = if kind == Kind::Loop { None } else { ty };
                match (v, ty) {
                    (Some(e), Some(t)) => self.emit_as(e, t)?,
                    (None, None) => {}
                    (Some(_), None) => return self.err(format!("br '{l} carries no value")),
                    (None, Some(t)) => {
                        return self.err(format!("br '{l} needs a {} value", t.name()));
                    }
                }
                self.out.push(I::Br(d));
            }
            Stmt::BrIf(l, c) => {
                let (d, ty, kind) = self.label_depth(l)?;
                if kind == Kind::Block && ty.is_some() {
                    return self.err("br_if to a block with a value is not supported yet");
                }
                self.emit_cond(c)?;
                self.out.push(I::BrIf(d));
            }
            Stmt::BrTable(ls, def, idx) => {
                let mut depths = Vec::new();
                for l in ls.iter().chain(std::iter::once(def)) {
                    let (d, ty, kind) = self.label_depth(l)?;
                    if kind == Kind::Block && ty.is_some() {
                        return self.err("br_table to a block with a value is not supported yet");
                    }
                    depths.push(d);
                }
                let def = depths.pop().unwrap();
                self.emit_arg("br_table", idx, Val::I32)?;
                self.out.push(I::BrTable(Cow::Owned(depths), def));
            }
            Stmt::Unreachable => self.out.push(I::Unreachable),
            Stmt::Nop => self.out.push(I::Nop),
            Stmt::Comment(_) => {}
        }
        Ok(())
    }
}

fn block_type(t: Option<Ty>) -> BlockType {
    match t {
        None => BlockType::Empty,
        Some(t) => BlockType::Result(val_type(t.val())),
    }
}

/// The instruction name an operator becomes for a given operand type.
pub fn binop_instr(op: BinOp, t: Ty) -> Option<String> {
    if t == Ty::Bool {
        // Bools hold 0 or 1, so the bitwise instructions are the logical ones.
        let b = match op {
            BinOp::And => "and",
            BinOp::Or => "or",
            BinOp::Xor => "xor",
            BinOp::Eq => "eq",
            BinOp::Ne => "ne",
            _ => return None,
        };
        return Some(format!("i32.{b}"));
    }
    let p = match t.val() {
        Val::I32 => "i32",
        Val::I64 => "i64",
        Val::F32 => "f32",
        Val::F64 => "f64",
        Val::V128 => return None,
    };
    let sx = if t.is_unsigned() { "_u" } else { "_s" };
    let float = t.is_float();
    let base = match op {
        BinOp::AndAlso | BinOp::OrElse => return None,
        BinOp::Add => "add".to_string(),
        BinOp::Sub => "sub".to_string(),
        BinOp::Mul => "mul".to_string(),
        BinOp::Div if float => "div".to_string(),
        BinOp::Div => format!("div{sx}"),
        BinOp::Rem if float => return None,
        BinOp::Rem => format!("rem{sx}"),
        BinOp::And | BinOp::Or | BinOp::Xor | BinOp::Shl | BinOp::Shr if float => return None,
        BinOp::And => "and".to_string(),
        BinOp::Or => "or".to_string(),
        BinOp::Xor => "xor".to_string(),
        BinOp::Shl => "shl".to_string(),
        BinOp::Shr => format!("shr{sx}"),
        BinOp::Eq => "eq".to_string(),
        BinOp::Ne => "ne".to_string(),
        BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
            let b = match op {
                BinOp::Lt => "lt",
                BinOp::Le => "le",
                BinOp::Gt => "gt",
                _ => "ge",
            };
            if float {
                b.to_string()
            } else {
                format!("{b}{sx}")
            }
        }
    };
    Some(format!("{p}.{base}"))
}

/// The instruction `from as to` becomes; Ok(None) when no instruction is needed.
pub fn cast_instr(from: Ty, to: Ty) -> Result<Option<&'static str>, String> {
    use Ty::*;
    Ok(Some(match (from, to) {
        (Bool, Bool | Int | UInt) => return Ok(None),
        (Bool, Long | ULong) => "i64.extend_i32_u",
        (Bool, _) => {
            return Err(format!(
                "bool converts only to integer types, not {}",
                to.name()
            ));
        }
        (_, Bool) => {
            return Err(format!(
                "{} does not convert to bool; compare instead, e.g. x != 0",
                from.name()
            ));
        }
        (a, b) if a.val() == b.val() => return Ok(None),
        (Int, Long | ULong) => "i64.extend_i32_s",
        (UInt, Long | ULong) => "i64.extend_i32_u",
        (Long | ULong, Int | UInt) => "i32.wrap_i64",
        (Int, Float) => "f32.convert_i32_s",
        (UInt, Float) => "f32.convert_i32_u",
        (Long, Float) => "f32.convert_i64_s",
        (ULong, Float) => "f32.convert_i64_u",
        (Int, Double) => "f64.convert_i32_s",
        (UInt, Double) => "f64.convert_i32_u",
        (Long, Double) => "f64.convert_i64_s",
        (ULong, Double) => "f64.convert_i64_u",
        (Float, Int) => "i32.trunc_f32_s",
        (Float, UInt) => "i32.trunc_f32_u",
        (Double, Int) => "i32.trunc_f64_s",
        (Double, UInt) => "i32.trunc_f64_u",
        (Float, Long) => "i64.trunc_f32_s",
        (Float, ULong) => "i64.trunc_f32_u",
        (Double, Long) => "i64.trunc_f64_s",
        (Double, ULong) => "i64.trunc_f64_u",
        (Float, Double) => "f64.promote_f32",
        (Double, Float) => "f32.demote_f64",
        _ => unreachable!("all number type pairs are covered"),
    }))
}
