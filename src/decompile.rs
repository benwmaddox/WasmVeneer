//! A wasm binary back to the source syntax tree.
//!
//! Wasm code runs on a value stack. To get expressions back, the decompiler
//! replays the instructions with a pretend stack that holds expression trees
//! instead of values: `local.get a; local.get b; i32.mul` builds `a * b`.
//!
//! The result must compile back to the same instructions, so anything that
//! does not fit the source syntax exactly is an error, not a guess.

use crate::ast::*;
use crate::instr::{self, Space};
use crate::parser::{default_name, is_keyword};
use crate::types::{CompVal, FieldVal, ModTypes, StorageVal, TypeInfo};
use std::collections::{HashMap, HashSet};
use wasmparser::{
    BlockType as WBlockType, ExternalKind, FunctionBody, KnownCustom, Name, Operator, Parser,
    Payload, TypeRef, ValType,
};

type R<T> = Result<T, String>;

pub fn decompile(bytes: &[u8]) -> R<Module> {
    decompile_with(bytes, None)
}

pub(crate) fn decompile_with(bytes: &[u8], reading: Option<&crate::reading::Hints>) -> R<Module> {
    wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all())
        .validate_all(bytes)
        .map_err(|e| format!("invalid wasm: {e}"))?;

    let mut rec_groups: Vec<wasmparser::RecGroup> = Vec::new();
    let mut field_names: HashMap<u32, HashMap<u32, String>> = HashMap::new();
    let mut imports: Vec<(String, String, TypeRef)> = Vec::new();
    let mut func_types: Vec<u32> = Vec::new();
    let mut tables: Vec<wasmparser::TableType> = Vec::new();
    let mut table_inits: Vec<Option<wasmparser::ConstExpr>> = Vec::new();
    let mut memories: Vec<wasmparser::MemoryType> = Vec::new();
    let mut tags: Vec<u32> = Vec::new();
    let mut globals: Vec<(wasmparser::GlobalType, wasmparser::ConstExpr)> = Vec::new();
    let mut exports: Vec<(String, ExternalKind, u32)> = Vec::new();
    let mut start: Option<u32> = None;
    let mut elems: Vec<wasmparser::Element> = Vec::new();
    let mut datas: Vec<wasmparser::Data> = Vec::new();
    let mut data_count = false;
    let mut module_name: Option<String> = None;
    let mut customs: Vec<Item> = Vec::new();
    let mut names_at: Option<usize> = None;
    let mut bodies: Vec<FunctionBody> = Vec::new();
    let mut names: HashMap<(Space, u32), String> = HashMap::new();
    let mut local_names: HashMap<u32, HashMap<u32, String>> = HashMap::new();
    let e = |e: wasmparser::BinaryReaderError| e.to_string();

    for payload in Parser::new(0).parse_all(bytes) {
        match payload.map_err(e)? {
            Payload::Version { .. } | Payload::End(_) | Payload::CodeSectionStart { .. } => {}
            Payload::TypeSection(r) => {
                for g in r {
                    rec_groups.push(g.map_err(e)?);
                }
            }
            Payload::ImportSection(r) => {
                for imp in r.into_imports() {
                    let imp = imp.map_err(e)?;
                    imports.push((imp.module.to_string(), imp.name.to_string(), imp.ty));
                }
            }
            Payload::FunctionSection(r) => {
                for t in r {
                    func_types.push(t.map_err(e)?);
                }
            }
            Payload::TableSection(r) => {
                for t in r {
                    let t = t.map_err(e)?;
                    table_inits.push(match t.init {
                        wasmparser::TableInit::RefNull => None,
                        wasmparser::TableInit::Expr(x) => Some(x),
                    });
                    tables.push(t.ty);
                }
            }
            Payload::MemorySection(r) => {
                for m in r {
                    memories.push(m.map_err(e)?);
                }
            }
            Payload::GlobalSection(r) => {
                for g in r {
                    let g = g.map_err(e)?;
                    globals.push((g.ty, g.init_expr));
                }
            }
            Payload::ExportSection(r) => {
                for x in r {
                    let x = x.map_err(e)?;
                    exports.push((x.name.to_string(), x.kind, x.index));
                }
            }
            Payload::StartSection { func, .. } => start = Some(func),
            Payload::ElementSection(r) => {
                for x in r {
                    elems.push(x.map_err(e)?);
                }
            }
            Payload::DataCountSection { .. } => data_count = true,
            Payload::DataSection(r) => {
                for x in r {
                    datas.push(x.map_err(e)?);
                }
            }
            Payload::CodeSectionEntry(body) => bodies.push(body),
            Payload::CustomSection(r) => {
                let KnownCustom::Name(nr) = r.as_known() else {
                    customs.push(Item::Custom {
                        name: r.name().to_string(),
                        bytes: r.data().to_vec(),
                    });
                    continue;
                };
                // How many custom sections came before the name section.
                names_at = Some(customs.len());
                for n in nr {
                    // Names are optional; a malformed name section is ignored, not fatal.
                    let Ok(n) = n else { break };
                    let (space, map) = match n {
                        Name::Function(m) => (Space::Func, m),
                        Name::Global(m) => (Space::Global, m),
                        Name::Memory(m) => (Space::Memory, m),
                        Name::Table(m) => (Space::Table, m),
                        Name::Type(m) => (Space::Type, m),
                        Name::Data(m) => (Space::Data, m),
                        Name::Element(m) => (Space::Elem, m),
                        Name::Tag(m) => (Space::Tag, m),
                        Name::Module { name, .. } => {
                            module_name = Some(name.to_string());
                            continue;
                        }
                        Name::Field(imap) => {
                            for f in imap.into_iter().flatten() {
                                let m = field_names.entry(f.index).or_default();
                                for x in f.names.flatten() {
                                    m.insert(x.index, x.name.to_string());
                                }
                            }
                            continue;
                        }
                        Name::Local(imap) => {
                            for f in imap.into_iter().flatten() {
                                let m = local_names.entry(f.index).or_default();
                                for x in f.names.flatten() {
                                    m.insert(x.index, x.name.to_string());
                                }
                            }
                            continue;
                        }
                        _ => continue,
                    };
                    for x in map.into_iter().flatten() {
                        names.insert((space, x.index), x.name.to_string());
                    }
                }
            }
            Payload::TagSection(r) => {
                for t in r {
                    tags.push(t.map_err(e)?.func_type_idx);
                }
            }
            other => return Err(format!("unsupported section: {other:?}")),
        }
    }

    // Index spaces: imports first.
    let mut imp_funcs: Vec<(usize, u32)> = vec![];
    let mut imp_tables = vec![];
    let mut imp_mems = vec![];
    let mut imp_globals = vec![];
    let mut imp_tags = vec![];
    for (k, (_, _, ty)) in imports.iter().enumerate() {
        match ty {
            TypeRef::Func(t) => imp_funcs.push((k, *t)),
            TypeRef::Table(t) => imp_tables.push((k, *t)),
            TypeRef::Memory(t) => imp_mems.push((k, *t)),
            TypeRef::Global(t) => imp_globals.push((k, *t)),
            TypeRef::Tag(t) => imp_tags.push((k, t.func_type_idx)),
            other => return Err(format!("{other:?} imports are not supported yet")),
        }
    }
    let all_tables: Vec<wasmparser::TableType> = imp_tables
        .iter()
        .map(|x| x.1)
        .chain(tables.iter().copied())
        .collect();
    let all_mems: Vec<wasmparser::MemoryType> = imp_mems
        .iter()
        .map(|x| x.1)
        .chain(memories.iter().copied())
        .collect();
    let all_global_tys: Vec<wasmparser::GlobalType> = imp_globals
        .iter()
        .map(|x| x.1)
        .chain(globals.iter().map(|g| g.0))
        .collect();
    let all_tag_types: Vec<u32> = imp_tags
        .iter()
        .map(|x| x.1)
        .chain(tags.iter().copied())
        .collect();
    let all_func_types: Vec<u32> = imp_funcs
        .iter()
        .map(|x| x.1)
        .chain(func_types.iter().copied())
        .collect();

    // Exports go on their items (`export fn f`) when the section lists them
    // the way the compiler writes them: memories, tables, globals, then
    // tags, then functions, each in index order, each at most once, none imported.
    // Otherwise they are written as their own lines, in section order.
    let space_rank = |k: ExternalKind| match k {
        ExternalKind::Memory => 0,
        ExternalKind::Table => 1,
        ExternalKind::Global => 2,
        ExternalKind::Tag => 3,
        ExternalKind::Func => 4,
        _ => 9,
    };
    let imported = |k: ExternalKind, i: u32| match k {
        ExternalKind::Func => (i as usize) < imp_funcs.len(),
        ExternalKind::Table => (i as usize) < imp_tables.len(),
        ExternalKind::Memory => (i as usize) < imp_mems.len(),
        ExternalKind::Global => (i as usize) < imp_globals.len(),
        ExternalKind::Tag => (i as usize) < imp_tags.len(),
        _ => true,
    };
    let prefix_exports = exports
        .iter()
        .all(|(_, k, i)| !imported(*k, *i) && space_rank(*k) < 9)
        && exports
            .windows(2)
            .all(|w| (space_rank(w[0].1), w[0].2) < (space_rank(w[1].1), w[1].2));
    // An item's default name is its first export's name, whichever way exports are written.
    let mut export_of: HashMap<(u8, u32), String> = HashMap::new();
    for (n, k, i) in &exports {
        export_of
            .entry((space_rank(*k), *i))
            .or_insert_with(|| n.clone());
    }
    // In the prefix style each item carries its own export.
    let prefix_export = |rank: u8, i: u32| {
        if prefix_exports {
            export_of.get(&(rank, i)).cloned()
        } else {
            None
        }
    };

    // Names: from the name section, else the export or import name, else a default.
    let mut namers: HashMap<Space, Namer> = HashMap::new();
    // A type name must not read as a heap type: `ref func`, `ref null T`.
    let tnamer = namers.entry(Space::Type).or_default();
    tnamer
        .used
        .extend(HEAPS.iter().map(|h| h.word().to_string()));
    tnamer.used.insert("null".to_string());
    let n_types: usize = rec_groups.iter().map(|g| g.types().len()).sum();
    let mut name_item =
        |names: &mut HashMap<(Space, u32), String>, s: Space, i: u32, fallback: String| {
            let wanted = names.get(&(s, i)).cloned().unwrap_or(fallback);
            let n = namers.entry(s).or_default().fresh(&wanted);
            names.insert((s, i), n);
        };
    for k in 0..n_types {
        name_item(&mut names, Space::Type, k as u32, format!("T{k}"));
    }
    for (i, _) in all_func_types.iter().enumerate() {
        let i = i as u32;
        if reading.is_some()
            && let Some(n) = names.get_mut(&(Space::Func, i))
        {
            *n = crate::reading::short_name(n).to_owned();
        }
        let fallback = imp_funcs
            .get(i as usize)
            .map(|(k, _)| imports[*k].1.clone())
            .or_else(|| export_of.get(&(4, i)).cloned())
            .unwrap_or_else(|| format!("f{i}"));
        name_item(&mut names, Space::Func, i, fallback);
    }
    for i in 0..all_global_tys.len() as u32 {
        let fallback = export_of
            .get(&(2, i))
            .cloned()
            .unwrap_or_else(|| format!("g{i}"));
        name_item(&mut names, Space::Global, i, fallback);
    }
    for i in 0..all_tag_types.len() as u32 {
        let fallback = export_of
            .get(&(3, i))
            .cloned()
            .unwrap_or_else(|| format!("tag{i}"));
        name_item(&mut names, Space::Tag, i, fallback);
    }
    for i in 0..all_mems.len() as u32 {
        name_item(&mut names, Space::Memory, i, default_name("mem", i));
    }
    for i in 0..all_tables.len() as u32 {
        name_item(&mut names, Space::Table, i, default_name("tbl", i));
    }
    for i in 0..datas.len() as u32 {
        name_item(&mut names, Space::Data, i, default_name("d", i));
    }
    for i in 0..elems.len() as u32 {
        name_item(&mut names, Space::Elem, i, default_name("e", i));
    }
    let name = |s: Space, i: u32| names[&(s, i)].clone();

    // The type section, now that types have names.
    let type_names: Vec<&'static str> = (0..n_types as u32)
        .map(|k| intern(&name(Space::Type, k)))
        .collect();
    let mut mt = ModTypes::default();
    mt.set_types(vec![], type_names.clone());
    let mut defs = Vec::new();
    for g in &rec_groups {
        let group = (defs.len() as u32, g.types().len() as u32);
        for st in g.types() {
            let what = format!("type {}", type_names[defs.len()]);
            let info = type_info(&mt, st, g.is_explicit_rec_group().then_some(group))
                .map_err(|e| format!("{what}: {e}"))?;
            defs.push(info);
        }
    }
    // Field names: from the name section, else f0, f1, ...
    mt.fields = defs
        .iter()
        .enumerate()
        .map(|(t, d)| match &d.comp {
            CompVal::Struct(fs) => {
                let given = field_names.get(&(t as u32));
                let mut namer = Namer::default();
                (0..fs.len() as u32)
                    .map(|k| {
                        let wanted = given
                            .and_then(|m| m.get(&k))
                            .cloned()
                            .unwrap_or_else(|| format!("f{k}"));
                        intern(&namer.fresh(&wanted))
                    })
                    .collect()
            }
            _ => vec![],
        })
        .collect();
    mt.set_types(defs, type_names);

    let mut funcs: Vec<FnSig> = Vec::new();
    for (i, t) in all_func_types.iter().enumerate() {
        let (p, r) = mt
            .func(*t)
            .ok_or("a function's type is not a function type")?;
        funcs.push(FnSig {
            name: name(Space::Func, i as u32),
            params: p.to_vec(),
            results: r.to_vec(),
        });
    }
    let mut gvals = Vec::new();
    for (i, g) in all_global_tys.iter().enumerate() {
        if g.shared {
            return Err("shared globals are not supported yet".into());
        }
        gvals.push((
            name(Space::Global, i as u32),
            Ty::from_val(val(&mt, g.content_type)?),
        ));
    }
    let ctx = Ctx {
        funcs,
        globals: gvals,
        mt: ModTypes {
            funcs: all_func_types.clone(),
            tags: all_tag_types.clone(),
            tables: all_tables
                .iter()
                .map(|t| mt.ref_of(t.element_type).unwrap_or(RefTy::FUNCREF))
                .collect(),
            mem64: all_mems.iter().map(|x| x.memory64).collect(),
            table64: all_tables.iter().map(|t| t.table64).collect(),
            ..mt.clone()
        },
        names: names.clone(),
        used_types: std::cell::Cell::new(false),
        block_types: Default::default(),
    };
    // Declared types used outside the type section mean the types must be written.
    if ctx.globals.iter().any(|g| concrete(g.1.val()))
        || ctx.mt.tables.iter().any(|t| concrete(Val::Ref(*t)))
    {
        ctx.used_types.set(true);
    }
    // Local names avoid every global name.
    let mut gnamer = Namer::default();
    for (n, _) in &ctx.globals {
        gnamer.used.insert(n.clone());
    }

    let ref_kind = |r: wasmparser::RefType| -> R<RefTy> {
        let t = ctx
            .mt
            .ref_of(r)
            .ok_or_else(|| format!("reference type {r:?} is not supported yet"))?;
        if concrete(Val::Ref(t)) {
            ctx.used_types.set(true);
        }
        Ok(t)
    };
    let table_item = |i: u32, t: &wasmparser::TableType, import: ImportFrom| -> R<Table> {
        if t.shared {
            return Err("shared tables are not supported yet".into());
        }
        Ok(Table {
            name: name(Space::Table, i),
            export: prefix_export(1, i),
            import,
            elem: ref_kind(t.element_type)?,
            min: t.initial,
            max: t.maximum,
            long: t.table64,
            init: None,
        })
    };
    let memory_item = |i: u32, m: &wasmparser::MemoryType, import: ImportFrom| -> R<Memory> {
        Ok(Memory {
            long: m.memory64,
            page_size_log2: m.page_size_log2,
            name: name(Space::Memory, i),
            export: prefix_export(0, i),
            import,
            min: m.initial,
            max: m.maximum,
            shared: m.shared,
        })
    };

    let tag_item = |i: u32, import: ImportFrom| -> R<Tag> {
        let (p, r) = ctx
            .mt
            .func(all_tag_types[i as usize])
            .ok_or("a tag's type is not a function type")?;
        if !r.is_empty() {
            return Err("a tag's type has results".into());
        }
        if p.iter().any(|v| concrete(*v)) {
            ctx.used_types.set(true);
        }
        Ok(Tag {
            name: name(Space::Tag, i),
            export: if import.is_some() {
                None
            } else {
                prefix_export(3, i)
            },
            import,
            ty: None,
            params: p.iter().map(|v| Ty::from_val(*v)).collect(),
        })
    };

    let mut type_items = Vec::new();
    let mut items = Vec::new();
    let no_names = HashMap::new();
    let (mut fi, mut ti, mut mi, mut gi, mut xi) = (0u32, 0u32, 0u32, 0u32, 0u32);
    for (module, field, ty) in &imports {
        let from = Some((module.clone(), field.clone()));
        match ty {
            TypeRef::Func(_) => {
                let sig = &ctx.funcs[fi as usize];
                let lnames = local_names.get(&fi).unwrap_or(&no_names);
                let mut vnamer = gnamer.clone();
                let params = sig
                    .params
                    .iter()
                    .enumerate()
                    .map(|(k, v)| Param {
                        ty: Ty::from_val(*v),
                        name: vnamer.fresh(lnames.get(&(k as u32)).map_or(&format!("p{k}"), |s| s)),
                    })
                    .collect();
                items.push(Item::Import(Import {
                    module: module.clone(),
                    field: field.clone(),
                    name: sig.name.clone(),
                    ty: None,
                    params,
                    results: sig.results.iter().map(|v| Ty::from_val(*v)).collect(),
                }));
                fi += 1;
            }
            TypeRef::Table(t) => {
                items.push(Item::Table(table_item(ti, t, from)?));
                ti += 1;
            }
            TypeRef::Memory(m) => {
                items.push(Item::Memory(memory_item(mi, m, from)?));
                mi += 1;
            }
            TypeRef::Global(g) => {
                let (n, t) = ctx.globals[gi as usize].clone();
                items.push(Item::Global(Global {
                    export: None,
                    import: from,
                    mutable: g.mutable,
                    ty: t,
                    name: n,
                    init: None,
                }));
                gi += 1;
            }
            TypeRef::Tag(_) => {
                items.push(Item::Tag(tag_item(xi, from)?));
                xi += 1;
            }
            _ => unreachable!(),
        }
    }
    for m in &memories {
        items.push(Item::Memory(memory_item(mi, m, None)?));
        mi += 1;
    }
    for (k, t) in tables.iter().enumerate() {
        let mut item = table_item(ti, t, None)?;
        if let Some(init) = &table_inits[k] {
            let what = format!("table {}", item.name);
            item.init = Some(const_expr(&ctx, init, Ty::Ref(item.elem), &what)?);
        }
        items.push(Item::Table(item));
        ti += 1;
    }
    for (_, init) in &globals {
        let (n, t) = ctx.globals[gi as usize].clone();
        let g = all_global_tys[gi as usize];
        let init = const_expr(&ctx, init, t, &format!("global {n}"))?;
        items.push(Item::Global(Global {
            export: prefix_export(2, gi),
            import: None,
            mutable: g.mutable,
            ty: t,
            name: n,
            init: Some(init),
        }));
        gi += 1;
    }
    for _ in &tags {
        items.push(Item::Tag(tag_item(xi, None)?));
        xi += 1;
    }
    if !prefix_exports {
        for (n, k, i) in &exports {
            let (kind, space) = match k {
                ExternalKind::Func => (ExportKind::Func, Space::Func),
                ExternalKind::Table => (ExportKind::Table, Space::Table),
                ExternalKind::Memory => (ExportKind::Memory, Space::Memory),
                ExternalKind::Global => (ExportKind::Global, Space::Global),
                ExternalKind::Tag => (ExportKind::Tag, Space::Tag),
                other => return Err(format!("{other:?} exports are not supported yet")),
            };
            items.push(Item::Export(Export {
                name: n.clone(),
                kind,
                target: name(space, *i),
            }));
        }
    }
    let n_imp = imp_funcs.len();
    if let Some(hints) = reading {
        for (export, kind, idx) in &exports {
            if *kind == ExternalKind::Func
                && let Some(args) = hints.get(export)
                && args.len() == ctx.funcs[*idx as usize].params.len()
            {
                let locals = local_names.entry(*idx).or_default();
                for (i, arg) in args.iter().enumerate() {
                    if let Some(name) = arg {
                        locals.entry(i as u32).or_insert_with(|| name.clone());
                    }
                }
            }
        }
    }
    let mut func_items = Vec::new();
    for (k, body) in bodies.iter().enumerate() {
        let idx = (n_imp + k) as u32;
        let lnames = local_names.get(&idx).unwrap_or(&no_names);
        let f = decompile_func(&ctx, idx, body, lnames, gnamer.clone(), reading.is_some())?;
        func_items.push(Func {
            export: prefix_export(4, idx),
            ..f
        });
    }
    let mut elem_items = Vec::new();
    for (k, el) in elems.iter().enumerate() {
        let what = format!("elem {}", name(Space::Elem, k as u32));
        let mode = match &el.kind {
            wasmparser::ElementKind::Passive => ElemMode::Passive,
            wasmparser::ElementKind::Declared => ElemMode::Declared,
            wasmparser::ElementKind::Active {
                table_index,
                offset_expr,
            } => {
                let t64 = ctx.mt.table64[table_index.unwrap_or(0) as usize];
                let off = const_expr(
                    &ctx,
                    offset_expr,
                    if t64 { Ty::Long } else { Ty::Int },
                    &what,
                )?;
                ElemMode::Active {
                    table: name(Space::Table, table_index.unwrap_or(0)),
                    explicit: table_index.is_some(),
                    offset: off,
                }
            }
        };
        let items_ = match &el.items {
            wasmparser::ElementItems::Functions(r) => {
                let mut fs = Vec::new();
                for f in r.clone() {
                    fs.push(name(Space::Func, f.map_err(e)?));
                }
                ElemItems::Funcs(fs)
            }
            wasmparser::ElementItems::Expressions(rt, r) => {
                let rt = ref_kind(*rt)?;
                let mut es = Vec::new();
                for x in r.clone() {
                    es.push(const_expr(
                        &ctx,
                        &x.map_err(e)?,
                        Ty::Ref(rt),
                        "element entry",
                    )?);
                }
                ElemItems::Exprs(rt, es)
            }
        };
        elem_items.push(Item::Elem(Elem {
            name: name(Space::Elem, k as u32),
            mode,
            items: items_,
        }));
    }
    let mut data_items = Vec::new();
    for (k, d) in datas.iter().enumerate() {
        let dname = name(Space::Data, k as u32);
        let active = match &d.kind {
            wasmparser::DataKind::Passive => None,
            wasmparser::DataKind::Active {
                memory_index,
                offset_expr,
            } => {
                let at = if ctx.mt.mem64[*memory_index as usize] {
                    Ty::Long
                } else {
                    Ty::Int
                };
                let off = const_expr(&ctx, offset_expr, at, &format!("data {dname}"))?;
                Some((name(Space::Memory, *memory_index), off))
            }
        };
        data_items.push(Item::Data(Data {
            name: dname,
            active,
            bytes: d.data.to_vec(),
        }));
    }

    // Type declarations, when instructions name types or the type section is
    // not the one the compiler would write from the functions alone.
    let defs = &ctx.mt.defs;
    let block_types = ctx.block_types.borrow().clone();
    // A block uses a function type by itself only for params or several results.
    let block_needs = |t: u32| {
        ctx.mt
            .func(t)
            .is_some_and(|(p, r)| !p.is_empty() || r.len() > 1)
    };
    let mut default_types: Vec<(&[Val], &[Val])> = Vec::new();
    for t in all_func_types
        .iter()
        .chain(&all_tag_types)
        .chain(block_types.iter().filter(|t| block_needs(**t)))
    {
        let sig = ctx.mt.func(*t).unwrap();
        if !default_types.contains(&sig) {
            default_types.push(sig);
        }
    }
    let declare = ctx.used_types.get()
        || block_types.iter().any(|t| !block_needs(*t))
        || default_types.len() != defs.len()
        || defs
            .iter()
            .zip(&default_types)
            .any(|(d, t)| d.plain_func() != Some(*t))
        || defs.iter().any(|d| match &d.comp {
            CompVal::Func(p, r) => p.iter().chain(r).any(|v| concrete(*v)),
            _ => true,
        });
    let declare = declare || rec_groups.iter().any(|g| g.types().len() == 0);
    if declare {
        let mut k = 0usize;
        for g in &rec_groups {
            let len = g.types().len();
            let tds: Vec<TypeDef> = (k..k + len).map(|t| type_def(&ctx, t as u32)).collect();
            if g.is_explicit_rec_group() {
                type_items.push(Item::Rec(tds));
            } else {
                type_items.extend(tds.into_iter().map(Item::Type));
            }
            k += len;
        }
        // A function names its type unless it is the first plain function type
        // with its signature, the one the compiler would pick.
        let named = |t: u32| {
            let d = &defs[t as usize];
            let first = d
                .plain_func()
                .and_then(|sig| defs.iter().position(|x| x.plain_func() == Some(sig)));
            first != Some(t as usize)
        };
        let mut fk = 0usize;
        for it in items.iter_mut() {
            if let Item::Import(i) = it {
                let t = all_func_types[fk];
                if named(t) {
                    i.ty = Some(name(Space::Type, t));
                }
                fk += 1;
            }
        }
        for (k, f) in func_items.iter_mut().enumerate() {
            let t = all_func_types[n_imp + k];
            if named(t) {
                f.ty = Some(name(Space::Type, t));
            }
        }
        // Tags come in index order: imports, then the tag section.
        let mut k = 0;
        for it in items.iter_mut() {
            if let Item::Tag(x) = it {
                let t = all_tag_types[k];
                k += 1;
                if named(t) {
                    x.ty = Some(name(Space::Type, t));
                }
            }
        }
    }
    // Blocks name their type only when the compiler would not pick it.
    let keep = |n: &str| {
        declare
            && ctx.mt.type_index(n).is_some_and(|t| {
                !block_needs(t) || {
                    let d = &defs[t as usize];
                    d.plain_func()
                        .and_then(|sig| defs.iter().position(|x| x.plain_func() == Some(sig)))
                        != Some(t as usize)
                }
            })
    };
    for f in func_items.iter_mut() {
        visit_exprs(&mut f.body, &mut |e| {
            if let Expr::Block { ty, .. } | Expr::Loop { ty, .. } | Expr::If { ty, .. } = e
                && ty.as_deref().is_some_and(|n| !keep(n))
            {
                *ty = None;
            }
        });
    }

    let mut out = type_items;
    out.extend(items);
    out.extend(func_items.into_iter().map(Item::Func));
    out.extend(elem_items);
    out.extend(data_items);
    if data_count {
        out.push(Item::DataCount);
    }
    if let Some(s) = start {
        out.push(Item::Start(name(Space::Func, s)));
    }
    if let Some(n) = module_name {
        out.insert(0, Item::ModuleName(n));
    }
    if let Some(k) = names_at
        && k > 0
    {
        customs.insert(k, Item::NamesHere);
    }
    out.extend(customs);
    Ok(Module { items: out })
}

