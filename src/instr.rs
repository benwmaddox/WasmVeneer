//! Every wasm instruction, as an instruction call: `name[immediates](args)`.
//!
//! `op_table.rs` (generated) gives names and types. This file builds and reads
//! instructions for any wasmparser variant with one macro over wasmparser's own
//! instruction list, so nothing here is written per instruction.
//!
//! Immediates are positional, in the order the binary format lists them, except
//! these named ones, which may be left out:
//! - `offset=` (default 0) and `align=` (in bytes; default natural) on loads and stores
//! - `mem=`, `dst_mem=`, `src_mem=`: memories (default the first)
//! - `table=`, `dst_table=`, `src_table=`: tables (default the first)
//!
//! An immediate that picks a module item (a function, type, table, memory,
//! global, data or element segment) is written with the item's name.

use crate::ast::{Heap, Imm, RefTy, Val};
pub use crate::op_table::Row;
use crate::op_table::{OPS, SPECIAL};
pub use crate::types::ModTypes;
use std::collections::HashMap;
use std::sync::OnceLock;
use wasm_encoder::reencode::{Reencode, RoundtripReencoder};
use wasmparser::{MemArg, MemArgTarget, Operator, Ordering};

type R<T> = Result<T, String>;

/// The kinds of module items an immediate can name.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Space {
    Func,
    Table,
    Memory,
    Global,
    Type,
    Data,
    Elem,
    Tag,
}

impl Space {
    pub fn word(self) -> &'static str {
        match self {
            Space::Func => "function",
            Space::Table => "table",
            Space::Memory => "memory",
            Space::Global => "global",
            Space::Type => "type",
            Space::Data => "data segment",
            Space::Elem => "element segment",
            Space::Tag => "tag",
        }
    }
}

/// Turns names into indexes (compiling).
pub type Resolve<'a> = &'a dyn Fn(Space, &str) -> Option<u32>;
/// Turns indexes into names (decompiling); None prints the number.
pub type NameOf<'a> = &'a dyn Fn(Space, u32) -> Option<String>;

/// What an immediate field is: which space it names, and whether it is a
/// named immediate (`key=`) that defaults to the first item.
fn field_space(field: &str) -> Option<(Space, Option<&'static str>)> {
    Some(match field {
        "mem" => (Space::Memory, Some("mem")),
        "dst_mem" => (Space::Memory, Some("dst_mem")),
        "src_mem" => (Space::Memory, Some("src_mem")),
        "table" | "table_index" => (Space::Table, Some("table")),
        "dst_table" => (Space::Table, Some("dst_table")),
        "src_table" => (Space::Table, Some("src_table")),
        "data_index" | "array_data_index" => (Space::Data, None),
        "elem_index" | "array_elem_index" => (Space::Elem, None),
        "function_index" => (Space::Func, None),
        "global_index" => (Space::Global, None),
        "tag_index" => (Space::Tag, None),
        "type_index"
        | "struct_type_index"
        | "array_type_index"
        | "array_type_index_dst"
        | "array_type_index_src"
        | "cont_type_index"
        | "argument_index"
        | "func_type_index" => (Space::Type, None),
        _ => return None,
    })
}

fn by_name() -> &'static HashMap<&'static str, &'static Row> {
    static M: OnceLock<HashMap<&'static str, &'static Row>> = OnceLock::new();
    M.get_or_init(|| OPS.iter().map(|r| (r.name, r)).collect())
}

fn by_variant() -> &'static HashMap<&'static str, &'static Row> {
    static M: OnceLock<HashMap<&'static str, &'static Row>> = OnceLock::new();
    M.get_or_init(|| OPS.iter().map(|r| (r.variant, r)).collect())
}

/// The table row for an instruction name, e.g. "i32x4.add".
pub fn row(name: &str) -> Option<&'static Row> {
    by_name().get(name).copied()
}

/// True for an instruction wasm has whose types depend on the module.
pub fn is_special(name: &str) -> bool {
    SPECIAL.iter().any(|(_, n)| *n == name)
}

/// The text name of a wasmparser variant, typed or special.
pub fn variant_name(variant: &str) -> Option<&'static str> {
    by_variant().get(variant).map(|r| r.name).or_else(|| {
        SPECIAL
            .iter()
            .find(|(v, _)| *v == variant)
            .map(|(_, n)| *n)
            .filter(|n| !n.is_empty())
    })
}

/// Special instructions that can be written as instruction calls.
const CALLABLE_SPECIALS: &[(&str, &str)] = &[
    ("call_indirect", "CallIndirect"),
    ("return_call", "ReturnCall"),
    ("throw", "Throw"),
    ("throw_ref", "ThrowRef"),
    ("return_call_indirect", "ReturnCallIndirect"),
    ("table.init", "TableInit"),
    ("table.copy", "TableCopy"),
    ("table.size", "TableSize"),
    ("table.get", "TableGet"),
    ("table.set", "TableSet"),
    ("table.grow", "TableGrow"),
    ("table.fill", "TableFill"),
    ("ref.null", "RefNull"),
    ("ref.is_null", "RefIsNull"),
    ("ref.func", "RefFunc"),
    ("ref.as_non_null", "RefAsNonNull"),
    ("select", "TypedSelect"),
    ("call_ref", "CallRef"),
    ("return_call_ref", "ReturnCallRef"),
    ("ref.eq", "RefEq"),
    ("struct.new", "StructNew"),
    ("struct.new_default", "StructNewDefault"),
    ("struct.get", "StructGet"),
    ("struct.get_s", "StructGetS"),
    ("struct.get_u", "StructGetU"),
    ("struct.set", "StructSet"),
    ("array.new", "ArrayNew"),
    ("array.new_default", "ArrayNewDefault"),
    ("array.new_fixed", "ArrayNewFixed"),
    ("array.new_data", "ArrayNewData"),
    ("array.new_elem", "ArrayNewElem"),
    ("array.get", "ArrayGet"),
    ("array.get_s", "ArrayGetS"),
    ("array.get_u", "ArrayGetU"),
    ("array.set", "ArraySet"),
    ("array.len", "ArrayLen"),
    ("array.fill", "ArrayFill"),
    ("array.copy", "ArrayCopy"),
    ("array.init_data", "ArrayInitData"),
    ("array.init_elem", "ArrayInitElem"),
    // The variant follows the immediate: `ref.test[ref null T]` or `ref.test[ref T]`.
    ("ref.test", "RefTestNullable"),
    ("ref.cast", "RefCastNullable"),
    ("any.convert_extern", "AnyConvertExtern"),
    ("extern.convert_any", "ExternConvertAny"),
    ("ref.i31", "RefI31"),
    ("i31.get_s", "I31GetS"),
    ("i31.get_u", "I31GetU"),
];

