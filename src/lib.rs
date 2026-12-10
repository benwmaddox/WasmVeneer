//! WasmVeneer: a thin, nicer syntax over WebAssembly.
//!
//! Source compiles to a wasm binary (and so to wat), and wasm or wat
//! decompiles back to source.

pub mod ast;
pub mod compile;
pub mod comptime;
pub mod decompile;
pub mod instr;
pub mod lexer;
pub mod loops;
pub mod op_table;
pub mod opt;
pub mod parser;
mod place;
pub mod print;
pub mod types;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Every function and instruction as written. Decompiled code compiles
    /// back to the same bytes in this mode.
    Exact,
    /// Inline, fold constants and drop unreachable functions.
    Optimize,
}

pub use opt::Goal;

/// Source text to a wasm binary. `Mode::Optimize` optimizes with no goal (`Goal::Balanced`).
pub fn compile_source(src: &str, mode: Mode) -> Result<Vec<u8>, String> {
    match mode {
        Mode::Exact => compile_checked(src).map(|(_, wasm)| wasm),
        Mode::Optimize => compile_for(src, Goal::Balanced),
    }
}

/// Source text to an optimized wasm binary, inlining for `goal` (see `Goal`).
pub fn compile_for(src: &str, goal: Goal) -> Result<Vec<u8>, String> {
    let (mut m, _) = compile_checked(src)?;
    opt::optimize_for(&mut m, goal);
    compile::compile_with(&m, true).map_err(|e| format!("internal error in the optimizer: {e}"))
}

/// Parses, works out consts and build blocks, and compiles exactly: the module and its exact binary.
fn compile_checked(src: &str) -> Result<(ast::Module, Vec<u8>), String> {
    let mut m = parser::parse(src)?;
    // Consts and build blocks are worked out first, so the rest sees plain literals and data.
    comptime::resolve(&mut m)?;
    // The exact compile type-checks everything, including code the optimizer
    // would remove, so errors never depend on the mode.
    let exact = compile::compile(&m)?;
    Ok((m, exact))
}

/// The report for `goal`: what the optimizer left undone and why, in a speed part (calls kept, and what each
/// loop does per pass) and a size part (what inlining did to the bytes, functions removed, data segments, and
/// where the bytes go). The speed goal shows the speed part, the size goal the size part, no goal both.
pub fn report(src: &str, goal: Goal) -> Result<String, String> {
    let (mut m, _) = compile_checked(src)?;
    let notes = opt::optimize_for(&mut m, goal);
    let wasm = compile::compile_with(&m, true).map_err(|e| format!("internal error in the optimizer: {e}"))?;
    let mut out = format!("goal: {}\n", goal.name());
    let line = |out: &mut String, text: &str| {
        out.push_str("  ");
        out.push_str(text);
        out.push_str("\n");
    };
    if goal != Goal::Size {
        out.push_str("\nspeed:\n");
        if notes.speed.is_empty() {
            line(&mut out, "every call was inlined");
        }
        for n in &notes.speed {
            line(&mut out, n);
        }
        out.push_str("\nspeed: loops (after optimizing; one pass, loops inside it counted on their own):\n");
        out.push_str(&loops::report(&m));
    }
    if goal != Goal::Speed {
        out.push_str("\nsize:\n");
        for n in &notes.size {
            line(&mut out, n);
        }
        for n in size_breakdown(&wasm)? {
            line(&mut out, &n);
        }
    }
    Ok(out)
}

