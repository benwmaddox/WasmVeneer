//! Small cleanups on a finished binary that never change what the module does, so the optimizer always runs
//! them (the report says what each saved, and on a module someone else built, what it would save):
//!
//! - code after a `return`, `br`, `br_table`, `throw` or `unreachable` in the same block never runs, so it goes;
//! - a function's locals are numbered so the most used come first: indexes up to 127 take one byte and later
//!   ones two, and decompiled functions can have hundreds of locals. Locals of one type also sit together, since
//!   each run of one type costs bytes in the declaration. The numbering is only kept when it is smaller;
//! - zero bytes at either end of an active data segment are dropped, since a memory the module makes itself
//!   starts as zeros. Only for a fixed address in an unshared memory the module makes, when the whole segment
//!   fits in the memory's first size (so a segment that would trap still traps), and when no earlier segment
//!   writes there (the zeros would cover its bytes);
//! - type entries nothing refers to are dropped, and a function type written twice becomes one. Only single
//!   types: a `rec` group stays as it is.
//!
//! Done on the binary instead of the syntax tree because these are about how wasm encodes things (index
//! widths, declaration runs, segment edges), and a module decompiled from another compiler gets them too.

use std::collections::{BTreeSet, HashMap};
use wasm_encoder::reencode::{Reencode, utils};
use wasm_encoder::{Instruction as I, ValType};
use wasmparser::{Operator as Op, Payload};

type R<T> = Result<T, String>;

/// What `tidy` did.
#[derive(Default, Debug, Clone, PartialEq)]
pub struct Stats {
    /// instructions dropped because they could never run
    pub dead: usize,
    /// functions whose locals were numbered again, and the bytes that saved
    pub renumbered: usize,
    pub renumber_bytes: usize,
    /// zero bytes dropped from data segments
    pub zeros: usize,
    /// type entries dropped (unused) and merged (written twice)
    pub types_dropped: usize,
    pub types_merged: usize,
}

impl Stats {
    /// One line per thing done, for the report.
    pub fn lines(&self) -> Vec<String> {
        let mut out = vec![];
        if self.dead > 0 {
            out.push(format!(
                "{} instructions that could never run dropped",
                self.dead
            ));
        }
        if self.renumbered > 0 {
            out.push(format!(
                "locals numbered most-used first in {} functions, saving {} bytes",
                self.renumbered, self.renumber_bytes
            ));
        }
        if self.zeros > 0 {
            out.push(format!(
                "{} zero bytes dropped from the ends of data segments (the memory starts as zeros)",
                self.zeros
            ));
        }
        if self.types_dropped > 0 {
            out.push(format!(
                "{} type entries nothing used dropped",
                self.types_dropped
            ));
        }
        if self.types_merged > 0 {
            out.push(format!(
                "{} function types written twice merged",
                self.types_merged
            ));
        }
        out
    }
}

/// What the cleanups need to know before rewriting.
#[derive(Default)]
struct Scan {
    /// param count by type index (function types only)
    params: HashMap<u32, usize>,
    /// type index of each function defined here, in order
    func_types: Vec<u32>,
    /// for each type index: Some(key) when it is a single type (not in an explicit rec group), the key comparing
    /// equal for two function types written the same
    single: Vec<Option<Option<String>>>,
    /// each memory: Some(bytes it starts with) when the module makes it unshared, None when imported or shared
    memories: Vec<Option<u64>>,
    /// active data segments with a fixed address: (segment index, memory, start, bytes)
    segments: Vec<(u32, u32, u64, Vec<u8>)>,
}