/// True for comparisons and lane tests, whose 0-or-1 i32 result WasmVeneer types as `bool`.
pub fn returns_bool(name: &str) -> bool {
    let Some((prefix, op)) = name.split_once('.') else {
        return false;
    };
    if matches!(name, "ref.is_null" | "ref.eq" | "ref.test") {
        return true;
    }
    if op == "any_true" || op == "all_true" {
        return true;
    }
    matches!(prefix, "i32" | "i64" | "f32" | "f64")
        && matches!(
            op,
            "eqz"
                | "eq"
                | "ne"
                | "lt"
                | "gt"
                | "le"
                | "ge"
                | "lt_s"
                | "lt_u"
                | "gt_s"
                | "gt_u"
                | "le_s"
                | "le_u"
                | "ge_s"
                | "ge_u"
        )
}

/// An instruction's argument and result types, and whether code after it can run.
#[derive(Clone, Debug, PartialEq)]
pub struct Sig {
    pub params: Vec<Val>,
    pub results: Vec<Val>,
    /// True for instructions that never fall through, such as `return_call`.
    pub ends: bool,
}

/// The types of an instruction, or None when it is not supported as a call.
/// Addresses into a 64-bit memory or table are `long`.
pub fn sig(op: &Operator, m: &ModTypes) -> Option<Sig> {
    let mut s = base_sig(op, m)?;
    let f = index_fields(op);
    let get = |k: &str| f.iter().find(|(n, _)| *n == k).map(|x| x.1);
    let mem64 = |k: &str| get(k).is_some_and(|i| m.mem64.get(i as usize).copied().unwrap_or(false));
    let t64 = |k: &str| get(k).is_some_and(|i| m.table64.get(i as usize).copied().unwrap_or(false));
    let mut wide: Vec<usize> = vec![];
    let mut wide_result = false;
    match variant_of(op) {
        "MemorySize" => wide_result = mem64("mem"),
        "MemoryGrow" if mem64("mem") => {
            wide.push(0);
            wide_result = true;
        }
        "MemoryFill" if mem64("mem") => wide.extend([0, 2]),
        "MemoryInit" if mem64("mem") => wide.push(0),
        "MemoryCopy" => {
            let (d, s) = (mem64("dst_mem"), mem64("src_mem"));
            wide.extend(
                [(d, 0), (s, 1), (d && s, 2)]
                    .iter()
                    .filter(|x| x.0)
                    .map(|x| x.1),
            );
        }
        "TableSize" => wide_result = t64("table"),
        "TableGrow" if t64("table") => {
            wide.push(1);
            wide_result = true;
        }
        "TableGet" | "TableSet" | "TableInit" if t64("table") => wide.push(0),
        "TableFill" if t64("table") => wide.extend([0, 2]),
        "TableCopy" => {
            let (d, s) = (t64("dst_table"), t64("src_table"));
            wide.extend(
                [(d, 0), (s, 1), (d && s, 2)]
                    .iter()
                    .filter(|x| x.0)
                    .map(|x| x.1),
            );
        }
        "CallIndirect" | "ReturnCallIndirect" if t64("table_index") => {
            wide.push(s.params.len() - 1)
        }
        _ if mem64("memarg") => wide.push(0),
        _ => {}
    }
    for i in wide {
        s.params[i] = Val::I64;
    }
    if wide_result {
        s.results[0] = Val::I64;
    }
    Some(s)
}

