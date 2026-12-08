//! Generates `src/op_table.rs`: the text name, argument types and result types
//! of every wasm instruction whose types do not depend on module contents.
//!
//! wasmparser lists every instruction (`for_each_operator!`) but not its types.
//! For each instruction this builds tiny modules that apply it to every
//! combination of number and vector types, and asks wasmparser's validator which
//! one is valid. The text name comes from printing the module with wasmprinter.
//!
//! Run after upgrading wasmparser:
//!     GEN_OPS=1 cargo test --release --test gen_ops

use std::borrow::Cow;
use std::fmt::Write as _;
use wasm_encoder::reencode::{Reencode, RoundtripReencoder};
use wasmparser::{BlockType, HeapType, MemArg, MemArgTarget, Operator, Ordering, V128, ValType};

trait Probe: Sized {
    /// A sample value for an immediate. `align` is used for memory arguments.
    fn probe(align: u8) -> Option<Self>;
}

macro_rules! probe_value {
    ($($t:ty => $e:expr;)*) => {
        $(impl Probe for $t {
            fn probe(_align: u8) -> Option<Self> { $e }
        })*
    };
}

probe_value! {
    u8 => Some(0);
    u32 => Some(0);
    i32 => Some(0);
    i64 => Some(0);
    [u8; 16] => Some([0; 16]);
    Ordering => Some(Ordering::SeqCst);
    V128 => Some(V128::from(0u128));
    wasmparser::Ieee32 => Some(wasmparser::Ieee32::from(0.0f32));
    wasmparser::Ieee64 => Some(wasmparser::Ieee64::from(0.0f64));
    BlockType => Some(BlockType::Empty);
    ValType => Some(ValType::I32);
    Vec<ValType> => Some(vec![]);
    HeapType => Some(HeapType::Abstract { shared: false, ty: wasmparser::AbstractHeapType::Func });
    wasmparser::ResumeTable => None;
    wasmparser::TryTable => None;
    wasmparser::RefType => None;
}

impl Probe for MemArg {
    fn probe(align: u8) -> Option<Self> {
        Some(MemArg {
            align,
            max_align: align,
            offset: 0,
            target: MemArgTarget::Memory(0),
            ordering: None,
        })
    }
}

impl<'a> Probe for wasmparser::BrTable<'a> {
    fn probe(_align: u8) -> Option<Self> {
        None
    }
}

struct OpInfo<'a> {
    variant: &'static str,
    op: Option<Operator<'a>>,
    fields: Vec<&'static str>,
    arity: &'static str,
}

macro_rules! all_ops {
    ($( @$proposal:ident $op:ident $({ $($arg:ident: $argty:ty),* })? => $visit:ident ($($ann:tt)*) )*) => {
        fn all_ops<'a>(align: u8) -> Vec<OpInfo<'a>> {
            vec![$(
                OpInfo {
                    variant: stringify!($op),
                    op: (|| -> Option<Operator<'a>> {
                        Some(Operator::$op $({ $($arg: <$argty as Probe>::probe(align)?),* })?)
                    })(),
                    fields: vec![$($(stringify!($arg)),*)?],
                    arity: stringify!($($ann)*),
                },
            )*]
        }
    };
}
wasmparser::for_each_operator!(all_ops);

/// Immediates whose meaning does not change an instruction's types.
const SAFE_FIELDS: &[&str] = &[
    "memarg",
    "lane",
    "lanes",
    "ordering",
    "value",
    "mem",
    "dst_mem",
    "src_mem",
    "data_index",
    "elem_index",
];

const TYPES: [ValType; 5] = [
    ValType::I32,
    ValType::I64,
    ValType::F32,
    ValType::F64,
    ValType::V128,
];

fn enc(v: ValType) -> wasm_encoder::ValType {
    match v {
        ValType::I32 => wasm_encoder::ValType::I32,
        ValType::I64 => wasm_encoder::ValType::I64,
        ValType::F32 => wasm_encoder::ValType::F32,
        ValType::F64 => wasm_encoder::ValType::F64,
        ValType::V128 => wasm_encoder::ValType::V128,
        _ => unreachable!(),
    }
}

fn module(op: &Operator, params: &[ValType], results: &[ValType], shared: bool) -> Vec<u8> {
    use wasm_encoder::*;
    let mut m = Module::new();
    let mut types = TypeSection::new();
    types.ty().function(
        params.iter().map(|v| enc(*v)),
        results.iter().map(|v| enc(*v)),
    );
    m.section(&types);
    let mut funcs = FunctionSection::new();
    funcs.function(0);
    m.section(&funcs);
    let mut mems = MemorySection::new();
    mems.memory(MemoryType {
        minimum: 1,
        maximum: Some(1),
        memory64: false,
        shared,
        page_size_log2: None,
    });
    m.section(&mems);
    let mut elems = ElementSection::new();
    elems.passive(Elements::Functions(Cow::Borrowed(&[0])));
    m.section(&elems);
    m.section(&DataCountSection { count: 1 });
    let mut code = CodeSection::new();
    let mut f = Function::new([]);
    for i in 0..params.len() {
        f.instruction(&Instruction::LocalGet(i as u32));
    }
    f.instruction(&RoundtripReencoder.instruction(op.clone()).unwrap());
    f.instruction(&Instruction::End);
    code.function(&f);
    m.section(&code);
    let mut data = DataSection::new();
    data.passive([1u8]);
    m.section(&data);
    m.finish()
}

fn valid(bytes: &[u8]) -> bool {
    wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all())
        .validate_all(bytes)
        .is_ok()
}