fn scan(wasm: &[u8]) -> R<Scan> {
    let mut s = Scan::default();
    let mut data_index = 0u32;
    for p in wasmparser::Parser::new(0).parse_all(wasm) {
        match p.map_err(|e| e.to_string())? {
            Payload::TypeSection(r) => {
                for g in r {
                    let g = g.map_err(|e| e.to_string())?;
                    let explicit = g.is_explicit_rec_group();
                    for t in g.into_types() {
                        let i = s.single.len() as u32;
                        let func = match &t.composite_type.inner {
                            wasmparser::CompositeInnerType::Func(f) => {
                                s.params.insert(i, f.params().len());
                                true
                            }
                            _ => false,
                        };
                        let plain = t.is_final
                            && t.supertype_idxs.is_empty()
                            && !t.composite_type.shared
                            && t.composite_type.descriptor_idx.is_none()
                            && t.composite_type.describes_idx.is_none();
                        s.single.push(if explicit {
                            None
                        } else {
                            Some((func && plain).then(|| format!("{:?}", t.composite_type)))
                        });
                    }
                }
            }
            Payload::ImportSection(r) => {
                for imp in r.into_imports() {
                    if let wasmparser::TypeRef::Memory(_) = imp.map_err(|e| e.to_string())?.ty {
                        s.memories.push(None);
                    }
                }
            }
            Payload::FunctionSection(r) => {
                for t in r {
                    s.func_types.push(t.map_err(|e| e.to_string())?);
                }
            }
            Payload::MemorySection(r) => {
                for m in r {
                    let m = m.map_err(|e| e.to_string())?;
                    let page = 1u64 << m.page_size_log2.unwrap_or(16);
                    s.memories
                        .push((!m.shared).then(|| m.initial.saturating_mul(page)));
                }
            }
            Payload::DataSection(r) => {
                for d in r {
                    let d = d.map_err(|e| e.to_string())?;
                    if let wasmparser::DataKind::Active {
                        memory_index,
                        offset_expr,
                    } = &d.kind
                        && let Some(at) = fixed(offset_expr)
                    {
                        s.segments
                            .push((data_index, *memory_index, at, d.data.to_vec()));
                    }
                    data_index += 1;
                }
            }
            _ => {}
        }
    }
    Ok(s)
}

/// The address of a data segment when it is a plain constant.
fn fixed(e: &wasmparser::ConstExpr) -> Option<u64> {
    let mut r = e.get_operators_reader();
    let v = match r.read().ok()? {
        Op::I32Const { value } => value as u32 as u64,
        Op::I64Const { value } => value as u64,
        _ => return None,
    };
    matches!(r.read().ok()?, Op::End).then_some(v)
}

/// The new start and bytes of each data segment whose zero ends can go (see the module comment).
fn trimmed_segments(s: &Scan) -> HashMap<u32, (u64, std::ops::Range<usize>)> {
    let mut out = HashMap::new();
    for (k, (index, mem, at, bytes)) in s.segments.iter().enumerate() {
        let Some(Some(size)) = s.memories.get(*mem as usize) else {
            continue;
        };
        let end = at.saturating_add(bytes.len() as u64);
        if end > *size {
            continue;
        }
        let lead = bytes.iter().take_while(|b| **b == 0).count();
        let trail = bytes.iter().rev().take_while(|b| **b == 0).count();
        let (mut keep_from, mut keep_to) = if lead == bytes.len() {
            (0, 0)
        } else {
            (lead, bytes.len() - trail)
        };
        // An earlier segment on the same memory that overlaps a zero end: these zeros overwrite its bytes, so
        // they stay where it is.
        for (_, m2, at2, b2) in &s.segments[..k] {
            if m2 != mem || b2.is_empty() {
                continue;
            }
            let (lo, hi) = (*at2, at2 + b2.len() as u64);
            if hi <= *at || lo >= end {
                continue;
            }
            let lo = lo.max(*at) - at;
            let hi = hi.min(end) - at;
            if keep_from == keep_to {
                // nothing kept yet: keep from the first covered byte to the last
                keep_from = lo as usize;
                keep_to = hi as usize;
            } else {
                keep_from = keep_from.min(lo as usize);
                keep_to = keep_to.max(hi as usize);
            }
        }
        if keep_from == keep_to {
            keep_from = 0;
            keep_to = 0;
        }
        if keep_from > 0 || keep_to < bytes.len() {
            out.insert(*index, (at + keep_from as u64, keep_from..keep_to));
        }
    }
    out
}

fn leb(v: u64) -> usize {
    let mut n = 1;
    let mut v = v >> 7;
    while v > 0 {
        n += 1;
        v >>= 7;
    }
    n
}