fn base_sig(op: &Operator, m: &ModTypes) -> Option<Sig> {
    let plain = |p: &[Val], r: &[Val]| Sig {
        params: p.to_vec(),
        results: r.to_vec(),
        ends: false,
    };
    if let Some(row) = row_of(op) {
        return Some(plain(row.params, row.results));
    }
    let ty = |t: u32| m.func(t);
    // A reference to declared type t.
    let tref = |nullable: bool, t: u32| -> Option<Val> {
        Some(Val::Ref(RefTy {
            nullable,
            heap: Heap::Type(m.names.get(t as usize)?),
        }))
    };
    let elem = |t: u32| m.array_elem(t).map(|f| f.st.unpacked());
    let eqref = Val::Ref(RefTy {
        nullable: true,
        heap: Heap::Eq,
    });
    Some(match op {
        Operator::CallIndirect { type_index, .. } => {
            let (p, r) = ty(*type_index)?;
            plain(&[p, &[Val::I32]].concat(), r)
        }
        Operator::ReturnCallIndirect { type_index, .. } => {
            let (p, _) = ty(*type_index)?;
            Sig {
                params: [p, &[Val::I32]].concat(),
                results: vec![],
                ends: true,
            }
        }
        Operator::ReturnCall { function_index } => {
            let (p, _) = ty(*m.funcs.get(*function_index as usize)?)?;
            Sig {
                params: p.to_vec(),
                results: vec![],
                ends: true,
            }
        }
        Operator::Throw { tag_index } => {
            let (p, _) = ty(*m.tags.get(*tag_index as usize)?)?;
            Sig {
                params: p.to_vec(),
                results: vec![],
                ends: true,
            }
        }
        Operator::ThrowRef => Sig {
            params: vec![Val::Ref(RefTy {
                nullable: true,
                heap: Heap::Exn,
            })],
            results: vec![],
            ends: true,
        },
        Operator::TableInit { .. } | Operator::TableCopy { .. } => plain(&[Val::I32; 3], &[]),
        Operator::TableSize { .. } => plain(&[], &[Val::I32]),
        Operator::TableGet { table } => {
            plain(&[Val::I32], &[Val::Ref(*m.tables.get(*table as usize)?)])
        }
        Operator::TableSet { table } => {
            plain(&[Val::I32, Val::Ref(*m.tables.get(*table as usize)?)], &[])
        }
        Operator::TableGrow { table } => plain(
            &[Val::Ref(*m.tables.get(*table as usize)?), Val::I32],
            &[Val::I32],
        ),
        Operator::TableFill { table } => plain(
            &[
                Val::I32,
                Val::Ref(*m.tables.get(*table as usize)?),
                Val::I32,
            ],
            &[],
        ),
        Operator::RefNull { hty } => plain(
            &[],
            &[Val::Ref(RefTy {
                nullable: true,
                heap: m.heap(*hty)?,
            })],
        ),
        // Typed precisely: a reference to the function's own type.
        Operator::RefFunc { function_index } => plain(
            &[],
            &[Val::Ref(RefTy {
                nullable: false,
                heap: m
                    .funcs
                    .get(*function_index as usize)
                    .and_then(|t| m.names.get(*t as usize))
                    .map_or(Heap::Func, |n| Heap::Type(n)),
            })],
        ),
        // Takes any reference; the compiler and decompiler check the argument themselves.
        // Like ref.is_null, the compiler checks the argument itself.
        Operator::RefAsNonNull => plain(
            &[Val::Ref(RefTy {
                nullable: true,
                heap: Heap::Any,
            })],
            &[Val::Ref(RefTy {
                nullable: false,
                heap: Heap::Any,
            })],
        ),
        Operator::RefIsNull => plain(
            &[Val::Ref(RefTy {
                nullable: true,
                heap: Heap::Any,
            })],
            &[Val::I32],
        ),
        Operator::TypedSelect { ty } => {
            let v = m.val_of(*ty)?;
            plain(&[v, v, Val::I32], &[v])
        }
        Operator::CallRef { type_index } => {
            let (p, r) = ty(*type_index)?;
            plain(&[p, &[tref(true, *type_index)?]].concat(), r)
        }
        Operator::ReturnCallRef { type_index } => {
            let (p, _) = ty(*type_index)?;
            Sig {
                params: [p, &[tref(true, *type_index)?]].concat(),
                results: vec![],
                ends: true,
            }
        }
        Operator::RefEq => plain(&[eqref, eqref], &[Val::I32]),
        Operator::StructNew {
            struct_type_index: t,
        } => plain(
            &m.struct_fields(*t)?
                .iter()
                .map(|f| f.st.unpacked())
                .collect::<Vec<_>>(),
            &[tref(false, *t)?],
        ),
        Operator::StructNewDefault {
            struct_type_index: t,
        } => {
            m.struct_fields(*t)?;
            plain(&[], &[tref(false, *t)?])
        }
        Operator::StructGet {
            struct_type_index: t,
            field_index: f,
        }
        | Operator::StructGetS {
            struct_type_index: t,
            field_index: f,
        }
        | Operator::StructGetU {
            struct_type_index: t,
            field_index: f,
        } => {
            let fv = *m.struct_fields(*t)?.get(*f as usize)?;
            plain(&[tref(true, *t)?], &[fv.st.unpacked()])
        }
        Operator::StructSet {
            struct_type_index: t,
            field_index: f,
        } => {
            let fv = *m.struct_fields(*t)?.get(*f as usize)?;
            plain(&[tref(true, *t)?, fv.st.unpacked()], &[])
        }
        Operator::ArrayNew {
            array_type_index: t,
        } => plain(&[elem(*t)?, Val::I32], &[tref(false, *t)?]),
        Operator::ArrayNewDefault {
            array_type_index: t,
        } => {
            elem(*t)?;
            plain(&[Val::I32], &[tref(false, *t)?])
        }
        Operator::ArrayNewFixed {
            array_type_index: t,
            array_size: n,
        } => plain(&vec![elem(*t)?; *n as usize], &[tref(false, *t)?]),
        Operator::ArrayNewData {
            array_type_index: t,
            ..
        }
        | Operator::ArrayNewElem {
            array_type_index: t,
            ..
        } => {
            elem(*t)?;
            plain(&[Val::I32, Val::I32], &[tref(false, *t)?])
        }
        Operator::ArrayGet {
            array_type_index: t,
        }
        | Operator::ArrayGetS {
            array_type_index: t,
        }
        | Operator::ArrayGetU {
            array_type_index: t,
        } => plain(&[tref(true, *t)?, Val::I32], &[elem(*t)?]),
        Operator::ArraySet {
            array_type_index: t,
        } => plain(&[tref(true, *t)?, Val::I32, elem(*t)?], &[]),
        Operator::ArrayLen => plain(
            &[Val::Ref(RefTy {
                nullable: true,
                heap: Heap::Array,
            })],
            &[Val::I32],
        ),
        Operator::ArrayFill {
            array_type_index: t,
        } => plain(&[tref(true, *t)?, Val::I32, elem(*t)?, Val::I32], &[]),
        Operator::ArrayCopy {
            array_type_index_dst: d,
            array_type_index_src: s,
        } => {
            elem(*d)?;
            elem(*s)?;
            plain(
                &[
                    tref(true, *d)?,
                    Val::I32,
                    tref(true, *s)?,
                    Val::I32,
                    Val::I32,
                ],
                &[],
            )
        }
        Operator::ArrayInitData {
            array_type_index: t,
            ..
        }
        | Operator::ArrayInitElem {
            array_type_index: t,
            ..
        } => {
            elem(*t)?;
            plain(&[tref(true, *t)?, Val::I32, Val::I32, Val::I32], &[])
        }
        // A test or cast takes any reference in the same hierarchy as its type.
        Operator::RefTestNonNull { hty } | Operator::RefTestNullable { hty } => {
            let h = m.heap(*hty)?;
            plain(&[Val::Ref(m.top(h))], &[Val::I32])
        }
        Operator::RefCastNonNull { hty } | Operator::RefCastNullable { hty } => {
            let h = m.heap(*hty)?;
            let nullable = matches!(op, Operator::RefCastNullable { .. });
            plain(
                &[Val::Ref(m.top(h))],
                &[Val::Ref(RefTy { nullable, heap: h })],
            )
        }
        // The result is null only when the argument can be; the compiler types that exactly.
        Operator::AnyConvertExtern => plain(
            &[Val::Ref(RefTy::EXTERNREF)],
            &[Val::Ref(RefTy {
                nullable: true,
                heap: Heap::Any,
            })],
        ),
        Operator::ExternConvertAny => plain(
            &[Val::Ref(RefTy {
                nullable: true,
                heap: Heap::Any,
            })],
            &[Val::Ref(RefTy::EXTERNREF)],
        ),
        Operator::RefI31 => plain(
            &[Val::I32],
            &[Val::Ref(RefTy {
                nullable: false,
                heap: Heap::I31,
            })],
        ),
        Operator::I31GetS | Operator::I31GetU => plain(
            &[Val::Ref(RefTy {
                nullable: true,
                heap: Heap::I31,
            })],
            &[Val::I32],
        ),
        _ => return None,
    })
}

