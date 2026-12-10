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

/// Source text to a wasm binary.
pub fn compile_source(src: &str, mode: Mode) -> Result<Vec<u8>, String> {
    let mut m = parser::parse(src)?;
    // Consts and build blocks are worked out first, so the rest sees plain literals and data.
    comptime::resolve(&mut m)?;
    // The exact compile type-checks everything, including code the optimizer
    // would remove, so errors never depend on the mode.
    let exact = compile::compile(&m)?;
    match mode {
        Mode::Exact => Ok(exact),
        Mode::Optimize => {
            let mut m = m;
            opt::optimize(&mut m);
            compile::compile_with(&m, true)
                .map_err(|e| format!("internal error in the optimizer: {e}"))
        }
    }
}

/// The report on what the optimizer left undone (calls it kept, and why) and on what each loop does per pass,
/// for finding where to look when code is slower than it should be. See `opt::optimize_explained` and `loops`.
pub fn report(src: &str) -> Result<String, String> {
    let mut m = parser::parse(src)?;
    comptime::resolve(&mut m)?;
    // the same checks as a build, so a report is only made for code that compiles
    compile::compile(&m)?;
    let notes = opt::optimize_explained(&mut m);
    let mut out = String::from(
        "optimizer:
",
    );
    if notes.is_empty() {
        out.push_str(
            "  every call was inlined; nothing to report
",
        );
    }
    for n in notes {
        out.push_str(&format!(
            "  {n}
"
        ));
    }
    out.push_str(
        "
loops (after optimizing; one pass, loops inside it counted on their own):
",
    );
    out.push_str(&loops::report(&m));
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