/// Where a module's bytes go: the total as shipped (no custom sections), the names section, the data, and the
/// largest function bodies.
fn size_breakdown(wasm: &[u8]) -> Result<Vec<String>, String> {
    let shipped = without_custom_sections(wasm)?.len();
    let mut names_bytes = 0;
    let mut data_bytes = 0;
    let mut imported_funcs = 0u32;
    let mut bodies: Vec<(u32, usize)> = vec![];
    let mut func_names: std::collections::HashMap<u32, String> = std::collections::HashMap::new();
    let mut export_names: std::collections::HashMap<u32, String> = std::collections::HashMap::new();
    for p in wasmparser::Parser::new(0).parse_all(wasm) {
        match p.map_err(|e| e.to_string())? {
            wasmparser::Payload::ImportSection(r) => {
                for imp in r.into_imports() {
                    if let wasmparser::TypeRef::Func(_) = imp.map_err(|e| e.to_string())?.ty {
                        imported_funcs += 1;
                    }
                }
            }
            // exported functions may have no debug name; their export name will do
            wasmparser::Payload::ExportSection(r) => {
                for e in r {
                    let e = e.map_err(|e| e.to_string())?;
                    if e.kind == wasmparser::ExternalKind::Func {
                        export_names.entry(e.index).or_insert_with(|| e.name.to_string());
                    }
                }
            }
            wasmparser::Payload::DataSection(r) => data_bytes += r.range().end - r.range().start,
            wasmparser::Payload::CodeSectionEntry(body) => {
                bodies.push((imported_funcs + bodies.len() as u32, (body.range().end - body.range().start) as usize))
            }
            wasmparser::Payload::CustomSection(c) if c.name() == "name" => {
                names_bytes += (c.range().end - c.range().start) as usize;
                if let wasmparser::KnownCustom::Name(r) = c.as_known() {
                    for sub in r.into_iter().flatten() {
                        if let wasmparser::Name::Function(map) = sub {
                            for n in map.into_iter().flatten() {
                                func_names.insert(n.index, n.name.to_string());
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let code: usize = bodies.iter().map(|b| b.1).sum();
    let mut out = vec![format!(
        "{shipped} bytes as shipped: {code} in function bodies, {data_bytes} in data, the rest in types, \
         imports, exports and the like"
    )];
    if names_bytes > 0 {
        out.push(format!("plus {names_bytes} bytes of debug names, which build --strip-names leaves out"));
    }
    bodies.sort_by(|a, b| b.1.cmp(&a.1));
    let largest: Vec<String> = bodies
        .iter()
        .take(5)
        .map(|(i, n)| match func_names.get(i).or(export_names.get(i)) {
            Some(name) => format!("{name} {n}"),
            None => format!("function {i} {n}"),
        })
        .collect();
    if !largest.is_empty() {
        out.push(format!("largest function bodies (bytes): {}", largest.join(", ")));
    }
    Ok(out)
}

/// A wasm binary, or wat text, to source text.
pub fn decompile_bytes(bytes: &[u8]) -> Result<String, String> {
    let wasm = wat::parse_bytes(bytes).map_err(|e| e.to_string())?;
    Ok(print::print(&decompile::decompile(&wasm)?))
}

/// A wasm binary to wat text.
pub fn to_wat(wasm: &[u8]) -> Result<String, String> {
    wasmprinter::print_bytes(wasm).map_err(|e| e.to_string())
}

/// Wat text with each line's byte offset, to find where a decompile error points.
pub fn to_wat_with_offsets(wasm: &[u8]) -> Result<String, String> {
    let mut out = String::new();
    wasmprinter::Config::new()
        .print_offsets(true)
        .print(wasm, &mut wasmprinter::PrintFmtWrite(&mut out))
        .map_err(|e| e.to_string())?;
    Ok(out)
}

/// Drops custom sections (such as names) so binaries from different tools
/// compare by what they do.
pub fn without_custom_sections(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut m = wasm_encoder::Module::new();
    for p in wasmparser::Parser::new(0).parse_all(bytes) {
        let p = p.map_err(|e| e.to_string())?;
        if let Some((id, range)) = p.as_section()
            && id != 0
        {
            let data = &bytes[range.start as usize..range.end as usize];
            m.section(&wasm_encoder::RawSection { id, data });
        }
    }
    Ok(m.finish())
}

/// The same module without its debug names (the `name` custom section): smaller, and runs the same.
/// Other custom sections stay.
pub fn without_names(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut m = wasm_encoder::Module::new();
    for p in wasmparser::Parser::new(0).parse_all(bytes) {
        let p = p.map_err(|e| e.to_string())?;
        if let wasmparser::Payload::CustomSection(c) = &p
            && c.name() == "name"
        {
            continue;
        }
        if let Some((id, range)) = p.as_section() {
            let data = &bytes[range.start as usize..range.end as usize];
            m.section(&wasm_encoder::RawSection { id, data });
        }
    }
    Ok(m.finish())
}