/// Reads immediates out of a call's brackets.
struct Cursor<'a> {
    name: &'a str,
    pos: &'a [Imm],
    next: usize,
    keys: &'a [(String, Imm)],
    used: Vec<&'a str>,
    natural: u32,
    resolve: Resolve<'a>,
    m: &'a ModTypes,
    /// The last type an immediate named, for the field after it: `struct.get[Point, x]`.
    last_type: Option<u32>,
}

impl<'a> Cursor<'a> {
    fn num(&mut self, what: &str) -> R<i128> {
        match self.pos.get(self.next) {
            Some(Imm::Num(n)) => {
                self.next += 1;
                Ok(*n)
            }
            Some(Imm::Word(w)) => Err(format!(
                "{}: expected a number for {what}, found '{w}'",
                self.name
            )),
            None => Err(format!("{}: missing immediate {what} in [...]", self.name)),
        }
    }

    fn word(&mut self, what: &str) -> R<&'a str> {
        match self.pos.get(self.next) {
            Some(Imm::Word(w)) => {
                self.next += 1;
                Ok(w)
            }
            Some(Imm::Num(n)) => Err(format!(
                "{}: expected a word for {what}, found {n}",
                self.name
            )),
            None => Err(format!("{}: missing immediate {what} in [...]", self.name)),
        }
    }

    fn key(&mut self, key: &'a str) -> Option<&'a Imm> {
        let v = self.keys.iter().find(|(k, _)| k == key).map(|(_, v)| v);
        if v.is_some() {
            self.used.push(key);
        }
        v
    }

    fn key_num(&mut self, key: &'a str) -> R<Option<u64>> {
        match self.key(key) {
            None => Ok(None),
            Some(Imm::Num(n)) => fit(self.name, key, *n).map(Some),
            Some(Imm::Word(w)) => Err(format!("{}: {key}= takes a number, found '{w}'", self.name)),
        }
    }

    /// An index into `space`, written as a name or a number.
    fn index(&self, space: Space, what: &str, imm: &Imm) -> R<u32> {
        match imm {
            Imm::Num(n) => Err(format!(
                "{}: {what} takes a {} name, found {n}",
                self.name,
                space.word()
            )),
            Imm::Word(w) => (self.resolve)(space, w)
                .ok_or_else(|| format!("{}: unknown {} '{w}'", self.name, space.word())),
        }
    }

    fn finish(&self) -> R<()> {
        if self.next < self.pos.len() {
            return Err(format!("{}: too many immediates in [...]", self.name));
        }
        if let Some((k, _)) = self
            .keys
            .iter()
            .find(|(k, _)| !self.used.contains(&k.as_str()))
        {
            return Err(format!("{}: does not take {k}=", self.name));
        }
        Ok(())
    }
}

/// Collects immediates while describing a parsed instruction.
struct Out<'a> {
    pos: Vec<Imm>,
    keys: Vec<(String, Imm)>,
    natural: u32,
    name_of: NameOf<'a>,
    m: &'a ModTypes,
    last_type: Option<u32>,
}

impl Out<'_> {
    fn index(&self, space: Space, i: u32) -> Imm {
        match (self.name_of)(space, i) {
            Some(n) => Imm::Word(n),
            None => Imm::Num(i as i128),
        }
    }
}

fn fit<T: TryFrom<i128>>(name: &str, field: &str, v: impl Into<i128>) -> R<T> {
    let v = v.into();
    T::try_from(v).map_err(|_| format!("{name}: {v} is out of range for {field}"))
}

