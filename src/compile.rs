//! Source syntax tree to a wasm binary, through wasm-encoder.
//!
//! Types are worked out while emitting. Each expression is emitted with an
//! optional expected type; literals take their type from that or from the
//! other operand, so `x * 2` with `x: long` emits `i64.const 2; i64.mul`.

use crate::ast::*;
use crate::instr;
use crate::instr::Space;
use crate::parser::default_name;
use crate::types::{CompVal, FieldVal, ModTypes, StorageVal, TypeInfo};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use wasm_encoder::{
    BlockType, CodeSection, ConstExpr, DataCountSection, DataSection, ElementSection, Elements,
    EntityType, ExportKind as WExportKind, ExportSection, Function, FunctionSection, GlobalSection,
    GlobalType, Ieee32, Ieee64, ImportSection, IndirectNameMap, Instruction as I, MemorySection,
    MemoryType, NameMap, NameSection, RefType, StartSection, TableSection, TableType, TagKind,
    TagSection, TagType, TypeSection, ValType,
};

type R<T> = Result<T, String>;

pub fn compile(m: &Module) -> R<Vec<u8>> {
    compile_with(m, false)
}

/// `temps_as_locals` stores each `let` value in a local of its own, for the
/// optimizer, whose rewrites may move or drop a use of one.
pub fn compile_with(m: &Module, temps_as_locals: bool) -> R<Vec<u8>> {
    if temps_as_locals {
        return compile_optimized(m).map(|r| r.0);
    }
    compile_plain(m, false)
}

/// The optimizer's build: `let` values in locals of their own, then the cleanups in `tidy` that never change
/// what the module does, and what they did.
pub fn compile_optimized(m: &Module) -> R<(Vec<u8>, crate::tidy::Stats)> {
    let bytes = compile_plain(m, true)?;
    let (tidied, stats) = crate::tidy::tidy(&bytes)?;
    wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all())
        .validate_all(&tidied)
        .map_err(|e| format!("internal error: tidying produced invalid wasm: {e}"))?;
    Ok((tidied, stats))
}

fn compile_plain(m: &Module, temps_as_locals: bool) -> R<Vec<u8>> {
    let c = Compiler {
        temps_as_locals,
        ..Compiler::default()
    };
    let bytes = c.module(m)?;
    // Catch anything the type pass missed with wasm's own rules.
    wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all())
        .validate_all(&bytes)
        .map_err(|e| format!("internal error: produced invalid wasm: {e}"))?;
    Ok(bytes)
}

/// The source type of an instruction's result: comparisons give bool.
/// What an instruction gives, as source types.
fn op_results(name: &str, sig: &instr::Sig) -> Vec<Ty> {
    match sig.results.as_slice() {
        [v] if instr::returns_bool(name) && *v == Val::I32 => vec![Ty::Bool],
        vs => vs.iter().map(|v| Ty::from_val(*v)).collect(),
    }
}

/// `int`, or `(int, int)` for several types.
fn types_name(ts: &[Ty]) -> String {
    match ts {
        [t] => t.name().to_string(),
        _ => format!(
            "({})",
            ts.iter().map(|t| t.name()).collect::<Vec<_>>().join(", ")
        ),
    }
}

const TUPLE_HERE: &str = "(a, b) gives several values; it can only be what a function or block gives, a return or br value, or what a `let a, b = ...;` names";

