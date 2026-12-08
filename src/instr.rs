//! Every wasm instruction, as an instruction call: `name[immediates](args)`.
//!
//! `op_table.rs` (generated) gives names and types. This file builds and reads
//! instructions for any wasmparser variant with one macro over wasmparser's own
//! instruction list, so nothing here is written per instruction.
//!
//! Immediates are positional, in the order the binary format lists them, except
//! these named ones, which may be left out:
//! - `offset=` (default 0) and `align=` (in bytes; default natural) on loads and stores
//! - `mem=`, `dst_mem=`, `src_mem=`: memory indexes (default 0)

use crate::ast::{Imm, Val};
pub use crate::op_table::Row;
use crate::op_table::{OPS, SPECIAL};
use std::collections::HashMap;
use std::sync::OnceLock;
use wasm_encoder::reencode::{Reencode, RoundtripReencoder};
use wasmparser::{MemArg, MemArgTarget, Operator, Ordering};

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

/// True for an instruction wasm has but WasmVeneer cannot write as a call yet.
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

/// True for comparisons and lane tests, whose 0-or-1 i32 result WasmVeneer types as `bool`.
pub fn returns_bool(name: &str) -> bool {
    let Some((prefix, op)) = name.split_once('.') else {
        return false;
    };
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

/// Reads immediates out of a call's brackets.
struct Cursor<'a> {
    name: &'a str,
    pos: &'a [Imm],
    next: usize,
    keys: &'a [(String, u64)],
    used: Vec<&'a str>,
    natural: u32,
}