trait FromImm: Sized {
    fn from_imm(field: &'static str, c: &mut Cursor) -> R<Self>;
}

trait ToImm {
    /// Adds this immediate to the output; false when not supported yet.
    fn to_imm(&self, field: &'static str, out: &mut Out) -> bool;

    /// The memory or table index this immediate names, if it names one.
    fn index_of(&self) -> Option<u32> {
        None
    }
}

impl FromImm for u32 {
    fn from_imm(field: &'static str, c: &mut Cursor) -> R<Self> {
        if field == "field_index" {
            let imm = c
                .pos
                .get(c.next)
                .ok_or_else(|| format!("{}: missing field in [...]", c.name))?;
            c.next += 1;
            return match imm {
                Imm::Num(n) => fit(c.name, field, *n),
                Imm::Word(w) => c
                    .last_type
                    .and_then(|t| c.m.fields.get(t as usize))
                    .and_then(|fs| fs.iter().position(|f| f == w))
                    .map(|k| k as u32)
                    .ok_or_else(|| format!("{}: unknown field '{w}'", c.name)),
            };
        }
        let i = index_imm(field, c)?;
        if field_space(field).is_some_and(|x| x.0 == Space::Type) {
            c.last_type = Some(i);
        }
        Ok(i)
    }
}

/// An immediate that names an item, or a plain number.
fn index_imm(field: &'static str, c: &mut Cursor) -> R<u32> {
    match field_space(field) {
        Some((space, Some(key))) => match c.key(key) {
            None => Ok(0),
            Some(imm) => c.index(space, key, imm),
        },
        Some((space, None)) => {
            let imm = c
                .pos
                .get(c.next)
                .ok_or_else(|| format!("{}: missing immediate {field} in [...]", c.name))?;
            c.next += 1;
            c.index(space, field, imm)
        }
        None => {
            let n = c.num(field)?;
            fit(c.name, field, n)
        }
    }
}

impl ToImm for u32 {
    fn index_of(&self) -> Option<u32> {
        Some(*self)
    }

    fn to_imm(&self, field: &'static str, out: &mut Out) -> bool {
        if field == "field_index" {
            let name = out
                .last_type
                .and_then(|t| out.m.fields.get(t as usize))
                .and_then(|fs| fs.get(*self as usize));
            out.pos.push(match name {
                Some(n) => Imm::Word(n.to_string()),
                None => Imm::Num(*self as i128),
            });
            return true;
        }
        if field_space(field).is_some_and(|x| x.0 == Space::Type) {
            out.last_type = Some(*self);
        }
        match field_space(field) {
            Some((space, Some(key))) => {
                if *self != 0 {
                    let v = out.index(space, *self);
                    out.keys.push((key.to_string(), v));
                }
            }
            Some((space, None)) => {
                let v = out.index(space, *self);
                out.pos.push(v);
            }
            None => out.pos.push(Imm::Num(*self as i128)),
        }
        true
    }
}

macro_rules! plain_number {
    ($($t:ty),*) => {$(
        impl FromImm for $t {
            fn from_imm(field: &'static str, c: &mut Cursor) -> R<Self> {
                let n = c.num(field)?;
                fit(c.name, field, n)
            }
        }
        impl ToImm for $t {
            fn to_imm(&self, _: &'static str, out: &mut Out) -> bool {
                out.pos.push(Imm::Num(*self as i128));
                true
            }
        }
    )*};
}
plain_number!(i32, i64);

/// How many lanes an instruction's vector has: `i16x8.extract_lane_s` has 8,
/// `v128.load32_lane` has 4.
fn lane_count(name: &str) -> Option<u32> {
    let (prefix, op) = name.split_once('.')?;
    if let Some((_, n)) = prefix.split_once('x') {
        return n.parse().ok();
    }
    let bits: u32 = op
        .strip_prefix("load")
        .or_else(|| op.strip_prefix("store"))?
        .strip_suffix("_lane")?
        .parse()
        .ok()?;
    Some(128 / bits)
}

impl FromImm for u8 {
    fn from_imm(field: &'static str, c: &mut Cursor) -> R<Self> {
        let n = c.num(field)?;
        let v: u8 = fit(c.name, field, n)?;
        if field == "lane"
            && let Some(count) = lane_count(c.name)
            && v as u32 >= count
        {
            return Err(format!(
                "{}: lane {v} is out of range; it has lanes 0 to {}",
                c.name,
                count - 1
            ));
        }
        Ok(v)
    }
}
impl ToImm for u8 {
    fn to_imm(&self, _: &'static str, out: &mut Out) -> bool {
        out.pos.push(Imm::Num(*self as i128));
        true
    }
}

/// Shuffle lanes: 16 picks from the 32 bytes of both inputs.
impl FromImm for [u8; 16] {
    fn from_imm(field: &'static str, c: &mut Cursor) -> R<Self> {
        let mut out = [0u8; 16];
        for b in &mut out {
            let n = c.num(field)?;
            *b = fit(c.name, field, n)?;
            if *b >= 32 {
                return Err(format!(
                    "{}: lane {b} is out of range; it picks from lanes 0 to 31",
                    c.name
                ));
            }
        }
        Ok(out)
    }
}
impl ToImm for [u8; 16] {
    fn to_imm(&self, _: &'static str, out: &mut Out) -> bool {
        out.pos.extend(self.iter().map(|b| Imm::Num(*b as i128)));
        true
    }
}

/// `v128.const[i32x4, 1, -2, 3, 4]`: a lane shape, then each lane, lowest first.
/// A lane takes its signed or unsigned range.
impl FromImm for wasmparser::V128 {
    fn from_imm(field: &'static str, c: &mut Cursor) -> R<Self> {
        let shape = c.word(field)?;
        let bits: u32 = match shape {
            "i8x16" => 8,
            "i16x8" => 16,
            "i32x4" => 32,
            "i64x2" => 64,
            _ => {
                return Err(format!(
                    "{}: lane shape must be i8x16, i16x8, i32x4 or i64x2, found '{shape}'",
                    c.name
                ));
            }
        };
        let mut v: u128 = 0;
        for lane in 0..128 / bits {
            let n = c.num(field)?;
            let (lo, hi) = (-(1i128 << (bits - 1)), (1i128 << bits) - 1);
            if n < lo || n > hi {
                return Err(format!("{}: {n} does not fit in a {bits}-bit lane", c.name));
            }
            let mask = (1u128 << bits) - 1;
            v |= ((n as u128) & mask) << (lane * bits);
        }
        Ok(wasmparser::V128::from(v))
    }
}
impl ToImm for wasmparser::V128 {
    fn to_imm(&self, _: &'static str, out: &mut Out) -> bool {
        out.pos.push(Imm::Word("i32x4".into()));
        let b = self.bytes();
        out.pos.extend(
            b.chunks(4)
                .map(|l| Imm::Num(i32::from_le_bytes([l[0], l[1], l[2], l[3]]) as i128)),
        );
        true
    }
}

/// Memory ordering: sequentially consistent unless `[acqrel]` is written.
impl FromImm for Ordering {
    fn from_imm(_: &'static str, c: &mut Cursor) -> R<Self> {
        match c.pos.get(c.next) {
            Some(Imm::Word(w)) if w == "acqrel" => {
                c.next += 1;
                Ok(Ordering::AcqRel)
            }
            Some(Imm::Word(w)) if w == "seqcst" => {
                c.next += 1;
                Ok(Ordering::SeqCst)
            }
            _ => Ok(Ordering::SeqCst),
        }
    }
}
impl ToImm for Ordering {
    fn to_imm(&self, _: &'static str, out: &mut Out) -> bool {
        if let Ordering::AcqRel = self {
            out.pos.push(Imm::Word("acqrel".into()));
        }
        true
    }
}

impl FromImm for MemArg {
    fn from_imm(_: &'static str, c: &mut Cursor) -> R<Self> {
        let offset = c.key_num("offset")?.unwrap_or(0);
        let align = match c.key_num("align")? {
            None => c.natural,
            Some(a) if a.is_power_of_two() && a.trailing_zeros() <= c.natural => a.trailing_zeros(),
            Some(a) => {
                return Err(format!(
                    "{}: align={a} must be a power of two no larger than {}",
                    c.name,
                    1u64 << c.natural
                ));
            }
        };
        let mem = match c.key("mem") {
            None => 0,
            Some(imm) => c.index(Space::Memory, "mem", imm)?,
        };
        Ok(MemArg {
            align: align as u8,
            max_align: c.natural as u8,
            offset,
            target: MemArgTarget::Memory(mem),
            ordering: None,
        })
    }
}
impl ToImm for MemArg {
    fn index_of(&self) -> Option<u32> {
        match self.target {
            MemArgTarget::Memory(m) => Some(m),
            _ => None,
        }
    }