/// A constant expression (a global's value, a segment offset) as source.
fn const_expr(ctx: &Ctx, e: &wasmparser::ConstExpr, ty: Ty, what: &str) -> R<Expr> {
    let mut d = FnDec {
        ctx,
        fname: what.to_string(),
        vars: vec![],
        result: vec![ty],
        frames: vec![DFrame::new(DK::Func, String::new(), vec![ty])],
        labels: 0,
        done: None,
        skip_depth: 0,
        skipped: 0,
        namer: Namer::default(),
        temps: HashSet::new(),
    };
    let mut r = e.get_operators_reader();
    while !r.eof() {
        let op = r.read().map_err(|e| format!("{what}: {e}"))?;
        d.op(op)?;
    }
    let body = d.done.ok_or_else(|| format!("{what}: missing end"))?;
    match (body.stmts.is_empty(), body.tail) {
        (true, Some(t)) => Ok(*t),
        _ => Err(format!(
            "{what}: this constant expression is not supported yet"
        )),
    }
}

fn val(mt: &ModTypes, v: ValType) -> R<Val> {
    mt.val_of(v)
        .ok_or_else(|| format!("value type {v:?} is not supported yet"))
}

/// True for a reference to a declared type.
fn concrete(v: Val) -> bool {
    matches!(
        v,
        Val::Ref(RefTy {
            heap: Heap::Type(_),
            ..
        })
    )
}