/// Drops the instructions after one that always leaves its block, up to the end of that block (or its `else`
/// or `catch`). Gives how many went.
fn drop_dead(ops: &mut Vec<Op<'_>>) -> usize {
    let before = ops.len();
    let mut out = Vec::with_capacity(ops.len());
    // depth inside dead code: Some(0) right after the leaving instruction
    let mut dead: Option<usize> = None;
    for op in ops.drain(..) {
        if let Some(d) = dead {
            match op {
                Op::Block { .. }
                | Op::Loop { .. }
                | Op::If { .. }
                | Op::Try { .. }
                | Op::TryTable { .. } => {
                    dead = Some(d + 1);
                    continue;
                }
                Op::End if d > 0 => {
                    dead = Some(d - 1);
                    continue;
                }
                Op::Else | Op::Catch { .. } | Op::CatchAll | Op::Delegate { .. } if d > 0 => {
                    continue;
                }
                Op::End | Op::Else | Op::Catch { .. } | Op::CatchAll | Op::Delegate { .. } => {
                    dead = None;
                }
                _ => continue,
            }
        }
        let leaves = matches!(
            op,
            Op::Unreachable
                | Op::Return
                | Op::Br { .. }
                | Op::BrTable { .. }
                | Op::Throw { .. }
                | Op::Rethrow { .. }
                | Op::ThrowRef
                | Op::ReturnCall { .. }
                | Op::ReturnCallIndirect { .. }
                | Op::ReturnCallRef { .. }
        );
        out.push(op);
        if leaves {
            dead = Some(0);
        }
    }
    *ops = out;
    before - ops.len()
}

/// The declaration runs for locals of these types, in this order.
fn runs(tys: &[ValType]) -> Vec<(u32, ValType)> {
    let mut r: Vec<(u32, ValType)> = vec![];
    for t in tys {
        match r.last_mut() {
            Some((n, x)) if x == t => *n += 1,
            _ => r.push((1, *t)),
        }
    }
    r
}

fn val_bytes(t: &ValType) -> usize {
    let mut v = vec![];
    wasm_encoder::Encode::encode(t, &mut v);
    v.len()
}

/// Bytes the declarations and the local index uses take with locals in `order` (old local numbers, params not
/// included).
fn cost(order: &[usize], tys: &[ValType], uses: &[usize], params: usize) -> usize {
    let decl: Vec<ValType> = order.iter().map(|o| tys[*o]).collect();
    let r = runs(&decl);
    let decl_bytes = leb(r.len() as u64)
        + r.iter()
            .map(|(n, t)| leb(*n as u64) + val_bytes(t))
            .sum::<usize>();
    let use_bytes: usize = order
        .iter()
        .enumerate()
        .map(|(pos, o)| uses[*o] * leb((params + pos) as u64))
        .sum();
    decl_bytes + use_bytes
}

/// The smallest order of a function's locals among: as written, most used first, and most used first within
/// each type (types in the order of their most used local). None when as written is smallest.
fn best_order(tys: &[ValType], uses: &[usize], params: usize) -> Option<(Vec<usize>, usize)> {
    let n = tys.len();
    let written: Vec<usize> = (0..n).collect();
    let mut by_use = written.clone();
    by_use.sort_by(|a, b| uses[*b].cmp(&uses[*a]).then(a.cmp(b)));
    let mut type_order: Vec<ValType> = vec![];
    for o in &by_use {
        if !type_order.contains(&tys[*o]) {
            type_order.push(tys[*o]);
        }
    }
    let grouped: Vec<usize> = type_order
        .iter()
        .flat_map(|t| {
            by_use
                .iter()
                .copied()
                .filter(|o| tys[*o] == *t)
                .collect::<Vec<_>>()
        })
        .collect();
    let base = cost(&written, tys, uses, params);
    [by_use, grouped]
        .into_iter()
        .map(|o| {
            let c = cost(&o, tys, uses, params);
            (o, c)
        })
        .filter(|(_, c)| *c < base)
        .min_by_key(|(_, c)| *c)
        .map(|(o, c)| (o, base - c))
}

struct Tidy<'s> {
    scan: &'s Scan,
    /// first pass: only note which types are used
    recording: bool,
    used_types: BTreeSet<u32>,
    /// old type index to new, and which old ones are not written
    type_map: HashMap<u32, u32>,
    skip_types: BTreeSet<u32>,
    trims: HashMap<u32, (u64, std::ops::Range<usize>)>,
    data_index: u32,
    func_index: u32,
    /// for each function (by defined index) whose locals moved: old local index to new
    local_maps: HashMap<u32, HashMap<u32, u32>>,
    imported_funcs: u32,
    stats: Stats,
}