    fn to_imm(&self, _: &'static str, out: &mut Out) -> bool {
        let MemArgTarget::Memory(mem) = self.target else {
            return false;
        };
        if self.ordering.is_some() {
            return false;
        }
        if self.offset != 0 {
            out.keys
                .push(("offset".into(), Imm::Num(self.offset as i128)));
        }
        if self.align as u32 != out.natural {
            out.keys
                .push(("align".into(), Imm::Num(1i128 << self.align)));
        }
        if mem != 0 {
            let v = out.index(Space::Memory, mem);
            out.keys.push(("mem".into(), v));
        }
        true
    }
}

/// Immediate kinds written with their own syntax, not in an instruction call.
macro_rules! not_yet {
    ($($t:ty),*) => {$(
        impl FromImm for $t {
            fn from_imm(field: &'static str, c: &mut Cursor) -> R<Self> {
                Err(format!("{}: immediate {field} is not supported in an instruction call yet", c.name))
            }
        }
        impl ToImm for $t {
            fn to_imm(&self, _: &'static str, _: &mut Out) -> bool {
                false
            }
        }
    )*};
}
/// wasmparser's abstract heap types, and back.
pub fn heap_of(h: wasmparser::HeapType) -> Option<Heap> {
    use wasmparser::AbstractHeapType as A;
    let wasmparser::HeapType::Abstract { shared: false, ty } = h else {
        return None;
    };
    Some(match ty {
        A::Func => Heap::Func,
        A::Extern => Heap::Extern,
        A::Any => Heap::Any,
        A::Eq => Heap::Eq,
        A::I31 => Heap::I31,
        A::Struct => Heap::Struct,
        A::Array => Heap::Array,
        A::Exn => Heap::Exn,
        A::None => Heap::None,
        A::NoFunc => Heap::NoFunc,
        A::NoExtern => Heap::NoExtern,
        A::NoExn => Heap::NoExn,
        _ => return None,
    })
}

pub fn wasm_heap(h: Heap) -> wasmparser::HeapType {
    use wasmparser::AbstractHeapType as A;
    let ty = match h {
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
        Heap::Type(_) => unreachable!("declared types go through ModTypes::wasm_heap"),
    };
    wasmparser::HeapType::Abstract { shared: false, ty }
}

/// A reference type written as words, such as `funcref` or `ref null Point`,
/// for the encoder: declared types become indexes.
fn ref_imm(field: &'static str, c: &mut Cursor) -> R<wasmparser::RefType> {
    let w = c.word(field)?;
    ref_from_word(w, c)
}

fn ref_from_word(w: &str, c: &Cursor) -> R<wasmparser::RefType> {
    let r = RefTy::from_words(&w.split(' ').collect::<Vec<_>>())
        .ok_or_else(|| format!("{}: '{w}' is not a reference type", c.name))?;
    let heap = heap_imm(c, r.heap)?;
    wasmparser::RefType::new(r.nullable, heap)
        .ok_or_else(|| format!("{}: type index too large", c.name))
}

fn heap_imm(c: &Cursor, h: Heap) -> R<wasmparser::HeapType> {
    Ok(match h {
        Heap::Type(n) => wasmparser::HeapType::Concrete(wasmparser::UnpackedIndex::Module(
            (c.resolve)(Space::Type, n).ok_or_else(|| format!("{}: unknown type '{n}'", c.name))?,
        )),
        _ => wasm_heap(h),
    })
}

/// The word for a heap type in an immediate: `func`, or a declared type's name.
fn heap_word(h: wasmparser::HeapType, out: &Out) -> Option<String> {
    match h {
        wasmparser::HeapType::Concrete(wasmparser::UnpackedIndex::Module(i)) => {
            match out.index(Space::Type, i) {
                Imm::Word(w) => Some(w),
                Imm::Num(_) => None,
            }
        }
        _ => heap_of(h).map(|h| h.word().to_string()),
    }
}

fn ref_words(r: wasmparser::RefType, out: &Out) -> Option<String> {
    let h = heap_word(r.heap_type(), out)?;
    let abs = heap_of(r.heap_type());
    Some(match abs {
        Some(a) => RefTy {
            nullable: r.is_nullable(),
            heap: a,
        }
        .name()
        .to_string(),
        None if r.is_nullable() => format!("ref null {h}"),
        None => format!("ref {h}"),
    })
}

/// `ref.null[func]`, `ref.null[Point]`: a heap type is a word.
impl FromImm for wasmparser::HeapType {
    fn from_imm(field: &'static str, c: &mut Cursor) -> R<Self> {
        let w = c.word(field)?;
        let h = Heap::from_word(w)
            .or_else(|| (c.resolve)(Space::Type, w).map(|_| Heap::Type(crate::ast::intern(w))))
            .ok_or_else(|| {
                format!(
                    "{}: '{w}' is not a heap type (func, extern, any, ... or a declared type)",
                    c.name
                )
            })?;
        heap_imm(c, h)
    }
}
impl ToImm for wasmparser::HeapType {
    fn to_imm(&self, _: &'static str, out: &mut Out) -> bool {
        match heap_word(*self, out) {
            Some(w) => {
                out.pos.push(Imm::Word(w));
                true
            }
            None => false,
        }
    }
}

/// `ref.cast[ref null Point]`: a reference type, as its source words.
impl FromImm for wasmparser::RefType {
    fn from_imm(field: &'static str, c: &mut Cursor) -> R<Self> {
        ref_imm(field, c)
    }
}
impl ToImm for wasmparser::RefType {
    fn to_imm(&self, _: &'static str, out: &mut Out) -> bool {
        match ref_words(*self, out) {
            Some(w) => {
                out.pos.push(Imm::Word(w));
                true
            }
            None => false,
        }
    }
}

/// `select[funcref]`: a value type, written as its source type.
impl FromImm for wasmparser::ValType {
    fn from_imm(field: &'static str, c: &mut Cursor) -> R<Self> {
        use wasmparser::ValType as V;
        let w = c.word(field)?;
        Ok(match w {
            "int" => V::I32,
            "long" => V::I64,
            "float" => V::F32,
            "double" => V::F64,
            "v128" => V::V128,
            _ => V::Ref(ref_from_word(w, c)?),
        })
    }
}
impl ToImm for wasmparser::ValType {
    fn to_imm(&self, _: &'static str, out: &mut Out) -> bool {
        use wasmparser::ValType as V;
        let w = match self {
            V::I32 => "int".to_string(),
            V::I64 => "long".to_string(),
            V::F32 => "float".to_string(),
            V::F64 => "double".to_string(),
            V::V128 => "v128".to_string(),
            V::Ref(r) => match ref_words(*r, out) {
                Some(w) => w,
                None => return false,
            },
        };
        out.pos.push(Imm::Word(w));
        true
    }
}

not_yet!(
    wasmparser::Ieee32,
    wasmparser::Ieee64,
    wasmparser::BlockType,
    Vec<wasmparser::ValType>,
    wasmparser::ResumeTable,
    wasmparser::TryTable
);
impl<'a> FromImm for wasmparser::BrTable<'a> {
    fn from_imm(field: &'static str, c: &mut Cursor) -> R<Self> {
        Err(format!(
            "{}: immediate {field} is not supported in an instruction call",
            c.name
        ))
    }
}
impl ToImm for wasmparser::BrTable<'_> {
    fn to_imm(&self, _: &'static str, _: &mut Out) -> bool {
        false
    }
}

macro_rules! build_and_describe {
    ($( @$proposal:ident $op:ident $({ $($arg:ident: $argty:ty),* })? => $visit:ident ($($ann:tt)*) )*) => {
        fn build_operator<'a>(variant: &str, c: &mut Cursor) -> R<Operator<'a>> {
            match variant {
                $(stringify!($op) => Ok(Operator::$op $({ $($arg: <$argty as FromImm>::from_imm(stringify!($arg), c)?),* })?),)*
                _ => Err(format!("{}: unknown instruction", c.name)),
            }
        }

        fn describe_with(op: &Operator, out: &mut Out) -> Option<&'static str> {
            #[allow(unused_variables)]
            match op {
                $(Operator::$op $({ $($arg),* })? => {
                    let ok = true $($(&& ToImm::to_imm($arg, stringify!($arg), out))*)?;
                    ok.then_some(stringify!($op))
                })*
                _ => None,
            }
        }

        /// The memories and tables an instruction names: (field, index).
        fn index_fields(op: &Operator) -> Vec<(&'static str, u32)> {
            #[allow(unused_variables, unused_mut)]
            match op {
                $(Operator::$op $({ $($arg),* })? => {
                    let mut v = Vec::new();
                    $($(
                        let f = stringify!($arg);
                        if matches!(f, "memarg" | "mem" | "dst_mem" | "src_mem" | "table" | "dst_table" | "src_table" | "table_index")
                            && let Some(i) = ToImm::index_of($arg)
                        {
                            v.push((f, i));
                        }
                    )*)?
                    v
                })*
                _ => vec![],
            }
        }

        fn variant_of(op: &Operator) -> &'static str {
            match op {
                $(Operator::$op { .. } => stringify!($op),)*
                _ => "",
            }
        }
    };
}
wasmparser::for_each_operator!(build_and_describe);