type R<T> = Result<T, String>;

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

    fn key(&mut self, key: &'a str) -> Option<u64> {
        let v = self.keys.iter().find(|(k, _)| k == key).map(|(_, v)| *v);
        if v.is_some() {
            self.used.push(key);
        }
        v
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

fn fit<T: TryFrom<i128>>(name: &str, field: &str, v: i128) -> R<T> {
    T::try_from(v).map_err(|_| format!("{name}: {v} is out of range for {field}"))
}

trait FromImm: Sized {
    fn from_imm(field: &'static str, c: &mut Cursor) -> R<Self>;
}

trait ToImm {
    /// Adds this immediate to `pos` or `keys`; false when not supported yet.
    fn to_imm(
        &self,
        field: &'static str,
        natural: u32,
        pos: &mut Vec<Imm>,
        keys: &mut Vec<(String, u64)>,
    ) -> bool;
}

fn is_mem_field(field: &str) -> bool {
    matches!(field, "mem" | "dst_mem" | "src_mem")
}

impl FromImm for u32 {
    fn from_imm(field: &'static str, c: &mut Cursor) -> R<Self> {
        if is_mem_field(field) {
            return fit(c.name, field, c.key(field).unwrap_or(0) as i128);
        }
        let n = c.num(field)?;
        fit(c.name, field, n)
    }
}
impl ToImm for u32 {
    fn to_imm(
        &self,
        field: &'static str,
        _: u32,
        pos: &mut Vec<Imm>,
        keys: &mut Vec<(String, u64)>,
    ) -> bool {
        if is_mem_field(field) {
            if *self != 0 {
                keys.push((field.to_string(), *self as u64));
            }
        } else {
            pos.push(Imm::Num(*self as i128));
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
            fn to_imm(&self, _: &'static str, _: u32, pos: &mut Vec<Imm>, _: &mut Vec<(String, u64)>) -> bool {
                pos.push(Imm::Num(*self as i128));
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
    fn to_imm(
        &self,
        _: &'static str,
        _: u32,
        pos: &mut Vec<Imm>,
        _: &mut Vec<(String, u64)>,
    ) -> bool {
        pos.push(Imm::Num(*self as i128));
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
    fn to_imm(
        &self,
        _: &'static str,
        _: u32,
        pos: &mut Vec<Imm>,
        _: &mut Vec<(String, u64)>,
    ) -> bool {
        pos.extend(self.iter().map(|b| Imm::Num(*b as i128)));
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
            let mask = if bits == 128 {
                u128::MAX
            } else {
                (1u128 << bits) - 1
            };
            v |= ((n as u128) & mask) << (lane * bits);
        }
        Ok(wasmparser::V128::from(v))
    }
}
impl ToImm for wasmparser::V128 {
    fn to_imm(
        &self,
        _: &'static str,
        _: u32,
        pos: &mut Vec<Imm>,
        _: &mut Vec<(String, u64)>,
    ) -> bool {
        pos.push(Imm::Word("i32x4".into()));
        let b = self.bytes();
        pos.extend(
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
    fn to_imm(
        &self,
        _: &'static str,
        _: u32,
        pos: &mut Vec<Imm>,
        _: &mut Vec<(String, u64)>,
    ) -> bool {
        if let Ordering::AcqRel = self {
            pos.push(Imm::Word("acqrel".into()));
        }
        true
    }
}

impl FromImm for MemArg {
    fn from_imm(_: &'static str, c: &mut Cursor) -> R<Self> {
        let offset = c.key("offset").unwrap_or(0);
        let align = match c.key("align") {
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
        let mem = c.key("mem").unwrap_or(0);
        let mem = fit(c.name, "mem", mem as i128)?;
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
    fn to_imm(
        &self,
        _: &'static str,
        natural: u32,
        _: &mut Vec<Imm>,
        keys: &mut Vec<(String, u64)>,
    ) -> bool {
        let MemArgTarget::Memory(mem) = self.target else {
            return false;
        };
        if self.ordering.is_some() {
            return false;
        }
        if self.offset != 0 {
            keys.push(("offset".into(), self.offset));
        }
        if self.align as u32 != natural {
            keys.push(("align".into(), 1u64 << self.align));
        }
        if mem != 0 {
            keys.push(("mem".into(), mem as u64));
        }
        true
    }
}

/// Immediate kinds that need module-level names (types, tables, functions,
/// labels): those instructions are written with their own syntax instead.
macro_rules! not_yet {
    ($($t:ty),*) => {$(
        impl FromImm for $t {
            fn from_imm(field: &'static str, c: &mut Cursor) -> R<Self> {
                Err(format!("{}: immediate {field} is not supported in an instruction call yet", c.name))
            }
        }
        impl ToImm for $t {
            fn to_imm(&self, _: &'static str, _: u32, _: &mut Vec<Imm>, _: &mut Vec<(String, u64)>) -> bool {
                false
            }
        }
    )*};
}
not_yet!(
    wasmparser::Ieee32,
    wasmparser::Ieee64,
    wasmparser::BlockType,
    wasmparser::ValType,
    Vec<wasmparser::ValType>,
    wasmparser::HeapType,
    wasmparser::RefType,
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
    fn to_imm(
        &self,
        _: &'static str,
        _: u32,
        _: &mut Vec<Imm>,
        _: &mut Vec<(String, u64)>,
    ) -> bool {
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

        /// The variant name and immediates of a parsed instruction.
        pub fn describe(op: &Operator, natural: u32) -> Option<(&'static str, Vec<Imm>, Vec<(String, u64)>)> {
            #[allow(unused_mut, unused_variables)]
            match op {
                $(Operator::$op $({ $($arg),* })? => {
                    let mut pos = Vec::new();
                    let mut keys = Vec::new();
                    let ok = true $($(&& ToImm::to_imm($arg, stringify!($arg), natural, &mut pos, &mut keys))*)?;
                    ok.then_some((stringify!($op), pos, keys))
                })*
                _ => None,
            }
        }
    };
}
wasmparser::for_each_operator!(build_and_describe);

/// Builds the instruction `name[imms; keys]` for the encoder.
pub fn build(
    name: &str,
    imms: &[Imm],
    keys: &[(String, u64)],
) -> R<wasm_encoder::Instruction<'static>> {
    let row = row(name).ok_or_else(|| {
        if is_special(name) {
            format!("{name} is not supported as an instruction call yet")
        } else {
            format!("unknown instruction '{name}'")
        }
    })?;
    let mut c = Cursor {
        name,
        pos: imms,
        next: 0,
        keys,
        used: vec![],
        natural: row.align,
    };
    let op = build_operator(row.variant, &mut c)?;
    c.finish()?;
    RoundtripReencoder
        .instruction(op)
        .map_err(|e| format!("{name}: {e}"))
}

/// The table row for a parsed instruction.
pub fn row_of(op: &Operator) -> Option<&'static Row> {
    let (variant, _, _) = describe(op, 0)?;
    by_variant().get(variant).copied()
}

/// Wasm value types of a row as source types, for messages.
pub fn val_name(v: Val) -> &'static str {
    match v {
        Val::I32 => "i32",
        Val::I64 => "i64",
        Val::F32 => "f32",
        Val::F64 => "f64",
        Val::V128 => "v128",
    }
}
