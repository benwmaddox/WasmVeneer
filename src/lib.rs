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
pub mod sizes;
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
    report_on(src, goal, None).map(|r| r.0)
}

/// A report on `new` and what changed since `old`: sizes, the functions that grew or shrank, and the hints and
/// suggestions that came or went. Each is a source (`.vn` text) or a built module (wasm bytes or wat text), as
/// `is_source` says; a source is built for `goal`.
pub fn report_against(
    new: (&[u8], bool),
    old: (&[u8], bool),
    goal: Goal,
) -> Result<String, String> {
    let run = |(bytes, is_source): (&[u8], bool)| -> Result<(String, Vec<u8>), String> {
        if is_source {
            let src = std::str::from_utf8(bytes).map_err(|_| "not UTF-8 text".to_string())?;
            report_on(src, goal, None)
        } else {
            let wasm = wat::parse_bytes(bytes)
                .map_err(|e| e.to_string())?
                .into_owned();
            let src = print::print(&decompile::decompile(&wasm)?);
            report_on(&src, goal, Some(&wasm))
        }
    };
    let (new_report, new_wasm) = run(new)?;
    let (old_report, old_wasm) =
        run(old).map_err(|e| format!("the module to compare against: {e}"))?;
    let mut out = new_report;
    out.push_str("\nagainst the earlier module:\n");
    for l in sizes::compare(&sizes::measure(&old_wasm)?, &sizes::measure(&new_wasm)?) {
        out.push_str(&format!("  {l}\n"));
    }
    out.push_str("  hints and suggestions, earlier -> now, by kind:\n");
    for l in sizes::compare_hints(&old_report, &out) {
        out.push_str(&format!("    {l}\n"));
    }
    Ok(out)
}

/// The report for a module someone already built (a `.wasm` file, or wat text): its code is decompiled and
/// looked at as it is, without optimizing it again, and the size part measures the file's own bytes. Useful for
/// seeing what the hints say about other compilers' output, or a submitted entry.
pub fn report_wasm(bytes: &[u8], goal: Goal) -> Result<String, String> {
    let wasm = wat::parse_bytes(bytes).map_err(|e| e.to_string())?;
    let src = print::print(&decompile::decompile(&wasm)?);
    report_on(&src, goal, Some(&wasm)).map(|r| r.0)
}

/// The report on `src`; with `built`, the module it was decompiled from (left as it is, and measured).
fn report_on(src: &str, goal: Goal, built: Option<&[u8]>) -> Result<(String, Vec<u8>), String> {
    let mut m = parser::parse(src)?;
    let addresses = sizes::address_consts(&m);
    let consts = comptime::resolve_keeping(&mut m)?;
    // the same checks as a build, so a report is only made for code that compiles
    compile::compile(&m)?;
    let (notes, wasm) = match built {
        // someone else's module: no optimizing, and its own bytes
        Some(b) => (opt::Notes::default(), b.to_vec()),
        None => {
            let notes = opt::optimize_for(&mut m, goal);
            let wasm = compile::compile_with(&m, true)
                .map_err(|e| format!("internal error in the optimizer: {e}"))?;
            (notes, wasm)
        }
    };
    let mut out = format!("goal: {}\n", goal.name());
    if built.is_some() {
        out.push_str("(a built module: decompiled and looked at as it is, not optimized again)\n");
    }
    let line = |out: &mut String, text: &str| {
        out.push_str("  ");
        out.push_str(text);
        out.push('\n');
    };
    if goal != Goal::Size {
        out.push_str("\nspeed:\n");
        if notes.speed.is_empty() && built.is_none() {
            line(&mut out, "every call was inlined");
        }
        for n in &notes.speed {
            line(&mut out, n);
        }
        for n in opt::offset_hints(&m) {
            line(&mut out, &n);
        }
        out.push_str(if built.is_some() {
            "\nspeed: loops (one pass, loops inside it counted on their own):\n"
        } else {
            "\nspeed: loops (after optimizing; one pass, loops inside it counted on their own):\n"
        });
        out.push_str(&loops::report(&m));
    }
    if goal != Goal::Speed {
        out.push_str("\nsize:\n");
        for n in &notes.size {
            line(&mut out, n);
        }
        for n in sizes::breakdown(&wasm, &consts, &addresses)? {
            line(&mut out, &n);
        }
        for n in opt::export_hints(&m) {
            line(&mut out, &n);
        }
        for n in opt::number_hints(&m, &consts) {
            line(&mut out, &n);
        }
        // (the balanced report already gave it under speed)
        if goal == Goal::Size {
            for n in opt::offset_hints(&m) {
                line(&mut out, &n);
            }
        }
    }
    Ok((out, wasm))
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