/// The text name and immediates of a parsed instruction, with items named by `name_of`.
pub fn describe(
    op: &Operator,
    name_of: NameOf,
    m: &ModTypes,
) -> Option<(&'static str, Vec<Imm>, Vec<(String, Imm)>)> {
    let variant = variant_of(op);
    let name = variant_name(variant)?;
    let natural = row(name).map_or(0, |r| r.align);
    let mut out = Out {
        pos: vec![],
        keys: vec![],
        natural,
        name_of,
        m,
        last_type: None,
    };
    describe_with(op, &mut out)?;
    // `ref.test[ref null T]`: the immediate says which of the two variants it is.
    if let Some(nullable) = test_or_cast_nullable(variant)
        && let Some(Imm::Word(h)) = out.pos.first()
    {
        let words = if nullable {
            match Heap::from_word(h) {
                Some(a) => RefTy {
                    nullable: true,
                    heap: a,
                }
                .name()
                .to_string(),
                None => format!("ref null {h}"),
            }
        } else {
            format!("ref {h}")
        };
        out.pos[0] = Imm::Word(words);
    }
    Some((name, out.pos, out.keys))
}

/// For ref.test and ref.cast: whether the variant allows null.
fn test_or_cast_nullable(variant: &str) -> Option<bool> {
    match variant {
        "RefTestNullable" | "RefCastNullable" => Some(true),
        "RefTestNonNull" | "RefCastNonNull" => Some(false),
        _ => None,
    }
}