/// One entry of the type section, by wasm type.
fn type_info(mt: &ModTypes, st: &wasmparser::SubType, rec: Option<(u32, u32)>) -> R<TypeInfo> {
    use wasmparser::{CompositeInnerType as C, StorageType as S};
    let c = &st.composite_type;
    if c.shared {
        return Err("shared types are not supported yet".into());
    }
    if c.descriptor_idx.is_some() || c.describes_idx.is_some() {
        return Err("custom descriptors are not supported yet".into());
    }
    let field = |f: &wasmparser::FieldType| -> R<FieldVal> {
        Ok(FieldVal {
            mutable: f.mutable,
            st: match f.element_type {
                S::I8 => StorageVal::I8,
                S::I16 => StorageVal::I16,
                S::Val(v) => StorageVal::Val(val(mt, v)?),
            },
        })
    };
    let comp = match &c.inner {
        C::Func(f) => CompVal::Func(
            f.params().iter().map(|v| val(mt, *v)).collect::<R<_>>()?,
            f.results().iter().map(|v| val(mt, *v)).collect::<R<_>>()?,
        ),
        C::Struct(s) => CompVal::Struct(s.fields.iter().map(field).collect::<R<_>>()?),
        C::Array(a) => CompVal::Array(field(&a.0)?),
        C::Cont(_) => return Err("continuation types are not supported yet".into()),
    };
    let sup = match st.supertype_idxs.as_slice() {
        [] => None,
        [i] => Some(
            i.as_module_index()
                .ok_or("a supertype must be a module type")?,
        ),
        _ => return Err("more than one supertype is not supported".into()),
    };
    Ok(TypeInfo {
        comp,
        sup,
        fin: st.is_final,
        rec,
    })
}