impl Reencode for Tidy<'_> {
    type Error = String;

    fn type_index(&mut self, ty: u32) -> Result<u32, wasm_encoder::reencode::Error<String>> {
        if self.recording {
            self.used_types.insert(ty);
            return Ok(ty);
        }
        Ok(*self.type_map.get(&ty).unwrap_or(&ty))
    }

    fn parse_custom_section(
        &mut self,
        module: &mut wasm_encoder::Module,
        section: wasmparser::CustomSectionReader<'_>,
    ) -> Result<(), wasm_encoder::reencode::Error<String>> {
        if self.recording {
            return Ok(());
        }
        utils::parse_custom_section(self, module, section)
    }

    fn parse_import(
        &mut self,
        imports: &mut wasm_encoder::ImportSection,
        import: wasmparser::Import<'_>,
    ) -> Result<(), wasm_encoder::reencode::Error<String>> {
        if let wasmparser::TypeRef::Func(_) = import.ty {
            self.imported_funcs += 1;
        }
        utils::parse_import(self, imports, import)
    }

    fn parse_type_section(
        &mut self,
        types: &mut wasm_encoder::TypeSection,
        section: wasmparser::TypeSectionReader<'_>,
    ) -> Result<(), wasm_encoder::reencode::Error<String>> {
        let mut index = 0u32;
        for g in section {
            let g = g?;
            let n = g.types().len() as u32;
            if !self.recording
                && n == 1
                && !g.is_explicit_rec_group()
                && self.skip_types.contains(&index)
            {
                index += 1;
                continue;
            }
            self.parse_recursive_type_group(types.ty(), g)?;
            index += n;
        }
        Ok(())
    }

    fn parse_function_body(
        &mut self,
        code: &mut wasm_encoder::CodeSection,
        func: wasmparser::FunctionBody<'_>,
    ) -> Result<(), wasm_encoder::reencode::Error<String>> {
        let k = self.func_index;
        self.func_index += 1;
        if self.recording {
            return utils::parse_function_body(self, code, func);
        }
        let params = self
            .scan
            .func_types
            .get(k as usize)
            .and_then(|t| self.scan.params.get(t))
            .copied()
            .unwrap_or(0);
        let mut tys: Vec<ValType> = vec![];
        for l in func.get_locals_reader()? {
            let (n, t) = l?;
            let t = self.val_type(t)?;
            tys.extend(std::iter::repeat_n(t, n as usize));
        }
        let mut ops: Vec<Op> = vec![];
        let mut r = func.get_operators_reader()?;
        while !r.eof() {
            ops.push(r.read()?);
        }
        self.stats.dead += drop_dead(&mut ops);
        let mut uses = vec![0usize; tys.len()];
        for op in &ops {
            if let Op::LocalGet { local_index }
            | Op::LocalSet { local_index }
            | Op::LocalTee { local_index } = op
                && let Some(l) = (*local_index as usize).checked_sub(params)
                && l < uses.len()
            {
                uses[l] += 1;
            }
        }
        let map: Option<HashMap<u32, u32>> =
            best_order(&tys, &uses, params).map(|(order, saved)| {
                self.stats.renumbered += 1;
                self.stats.renumber_bytes += saved;
                let new_tys: Vec<ValType> = order.iter().map(|o| tys[*o]).collect();
                let map = order
                    .iter()
                    .enumerate()
                    .map(|(pos, old)| ((params + old) as u32, (params + pos) as u32))
                    .collect();
                tys = new_tys;
                map
            });
        let mut f = wasm_encoder::Function::new(runs(&tys));
        for op in ops {
            let mut i = self.instruction(op)?;
            if let Some(map) = &map {
                let to = |x: &mut u32| {
                    if let Some(n) = map.get(x) {
                        *x = *n;
                    }
                };
                match &mut i {
                    I::LocalGet(x) | I::LocalSet(x) | I::LocalTee(x) => to(x),
                    _ => {}
                }
            }
            f.instruction(&i);
        }
        if let Some(map) = map {
            self.local_maps.insert(k + self.imported_funcs, map);
        }
        code.function(&f);
        Ok(())
    }

    fn parse_data(
        &mut self,
        data: &mut wasm_encoder::DataSection,
        datum: wasmparser::Data<'_>,
    ) -> Result<(), wasm_encoder::reencode::Error<String>> {
        let k = self.data_index;
        self.data_index += 1;
        if !self.recording
            && let wasmparser::DataKind::Active {
                memory_index,
                offset_expr,
            } = &datum.kind
            && let Some((at, keep)) = self.trims.get(&k)
        {
            self.stats.zeros += datum.data.len() - keep.len();
            let at = match offset_expr.get_operators_reader().read()? {
                Op::I64Const { .. } => wasm_encoder::ConstExpr::i64_const(*at as i64),
                _ => wasm_encoder::ConstExpr::i32_const(*at as u32 as i32),
            };
            data.active(*memory_index, &at, datum.data[keep.clone()].iter().copied());
            return Ok(());
        }
        utils::parse_data(self, data, datum)
    }

    fn parse_custom_name_subsection(
        &mut self,
        names: &mut wasm_encoder::NameSection,
        section: wasmparser::Name<'_>,
    ) -> Result<(), wasm_encoder::reencode::Error<String>> {
        use wasmparser::Name;
        match section {
            Name::Type(map) => {
                let mut out = wasm_encoder::NameMap::new();
                for n in map {
                    let n = n?;
                    if !self.skip_types.contains(&n.index) {
                        out.append(self.type_index(n.index)?, n.name);
                    }
                }
                names.types(&out);
            }
            Name::Field(_) | Name::Parameter(_) => {
                let (field, map) = match section {
                    Name::Field(m) => (true, m),
                    Name::Parameter(m) => (false, m),
                    _ => unreachable!(),
                };
                let mut out = wasm_encoder::IndirectNameMap::new();
                for n in map {
                    let n = n?;
                    if self.skip_types.contains(&n.index) {
                        continue;
                    }
                    let mut inner = wasm_encoder::NameMap::new();
                    for x in n.names {
                        let x = x?;
                        inner.append(x.index, x.name);
                    }
                    out.append(self.type_index(n.index)?, &inner);
                }
                if field {
                    names.fields(&out);
                } else {
                    names.parameters(&out);
                }
            }
            Name::Local(map) => {
                let mut out = wasm_encoder::IndirectNameMap::new();
                for n in map {
                    let n = n?;
                    let moved = self.local_maps.get(&n.index);
                    let mut inner: Vec<(u32, String)> = vec![];
                    for x in n.names {
                        let x = x?;
                        let i = moved
                            .and_then(|m| m.get(&x.index))
                            .copied()
                            .unwrap_or(x.index);
                        inner.push((i, x.name.to_string()));
                    }
                    // a name map lists indexes in order
                    inner.sort_by_key(|x| x.0);
                    let mut m = wasm_encoder::NameMap::new();
                    for (i, name) in &inner {
                        m.append(*i, name);
                    }
                    out.append(n.index, &m);
                }
                names.locals(&out);
            }
            other => utils::parse_custom_name_subsection(self, names, other)?,
        }
        Ok(())
    }
}