/// Every list of `n` types.
fn combos(n: usize) -> Vec<Vec<ValType>> {
    let mut out = vec![vec![]];
    for _ in 0..n {
        out = out
            .into_iter()
            .flat_map(|c| TYPES.iter().map(move |t| [c.clone(), vec![*t]].concat()))
            .collect();
    }
    out
}

/// The printed name of the instruction after the `nparams` local.gets.
fn mnemonic(bytes: &[u8], nparams: usize) -> String {
    let Ok(text) = wasmprinter::print_bytes(bytes) else {
        return String::new();
    };
    let mut lines = text
        .lines()
        .map(str::trim)
        .skip_while(|t| !t.starts_with("(func"))
        .skip(1 + nparams);
    let word = lines
        .next()
        .and_then(|t| t.split_whitespace().next())
        .unwrap_or("");
    if word.starts_with(|c: char| c.is_ascii_lowercase()) {
        word.to_string()
    } else {
        String::new()
    }
}

fn ty_name(v: &ValType) -> &'static str {
    match v {
        ValType::I32 => "I32",
        ValType::I64 => "I64",
        ValType::F32 => "F32",
        ValType::F64 => "F64",
        ValType::V128 => "V128",
        _ => unreachable!(),
    }
}

#[test]
fn generate_op_table() {
    if std::env::var("GEN_OPS").is_err() {
        eprintln!("skipped: set GEN_OPS=1 to regenerate src/op_table.rs");
        return;
    }
    let by_align: Vec<Vec<OpInfo>> = (0..=4).map(all_ops).collect();
    let mut rows = String::new();
    let mut special = String::new();
    let (mut n_rows, mut n_special) = (0, 0);
    for (k, info) in by_align[0].iter().enumerate() {
        let words: Vec<&str> = info.arity.split_whitespace().collect();
        let fixed = !words.contains(&"custom");
        let safe = info.fields.iter().all(|f| SAFE_FIELDS.contains(f));
        let mut found: Option<(Vec<ValType>, Vec<ValType>, bool)> = None;
        let mut name = String::new();
        // Atomics accept only their natural alignment, so try every one.
        let aligns: Vec<usize> = if info.fields.contains(&"memarg") {
            (0..=4).collect()
        } else {
            vec![0]
        };
        if let (true, true, Some(_)) = (fixed, safe, &info.op) {
            let nums: Vec<usize> = words.iter().filter_map(|w| w.parse().ok()).collect();
            let (nin, nout) = (nums[0], nums[1]);
            'outer: for shared in [false, true] {
                let mut hits = Vec::new();
                for p in combos(nin) {
                    for r in combos(nout) {
                        let ok = aligns.iter().any(|a| {
                            by_align[*a][k]
                                .op
                                .as_ref()
                                .is_some_and(|op| valid(&module(op, &p, &r, shared)))
                        });
                        if ok {
                            hits.push((p.clone(), r));
                        }
                    }
                }
                if hits.len() == 1 {
                    let (p, r) = hits.pop().unwrap();
                    found = Some((p, r, shared));
                    break 'outer;
                }
                if hits.len() > 1 {
                    break 'outer;
                }
            }
        }
        if let Some(op) = &info.op {
            let (p, r, s) = found.clone().unwrap_or_default();
            name = mnemonic(&module(op, &p, &r, s), p.len());
        }
        match found {
            Some((p, r, shared)) => {
                // The natural alignment is the largest one the validator accepts.
                let mut align = 0;
                if info.fields.contains(&"memarg") {
                    for (a, ops) in by_align.iter().enumerate() {
                        if ops[k]
                            .op
                            .as_ref()
                            .is_some_and(|op| valid(&module(op, &p, &r, shared)))
                        {
                            align = a;
                        }
                    }
                }
                let mem = info
                    .fields
                    .iter()
                    .any(|f| matches!(*f, "memarg" | "mem" | "dst_mem" | "src_mem"));
                let ps: Vec<&str> = p.iter().map(ty_name).collect();
                let rs: Vec<&str> = r.iter().map(ty_name).collect();
                writeln!(
                    rows,
                    "    Row {{ variant: \"{}\", name: \"{name}\", params: &[{}], results: &[{}], align: {align}, mem: {mem} }},",
                    info.variant,
                    ps.join(", "),
                    rs.join(", ")
                )
                .unwrap();
                n_rows += 1;
            }
            None => {
                writeln!(special, "    (\"{}\", \"{name}\"),", info.variant).unwrap();
                n_special += 1;
            }
        }
    }
    let out = format!(
        "// Generated by tests/gen_ops.rs from wasmparser's instruction list. Do not edit.\n\
         // Regenerate: GEN_OPS=1 cargo test --release --test gen_ops\n\n\
         use crate::ast::Val::{{self, *}};\n\n\
         /// An instruction whose types are fixed: wasmparser variant, text name,\n\
         /// argument and result types, natural alignment (log2) for loads and stores, and whether it uses a memory.\n\
         pub struct Row {{\n    pub variant: &'static str,\n    pub name: &'static str,\n    \
         pub params: &'static [Val],\n    pub results: &'static [Val],\n    pub align: u32,\n    pub mem: bool,\n}}\n\n\
         /// {n_rows} instructions.\n\
         pub static OPS: &[Row] = &[\n{rows}];\n\n\
         /// {n_special} instructions whose types depend on the module (locals, globals, functions,\n\
         /// tables, references, GC types, exceptions) or that are control flow: (variant, text name).\n\
         pub static SPECIAL: &[(&str, &str)] = &[\n{special}];\n"
    );
    std::fs::write("src/op_table.rs", out).unwrap();
    eprintln!("wrote src/op_table.rs: {n_rows} typed instructions, {n_special} special");
}