/// A type section entry as source, with its fields named.
fn type_def(ctx: &Ctx, t: u32) -> TypeDef {
    let d = &ctx.mt.defs[t as usize];
    let fty = |f: &FieldVal| FieldTy {
        mutable: f.mutable,
        ty: match f.st {
            StorageVal::I8 => Storage::Byte,
            StorageVal::I16 => Storage::Short,
            StorageVal::Val(v) => Storage::Val(Ty::from_val(v)),
        },
    };
    let comp = match &d.comp {
        CompVal::Func(p, r) => Comp::Func {
            params: p.iter().map(|v| Ty::from_val(*v)).collect(),
            results: r.iter().map(|v| Ty::from_val(*v)).collect(),
        },
        CompVal::Struct(fs) => Comp::Struct(
            fs.iter()
                .zip(&ctx.mt.fields[t as usize])
                .map(|(f, n)| Field {
                    name: n.to_string(),
                    ty: fty(f),
                })
                .collect(),
        ),
        CompVal::Array(f) => Comp::Array(fty(f)),
    };
    TypeDef {
        name: ctx.mt.names[t as usize].to_string(),
        open: !d.fin,
        sup: d.sup.map(|s| ctx.mt.names[s as usize].to_string()),
        comp,
    }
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
    results: Vec<Val>,
}

