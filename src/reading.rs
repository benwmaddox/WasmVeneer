//! Optional source views. Original binary indices keep navigation stable
//! across symbol shortening, imports and compiler-generated names.
use crate::ast::{Func, Item, Module};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write;
use wasmparser::{Operator, Parser, Payload};

mod flow;
mod lifetimes;
mod roles;
mod wrapper;

pub(crate) type Hints = HashMap<String, Vec<Option<String>>>;

pub(crate) fn recover(f: &mut Func, taken: &mut HashSet<String>, original: &HashMap<u32, String>) {
    flow::recover(f);
    lifetimes::split(f, taken);
    roles::name_parameters(f, taken, original);
}

// Only shorten Rust paths with a recognizable trailing symbol hash.
// The decompiler's normal allocator disambiguates duplicate short names.
pub(crate) fn short_name(s: &str) -> &str {
    for separator in ["::", "__"] {
        if let Some((path, hash)) = s.rsplit_once(separator)
            && hash.len() == 17
            && hash.starts_with('h')
            && hash[1..].bytes().all(|b| b.is_ascii_hexdigit())
            && !path.is_empty()
        {
            return path
                .rsplitn(3, separator)
                .nth(2)
                .map_or(path, |prefix| &path[prefix.len() + separator.len()..]);
        }
    }
    s
}

#[derive(Default)]
pub struct Options<'a> {
    pub readable: bool,
    pub wrapper: Option<&'a str>,
    pub show: Show<'a>,
}

#[derive(Default, Clone, Copy)]
pub enum Show<'a> {
    #[default]
    Module,
    Functions,
    Function(&'a str),
    Calls(&'a str),
}

struct Entry<'a> {
    name: &'a str,
    item: usize,
    size: Option<usize>,
    calls: BTreeSet<usize>,
    dynamic: usize,
}

fn index<'a>(module: &'a Module, wasm: &[u8]) -> Result<Vec<Entry<'a>>, String> {
    let mut entries = vec![];
    for (item, it) in module.items.iter().enumerate() {
        let name = match it {
            Item::Import(i) => &i.name,
            Item::Func(f) => &f.name,
            _ => continue,
        };
        entries.push(Entry {
            name,
            item,
            size: None,
            calls: BTreeSet::new(),
            dynamic: 0,
        });
    }
    let mut bodies = entries
        .iter_mut()
        .filter(|e| matches!(module.items[e.item], Item::Func(_)));
    for payload in Parser::new(0).parse_all(wasm) {
        if let Payload::CodeSectionEntry(body) = payload.map_err(|e| e.to_string())? {
            let entry = bodies.next().ok_or("missing function declaration")?;
            entry.size = Some((body.range().end - body.range().start) as usize);
            for op in body.get_operators_reader().map_err(|e| e.to_string())? {
                match op.map_err(|e| e.to_string())? {
                    Operator::Call { function_index } | Operator::ReturnCall { function_index } => {
                        entry.calls.insert(function_index as usize);
                    }
                    Operator::CallIndirect { .. }
                    | Operator::ReturnCallIndirect { .. }
                    | Operator::CallRef { .. }
                    | Operator::ReturnCallRef { .. } => entry.dynamic += 1,
                    _ => {}
                }
            }
        }
    }
    Ok(entries)
}

pub fn view(bytes: &[u8], options: &Options<'_>) -> Result<String, String> {
    let wasm = wat::parse_bytes(bytes).map_err(|e| e.to_string())?;
    let hints = options.wrapper.map(wrapper::names).unwrap_or_default();
    let readable = options.readable || options.wrapper.is_some();
    let module = crate::decompile::decompile_with(&wasm, readable.then_some(&hints))?;
    if matches!(options.show, Show::Module) {
        let mut text = crate::print::print(&module);
        if readable {
            text.insert_str(
                0,
                "// Reading view. Use the default decompile for exact rebuilds.\n",
            );
        }
        return Ok(text);
    }
    let entries = index(&module, &wasm)?;
    let mut out = String::new();
    if matches!(options.show, Show::Functions) {
        for (i, entry) in entries.iter().enumerate() {
            let size = entry
                .size
                .map_or_else(|| "import".to_string(), |s| format!("{s} B"));
            writeln!(out, "{i:>5}  {size:>9}  {}", entry.name).unwrap();
        }
        return Ok(out);
    }
    let (Show::Function(selector) | Show::Calls(selector)) = options.show else {
        unreachable!()
    };
    let idx = selector
        .parse::<usize>()
        .ok()
        .filter(|&i| i < entries.len())
        .or_else(|| entries.iter().position(|entry| entry.name == selector))
        .ok_or_else(|| {
            format!("unknown function {selector:?}. See --functions for names and indices")
        })?;
    let entry = &entries[idx];
    if matches!(options.show, Show::Function(_)) {
        return Ok(crate::print::print(&Module {
            items: vec![module.items[entry.item].clone()],
        }));
    }
    writeln!(out, "{idx}  {}", entry.name).unwrap();
    out.push_str("Direct callers\n");
    for (caller, e) in entries
        .iter()
        .enumerate()
        .filter(|(_, e)| e.calls.contains(&idx))
    {
        writeln!(out, "  {caller}  {}", e.name).unwrap();
    }
    out.push_str("Direct callees\n");
    for &callee in &entry.calls {
        writeln!(out, "  {callee}  {}", entries[callee].name).unwrap();
    }
    if entry.dynamic != 0 {
        writeln!(out, "Indirect call sites  {}", entry.dynamic).unwrap();
    }
    Ok(out)
}