/// The one value of an expression, or an error that says how to name several.
fn one(what: &str, ts: Vec<Ty>) -> R<Option<Ty>> {
    match ts.len() {
        0 => Ok(None),
        1 => Ok(Some(ts[0])),
        n => Err(format!(
            "{what} gives {n} values; name them with `let {} = ...;`",
            (0..n)
                .map(|k| format!("v{k}"))
                .collect::<Vec<_>>()
                .join(", ")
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

pub fn ref_type(m: &ModTypes, r: RefTy) -> R<RefType> {
    use wasm_encoder::AbstractHeapType as A;
    let ty = match r.heap {
        Heap::Func => A::Func,
        Heap::Extern => A::Extern,
        Heap::Any => A::Any,
        Heap::Eq => A::Eq,
        Heap::I31 => A::I31,
        Heap::Struct => A::Struct,
        Heap::Array => A::Array,
        Heap::Exn => A::Exn,
        Heap::None => A::None,
        Heap::NoFunc => A::NoFunc,
        Heap::NoExtern => A::NoExtern,
        Heap::NoExn => A::NoExn,
        Heap::Type(n) => {
            let i = m
                .type_index(n)
                .ok_or_else(|| format!("unknown type '{n}'"))?;
            return Ok(RefType {
                nullable: r.nullable,
                heap_type: wasm_encoder::HeapType::Concrete(i),
            });
        }
    };
    Ok(RefType {
        nullable: r.nullable,
        heap_type: wasm_encoder::HeapType::Abstract { shared: false, ty },
    })
}

pub fn val_type(m: &ModTypes, v: Val) -> R<ValType> {
    Ok(match v {
        Val::Ref(r) => ValType::Ref(ref_type(m, r)?),
        Val::I32 => ValType::I32,
        Val::I64 => ValType::I64,
        Val::F32 => ValType::F32,
        Val::F64 => ValType::F64,
        Val::V128 => ValType::V128,
    })
}

fn storage_val(s: Storage) -> StorageVal {
    match s {
        Storage::Byte => StorageVal::I8,
        Storage::Short => StorageVal::I16,
        Storage::Val(t) => StorageVal::Val(t.val()),
    }
}

fn field_val(f: FieldTy) -> FieldVal {
    FieldVal {
        mutable: f.mutable,
        st: storage_val(f.ty),
    }
}

/// The encoder's form of a type section entry.
fn sub_type(m: &ModTypes, t: &TypeInfo) -> R<wasm_encoder::SubType> {
    use wasm_encoder::{CompositeInnerType as C, FieldType, StorageType};
    let field = |f: &FieldVal| -> R<FieldType> {
        Ok(FieldType {
            element_type: match f.st {
                StorageVal::I8 => StorageType::I8,
                StorageVal::I16 => StorageType::I16,
                StorageVal::Val(v) => StorageType::Val(val_type(m, v)?),
            },
            mutable: f.mutable,
        })
    };
    let inner = match &t.comp {
        CompVal::Func(p, r) => C::Func(wasm_encoder::FuncType::new(
            p.iter().map(|v| val_type(m, *v)).collect::<R<Vec<_>>>()?,
            r.iter().map(|v| val_type(m, *v)).collect::<R<Vec<_>>>()?,
        )),
        CompVal::Struct(fs) => C::Struct(wasm_encoder::StructType {
            fields: fs.iter().map(field).collect::<R<Vec<_>>>()?.into(),
        }),
        CompVal::Array(f) => C::Array(wasm_encoder::ArrayType(field(f)?)),
    };
    Ok(wasm_encoder::SubType {
        is_final: t.fin,
        supertype_idxs: t.sup.into_iter().collect(),
        composite_type: wasm_encoder::CompositeType {
            inner,
            shared: false,
            descriptor: None,
            describes: None,
        },
    })
}

struct FuncInfo {
    index: u32,
    params: Vec<Ty>,
    results: Vec<Ty>,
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
    /// Every named module item, for names in instruction immediates.
    spaces: HashMap<(Space, String), u32>,
    memories: u32,
    /// The type section: declared types, then the function types the compiler adds.
    types: Vec<TypeInfo>,
    /// Types and function types, for instructions whose types depend on the module.
    mt: instr::ModTypes,
    /// Set when a function uses memory.init or data.drop, which need the data count section.
    uses_data_count: std::cell::Cell<bool>,
    temps_as_locals: bool,
}

/// The values of a br_on_* before the reference, and the reference.
fn split_br_on(value: &Expr) -> (&[Expr], &Expr) {
    match value {
        Expr::Tuple(es) if !es.is_empty() => (&es[..es.len() - 1], &es[es.len() - 1]),
        _ => (&[], value),
    }
}

/// A block needs a function type for its params or several results; otherwise
/// it is written with no type or one value type.
fn needs_func_type(params: &[BlockParam], results: &[Ty]) -> bool {
    !params.is_empty() || results.len() > 1
}

fn sig_of(params: &[Ty], results: &[Ty]) -> (Vec<Val>, Vec<Val>) {
    (
        params.iter().map(|t| t.val()).collect(),
        results.iter().map(|t| t.val()).collect(),
    )
}

/// Collects the name section, leaving out names the decompiler would give anyway.
#[derive(Default)]
struct Names {
    maps: Vec<(u8, NameMap)>,
}

impl Names {
    fn add(&mut self, sub: u8, names: impl Iterator<Item = (u32, String, String)>) {
        let mut map = NameMap::new();
        let mut n = 0;
        for (k, name, default) in names {
            if name != default {
                map.append(k, &name);
                n += 1;
            }
        }
        if n > 0 {
            self.maps.push((sub, map));
        }
    }
}

impl Compiler {
    fn bind(&mut self, space: Space, name: &str, index: u32) -> R<()> {
        if self
            .spaces
            .insert((space, name.to_string()), index)
            .is_some()
        {
            return Err(format!("{} '{name}' is defined twice", space.word()));
        }
        Ok(())
    }

    fn lookup(&self, space: Space, name: &str) -> R<u32> {
        self.spaces
            .get(&(space, name.to_string()))
            .copied()
            .ok_or_else(|| format!("unknown {} '{name}'", space.word()))
    }

    /// The type index for a function signature: the named type when given,
    /// otherwise the first equal type, added at the end when there is none.
    fn func_type(
        &mut self,
        what: &str,
        ty: &Option<String>,
        params: &[Param],
        results: &[Ty],
    ) -> R<u32> {
        let ps: Vec<Ty> = params.iter().map(|p| p.ty).collect();
        self.sig_type(&format!("fn {what}"), ty, &ps, results)
    }

    /// Like `func_type`, for any item with a signature (`what` names it).
    fn sig_type(
        &mut self,
        what: &str,
        ty: &Option<String>,
        params: &[Ty],
        results: &[Ty],
    ) -> R<u32> {
        let (p, r) = sig_of(params, results);
        if let Some(t) = ty {
            let i = self.lookup(Space::Type, t)?;
            match &self.types[i as usize].comp {
                CompVal::Func(tp, tr) if *tp == p && *tr == r => {}
                CompVal::Func(..) => {
                    return Err(format!(
                        "{what}: its parameters and result do not match type {t}"
                    ));
                }
                _ => return Err(format!("{what}: type {t} is not a function type")),
            }
            return Ok(i);
        }
        Ok(self.plain_type(p, r))
    }

    /// The first plain function type with this signature, added at the end when there is none.
    fn plain_type(&mut self, p: Vec<Val>, r: Vec<Val>) -> u32 {
        if let Some(i) = self
            .types
            .iter()
            .position(|t| t.plain_func() == Some((&p, &r)))
        {
            return i as u32;
        }
        self.types.push(TypeInfo {
            comp: CompVal::Func(p, r),
            sup: None,
            fin: true,
            rec: None,
        });
        (self.types.len() - 1) as u32
    }

    /// Compiles a function. Each `let` stays on the wasm stack when its uses
    /// allow; one used out of stack order is stored in a local instead, and the
    /// function compiled again.
    fn function(&self, f: &Func) -> R<Function> {
        let mut demote = HashSet::new();
        loop {
            let mut fc = FnCompiler::new(self, f)?;
            fc.demote = demote.clone();
            match fc.run(f) {
                Ok(body) => return Ok(body),
                Err(e) => match fc.wants.take() {
                    Some(ns) if ns.iter().any(|n| !demote.contains(n)) => demote.extend(ns),
                    _ => return Err(e),
                },
            }
        }
    }

    /// Compiles a constant expression: a global's value or a segment offset.
    fn const_expr(&self, what: &str, e: &Expr, ty: Ty) -> R<ConstExpr> {
        let mut fc = FnCompiler::konst(self, what);
        fc.emit_as(e, ty)?;
        Ok(ConstExpr::extended(fc.out))
    }

    fn module(mut self, m: &Module) -> R<Vec<u8>> {
        let mut imports: Vec<&Import> = vec![];
        let mut funcs: Vec<&Func> = vec![];
        let mut globals: Vec<&Global> = vec![];
        let mut memories: Vec<&Memory> = vec![];
        let mut tables: Vec<&Table> = vec![];
        let mut tags: Vec<&Tag> = vec![];
        // Declared types, each with its rec group (first index, length) when explicit.
        let mut types: Vec<(&TypeDef, Option<(u32, u32)>)> = vec![];
        // Explicit rec groups by first index and length; empty ones count too.
        let mut groups: Vec<(usize, usize)> = vec![];
        let mut datas: Vec<&Data> = vec![];
        let mut elems: Vec<&Elem> = vec![];
        let mut start: Option<&String> = None;
        let mut data_count = false;
        let mut module_names = 0;
        for item in &m.items {
            match item {
                Item::Import(x) => imports.push(x),
                Item::Func(x) => funcs.push(x),
                Item::Global(x) => globals.push(x),
                Item::Memory(x) => memories.push(x),
                Item::Table(x) => tables.push(x),
                Item::Tag(x) => tags.push(x),
                Item::Type(x) => types.push((x, None)),
                Item::Rec(xs) => {
                    let g = (types.len() as u32, xs.len() as u32);
                    groups.push((types.len(), xs.len()));
                    types.extend(xs.iter().map(|x| (x, Some(g))));
                }
                Item::Data(x) => datas.push(x),
                Item::Elem(x) => elems.push(x),
                Item::Start(f) => {
                    if start.replace(f).is_some() {
                        return Err("a module has at most one start function".into());
                    }
                }
                Item::DataCount => data_count = true,
                Item::UserType(t) => {
                    return Err(format!(
                        "internal error: type {} was not lowered (usertypes::lower)",
                        t.name
                    ));
                }
                Item::Const(_) | Item::Build(_) => {
                    return Err(
                        "const and build items are worked out before compiling (comptime::resolve)"
                            .into(),
                    );
                }
                Item::ModuleName(_) => {
                    module_names += 1;
                    if module_names > 1 {
                        return Err("a module has at most one `module \"name\";`".into());
                    }
                }
                Item::Export(_) | Item::Custom { .. } | Item::NamesHere => {}
            }
        }
        // Each index space lists imported items first.
        let by_import = |a: &ImportFrom| if a.is_some() { 0 } else { 1 };
        globals.sort_by_key(|g| by_import(&g.import));
        memories.sort_by_key(|x| by_import(&x.import));
        tables.sort_by_key(|x| by_import(&x.import));
        tags.sort_by_key(|x| by_import(&x.import));
        self.memories = memories.len() as u32;

        for (k, (t, _)) in types.iter().enumerate() {
            self.bind(Space::Type, &t.name, k as u32)?;
        }
        for (k, (t, rec)) in types.iter().enumerate() {
            let sup = match &t.sup {
                Some(s) => {
                    let i = self.lookup(Space::Type, s)?;
                    if i as usize >= k {
                        return Err(format!(
                            "type {}: its supertype {s} must be declared before it",
                            t.name
                        ));
                    }
                    Some(i)
                }
                None => None,
            };
            let comp = match &t.comp {
                Comp::Func { params, results } => {
                    let (p, r) = sig_of(params, results);
                    CompVal::Func(p, r)
                }
                Comp::Struct(fs) => {
                    let mut seen = HashSet::new();
                    for f in fs {
                        if !seen.insert(&f.name) {
                            return Err(format!(
                                "type {}: field {} is declared twice",
                                t.name, f.name
                            ));
                        }
                    }
                    CompVal::Struct(fs.iter().map(|f| field_val(f.ty)).collect())
                }
                Comp::Array(f) => CompVal::Array(field_val(*f)),
            };
            self.types.push(TypeInfo {
                comp,
                sup,
                fin: !t.open,
                rec: *rec,
            });
        }
        let sigs = imports
            .iter()
            .map(|i| (&i.name, &i.params, &i.results))
            .chain(funcs.iter().map(|f| (&f.name, &f.params, &f.results)));
        for (index, (name, params, results)) in sigs.enumerate() {
            self.bind(Space::Func, name, index as u32)?;
            let info = FuncInfo {
                index: index as u32,
                params: params.iter().map(|p| p.ty).collect(),
                results: results.clone(),
            };
            self.funcs.insert(name.clone(), info);
        }
        for (index, g) in globals.iter().enumerate() {
            self.bind(Space::Global, &g.name, index as u32)?;
            let info = GlobalInfo {
                index: index as u32,
                ty: g.ty,
                mutable: g.mutable,
            };
            self.globals.insert(g.name.clone(), info);
        }
        for (k, x) in memories.iter().enumerate() {
            self.bind(Space::Memory, &x.name, k as u32)?;
        }
        for (k, x) in tables.iter().enumerate() {
            self.bind(Space::Table, &x.name, k as u32)?;
        }
        for (k, x) in tags.iter().enumerate() {
            self.bind(Space::Tag, &x.name, k as u32)?;
        }
        for (k, x) in datas.iter().enumerate() {
            self.bind(Space::Data, &x.name, k as u32)?;
        }
        for (k, x) in elems.iter().enumerate() {
            self.bind(Space::Elem, &x.name, k as u32)?;
        }

        // Function types: imports, then definitions.
        let mut import_types = HashMap::new();
        for i in &imports {
            let t = self.func_type(&i.name, &i.ty, &i.params, &i.results)?;
            import_types.insert(i.name.clone(), t);
        }
        let mut func_sec = FunctionSection::new();
        let mut func_types: Vec<u32> = imports.iter().map(|i| import_types[&i.name]).collect();
        for f in &funcs {
            let t = self.func_type(&f.name, &f.ty, &f.params, &f.results)?;
            func_sec.function(t);
            func_types.push(t);
        }
        // Tag types: after the functions', imports first.
        let mut tag_types = vec![];
        for t in &tags {
            tag_types.push(self.sig_type(&format!("tag {}", t.name), &t.ty, &t.params, &[])?);
        }
        // Blocks with params or several results use a function type too: after
        // the functions' types, in the order the blocks are emitted.
        let mut block_sigs = vec![];
        for f in &funcs {
            blocks_in_order(&f.body, &mut |e| {
                if let Expr::If {
                    params,
                    results: Some(results),
                    ty: None,
                    ..
                } = e
                    && needs_func_type(params, results)
                {
                    let ps: Vec<Ty> = params.iter().map(|p| p.ty).collect();
                    block_sigs.push(sig_of(&ps, results));
                }
                if let Expr::Block {
                    params,
                    results,
                    ty: None,
                    ..
                }
                | Expr::Loop {
                    params,
                    results,
                    ty: None,
                    ..
                } = e
                    && needs_func_type(params, results)
                {
                    let ps: Vec<Ty> = params.iter().map(|p| p.ty).collect();
                    block_sigs.push(sig_of(&ps, results));
                }
            });
        }
        for (p, r) in block_sigs {
            self.plain_type(p, r);
        }
        self.mt = instr::ModTypes {
            funcs: func_types,
            tags: tag_types.clone(),
            tables: tables.iter().map(|t| t.elem).collect(),
            mem64: memories.iter().map(|x| x.long).collect(),
            table64: tables.iter().map(|t| t.long).collect(),
            ..Default::default()
        };
        // Types the compiler added have no names; `#k` can never be written in source.
        let type_names = (0..self.types.len())
            .map(|k| match types.get(k) {
                Some((t, _)) => intern(&t.name),
                None => intern(&format!("#{k}")),
            })
            .collect();
        self.mt.fields = (0..self.types.len())
            .map(|k| match types.get(k) {
                Some((
                    TypeDef {
                        comp: Comp::Struct(fs),
                        ..
                    },
                    _,
                )) => fs.iter().map(|f| intern(&f.name)).collect(),
                _ => vec![],
            })
            .collect();
        self.mt.set_types(self.types.clone(), type_names);
        let mt = self.mt.clone();

        let table_type = |t: &Table| -> R<TableType> {
            Ok(TableType {
                element_type: ref_type(&mt, t.elem)?,
                table64: t.long,
                minimum: t.min,
                maximum: t.max,
                shared: false,
            })
        };
        let memory_type = |mm: &Memory| MemoryType {
            minimum: mm.min,
            maximum: mm.max,
            memory64: mm.long,
            shared: mm.shared,
            page_size_log2: mm.page_size_log2,
        };
        let global_type = |g: &Global| -> R<GlobalType> {
            Ok(GlobalType {
                val_type: val_type(&mt, g.ty.val())?,
                mutable: g.mutable,
                shared: false,
            })
        };

        // Imports, in the order they are written.
        let mut import_sec = ImportSection::new();
        let mut n_imports = 0;
        for item in &m.items {
            let (from, ty): (&(String, String), EntityType) = match item {
                Item::Import(i) => {
                    n_imports += 1;
                    import_sec.import(
                        &i.module,
                        &i.field,
                        EntityType::Function(import_types[&i.name]),
                    );
                    continue;
                }
                Item::Memory(x) if x.import.is_some() => {
                    (x.import.as_ref().unwrap(), memory_type(x).into())
                }
                Item::Table(x) if x.import.is_some() => {
                    (x.import.as_ref().unwrap(), table_type(x)?.into())
                }
                Item::Global(x) if x.import.is_some() => {
                    (x.import.as_ref().unwrap(), global_type(x)?.into())
                }
                Item::Tag(x) if x.import.is_some() => {
                    let k = self.lookup(Space::Tag, &x.name)?;
                    (
                        x.import.as_ref().unwrap(),
                        EntityType::Tag(TagType {
                            kind: TagKind::Exception,
                            func_type_idx: tag_types[k as usize],
                        }),
                    )
                }
                _ => continue,
            };
            n_imports += 1;
            import_sec.import(&from.0, &from.1, ty);
        }

        let mut table_sec = TableSection::new();
        for t in tables.iter().filter(|t| t.import.is_none()) {
            match &t.init {
                Some(init) => {
                    let e = self.const_expr(&format!("table {}", t.name), init, Ty::Ref(t.elem))?;
                    table_sec.table_with_init(table_type(t)?, &e);
                }
                None => {
                    table_sec.table(table_type(t)?);
                }
            }
        }
        let mut mem_sec = MemorySection::new();
        for mm in memories.iter().filter(|x| x.import.is_none()) {
            mem_sec.memory(memory_type(mm));
        }
        let mut tag_sec = TagSection::new();
        for (k, _) in tags.iter().enumerate().filter(|(_, t)| t.import.is_none()) {
            tag_sec.tag(TagType {
                kind: TagKind::Exception,
                func_type_idx: tag_types[k],
            });
        }
        let mut global_sec = GlobalSection::new();
        for g in globals.iter().filter(|g| g.import.is_none()) {
            let init = g
                .init
                .as_ref()
                .ok_or_else(|| format!("global '{}' needs a value", g.name))?;
            let init = self.const_expr(&format!("global {}", g.name), init, g.ty)?;
            global_sec.global(global_type(g)?, &init);
        }

        // Exports, in the order they are written.
        let mut exports = ExportSection::new();
        // Each item's first export name: the decompiler's default name for it.
        let mut first_export: HashMap<(Space, u32), String> = HashMap::new();
        for item in &m.items {
            let (name, kind, target, space) = match item {
                Item::Func(f) if f.export.is_some() => (
                    f.export.as_ref().unwrap(),
                    WExportKind::Func,
                    &f.name,
                    Space::Func,
                ),
                Item::Global(g) if g.export.is_some() => (
                    g.export.as_ref().unwrap(),
                    WExportKind::Global,
                    &g.name,
                    Space::Global,
                ),
                Item::Memory(x) if x.export.is_some() => (
                    x.export.as_ref().unwrap(),
                    WExportKind::Memory,
                    &x.name,
                    Space::Memory,
                ),
                Item::Table(x) if x.export.is_some() => (
                    x.export.as_ref().unwrap(),
                    WExportKind::Table,
                    &x.name,
                    Space::Table,
                ),
                Item::Tag(x) if x.export.is_some() => (
                    x.export.as_ref().unwrap(),
                    WExportKind::Tag,
                    &x.name,
                    Space::Tag,
                ),
                Item::Export(e) => {
                    let (kind, space) = match e.kind {
                        ExportKind::Func => (WExportKind::Func, Space::Func),
                        ExportKind::Global => (WExportKind::Global, Space::Global),
                        ExportKind::Memory => (WExportKind::Memory, Space::Memory),
                        ExportKind::Table => (WExportKind::Table, Space::Table),
                        ExportKind::Tag => (WExportKind::Tag, Space::Tag),
                    };
                    (&e.name, kind, &e.target, space)
                }
                _ => continue,
            };
            let idx = self.lookup(space, target)?;
            first_export
                .entry((space, idx))
                .or_insert_with(|| name.clone());
            exports.export(name, kind, idx);
        }

        let mut elem_sec = ElementSection::new();
        for e in &elems {
            let fidx;
            let exprs;
            let items = match &e.items {
                ElemItems::Funcs(fs) => {
                    fidx = fs
                        .iter()
                        .map(|f| self.lookup(Space::Func, f))
                        .collect::<R<Vec<u32>>>()?;
                    Elements::Functions(Cow::Borrowed(&fidx))
                }
                ElemItems::Exprs(kind, es) => {
                    exprs = es
                        .iter()
                        .map(|x| self.const_expr(&format!("elem {}", e.name), x, Ty::Ref(*kind)))
                        .collect::<R<Vec<_>>>()?;
                    let rt = ref_type(&self.mt, *kind)?;
                    Elements::Expressions(rt, Cow::Borrowed(&exprs))
                }
            };
            match &e.mode {
                ElemMode::Passive => elem_sec.passive(items),
                ElemMode::Declared => elem_sec.declared(items),
                ElemMode::Active {
                    table,
                    explicit,
                    offset,
                } => {
                    let ti = self.lookup(Space::Table, table)?;
                    let t = if *explicit {
                        Some(ti)
                    } else if ti == 0 {
                        None
                    } else {
                        return Err(format!(
                            "elem {}: only the first table has wasm's short form; write `elem table {table}[...]`",
                            e.name
                        ));
                    };
                    let at = if self.mt.table64[ti as usize] {
                        Ty::Long
                    } else {
                        Ty::Int
                    };
                    let offset = self.const_expr(&format!("elem {}", e.name), offset, at)?;
                    elem_sec.active(t, &offset, items)
                }
            };
        }

        let mut data_sec = DataSection::new();
        for d in &datas {
            match &d.active {
                None => {
                    data_sec.passive(d.bytes.iter().copied());
                }
                Some((mem, offset)) => {
                    let mi = self.lookup(Space::Memory, mem)?;
                    let at = if self.mt.mem64[mi as usize] {
                        Ty::Long
                    } else {
                        Ty::Int
                    };
                    let offset = self.const_expr(&format!("data {}", d.name), offset, at)?;
                    data_sec.active(mi, &offset, d.bytes.iter().copied());
                }
            }
        }

        let mut code = CodeSection::new();
        let mut local_names = IndirectNameMap::new();
        let mut any_locals = false;
        for i in &imports {
            let (names, n) = local_name_map(&i.params, &[]);
            if n > 0 {
                local_names.append(self.funcs[&i.name].index, &names);
                any_locals = true;
            }
        }
        for f in &funcs {
            let body = self.function(f)?;
            code.function(&body);
            let locals: Vec<Local> = all_locals(f).into_iter().cloned().collect();
            let (names, n) = local_name_map(&f.params, &locals);
            if n > 0 {
                local_names.append(self.funcs[&f.name].index, &names);
                any_locals = true;
            }
        }

        let mut type_sec = TypeSection::new();
        let mut k = 0;
        let mut groups = groups.into_iter().peekable();
        while k < self.types.len() || groups.peek().is_some() {
            match groups.peek() {
                Some(&(start, len)) if start == k => {
                    let group = self.types[k..k + len]
                        .iter()
                        .map(|t| sub_type(&self.mt, t))
                        .collect::<R<Vec<_>>>()?;
                    type_sec.ty().rec(group);
                    groups.next();
                    k += len;
                }
                _ => {
                    type_sec.ty().subtype(&sub_type(&self.mt, &self.types[k])?);
                    k += 1;
                }
            }
        }

        // The name section holds only names the decompiler would not give anyway.
        let mut names = Names::default();
        let nimp = imports.len();
        let fdefaults = imports
            .iter()
            .map(|i| (&i.name, Some(i.field.clone())))
            .chain(funcs.iter().enumerate().map(|(k, f)| {
                (
                    &f.name,
                    first_export.get(&(Space::Func, (nimp + k) as u32)).cloned(),
                )
            }));
        names.add(
            1,
            fdefaults.enumerate().map(|(k, (name, given))| {
                let default = match given {
                    Some(g) if g == *name => g,
                    _ => format!("f{k}"),
                };
                (k as u32, name.clone(), default)
            }),
        );
        names.add(
            7,
            globals.iter().enumerate().map(|(k, g)| {
                let default = match first_export.get(&(Space::Global, k as u32)) {
                    Some(e) if *e == g.name => e.clone(),
                    _ => format!("g{k}"),
                };
                (k as u32, g.name.clone(), default)
            }),
        );
        names.add(
            4,
            types
                .iter()
                .enumerate()
                .map(|(k, (t, _))| (k as u32, t.name.clone(), format!("T{k}"))),
        );
        // Field names, for struct types whose fields are not f0, f1, ...
        let mut field_names = IndirectNameMap::new();
        let mut any_fields = false;
        for (k, (t, _)) in types.iter().enumerate() {
            if let Comp::Struct(fs) = &t.comp {
                let mut map = NameMap::new();
                let mut n = 0;
                for (j, f) in fs.iter().enumerate() {
                    if f.name != format!("f{j}") {
                        map.append(j as u32, &f.name);
                        n += 1;
                    }
                }
                if n > 0 {
                    field_names.append(k as u32, &map);
                    any_fields = true;
                }
            }
        }
        names.add(
            5,
            tables
                .iter()
                .enumerate()
                .map(|(k, t)| (k as u32, t.name.clone(), default_name("tbl", k as u32))),
        );
        names.add(
            6,
            memories
                .iter()
                .enumerate()
                .map(|(k, x)| (k as u32, x.name.clone(), default_name("mem", k as u32))),
        );
        names.add(
            8,
            elems
                .iter()
                .enumerate()
                .map(|(k, x)| (k as u32, x.name.clone(), default_name("e", k as u32))),
        );
        names.add(
            9,
            datas
                .iter()
                .enumerate()
                .map(|(k, x)| (k as u32, x.name.clone(), default_name("d", k as u32))),
        );
        names.add(
            11,
            tags.iter().enumerate().map(|(k, t)| {
                let default = match first_export.get(&(Space::Tag, k as u32)) {
                    Some(e) if *e == t.name => e.clone(),
                    _ => format!("tag{k}"),
                };
                (k as u32, t.name.clone(), default)
            }),
        );
        // Subsections go in id order: functions 1, locals 2, then the rest.
        let mut name_sec = NameSection::new();
        let module_name = m.items.iter().find_map(|i| match i {
            Item::ModuleName(n) => Some(n),
            _ => None,
        });
        if let Some(n) = module_name {
            name_sec.module(n);
        }
        let any_names = any_locals || any_fields || !names.maps.is_empty() || module_name.is_some();
        names.maps.sort_by_key(|(sub, _)| *sub);
        let mut locals_done = !any_locals;
        let mut tag_names = None;
        for (sub, map) in &names.maps {
            if *sub == 11 {
                tag_names = Some(map);
                continue;
            }
            if *sub > 2 && !locals_done {
                name_sec.locals(&local_names);
                locals_done = true;
            }
            match sub {
                1 => name_sec.functions(map),
                4 => name_sec.types(map),
                5 => name_sec.tables(map),
                6 => name_sec.memories(map),
                7 => name_sec.globals(map),
                8 => name_sec.elements(map),
                9 => name_sec.data(map),
                _ => unreachable!(),
            }
        }
        if !locals_done {
            name_sec.locals(&local_names);
        }
        if any_fields {
            name_sec.fields(&field_names);
        }
        if let Some(map) = tag_names {
            name_sec.tags(map);
        }

        let mut module = wasm_encoder::Module::new();
        if !type_sec.is_empty() {
            module.section(&type_sec);
        }
        if n_imports > 0 {
            module.section(&import_sec);
        }
        if !funcs.is_empty() {
            module.section(&func_sec);
        }
        if !table_sec.is_empty() {
            module.section(&table_sec);
        }
        if !mem_sec.is_empty() {
            module.section(&mem_sec);
        }
        if !tag_sec.is_empty() {
            module.section(&tag_sec);
        }
        if !global_sec.is_empty() {
            module.section(&global_sec);
        }
        if !exports.is_empty() {
            module.section(&exports);
        }
        if let Some(f) = start {
            module.section(&StartSection {
                function_index: self.lookup(Space::Func, f)?,
            });
        }
        if !elem_sec.is_empty() {
            module.section(&elem_sec);
        }
        if data_count || self.uses_data_count.get() {
            module.section(&DataCountSection {
                count: datas.len() as u32,
            });
        }
        if !funcs.is_empty() {
            module.section(&code);
        }
        if !data_sec.is_empty() {
            module.section(&data_sec);
        }
        // The name section comes first among custom sections unless `custom "name";` places it.
        let placed = m.items.iter().any(|i| matches!(i, Item::NamesHere));
        if any_names && !placed {
            module.section(&name_sec);
        }
        for item in &m.items {
            match item {
                Item::Custom { name, bytes } => {
                    module.section(&wasm_encoder::CustomSection {
                        name: Cow::Borrowed(name),
                        data: Cow::Borrowed(bytes),
                    });
                }
                Item::NamesHere if any_names => {
                    module.section(&name_sec);
                }
                _ => {}
            }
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
                Ty::User(n) => return Err(format!("internal error: type {n} was not lowered")),
                Ty::Ref(r) => {
                    return Err(format!(
                        "a {} has no number literal; write ref.null[{}]()",
                        r.name(),
                        r.heap.word()
                    ));
                }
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
        Ty::Ref(r) => {
            return format!(
                " (a {} has no number literal; write ref.null[{}]())",
                r.name(),
                r.heap.word()
            );
        }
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
    /// What a branch to this frame carries: a block's or if's results, a loop's params.
    carries: Vec<Ty>,
}

struct FnCompiler<'a> {
    m: &'a Compiler,
    fname: String,
    vars: HashMap<String, (u32, Ty)>,
    results: Vec<Ty>,
    frames: Vec<Frame>,
    out: Vec<I<'static>>,
    /// `let` values: each one's type, and its local when they are lowered to locals.
    temps: HashMap<String, (Ty, Option<u32>)>,
    extra_locals: Vec<Ty>,
    used_temps: HashSet<String>,
    /// `let` values on the stack in the current block, bottom first.
    pending: Vec<String>,
    /// Where the current statement's code starts, and which pending values it used.
    stmt_out: usize,
    stmt_uses: Vec<usize>,
    /// `let` values stored in locals because their uses don't fit the stack.
    demote: HashSet<String>,
    /// Set when a use doesn't fit the stack: the values to store in locals instead.
    wants: Option<Vec<String>>,
    /// For each `let` name, the names after it in the same `let` or block head:
    /// those sit above it on the stack, so they go to locals with it.
    later: HashMap<String, Vec<String>>,
    /// `let` values whose `let` has run, in this block or one around it.
    visible: HashSet<String>,
    /// Every name the function reads.
    mentioned: HashSet<String>,
    /// Locals declared after the start of the body, and every local's type in index order.
    later_locals: HashSet<String>,
    local_tys: Vec<Ty>,
}

impl<'a> FnCompiler<'a> {
    /// A compiler for a constant expression: no locals, only globals.
    fn konst(m: &'a Compiler, what: &str) -> Self {
        FnCompiler {
            m,
            fname: what.to_string(),
            vars: HashMap::new(),
            results: vec![],
            frames: vec![],
            out: vec![],
            temps: HashMap::new(),
            extra_locals: vec![],
            used_temps: HashSet::new(),
            pending: vec![],
            stmt_out: 0,
            stmt_uses: vec![],
            demote: HashSet::new(),
            wants: None,
            later: HashMap::new(),
            visible: HashSet::new(),
            mentioned: HashSet::new(),
            later_locals: HashSet::new(),
            local_tys: vec![],
        }
    }

    fn new(m: &'a Compiler, f: &Func) -> R<Self> {
        let mut vars = HashMap::new();
        let locals = all_locals(f);
        let all = f
            .params
            .iter()
            .map(|p| (&p.name, p.ty))
            .chain(locals.iter().map(|l| (&l.name, l.ty)));
        for (i, (name, ty)) in all.enumerate() {
            if vars.insert(name.clone(), (i as u32, ty)).is_some() {
                return Err(format!("in fn {}: '{name}' is declared twice", f.name));
            }
        }
        // Initializers can introduce block-scoped locals between two leading
        // declarations. Only the leading declarations have function scope.
        let mut later_locals: HashSet<_> = locals.iter().map(|l| l.name.clone()).collect();
        for l in &f.locals {
            later_locals.remove(&l.name);
        }
        let local_tys = locals.iter().map(|l| l.ty).collect();
        Ok(FnCompiler {
            m,
            fname: f.name.clone(),
            vars,
            results: f.results.clone(),
            frames: vec![],
            out: vec![],
            temps: HashMap::new(),
            extra_locals: vec![],
            used_temps: HashSet::new(),
            pending: vec![],
            stmt_out: 0,
            stmt_uses: vec![],
            demote: HashSet::new(),
            wants: None,
            later: HashMap::new(),
            visible: HashSet::new(),
            mentioned: HashSet::new(),
            later_locals,
            local_tys,
        })
    }

    /// Notes which names share one `let` or block head.
    fn group(&mut self, ns: &[String]) {
        for (k, n) in ns.iter().enumerate() {
            self.later.insert(n.clone(), ns[k + 1..].to_vec());
        }
    }

    /// A use that doesn't fit the stack: asks for `n` (and what sits above it
    /// from the same `let`) to be stored in locals, and fails with `msg` if
    /// that is not possible.
    fn misfit<T>(&mut self, n: &str, msg: String) -> R<T> {
        let mut ns = vec![n.to_string()];
        ns.extend(self.later.get(n).cloned().unwrap_or_default());
        self.wants = Some(ns);
        self.err(msg)
    }

    /// Registers a stack value: a `let` name or a block param.
    fn add_temp(&mut self, n: &str, t: Ty) -> R<()> {
        if self.vars.contains_key(n) || self.temps.contains_key(n) {
            return self.err(format!("'{n}' is declared twice"));
        }
        let local = if self.m.temps_as_locals || self.demote.contains(n) {
            let i = (self.vars.len() + self.extra_locals.len()) as u32;
            self.extra_locals.push(t);
            Some(i)
        } else {
            None
        };
        self.temps.insert(n.to_string(), (t, local));
        Ok(())
    }

    /// Finds every `let` in source order and works out its type.
    fn collect_temps(&mut self, b: &Block) -> R<()> {
        for s in &b.stmts {
            match s {
                Stmt::Let(ns, e) => {
                    self.temps_in_expr(e)?;
                    let ts = self.infer_n(e)?;
                    let what = ns.join(", ");
                    if ts.is_empty() {
                        return self.err(format!("let {what}: the expression gives no value"));
                    }
                    if ts.len() != ns.len() {
                        return self.err(format!(
                            "let {what} names {} values, but the expression gives {}: {}",
                            ns.len(),
                            ts.len(),
                            types_name(&ts)
                        ));
                    }
                    for (n, t) in ns.iter().zip(ts) {
                        self.add_temp(n, t)?;
                    }
                    self.group(ns);
                }
                Stmt::Expr(e)
                | Stmt::Assign(_, e)
                | Stmt::BrIf(_, e)
                | Stmt::Local(Local { init: Some(e), .. }) => self.temps_in_expr(e)?,
                Stmt::Local(Local { init: None, .. }) => {}
                Stmt::BrTable(_, _, v, e) => {
                    if let Some(v) = v {
                        self.temps_in_expr(v)?;
                    }
                    self.temps_in_expr(e)?;
                }
                Stmt::Return(Some(e)) | Stmt::Br(_, Some(e)) => self.temps_in_expr(e)?,
                Stmt::While { cond, body, .. } => {
                    self.temps_in_expr(cond)?;
                    self.collect_temps(body)?;
                }
                Stmt::Return(None)
                | Stmt::Br(_, None)
                | Stmt::Break(_)
                | Stmt::Continue(_)
                | Stmt::Unreachable
                | Stmt::Nop
                | Stmt::Comment(_) => {}
            }
        }
        if let Some(t) = &b.tail {
            self.temps_in_expr(t)?;
        }
        Ok(())
    }

    fn temps_in_expr(&mut self, e: &Expr) -> R<()> {
        match e {
            Expr::Lit(..) => Ok(()),
            Expr::Var(n) => {
                self.mentioned.insert(n.clone());
                Ok(())
            }
            Expr::Unary(_, x) | Expr::Cast(x, _) | Expr::Tee(_, x) => self.temps_in_expr(x),
            Expr::Binary(_, a, b) => {
                self.temps_in_expr(a)?;
                self.temps_in_expr(b)
            }
            Expr::Call(_, args) | Expr::Op { args, .. } | Expr::Tuple(args) => {
                args.iter().try_for_each(|a| self.temps_in_expr(a))
            }
            Expr::BrIf { value, cond, .. } => {
                self.temps_in_expr(value)?;
                self.temps_in_expr(cond)
            }
            Expr::BrOn { value, .. } => self.temps_in_expr(value),
            Expr::If {
                params,
                cond,
                then,
                els,
                ..
            } => {
                for p in params {
                    self.temps_in_expr(&p.init)?;
                    self.add_temp(&p.name, p.ty)?;
                }
                self.group(&params.iter().map(|p| p.name.clone()).collect::<Vec<_>>());
                self.temps_in_expr(cond)?;
                self.collect_temps(then)?;
                if let Some(b) = els {
                    self.collect_temps(b)?;
                }
                Ok(())
            }
            Expr::Block { params, body, .. } | Expr::Loop { params, body, .. } => {
                for p in params {
                    self.temps_in_expr(&p.init)?;
                    self.add_temp(&p.name, p.ty)?;
                }
                self.group(&params.iter().map(|p| p.name.clone()).collect::<Vec<_>>());
                self.collect_temps(body)
            }
        }
    }

    /// A use of a `let` value: nothing to emit, but it must be the next value
    /// on the stack, before any other code in the statement.
    fn use_temp(&mut self, n: &str) -> R<Option<Ty>> {
        if !self.visible.contains(n) {
            return self.err(format!(
                "'{n}' is used before its `let`, or outside the block that has it"
            ));
        }
        let (t, local) = self.temps[n];
        if let Some(i) = local {
            self.out.push(I::LocalGet(i));
            return Ok(Some(t));
        }
        if !self.used_temps.insert(n.to_string()) {
            return self.misfit(n, format!("'{n}' is used twice"));
        }
        let Some(i) = self.pending.iter().position(|p| p == n) else {
            return self.misfit(n, format!("'{n}' is not on the stack here"));
        };
        if self.out.len() != self.stmt_out {
            return self.misfit(n, format!("'{n}' is used after other code"));
        }
        if let Some(&last) = self.stmt_uses.last()
            && i != last + 1
        {
            return self.misfit(n, format!("'{n}' is used out of order"));
        }
        self.stmt_uses.push(i);
        Ok(Some(t))
    }

    /// Runs one statement (or a block's final value) with the `let` checks around it.
    fn checked<T>(&mut self, f: impl FnOnce(&mut Self) -> R<T>) -> R<T> {
        let saved = (self.stmt_out, std::mem::take(&mut self.stmt_uses));
        self.stmt_out = self.out.len();
        let r = f(self)?;
        if let (Some(&first), Some(&last)) = (self.stmt_uses.first(), self.stmt_uses.last()) {
            if last + 1 != self.pending.len() {
                let above = self.pending[last + 1].clone();
                if !self.mentioned.contains(&above) {
                    return self.err(format!(
                        "'{above}' is never used; a `let` value must be used"
                    ));
                }
                return self.misfit(&above, format!("'{above}' is still on the stack"));
            }
            self.pending.truncate(first);
        }
        (self.stmt_out, self.stmt_uses) = saved;
        Ok(r)
    }

    fn err<T>(&self, msg: impl AsRef<str>) -> R<T> {
        Err(format!("in fn {}: {}", self.fname, msg.as_ref()))
    }

    fn run(&mut self, f: &Func) -> R<Function> {
        // Values given to the leading declarations run first, inside the
        // body like any later declaration: they may hold blocks and lets.
        let with_inits;
        let body = if f.locals.iter().any(|l| l.init.is_some()) {
            let mut stmts: Vec<Stmt> = f
                .locals
                .iter()
                .filter(|l| l.init.is_some())
                .map(|l| Stmt::Local(l.clone()))
                .collect();
            stmts.extend(f.body.stmts.iter().cloned());
            with_inits = Block {
                stmts,
                tail: f.body.tail.clone(),
            };
            &with_inits
        } else {
            &f.body
        };
        self.collect_temps(body)?;
        // The body is the outermost block: `br 'fn` jumps to its end.
        self.frames.push(Frame {
            kind: Kind::Block,
            label: Some(FN_LABEL.to_string()),
            carries: f.results.clone(),
        });
        self.block(body, &f.results)?;
        self.frames.pop();

        let mut runs: Vec<(u32, ValType)> = Vec::new();
        for t in self
            .local_tys
            .iter()
            .copied()
            .chain(self.extra_locals.iter().copied())
        {
            let v =
                val_type(&self.m.mt, t.val()).map_err(|e| format!("in fn {}: {e}", self.fname))?;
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
        if self.later_locals.contains(name)
            && !self.visible.contains(name)
            && !self.frames.is_empty()
        {
            return self.err(format!(
                "'{name}' is used before its declaration, or outside the block that declares it"
            ));
        }
        if self.temps.contains_key(name) {
            return self.err(format!(
                "'{name}' is a `let` value on the stack; it can't be assigned"
            ));
        }
        if let Some((i, t)) = self.vars.get(name) {
            return Ok((true, *i, *t, true));
        }
        if let Some(g) = self.m.globals.get(name) {
            return Ok((false, g.index, g.ty, g.mutable));
        }
        self.err(format!("unknown name '{name}'"))
    }

    /// A variable's type, wherever it is declared.
    fn var_ty(&self, name: &str) -> R<Ty> {
        if let Some((_, t)) = self.vars.get(name) {
            return Ok(*t);
        }
        Ok(self.var(name)?.2)
    }

    // ---- types, worked out without emitting ----

    /// The type of an expression; None when it produces no value.
    fn infer(&self, e: &Expr) -> R<Option<Ty>> {
        Ok(match e {
            Expr::Lit(v, s) => Some(v.ty(*s)),
            Expr::Var(n) if self.temps.contains_key(n) => Some(self.temps[n].0),
            Expr::Var(n) | Expr::Tee(n, _) => Some(self.var_ty(n)?),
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
                Some(f) => one(n, f.results.clone()).or_else(|e| self.err(e))?,
                None => return self.err(format!("unknown function '{n}'")),
            },
            Expr::Tuple(_) => return self.err(TUPLE_HERE),
            Expr::Op {
                name,
                imms,
                keys,
                args,
            } => match name.as_str() {
                "select" if !args.is_empty() && imms.is_empty() => self.infer(&args[0])?,
                "any.convert_extern" | "extern.convert_any" if args.len() == 1 => {
                    let nullable = !matches!(
                        self.infer(&args[0])?,
                        Some(Ty::Ref(RefTy {
                            nullable: false,
                            ..
                        }))
                    );
                    Some(convert_result(name, nullable))
                }
                "ref.as_non_null" if args.len() == 1 => match self.infer(&args[0])? {
                    Some(Ty::Ref(r)) => Some(Ty::Ref(RefTy {
                        nullable: false,
                        ..r
                    })),
                    t => t,
                },
                _ => {
                    let (_, sig) = self.build_op(name, imms, keys)?;
                    one(name, op_results(name, &sig)).or_else(|e| self.err(e))?
                }
            },
            Expr::If {
                results: Some(rs), ..
            } => one("this if", rs.clone()).or_else(|e| self.err(e))?,
            Expr::If { then, els, .. } => match els {
                None => None,
                Some(els) => self.if_type(then, els)?,
            },
            Expr::BrIf { label, value, .. } => {
                let ts = self.infer_n(value)?;
                one(&format!("br_if '{label}"), ts).or_else(|e| self.err(e))?
            }
            Expr::BrOn { on, value, .. } => {
                let ts = self.br_on_types(*on, value)?;
                one(on.word(), ts).or_else(|e| self.err(e))?
            }
            Expr::Block { results, .. } | Expr::Loop { results, .. } => {
                one("this block", results.clone()).or_else(|e| self.err(e))?
            }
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

    /// What a br_on_* gives when it does not jump, from its values alone.
    fn br_on_types(&self, on: BrOn, value: &Expr) -> R<Vec<Ty>> {
        let (extra, r) = split_br_on(value);
        let v = match on {
            BrOn::Cast(from, _) | BrOn::CastFail(from, _) => from,
            _ => match self.infer(r)? {
                Some(Ty::Ref(v)) => v,
                _ => return self.err(format!("{} takes a reference", on.word())),
            },
        };
        let mut out = extra
            .iter()
            .map(|x| self.value_ty(x))
            .collect::<R<Vec<_>>>()?;
        out.extend(on.falls(v).map(Ty::Ref));
        Ok(out)
    }

    fn value_ty(&self, e: &Expr) -> R<Ty> {
        match self.infer(e)? {
            Some(t) => Ok(t),
            None => self.err("this expression gives no value"),
        }
    }

    // ---- emission ----

    fn block_type(&self, t: Option<Ty>) -> R<BlockType> {
        Ok(match t {
            None => BlockType::Empty,
            Some(t) => BlockType::Result(val_type(&self.m.mt, t.val()).or_else(|e| self.err(e))?),
        })
    }

    /// Emits `e`, which must be exactly type `t`.
    fn emit_as(&mut self, e: &Expr, t: Ty) -> R<()> {
        match self.infer(e)? {
            Some(got) if self.m.mt.fits(got, t) => {}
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
                        h if h.is_empty() && got.is_ref() && t.is_ref() => {
                            format!(" (check it with ref.cast[{}](...))", t.name())
                        }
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
        let ok = match v {
            Val::Ref(r) => matches!(t, Ty::Ref(a) if self.m.mt.ref_sub(a, r)),
            _ => t.val() == v,
        };
        if !ok {
            let want = match v {
                Val::I32 => "int or uint",
                Val::I64 => "long or ulong",
                Val::F32 => "float",
                Val::F64 => "double",
                Val::V128 => "v128",
                Val::Ref(r) => r.name(),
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
            Expr::Var(n) if self.temps.contains_key(n) => self.use_temp(n),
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
                    Ty::User(n) => {
                        return self.err(format!("internal error: type {n} was not lowered"));
                    }
                    Ty::Ref(_) => return self.err("'-' does not work on a reference"),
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
                    carries: vec![Ty::Bool],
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
                    self.out.push(instr::plain(&name).expect("binop table"));
                }
                Ok(Some(if op.is_compare() { Ty::Bool } else { lt }))
            }
            Expr::Cast(x, to) => {
                let from = self.value_ty(x)?;
                let instr = cast_instr(from, *to).or_else(|m| self.err(m))?;
                self.emit(x)?;
                if let Some(name) = instr {
                    self.out.push(instr::plain(name).expect("cast table"));
                }
                Ok(Some(*to))
            }
            Expr::Call(n, _) => {
                let ts = self.emit_n(e)?;
                one(n, ts).or_else(|e| self.err(e))
            }
            Expr::Op { name, .. } => {
                let ts = self.emit_n(e)?;
                one(name, ts).or_else(|e| self.err(e))
            }
            Expr::Tuple(_) => self.err(TUPLE_HERE),
            Expr::BrOn { on, label, value } => {
                let ts = self.br_on(*on, label, value)?;
                one(on.word(), ts).or_else(|e| self.err(e))
            }
            Expr::BrIf { label, value, cond } => {
                let (d, ts, _) = self.label_depth(label)?;
                let t =
                    match ts.as_slice() {
                        [t] => *t,
                        [] => {
                            return self.err(format!(
                                "br_if '{label} carries no value; write `br_if '{label} condition;`"
                            ));
                        }
                        ts => {
                            return self.err(format!(
                            "br_if '{label} gives {} values; name them with `let {} = br_if ...;`",
                            ts.len(),
                            (0..ts.len()).map(|k| format!("v{k}")).collect::<Vec<_>>().join(", ")
                        ));
                        }
                    };
                self.emit_as(value, t)?;
                self.emit_cond(cond)?;
                self.out.push(I::BrIf(d));
                Ok(Some(t))
            }
            Expr::If { .. } => {
                let ts = self.emit_if(e)?;
                one("this if", ts).or_else(|e| self.err(e))
            }
            Expr::Block { .. } | Expr::Loop { .. } => {
                let ts = self.emit_block(e)?;
                one("this block", ts).or_else(|e| self.err(e))
            }
        }
    }

    /// An if: its params' values, the condition, then the branches, each
    /// starting with the params on its stack.
    fn emit_if(&mut self, e: &Expr) -> R<Vec<Ty>> {
        let Expr::If {
            label,
            params,
            cond,
            results,
            ty,
            then,
            els,
        } = e
        else {
            unreachable!("emit_if takes an if")
        };
        if !params.is_empty() && results.is_none() {
            return self.err(
                "an if with params writes its results: `if (int a = x) c : int { ... }`, or `: ()` for none",
            );
        }
        let tys: Vec<Ty> = match (results, els) {
            (Some(rs), _) => rs.clone(),
            (None, None) => vec![],
            (None, Some(els)) => self.if_type(then, els)?.into_iter().collect(),
        };
        let ptys: Vec<Ty> = params.iter().map(|p| p.ty).collect();
        if els.is_none() && ptys != tys {
            return self.err(format!(
                "an if with no else must give back its params unchanged: it takes {} and gives {}",
                types_name(&ptys),
                types_name(&tys)
            ));
        }
        for p in params {
            self.emit_as(&p.init, p.ty)?;
        }
        self.emit_cond(cond)?;
        let bt = self.block_type_of(label.as_deref().unwrap_or("if"), params, &tys, ty)?;
        self.out.push(I::If(bt));
        self.frames.push(Frame {
            kind: Kind::If,
            label: label.clone(),
            carries: tys.clone(),
        });
        self.block_with(then, &tys, params)?;
        if let Some(els) = els {
            self.out.push(I::Else);
            // Each branch has the params once.
            for p in params {
                self.used_temps.remove(&p.name);
            }
            self.block_with(els, &tys, params)?;
        }
        self.frames.pop();
        self.out.push(I::End);
        Ok(tys)
    }

    /// A block or loop: its params' values, then the block.
    fn emit_block(&mut self, e: &Expr) -> R<Vec<Ty>> {
        let (Expr::Block {
            label,
            params,
            results,
            ty,
            body,
            ..
        }
        | Expr::Loop {
            label,
            params,
            results,
            ty,
            body,
        }) = e
        else {
            unreachable!("emit_block takes a block or loop")
        };
        let is_loop = matches!(e, Expr::Loop { .. });
        for p in params {
            self.emit_as(&p.init, p.ty)?;
        }
        let bt = self.block_type_of(label, params, results, ty)?;
        if let Expr::Block {
            catches: Some(cs), ..
        } = e
        {
            // Clause labels are outside the try_table: resolve them first.
            let cs = cs.iter().map(|c| self.catch(c)).collect::<R<Vec<_>>>()?;
            self.out.push(I::TryTable(bt, Cow::Owned(cs)));
        } else {
            self.out
                .push(if is_loop { I::Loop(bt) } else { I::Block(bt) });
        }
        self.frames.push(Frame {
            kind: if is_loop { Kind::Loop } else { Kind::Block },
            label: Some(label.clone()),
            // A branch to a loop starts it again, carrying its params.
            carries: if is_loop {
                params.iter().map(|p| p.ty).collect()
            } else {
                results.clone()
            },
        });
        self.block_with(body, results, params)?;
        self.frames.pop();
        self.out.push(I::End);
        Ok(results.clone())
    }

    /// A try_table clause: checks that its label takes what it carries.
    fn catch(&self, c: &Catch) -> R<wasm_encoder::Catch> {
        let (label, lts, _) = self.label_depth(&c.label)?;
        let mut carries: Vec<Val> = vec![];
        let tag = match &c.tag {
            Some(t) => {
                let Some(&k) = self.m.spaces.get(&(Space::Tag, t.clone())) else {
                    return self.err(format!("unknown tag '{t}'"));
                };
                let (p, _) = self
                    .m
                    .mt
                    .func(self.m.mt.tags[k as usize])
                    .expect("a tag's type");
                carries.extend(p.iter().copied());
                Some(k)
            }
            None => None,
        };
        if c.with_ref {
            carries.push(Val::Ref(RefTy {
                nullable: false,
                heap: Heap::Exn,
            }));
        }
        let fits = carries.len() == lts.len()
            && carries
                .iter()
                .zip(&lts)
                .all(|(g, w)| self.m.mt.val_fits(*g, w.val()));
        if !fits {
            let got: Vec<Ty> = carries.iter().map(|v| Ty::from_val(*v)).collect();
            return self.err(format!(
                "{} '{}: the label takes {}, but the clause carries {}",
                c.word(),
                c.label,
                if lts.is_empty() {
                    "no value".to_string()
                } else {
                    types_name(&lts)
                },
                if got.is_empty() {
                    "no value".to_string()
                } else {
                    types_name(&got)
                }
            ));
        }
        Ok(match (tag, c.with_ref) {
            (Some(tag), false) => wasm_encoder::Catch::One { tag, label },
            (Some(tag), true) => wasm_encoder::Catch::OneRef { tag, label },
            (None, false) => wasm_encoder::Catch::All { label },
            (None, true) => wasm_encoder::Catch::AllRef { label },
        })
    }

    /// The type a block is written with: none, one value type, or a function type.
    fn block_type_of(
        &self,
        label: &str,
        params: &[BlockParam],
        results: &[Ty],
        ty: &Option<String>,
    ) -> R<BlockType> {
        let ps: Vec<Ty> = params.iter().map(|p| p.ty).collect();
        let (p, r) = sig_of(&ps, results);
        if let Some(n) = ty {
            let Some(&i) = self.m.spaces.get(&(Space::Type, n.clone())) else {
                return self.err(format!("unknown type '{n}'"));
            };
            return match self.m.mt.func(i) {
                Some((tp, tr)) if *tp == p && *tr == r => Ok(BlockType::FunctionType(i)),
                Some(_) => self.err(format!(
                    "block '{label}: its params and results do not match type {n}"
                )),
                None => self.err(format!("block '{label}: type {n} is not a function type")),
            };
        }
        if !needs_func_type(params, results) {
            return self.block_type(results.first().copied());
        }
        match self
            .m
            .mt
            .defs
            .iter()
            .position(|t| t.plain_func() == Some((&p, &r)))
        {
            Some(i) => Ok(BlockType::FunctionType(i as u32)),
            None => self.err(format!("internal error: no type for block '{label}")),
        }
    }

    /// Builds an instruction call, resolving names in its brackets.
    fn build_op(
        &self,
        name: &str,
        imms: &[Imm],
        keys: &[(String, Imm)],
    ) -> R<(I<'static>, instr::Sig)> {
        let resolve = |s: Space, n: &str| self.m.spaces.get(&(s, n.to_string())).copied();
        instr::build(name, imms, keys, &resolve, &self.m.mt).or_else(|e| self.err(e))
    }

    /// Emits an expression that may give several values: a call, an instruction
    /// or a tuple. Anything else gives at most one.
    fn emit_n(&mut self, e: &Expr) -> R<Vec<Ty>> {
        match e {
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
                let (index, params, results) = (f.index, f.params.clone(), f.results.clone());
                for (a, t) in args.iter().zip(params) {
                    self.emit_as(a, t)?;
                }
                self.out.push(I::Call(index));
                Ok(results)
            }
            Expr::Op {
                name,
                imms,
                keys,
                args,
            } => self.emit_op(name, imms, keys, args),
            Expr::Tuple(es) => {
                let mut ts = vec![];
                for x in es {
                    ts.push(self.value_ty(x)?);
                    self.emit(x)?;
                }
                Ok(ts)
            }
            Expr::Block { .. } | Expr::Loop { .. } => self.emit_block(e),
            Expr::If { .. } => self.emit_if(e),
            Expr::BrOn { on, label, value } => self.br_on(*on, label, value),
            // Several values: when the branch is not taken, they stay.
            Expr::BrIf { label, value, cond } if self.label_depth(label)?.1.len() > 1 => {
                let (d, ts, _) = self.label_depth(label)?;
                self.emit_values(Some(value), &ts, &format!("br_if '{label}"))?;
                self.emit_cond(cond)?;
                self.out.push(I::BrIf(d));
                Ok(ts)
            }
            _ => Ok(self.emit(e)?.into_iter().collect()),
        }
    }

    /// The types of an expression that may give several values.
    fn infer_n(&self, e: &Expr) -> R<Vec<Ty>> {
        match e {
            Expr::Call(n, _) => match self.m.funcs.get(n) {
                Some(f) => Ok(f.results.clone()),
                None => self.err(format!("unknown function '{n}'")),
            },
            Expr::Op {
                name, imms, keys, ..
            } if !matches!(
                name.as_str(),
                "select"
                    | "any.convert_extern"
                    | "extern.convert_any"
                    | "ref.as_non_null"
                    | "ref.is_null"
            ) =>
            {
                let (_, sig) = self.build_op(name, imms, keys)?;
                Ok(op_results(name, &sig))
            }
            Expr::Tuple(es) => es.iter().map(|x| self.value_ty(x)).collect(),
            Expr::Block { results, .. }
            | Expr::Loop { results, .. }
            | Expr::If {
                results: Some(results),
                ..
            } => Ok(results.clone()),
            Expr::BrIf { value, .. } => self.infer_n(value),
            Expr::BrOn { on, value, .. } => self.br_on_types(*on, value),
            _ => Ok(self.infer(e)?.into_iter().collect()),
        }
    }

    /// Emits the values `want` asks for: none, one, or several from a tuple or
    /// a call that gives several. `what` names the place, for errors.
    fn emit_values(&mut self, v: Option<&Expr>, want: &[Ty], what: &str) -> R<()> {
        match (v, want) {
            (None, []) => Ok(()),
            (Some(_), []) => self.err(format!("{what} takes no value")),
            (None, ts) => self.err(format!("{what} needs a value of type {}", types_name(ts))),
            (Some(e), [t]) => self.emit_as(e, *t),
            (Some(e), ts) => {
                let got = self.infer_n(e)?;
                let fits = got.len() == ts.len()
                    && got.iter().zip(ts).all(|(g, t)| self.m.mt.fits(*g, *t));
                if !fits {
                    return self.err(format!(
                        "{what} needs {}, found {}",
                        types_name(ts),
                        if got.is_empty() {
                            "no value".to_string()
                        } else {
                            types_name(&got)
                        }
                    ));
                }
                match e {
                    Expr::Tuple(es) => {
                        for (x, t) in es.iter().zip(ts) {
                            self.emit_as(x, *t)?;
                        }
                    }
                    _ => {
                        self.emit_n(e)?;
                    }
                }
                Ok(())
            }
        }
    }

    fn emit_op(
        &mut self,
        name: &str,
        imms: &[Imm],
        keys: &[(String, Imm)],
        args: &[Expr],
    ) -> R<Vec<Ty>> {
        // Instructions that take any reference.
        if matches!(name, "ref.is_null" | "ref.as_non_null") {
            if args.len() != 1 {
                return self.err(format!("{name} takes 1 argument, given {}", args.len()));
            }
            let r = match self.value_ty(&args[0])? {
                Ty::Ref(r) => r,
                t => return self.err(format!("{name} takes a reference, found {}", t.name())),
            };
            let (instr, _) = self.build_op(name, imms, keys)?;
            self.emit(&args[0])?;
            self.out.push(instr);
            return Ok(vec![if name == "ref.is_null" {
                Ty::Bool
            } else {
                Ty::Ref(RefTy {
                    nullable: false,
                    ..r
                })
            }]);
        }
        // Converting between extern and any keeps whether the value can be null.
        if matches!(name, "any.convert_extern" | "extern.convert_any") && args.len() == 1 {
            let (instr, sig) = self.build_op(name, imms, keys)?;
            self.emit_arg(name, &args[0], sig.params[0])?;
            self.out.push(instr);
            let nullable = !matches!(
                self.value_ty(&args[0])?,
                Ty::Ref(RefTy {
                    nullable: false,
                    ..
                })
            );
            return Ok(vec![convert_result(name, nullable)]);
        }
        // `select[funcref](a, b, c)`: the typed form, whose condition is a bool like select's.
        if name == "select" && !imms.is_empty() {
            if args.len() != 3 {
                return self.err(format!("select takes 3 arguments, given {}", args.len()));
            }
            let (instr, sig) = self.build_op(name, imms, keys)?;
            let t = Ty::from_val(sig.results[0]);
            self.emit_as(&args[0], t)?;
            self.emit_as(&args[1], t)?;
            self.emit_cond(&args[2])?;
            self.out.push(instr);
            return Ok(vec![t]);
        }
        if name == "select" {
            if !keys.is_empty() {
                return self.err("select takes no [...] immediates");
            }
            if let (Some(a), Some(b)) = (args.first(), args.get(1))
                && (self.value_ty(a)?.is_ref() || self.value_ty(b)?.is_ref())
            {
                return self.err("select on references needs its type: select[funcref](a, b, c)");
            }
            if args.len() != 3 {
                return self.err(format!("select takes 3 arguments, given {}", args.len()));
            }
            let t = self.value_ty(&args[0])?;
            self.emit_as(&args[0], t)?;
            self.emit_as(&args[1], t)?;
            self.emit_cond(&args[2])?;
            self.out.push(I::Select);
            return Ok(vec![t]);
        }
        if instr::row(name).is_some_and(|r| r.mem) && self.m.memories == 0 {
            return self.err(format!("{name} needs a memory; add `memory 1;`"));
        }
        let (instr, sig) = self.build_op(name, imms, keys)?;
        if args.len() != sig.params.len() {
            return self.err(format!(
                "{name} takes {} arguments, given {}",
                sig.params.len(),
                args.len()
            ));
        }
        if matches!(name, "memory.init" | "data.drop") {
            self.m.uses_data_count.set(true);
        }
        for (a, p) in args.iter().zip(&sig.params) {
            self.emit_arg(name, a, *p)?;
        }
        self.out.push(instr);
        Ok(op_results(name, &sig))
    }

    /// Emits a block's statements, then its tail as a value of type `want`.
    fn block(&mut self, b: &Block, want: &[Ty]) -> R<()> {
        self.block_with(b, want, &[])
    }

    /// The same, for a block whose params start on its stack.
    fn block_with(&mut self, b: &Block, want: &[Ty], params: &[BlockParam]) -> R<()> {
        // Stack values never cross into a block or out of it; params are the
        // block's own. A `let` is visible from where it runs to the end of its block.
        let outer = std::mem::take(&mut self.pending);
        let outer_visible = self.visible.clone();
        self.visible.extend(params.iter().map(|p| p.name.clone()));
        for p in params.iter().rev() {
            if let Some(i) = self.temps[&p.name].1 {
                self.out.push(I::LocalSet(i));
            }
        }
        for p in params {
            if self.temps[&p.name].1.is_none() {
                self.pending.push(p.name.clone());
            }
        }
        for s in &b.stmts {
            self.checked(|c| c.stmt(s))?;
            if let Stmt::Let(ns, _) = s {
                for n in ns {
                    if self.temps[n].1.is_none() {
                        self.pending.push(n.clone());
                    }
                }
            }
        }
        self.checked(|c| match (&b.tail, want) {
            (Some(t), []) => {
                for _ in c.emit_n(t)? {
                    c.out.push(I::Drop);
                }
                Ok(())
            }
            (Some(t), ts) => c.emit_values(Some(t), ts, "this block's value"),
            (None, _) => Ok(()),
        })?;
        // Values left on the stack are fine only where the end can't be reached.
        let last = b
            .stmts
            .iter()
            .rev()
            .find(|s| !matches!(s, Stmt::Comment(_)));
        // Instructions such as return_call leave the block too.
        let op_leaves = match last {
            Some(Stmt::Expr(Expr::Op {
                name, imms, keys, ..
            })) => self
                .build_op(name, imms, keys)
                .is_ok_and(|(_, sig)| sig.ends),
            _ => false,
        };
        let jumps_away = b.tail.is_none()
            && (op_leaves
                || matches!(
                    last,
                    Some(
                        Stmt::Br(..)
                            | Stmt::BrTable(..)
                            | Stmt::Return(_)
                            | Stmt::Unreachable
                            | Stmt::Break(_)
                            | Stmt::Continue(_)
                    )
                ));
        if let Some(n) = self.pending.first()
            && !jumps_away
        {
            return self.err(if self.mentioned.contains(n) {
                format!("'{n}' is used before its `let`, or outside the block that has it")
            } else {
                format!("'{n}' is never used; a `let` value must be used")
            });
        }
        self.pending = outer;
        self.visible = outer_visible;
        Ok(())
    }

    fn find_frame(&self, pred: impl Fn(&Frame) -> bool, what: &str) -> R<(u32, Vec<Ty>, Kind)> {
        for (i, f) in self.frames.iter().enumerate().rev() {
            if pred(f) {
                return Ok((
                    (self.frames.len() - 1 - i) as u32,
                    f.carries.clone(),
                    f.kind,
                ));
            }
        }
        self.err(format!("no enclosing {what}"))
    }

    /// `br_on_null 'L r`, or `br_on_null 'L (a, b, r)` when the label takes
    /// more: the values before the reference travel with it either way.
    fn br_on(&mut self, on: BrOn, label: &str, value: &Expr) -> R<Vec<Ty>> {
        let (d, lts, _) = self.label_depth(label)?;
        let w = on.word();
        let (extra, r) = split_br_on(value);
        // What the label takes besides the reference the branch may carry.
        let n_label_extra = lts.len().saturating_sub(usize::from(on.carries_ref()));
        if extra.len() != n_label_extra || lts.len() < usize::from(on.carries_ref()) {
            let carries = if on.carries_ref() { 1 } else { 0 };
            return self.err(format!(
                "{w} '{label}: the label takes {}, but the branch carries {}{}",
                if lts.is_empty() {
                    "no value".to_string()
                } else {
                    types_name(&lts)
                },
                match extra.len() + carries {
                    0 => "no value".to_string(),
                    1 => "1 value".to_string(),
                    n => format!("{n} values"),
                },
                if lts.len() > carries {
                    format!("; write the others first: `{w} '{label} (a, ..., r)`")
                } else {
                    String::new()
                }
            ));
        }
        for (x, t) in extra.iter().zip(&lts) {
            self.emit_as(x, *t)?;
        }
        let v = match on {
            BrOn::Cast(from, _) | BrOn::CastFail(from, _) => {
                self.emit_as(r, Ty::Ref(from))?;
                from
            }
            _ => match self.value_ty(r)? {
                Ty::Ref(v) => {
                    self.emit(r)?;
                    v
                }
                t => return self.err(format!("{w} takes a reference, found {}", t.name())),
            },
        };
        if let (Some(c), Some(l)) = (on.carries(v), lts.last())
            && !self.m.mt.fits(Ty::Ref(c), *l)
        {
            return self.err(format!(
                "{w} '{label} carries {}, but '{label} takes {}",
                c.name(),
                l.name()
            ));
        }
        let rt = |r: RefTy| ref_type(&self.m.mt, r).or_else(|e| self.err(e));
        self.out.push(match on {
            BrOn::Null => I::BrOnNull(d),
            BrOn::NonNull => I::BrOnNonNull(d),
            BrOn::Cast(f, t) => I::BrOnCast {
                relative_depth: d,
                from_ref_type: rt(f)?,
                to_ref_type: rt(t)?,
            },
            BrOn::CastFail(f, t) => I::BrOnCastFail {
                relative_depth: d,
                from_ref_type: rt(f)?,
                to_ref_type: rt(t)?,
            },
        });
        let mut out = lts[..n_label_extra].to_vec();
        out.extend(on.falls(v).map(Ty::Ref));
        Ok(out)
    }

    fn label_depth(&self, l: &str) -> R<(u32, Vec<Ty>, Kind)> {
        self.find_frame(
            |f| {
                matches!(f.kind, Kind::Block | Kind::Loop | Kind::If)
                    && f.label.as_deref() == Some(l)
            },
            &format!("block, loop or if labeled '{l}"),
        )
    }

    fn stmt(&mut self, s: &Stmt) -> R<()> {
        match s {
            Stmt::Let(ns, e) => {
                let ts: Vec<Ty> = ns.iter().map(|n| self.temps[n].0).collect();
                self.emit_values(Some(e), &ts, &format!("let {}", ns.join(", ")))?;
                // Lowered to locals: the last value is on top, so it is stored first.
                for n in ns.iter().rev() {
                    if let Some(i) = self.temps[n].1 {
                        self.out.push(I::LocalSet(i));
                    }
                }
                self.visible.extend(ns.iter().cloned());
            }
            Stmt::Expr(e) => {
                for _ in self.emit_n(e)? {
                    self.out.push(I::Drop);
                }
            }
            Stmt::Local(l) => {
                if let Some(init) = &l.init {
                    let i = self.vars[&l.name].0;
                    self.emit_as(init, l.ty)?;
                    self.out.push(I::LocalSet(i));
                }
                self.visible.insert(l.name.clone());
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
                    carries: vec![],
                });
                self.out.push(I::Loop(BlockType::Empty));
                self.frames.push(Frame {
                    kind: Kind::WhileContinue,
                    label: label.clone(),
                    carries: vec![],
                });
                self.emit_cond(cond)?;
                self.out.push(I::I32Eqz);
                self.out.push(I::BrIf(1));
                self.block(body, &[])?;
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
                match (v, self.results.as_slice()) {
                    (Some(_), []) => {
                        return self.err("return with a value in a function with no result");
                    }
                    (v, ts) => {
                        let ts = ts.to_vec();
                        self.emit_values(v.as_ref(), &ts, "return")?
                    }
                }
                self.out.push(I::Return);
            }
            Stmt::Br(l, v) => {
                let (d, ts, _) = self.label_depth(l)?;
                if v.is_some() && ts.is_empty() {
                    return self.err(format!("br '{l} carries no value"));
                }
                self.emit_values(v.as_ref(), &ts, &format!("br '{l}"))?;
                self.out.push(I::Br(d));
            }
            Stmt::BrIf(l, c) => {
                let (d, ty, _) = self.label_depth(l)?;
                if !ty.is_empty() {
                    return self.err(format!(
                        "br_if '{l} needs a value: write `br_if '{l} value if condition`"
                    ));
                }
                self.emit_cond(c)?;
                self.out.push(I::BrIf(d));
            }
            Stmt::BrTable(ls, def, v, idx) => {
                let mut depths = Vec::new();
                let mut carried = vec![];
                for (k, l) in std::iter::once(def).chain(ls.iter()).enumerate() {
                    let (d, ty, _) = self.label_depth(l)?;
                    if k == 0 {
                        carried = ty;
                    } else if ty != carried {
                        return self
                            .err(format!("br_table: '{l} and '{def} take different values"));
                    }
                    depths.push(d);
                }
                let def = depths.remove(0);
                if v.is_none() && !carried.is_empty() {
                    return self.err(format!(
                        "br_table needs a value of type {}: write `br_table [...] 'L value, index;`",
                        types_name(&carried)
                    ));
                }
                self.emit_values(v.as_ref(), &carried, "br_table")?;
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

/// The result of any.convert_extern or extern.convert_any.
fn convert_result(name: &str, nullable: bool) -> Ty {
    Ty::Ref(RefTy {
        nullable,
        heap: if name == "any.convert_extern" {
            Heap::Any
        } else {
            Heap::Extern
        },
    })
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
        Val::V128 | Val::Ref(_) => return None,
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