struct Ctx {
    funcs: Vec<FnSig>,
    globals: Vec<(String, Ty)>,
    mt: instr::ModTypes,
    /// The source name of every module item.
    names: HashMap<(Space, u32), String>,
    /// Set when an instruction names a type, so the types must be declared.
    used_types: std::cell::Cell<bool>,
    /// The function type of every block written with one, in instruction order.
    block_types: std::cell::RefCell<Vec<u32>>,
}

impl Ctx {
    fn name_of(&self, s: Space, i: u32) -> Option<String> {
        if s == Space::Type {
            self.used_types.set(true);
        }
        self.names.get(&(s, i)).cloned()
    }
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
    /// What the block gives, and what a branch to it (not a loop) carries.
    ty: Vec<Ty>,
    /// What a block starts with on its stack, and a branch to a loop carries.
    params: Vec<Ty>,
    inits: Vec<BlockParam>,
    /// The function type the block is written with, if any.
    type_name: Option<String>,
    /// Written with a function type.
    typed: bool,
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
    /// A try_table's clauses.
    catches: Option<Vec<Catch>>,
}

impl DFrame {
    fn new(kind: DK, label: String, ty: Vec<Ty>) -> Self {
        DFrame {
            kind,
            label,
            ty,
            params: vec![],
            inits: vec![],
            type_name: None,
            typed: false,
            stmts: vec![],
            stack: vec![],
            dead: false,
            cond: None,
            then: None,
            then_ty: None,
            tail_ty: None,
            catches: None,
        }
    }
}

struct FnDec<'a> {
    ctx: &'a Ctx,
    fname: String,
    vars: Vec<(String, Ty)>,
    result: Vec<Ty>,
    frames: Vec<DFrame>,
    labels: u32,
    done: Option<Block>,
    /// While skipping code that can never run: blocks opened inside it, and
    /// how many instructions were skipped.
    skip_depth: u32,
    skipped: u32,
    /// Names for `let` values, and which names are `let` values.
    namer: Namer,
    temps: HashSet<String>,
}