/// Builds the instruction `name[imms; keys]` for the encoder, with its types.
pub fn build(
    name: &str,
    imms: &[Imm],
    keys: &[(String, Imm)],
    resolve: Resolve,
    m: &ModTypes,
) -> R<(wasm_encoder::Instruction<'static>, Sig)> {
    let (variant, natural) = match row(name) {
        Some(r) => (r.variant, r.align),
        None => match CALLABLE_SPECIALS.iter().find(|(n, _)| *n == name) {
            Some((_, v)) => (*v, 0),
            None if is_special(name) => {
                return Err(format!(
                    "{name} cannot be written as an instruction call yet"
                ));
            }
            None => return Err(format!("unknown instruction '{name}'")),
        },
    };
    // ref.test and ref.cast: the reference type picks the variant; the
    // instruction itself names only the heap type.
    let heap_imm;
    let (variant, imms) = match (variant, imms) {
        ("RefTestNullable" | "RefCastNullable", [Imm::Word(w)]) => {
            let r = RefTy::from_words(&w.split(' ').collect::<Vec<_>>()).ok_or_else(|| {
                format!("{name}: '{w}' is not a reference type; write {name}[ref {w}] or {name}[ref null {w}]")
            })?;
            heap_imm = [Imm::Word(r.heap.word().to_string())];
            let v = match (variant, r.nullable) {
                ("RefTestNullable", false) => "RefTestNonNull",
                ("RefCastNullable", false) => "RefCastNonNull",
                (v, _) => v,
            };
            (v, &heap_imm[..])
        }
        ("RefTestNullable" | "RefCastNullable", _) => {
            return Err(format!(
                "{name} takes a reference type: {name}[ref null T] or {name}[ref T]"
            ));
        }
        _ => (variant, imms),
    };
    let mut c = Cursor {
        name,
        pos: imms,
        next: 0,
        keys,
        used: vec![],
        natural,
        resolve,
        m,
        last_type: None,
    };
    let op = build_operator(variant, &mut c)?;
    c.finish()?;
    let s = sig(&op, m).ok_or_else(|| format!("{name}: its immediates do not fit this module"))?;
    check_mutable(name, &op, m)?;
    let i = RoundtripReencoder
        .instruction(op)
        .map_err(|e| format!("{name}: {e}"))?;
    Ok((i, s))
}

/// Writing to a struct field or array needs it declared `mut`.
fn check_mutable(name: &str, op: &Operator, m: &ModTypes) -> R<()> {
    let array = |t: u32| -> R<()> {
        match m.array_elem(t) {
            Some(f) if !f.mutable => Err(format!(
                "{name}: the elements of {} are not mut",
                m.names[t as usize]
            )),
            _ => Ok(()),
        }
    };
    match *op {
        Operator::StructSet {
            struct_type_index: t,
            field_index: f,
        } => match m.struct_fields(t).and_then(|fs| fs.get(f as usize)) {
            Some(fv) if !fv.mutable => Err(format!(
                "{name}: field {} of {} is not mut",
                m.fields
                    .get(t as usize)
                    .and_then(|fs| fs.get(f as usize))
                    .map_or(f.to_string(), |n| n.to_string()),
                m.names[t as usize]
            )),
            _ => Ok(()),
        },
        Operator::ArraySet {
            array_type_index: t,
        }
        | Operator::ArrayFill {
            array_type_index: t,
        }
        | Operator::ArrayCopy {
            array_type_index_dst: t,
            ..
        }
        | Operator::ArrayInitData {
            array_type_index: t,
            ..
        }
        | Operator::ArrayInitElem {
            array_type_index: t,
            ..
        } => array(t),
        _ => Ok(()),
    }
}

/// Builds an instruction that takes no immediates, such as `i32.add`.
pub fn plain(name: &str) -> R<wasm_encoder::Instruction<'static>> {
    let no = |_: Space, _: &str| None;
    build(name, &[], &[], &no, &ModTypes::default()).map(|x| x.0)
}

/// The table row for a parsed instruction.
pub fn row_of(op: &Operator) -> Option<&'static Row> {
    by_variant().get(variant_of(op)).copied()
}