/// The cleanups in the module comment, and what they did. The result is checked by the caller.
pub fn tidy(wasm: &[u8]) -> R<(Vec<u8>, Stats)> {
    let s = scan(wasm)?;
    let err =
        |e: wasm_encoder::reencode::Error<String>| format!("internal error while tidying: {e}");
    // First pass: which types something refers to.
    let mut t = Tidy {
        scan: &s,
        recording: true,
        used_types: BTreeSet::new(),
        type_map: HashMap::new(),
        skip_types: BTreeSet::new(),
        trims: HashMap::new(),
        data_index: 0,
        func_index: 0,
        local_maps: HashMap::new(),
        imported_funcs: 0,
        stats: Stats::default(),
    };
    let mut scratch = wasm_encoder::Module::new();
    t.parse_core_module(&mut scratch, wasmparser::Parser::new(0), wasm)
        .map_err(err)?;
    // Which single types go: unused ones, and function types written the same as an earlier one.
    let mut first_of: HashMap<String, u32> = HashMap::new();
    let mut merged_to: HashMap<u32, u32> = HashMap::new();
    for (i, single) in s.single.iter().enumerate() {
        let i = i as u32;
        let Some(key) = single else { continue };
        if !t.used_types.contains(&i) {
            t.skip_types.insert(i);
            t.stats.types_dropped += 1;
            continue;
        }
        if let Some(key) = key {
            if let Some(first) = first_of.get(key) {
                merged_to.insert(i, *first);
                t.skip_types.insert(i);
                t.stats.types_merged += 1;
            } else {
                first_of.insert(key.clone(), i);
            }
        }
    }
    let mut next = 0u32;
    for i in 0..s.single.len() as u32 {
        if !t.skip_types.contains(&i) {
            t.type_map.insert(i, next);
            next += 1;
        }
    }
    for (dup, first) in &merged_to {
        let to = t.type_map[first];
        t.type_map.insert(*dup, to);
    }
    // Second pass: write the module.
    t.recording = false;
    t.trims = trimmed_segments(&s);
    t.data_index = 0;
    t.func_index = 0;
    t.imported_funcs = 0;
    let mut out = wasm_encoder::Module::new();
    t.parse_core_module(&mut out, wasmparser::Parser::new(0), wasm)
        .map_err(err)?;
    Ok((out.finish(), t.stats))
}