fn decompile_func(
    ctx: &Ctx,
    idx: u32,
    body: &FunctionBody,
    names: &HashMap<u32, String>,
    mut namer: Namer,
    readable: bool,
) -> R<Func> {
    let sig = &ctx.funcs[idx as usize];
    let fname = sig.name.clone();
    let wrap = |e: wasmparser::BinaryReaderError| format!("in fn {fname}: {e}");

    let mut local_tys = Vec::new();
    for l in body.get_locals_reader().map_err(wrap)? {
        let (n, t) = l.map_err(wrap)?;
        let v = val(&ctx.mt, t).map_err(|e| format!("in fn {fname}: {e}"))?;
        if concrete(v) {
            ctx.used_types.set(true);
        }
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

    let results: Vec<Ty> = sig.results.iter().map(|v| Ty::from_val(*v)).collect();
    let mut d = FnDec {
        ctx,
        fname: fname.clone(),
        vars,
        result: results.clone(),
        frames: vec![DFrame::new(DK::Func, String::new(), results.clone())],
        labels: 0,
        done: None,
        skip_depth: 0,
        skipped: 0,
        namer,
        temps: HashSet::new(),
    };
    let mut reader = body.get_operators_reader().map_err(wrap)?;
    while !reader.eof() {
        let (op, at) = reader.read_with_offset().map_err(wrap)?;
        d.op(op).map_err(|e| format!("{e} (at offset {at:#x})"))?;
    }
    let mut body = d
        .done
        .ok_or_else(|| format!("in fn {fname}: missing end"))?;

    // Each local is declared where it is first used.
    crate::place::place_locals(&mut body, locals);
    let mut func = Func {
        export: None,
        name: fname,
        ty: None,
        params,
        results,
        locals: vec![],
        body,
    };
    if readable {
        crate::reading::recover(&mut func, &mut d.namer.used, names);
    }
    Ok(func)
}

/// Several values as `(a, b)`. When they are exactly what the last statement's
/// `let a, b = e;` named, in order, that is just `e`.
fn several(stmts: &mut Vec<Stmt>, vs: Vec<(Expr, Ty)>, want: &[Ty]) -> Expr {
    if let Some(Stmt::Let(names, _)) = stmts.last()
        && names.len() == vs.len()
        && vs
            .iter()
            .zip(names)
            .zip(want)
            .all(|(((e, t), n), w)| matches!(e, Expr::Var(v) if v == n) && t == w)
        && let Some(Stmt::Let(_, e)) = stmts.pop()
    {
        return e;
    }
    Expr::Tuple(
        vs.into_iter()
            .zip(want)
            .map(|((e, t), w)| fit(e, t, *w))
            .collect(),
    )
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

    /// Adds a statement. Values still waiting on the stack ran before it in
    /// wasm, so each becomes a `let`: it stays on the stack, named, in order.
    fn stmt(&mut self, s: Stmt) -> R<()> {
        let stack = std::mem::take(&mut self.top().stack);
        let mut kept = Vec::with_capacity(stack.len());
        for (e, t) in stack {
            if matches!(&e, Expr::Var(n) if self.temps.contains(n)) {
                kept.push((e, t));
                continue;
            }
            let name = self.namer.fresh(&format!("s{}", self.temps.len()));
            self.temps.insert(name.clone());
            self.top().stmts.push(Stmt::Let(vec![name.clone()], e));
            kept.push((Expr::Var(name), t));
        }
        self.top().stack = kept;
        self.top().stmts.push(s);
        Ok(())
    }

    fn produce(&mut self, e: Expr, ty: Option<Ty>) -> R<()> {
        self.produce_n(e, ty.into_iter().collect())
    }

    /// Adds an expression's values: none makes a statement, one waits on the
    /// stack, and several are named by a `let` and wait there by name.
    fn produce_n(&mut self, e: Expr, tys: Vec<Ty>) -> R<()> {
        match tys.as_slice() {
            [] => self.stmt(Stmt::Expr(e)),
            [t] => {
                self.push(e, *t);
                Ok(())
            }
            _ => {
                let names: Vec<String> = tys
                    .iter()
                    .map(|_| {
                        let n = self.namer.fresh(&format!("s{}", self.temps.len()));
                        self.temps.insert(n.clone());
                        n
                    })
                    .collect();
                self.stmt(Stmt::Let(names.clone(), e))?;
                for (n, t) in names.into_iter().zip(tys) {
                    self.push(Expr::Var(n), t);
                }
                Ok(())
            }
        }
    }

    /// Takes the values a branch or return carries: none, one, or several as `(a, b)`.
    fn take_values(&mut self, want: &[Ty]) -> R<Option<Expr>> {
        Ok(match want {
            [] => None,
            [w] => {
                let (e, t) = self.pop()?;
                Some(fit(e, t, *w))
            }
            ws => {
                let vs = self.pop_n(ws.len())?;
                Some(several(&mut self.top().stmts, vs, ws))
            }
        })
    }

    /// A block's params and results, and its function type when it has one.
    fn block_sig(&self, bt: WBlockType) -> R<(Vec<Ty>, Vec<Ty>, Option<u32>)> {
        let WBlockType::FuncType(t) = bt else {
            return Ok((vec![], self.block_ty(bt)?, None));
        };
        let (p, r) = self.ctx.mt.func(t).ok_or_else(|| {
            format!(
                "in fn {}: a block's type is not a function type",
                self.fname
            )
        })?;
        let conv = |vs: &[Val]| -> R<Vec<Ty>> {
            vs.iter()
                .map(|v| {
                    if concrete(*v) {
                        self.ctx.used_types.set(true);
                    }
                    Ok(Ty::from_val(*v))
                })
                .collect()
        };
        Ok((conv(p)?, conv(r)?, Some(t)))
    }

    /// Starts a block, loop or if. Its params come off the stack (below an if's
    /// condition) as `int s0 = ...`, and wait on the new block's stack by name.
    fn open(&mut self, kind: DK, blockty: WBlockType) -> R<()> {
        let (params, results, index) = self.block_sig(blockty)?;
        let c = if kind == DK::If {
            let (c, t) = self.pop()?;
            Some(cond(c, t))
        } else {
            None
        };
        let label = if kind == DK::If {
            String::new()
        } else {
            self.new_label()
        };
        let vs = self.pop_n(params.len())?;
        let mut f = DFrame::new(kind, label, results);
        f.cond = c;
        if let Some(t) = index {
            self.ctx.block_types.borrow_mut().push(t);
            f.type_name = self.ctx.names.get(&(Space::Type, t)).cloned();
            f.typed = true;
        }
        let mut names = vec![];
        for ((e, t), p) in vs.into_iter().zip(&params) {
            let name = self.namer.fresh(&format!("s{}", self.temps.len()));
            self.temps.insert(name.clone());
            f.inits.push(BlockParam {
                ty: *p,
                name: name.clone(),
                init: fit(e, t, *p),
            });
            names.push((name, *p));
        }
        f.params = params;
        self.frames.push(f);
        for (n, t) in names {
            self.push(Expr::Var(n), t);
        }
        Ok(())
    }

    fn block_ty(&self, bt: WBlockType) -> R<Vec<Ty>> {
        match bt {
            WBlockType::Empty => Ok(vec![]),
            WBlockType::Type(v) => {
                let v = val(&self.ctx.mt, v).or_else(|e| self.err(e))?;
                if concrete(v) {
                    self.ctx.used_types.set(true);
                }
                Ok(vec![Ty::from_val(v)])
            }
            WBlockType::FuncType(_) => self.err("blocks with parameters are not supported yet"),
        }
    }

    fn new_label(&mut self) -> String {
        let l = format!("L{}", self.labels);
        self.labels += 1;
        l
    }

    fn ref_ty(&self, r: wasmparser::RefType) -> R<RefTy> {
        let t = self
            .ctx
            .mt
            .ref_of(r)
            .ok_or_else(|| format!("reference type {r:?} is not supported yet"))?;
        if concrete(Val::Ref(t)) {
            self.ctx.used_types.set(true);
        }
        Ok(t)
    }

    /// br_on_null and friends. Values the label takes besides the reference
    /// sit below it and travel with it: `br_on_null 'L (a, r)`.
    fn br_on(&mut self, on: BrOn, depth: u32) -> R<()> {
        let (label, lty) = self.target(depth)?;
        let (e, t) = self.pop()?;
        let Ty::Ref(v) = t else {
            return self.err(format!("{} on a value that is not a reference", on.word()));
        };
        let n_extra = lty.len().saturating_sub(usize::from(on.carries_ref()));
        let extra = self.pop_n(n_extra)?;
        let value = if extra.is_empty() {
            e
        } else {
            let mut es: Vec<Expr> = extra
                .into_iter()
                .zip(&lty)
                .map(|((x, xt), w)| fit(x, xt, *w))
                .collect();
            es.push(e);
            Expr::Tuple(es)
        };
        let e = Expr::BrOn {
            on,
            label,
            value: Box::new(value),
        };
        let mut gives = lty[..n_extra].to_vec();
        gives.extend(on.falls(v).map(Ty::Ref));
        self.produce_n(e, gives)
    }

    fn target(&mut self, depth: u32) -> R<(String, Vec<Ty>)> {
        let i = self.frames.len() - 1 - depth as usize;
        if matches!(self.frames[i].kind, DK::If | DK::Else) && self.frames[i].label.is_empty() {
            self.frames[i].label = self.new_label();
        }
        let f = &self.frames[i];
        match f.kind {
            DK::Block | DK::If | DK::Else => Ok((f.label.clone(), f.ty.clone())),
            DK::Loop => Ok((f.label.clone(), f.params.clone())),
            DK::Func => Ok((FN_LABEL.to_string(), f.ty.clone())),
        }
    }

    fn finish(&self, f: &mut DFrame) -> R<Block> {
        let stmts = std::mem::take(&mut f.stmts);
        // After a jump, `let` values left on the stack are simply never used.
        if f.dead {
            f.stack.clear();
        }
        let tail = match f.ty.as_slice() {
            [want] if f.stack.len() == 1 => {
                let (e, t) = f.stack.pop().unwrap();
                f.tail_ty = Some(t);
                Some(Box::new(fit(e, t, *want)))
            }
            ws if ws.len() > 1 && f.stack.len() == ws.len() => {
                let vs = std::mem::take(&mut f.stack);
                let mut stmts = stmts;
                let tail = several(&mut stmts, vs, ws);
                f.dead = false;
                return Ok(Block {
                    stmts,
                    tail: Some(Box::new(tail)),
                });
            }
            [] if f.stack.is_empty() => None,
            _ if f.stack.is_empty() && f.dead => None,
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
            | Operator::Try { .. }
            | Operator::TryTable { .. } => self.skip_depth += 1,
            // Like else, a legacy catch starts new code that can run.
            Operator::End
            | Operator::Else
            | Operator::Delegate { .. }
            | Operator::Catch { .. }
            | Operator::CatchAll
                if self.skip_depth == 0 =>
            {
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
            Operator::Block { blockty } => self.open(DK::Block, blockty)?,
            Operator::TryTable { try_table } => {
                // Clause labels count from outside the try_table.
                let mut cs = vec![];
                for c in try_table.catches {
                    let (tag, with_ref, label) = match c {
                        wasmparser::Catch::One { tag, label } => (Some(tag), false, label),
                        wasmparser::Catch::OneRef { tag, label } => (Some(tag), true, label),
                        wasmparser::Catch::All { label } => (None, false, label),
                        wasmparser::Catch::AllRef { label } => (None, true, label),
                    };
                    cs.push(Catch {
                        tag: tag.map(|t| self.ctx.names[&(Space::Tag, t)].clone()),
                        with_ref,
                        label: self.target(label)?.0,
                    });
                }
                self.open(DK::Block, try_table.ty)?;
                self.top().catches = Some(cs);
            }
            Operator::Loop { blockty } => self.open(DK::Loop, blockty)?,
            Operator::If { blockty } => self.open(DK::If, blockty)?,
            Operator::Else => {
                let mut f = self.frames.pop().unwrap();
                let then = self.finish(&mut f)?;
                f.then = Some(then);
                f.then_ty = f.tail_ty.take();
                f.kind = DK::Else;
                // The else branch starts with the params again.
                let ps: Vec<(String, Ty)> =
                    f.inits.iter().map(|p| (p.name.clone(), p.ty)).collect();
                self.frames.push(f);
                for (n, t) in ps {
                    self.push(Expr::Var(n), t);
                }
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
                        if f.ty.is_empty()
                            && f.inits.is_empty()
                            && f.catches.is_none()
                            && let Some(w) = try_while(&f.label, &body)
                        {
                            return self.stmt(w);
                        }
                        Expr::Block {
                            label: f.label,
                            params: f.inits,
                            results: f.ty.clone(),
                            ty: f.type_name,
                            catches: f.catches,
                            body,
                        }
                    }
                    DK::Loop => Expr::Loop {
                        label: f.label,
                        params: f.inits,
                        results: f.ty.clone(),
                        ty: f.type_name,
                        body,
                    },
                    DK::If | DK::Else => {
                        let cond = Box::new(f.cond.take().unwrap());
                        let (then, els) = match f.then.take() {
                            Some(then) => (then, Some(body)),
                            None => (body, None),
                        };
                        // The type comes from the branches unless it is written: for a
                        // function type, or when neither branch ends in a value.
                        let typed = f.typed
                            || (!f.ty.is_empty()
                                && then.tail.is_none()
                                && els.as_ref().is_none_or(|b| b.tail.is_none()));
                        let label = Some(f.label).filter(|l| !l.is_empty());
                        if label.is_none()
                            && !typed
                            && let Some(e) =
                                logical(&cond, &then, els.as_ref(), f.then_ty, f.tail_ty)
                        {
                            return self.produce(e, Some(Ty::Bool));
                        }
                        Expr::If {
                            label,
                            params: f.inits,
                            cond,
                            results: typed.then(|| f.ty.clone()),
                            ty: f.type_name,
                            then,
                            els,
                        }
                    }
                };
                self.produce_n(expr, f.ty)?;
            }
            Operator::Br { relative_depth } => {
                let (l, ty) = self.target(relative_depth)?;
                let v = self.take_values(&ty)?;
                self.stmt(Stmt::Br(l, v))?;
                self.top().dead = true;
            }
            Operator::BrIf { relative_depth } => {
                let (l, ty) = self.target(relative_depth)?;
                let (c, t) = self.pop()?;
                if ty.len() > 1 {
                    let v = self.take_values(&ty)?.expect("several values");
                    let e = Expr::BrIf {
                        label: l,
                        value: Box::new(v),
                        cond: Box::new(cond(c, t)),
                    };
                    return self.produce_n(e, ty);
                }
                match ty.first().copied() {
                    // The value stays on the stack when the branch is not taken.
                    Some(want) => {
                        let (v, vt) = self.pop()?;
                        let e = Expr::BrIf {
                            label: l,
                            value: Box::new(fit(v, vt, want)),
                            cond: Box::new(cond(c, t)),
                        };
                        self.push(e, want);
                    }
                    None => self.stmt(Stmt::BrIf(l, cond(c, t)))?,
                }
            }
            Operator::BrOnNull { relative_depth } => self.br_on(BrOn::Null, relative_depth)?,
            Operator::BrOnNonNull { relative_depth } => {
                self.br_on(BrOn::NonNull, relative_depth)?
            }
            Operator::BrOnCast {
                relative_depth,
                from_ref_type,
                to_ref_type,
            } => {
                let on = BrOn::Cast(self.ref_ty(from_ref_type)?, self.ref_ty(to_ref_type)?);
                self.br_on(on, relative_depth)?
            }
            Operator::BrOnCastFail {
                relative_depth,
                from_ref_type,
                to_ref_type,
            } => {
                let on = BrOn::CastFail(self.ref_ty(from_ref_type)?, self.ref_ty(to_ref_type)?);
                self.br_on(on, relative_depth)?
            }
            Operator::BrTable { targets } => {
                let mut ls = Vec::new();
                for t in targets.targets() {
                    let t = t.map_err(|e| e.to_string())?;
                    ls.push(self.target(t)?);
                }
                let (def, dty) = self.target(targets.default())?;
                if ls.iter().any(|(_, t)| *t != dty) {
                    return self.err(
                        "br_table targets that take different value types are not supported yet",
                    );
                }
                let (idx, t) = self.pop()?;
                let v = self.take_values(&dty)?;
                self.stmt(Stmt::BrTable(
                    ls.into_iter().map(|x| x.0).collect(),
                    def,
                    v,
                    to_int(idx, t),
                ))?;
                self.top().dead = true;
            }
            Operator::Return => {
                let want = self.result.clone();
                let v = self.take_values(&want)?;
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
            Operator::RefAsNonNull => {
                let (e, t) = self.pop()?;
                let Ty::Ref(r) = t else {
                    return self.err("ref.as_non_null on a value that is not a reference");
                };
                let e = Expr::Op {
                    name: "ref.as_non_null".into(),
                    imms: vec![],
                    keys: vec![],
                    args: vec![e],
                };
                self.push(
                    e,
                    Ty::Ref(RefTy {
                        nullable: false,
                        ..r
                    }),
                );
            }
            Operator::TypedSelect { ty } => {
                let t = Ty::from_val(val(&self.ctx.mt, ty).or_else(|e| self.err(e))?);
                let mut v = self.pop_n(3)?;
                let (c, ct) = v.pop().unwrap();
                let (b, _) = v.pop().unwrap();
                let (a, _) = v.pop().unwrap();
                let e = Expr::Op {
                    name: "select".into(),
                    imms: vec![Imm::Word(t.name().into())],
                    keys: vec![],
                    args: vec![a, b, cond(c, ct)],
                };
                self.push(e, t);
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
                let (name, ps, res) = (
                    f.name.clone(),
                    f.params.clone(),
                    f.results.iter().map(|v| Ty::from_val(*v)).collect(),
                );
                let args = self.pop_n(ps.len())?;
                let args = args
                    .into_iter()
                    .zip(ps)
                    .map(|((e, t), p)| fit(e, t, Ty::from_val(p)))
                    .collect();
                self.produce_n(Expr::Call(name, args), res)?;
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
                } else if let Some(sig) = instr::sig(other, &self.ctx.mt) {
                    let name_of = |s: instr::Space, i: u32| self.ctx.name_of(s, i);
                    let Some((name, imms, keys)) = instr::describe(other, &name_of, &self.ctx.mt)
                    else {
                        return self.err(format!("instruction {other:?} is not supported yet"));
                    };
                    let args = self.pop_n(sig.params.len())?;
                    let scalar =
                        matches!(name.split('.').next(), Some("i32" | "i64" | "f32" | "f64"));
                    let mem = instr::row(name).is_some_and(|r| r.mem);
                    if imms.is_empty()
                        && keys.is_empty()
                        && scalar
                        && sig.results.len() == 1
                        && !mem
                    {
                        let (e, t) = simple_expr(name, sig.results[0], args);
                        self.push(e, t);
                    } else {
                        let args = args.into_iter().map(|(e, t)| to_int(e, t)).collect();
                        let ty = sig
                            .results
                            .iter()
                            .map(|v| {
                                if instr::returns_bool(name) {
                                    Ty::Bool
                                } else {
                                    Ty::from_val(*v)
                                }
                            })
                            .collect();
                        self.produce_n(
                            Expr::Op {
                                name: name.into(),
                                imms,
                                keys,
                                args,
                            },
                            ty,
                        )?;
                        if sig.ends {
                            self.top().dead = true;
                        }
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
        params,
        results,
        ty: None,
        body: lb,
    }) = &body.stmts[0]
    else {
        return None;
    };
    if lb.tail.is_some() || lb.stmts.len() < 2 || !params.is_empty() || !results.is_empty() {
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
        Stmt::BrTable(ts, d, ..) => d == l1 || d == l2 || ts.iter().any(|t| t == l1 || t == l2),
        // Branches written as expressions, such as `br_on_null 'L x`.
        other => {
            let mut found = false;
            let mut probe = Block {
                stmts: vec![other.clone()],
                tail: None,
            };
            visit_exprs(&mut probe, &mut |e| {
                if let Expr::BrIf { label, .. } | Expr::BrOn { label, .. } = e {
                    found |= label == l1 || label == l2;
                }
                if let Expr::Block {
                    catches: Some(cs), ..
                } = e
                {
                    found |= cs.iter().any(|c| c.label == *l1 || c.label == *l2);
                }
            });
            found
        }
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
            Stmt::Expr(e)
            | Stmt::Assign(_, e)
            | Stmt::Local(Local { init: Some(e), .. })
            | Stmt::Let(_, e)
            | Stmt::BrIf(_, e)
            | Stmt::BrTable(_, _, None, e) => visit_expr(e, f),
            Stmt::Return(Some(e)) | Stmt::Br(_, Some(e)) => visit_expr(e, f),
            Stmt::BrTable(_, _, Some(v), e) => visit_expr(v, f) && visit_expr(e, f),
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

/// Calls `f` on every expression in `b`, nested ones included.
fn visit_exprs(b: &mut Block, f: &mut dyn FnMut(&mut Expr)) {
    fn block(b: &mut Block, f: &mut dyn FnMut(&mut Expr)) {
        for s in &mut b.stmts {
            if let Stmt::While { body, .. } = s {
                block(body, f);
            }
            stmt_exprs(s, &mut |x| expr(x, f));
        }
        if let Some(t) = &mut b.tail {
            expr(t, f);
        }
    }
    fn expr(e: &mut Expr, f: &mut dyn FnMut(&mut Expr)) {
        f(e);
        match e {
            Expr::Unary(_, x) | Expr::Cast(x, _) | Expr::Tee(_, x) => expr(x, f),
            Expr::Binary(_, a, b) => {
                expr(a, f);
                expr(b, f);
            }
            Expr::Call(_, args) | Expr::Op { args, .. } | Expr::Tuple(args) => {
                args.iter_mut().for_each(|a| expr(a, f))
            }
            Expr::BrIf { value, cond, .. } => {
                expr(value, f);
                expr(cond, f);
            }
            Expr::BrOn { value, .. } => expr(value, f),
            Expr::If {
                params,
                cond,
                then,
                els,
                ..
            } => {
                params.iter_mut().for_each(|p| expr(&mut p.init, f));
                expr(cond, f);
                block(then, f);
                if let Some(b) = els {
                    block(b, f);
                }
            }
            Expr::Block { params, body, .. } | Expr::Loop { params, body, .. } => {
                params.iter_mut().for_each(|p| expr(&mut p.init, f));
                block(body, f)
            }
            Expr::Lit(..) | Expr::Var(_) => {}
        }
    }
    block(b, f)
}

/// Calls `f` on each expression a statement holds directly.
fn stmt_exprs(s: &mut Stmt, f: &mut dyn FnMut(&mut Expr)) {
    match s {
        Stmt::Expr(e)
        | Stmt::Assign(_, e)
        | Stmt::Local(Local { init: Some(e), .. })
        | Stmt::Let(_, e)
        | Stmt::BrIf(_, e)
        | Stmt::Return(Some(e))
        | Stmt::Br(_, Some(e)) => f(e),
        Stmt::BrTable(_, _, v, i) => {
            if let Some(v) = v {
                f(v);
            }
            f(i);
        }
        Stmt::While { cond, .. } => f(cond),
        _ => {}
    }
}

fn visit_expr(e: &mut Expr, f: &mut dyn FnMut(&mut Stmt) -> bool) -> bool {
    match e {
        Expr::Lit(..) | Expr::Var(_) => true,
        Expr::Unary(_, x) | Expr::Cast(x, _) | Expr::Tee(_, x) => visit_expr(x, f),
        Expr::Binary(_, a, b) => visit_expr(a, f) && visit_expr(b, f),
        Expr::Call(_, args) | Expr::Op { args, .. } | Expr::Tuple(args) => {
            args.iter_mut().all(|a| visit_expr(a, f))
        }
        Expr::BrIf { value, cond, .. } => visit_expr(value, f) && visit_expr(cond, f),
        Expr::BrOn { value, .. } => visit_expr(value, f),
        Expr::If {
            params,
            cond,
            then,
            els,
            ..
        } => {
            params.iter_mut().all(|p| visit_expr(&mut p.init, f))
                && visit_expr(cond, f)
                && visit(then, f)
                && els.as_mut().is_none_or(|b| visit(b, f))
        }
        Expr::Block { params, body, .. } | Expr::Loop { params, body, .. } => {
            params.iter_mut().all(|p| visit_expr(&mut p.init, f)) && visit(body, f)
        }
    }
}
