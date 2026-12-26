//! WasmVeneer: a thin, nicer syntax over WebAssembly.
//!
//! Source compiles to a wasm binary (and so to wat), and wasm or wat
//! decompiles back to source.

pub mod ast;
pub mod compile;
pub mod comptime;
pub mod decompile;
pub mod glue;
pub mod instr;
mod layout_trials;
pub mod inspect;
pub mod lexer;
pub mod loops;
pub mod op_table;
pub mod opt;
pub mod parser;
mod place;
pub mod print;
pub mod project;
pub use project::Project;
mod reach;
pub mod reading;
pub mod reports;
use reports::{Facts, Finding};
pub mod sizes;
pub mod tidy;
pub mod typed;
pub mod types;
pub mod usertypes;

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
        Mode::Exact => compile_checked(src).map(|(_, wasm, _)| wasm),
        Mode::Optimize => compile_for(src, Goal::Balanced),
    }
}

/// Source text to an optimized wasm binary, inlining for `goal` (see `Goal`).
pub fn compile_for(src: &str, goal: Goal) -> Result<Vec<u8>, String> {
    let (mut m, _, entry) = compile_checked(src)?;
    opt::optimize_with_ranges(&mut m, goal, &entry);
    compile::compile_with(&m, true).map_err(|e| format!("internal error in the optimizer: {e}"))
}

/// Parses, works out consts and build blocks, and compiles exactly: the module and its exact binary.
fn compile_checked(src: &str) -> Result<(ast::Module, Vec<u8>, usertypes::EntryRanges), String> {
    check_module(parser::parse(src)?)
}

/// One test's result in one mode: `failed` says why, when it did.
#[derive(Clone, Debug)]
pub struct TestOutcome {
    pub name: String,
    pub mode: Mode,
    pub failed: Option<String>,
}

/// Runs the `test "name" { ... }` blocks in `src`, compiled exactly and optimized (so a test also checks the
/// optimizer kept what the code does). Each runs in a fresh instance (its data in place and its start function
/// run); an import it calls traps, since nothing is there to answer it.
pub fn run_tests(src: &str) -> Result<Vec<TestOutcome>, String> {
    let mut out = vec![];
    for mode in [Mode::Exact, Mode::Optimize] {
        let (mut m, tests) = parser::parse_with_tests(src)?;
        for item in &mut m.items {
            if let ast::Item::Func(f) = item
                && f.name.starts_with(parser::TEST_PREFIX)
            {
                f.export = Some(f.name.clone());
            }
        }
        let (mut m, exact, entry) = check_module(m)?;
        let wasm = match mode {
            Mode::Exact => exact,
            Mode::Optimize => {
                opt::optimize_with_ranges(&mut m, Goal::Balanced, &entry);
                compile::compile_with(&m, true)
                    .map_err(|e| format!("internal error in the optimizer: {e}"))?
            }
        };
        for t in &tests {
            let failed = match comptime::run_test(&wasm, &t.func)? {
                Ok(0) => None,
                Ok(k) => Some(match t.asserts.get(k as usize - 1) {
                    Some((line, text)) => format!("line {line}: assert({text}) is false"),
                    None => format!("returned {k}"),
                }),
                Err(e) => Some(e),
            };
            out.push(TestOutcome {
                name: t.name.clone(),
                mode,
                failed,
            });
        }
    }
    Ok(out)
}

/// Works out consts and build blocks in a parsed module, and compiles it exactly.
fn check_module(
    mut m: ast::Module,
) -> Result<(ast::Module, Vec<u8>, usertypes::EntryRanges), String> {
    // Types defined in source are checked and become their stored types; consts and build blocks are worked
    // out next, so the rest sees plain literals and data; then the types' members are put in place.
    let (members, lowered) = usertypes::lower_module(&mut m, false)?;
    comptime::resolve(&mut m)?;
    usertypes::inline_members(&mut m, &members)?;
    // The exact compile type-checks everything, including code the optimizer
    // would remove, so errors never depend on the mode.
    let exact = compile::compile(&m)?;
    Ok((m, exact, lowered.entry))
}

/// Parts of the report that are only made when asked for.
#[derive(Default, Clone)]
pub struct Extras {
    /// Compare with Binaryen's wasm-opt at -Oz and -O3 (`report --wasm-opt`).
    pub wasm_opt: bool,
    /// What a benchmark run of the counting build measured (`report --counts file`): lines `name value`.
    pub counts: Option<String>,
}

/// The report on a source (`.vn` text, built for `goal`) or a built module (wasm bytes or wat text), with the
/// parts `extras` asks for.
pub fn report_with(
    bytes: &[u8],
    is_source: bool,
    goal: Goal,
    extras: &Extras,
) -> Result<String, String> {
    analyze(
        (bytes, is_source),
        goal,
        extras,
        &mut None,
        &mut Facts::default(),
    )
    .map(|r| r.0)
}

fn analyze(
    (bytes, is_source): (&[u8], bool),
    goal: Goal,
    extras: &Extras,
    trial: &mut Option<Vec<u8>>,
    facts: &mut Facts,
) -> Result<(String, Vec<u8>), String> {
    if is_source {
        let src = std::str::from_utf8(bytes).map_err(|_| "not UTF-8 text".to_string())?;
        report_inner(src, goal, None, extras, trial, facts)
    } else {
        let wasm = wat::parse_bytes(bytes).map_err(|e| e.to_string())?;
        let src = print::print(&decompile::decompile(&wasm)?);
        report_inner(&src, goal, Some(&wasm), extras, trial, facts)
    }
}

/// What a counting build, and the report its counts go with, were made for.
fn built_for(goal: Goal, built: bool) -> String {
    if built {
        "a built module".to_string()
    } else {
        format!("goal {}", goal.name())
    }
}

/// The counting build (`build --count`): the same module as the report looks at (a source optimized for
/// `goal`, or a built module as it is), with a counter on each function and loop. Run it in a benchmark, write
/// each `count ...` export's value as a line `name value`, and give the file to `report --counts`.
pub fn counting_build(bytes: &[u8], is_source: bool, goal: Goal) -> Result<Vec<u8>, String> {
    let (mut m, optimize) = if is_source {
        let src = std::str::from_utf8(bytes).map_err(|_| "not UTF-8 text".to_string())?;
        let (mut m, _, entry) = compile_checked(src)?;
        opt::optimize_with_ranges(&mut m, goal, &entry);
        (m, true)
    } else {
        let wasm = wat::parse_bytes(bytes).map_err(|e| e.to_string())?;
        (decompile::decompile(&wasm)?, false)
    };
    loops::add_counters(&mut m, &built_for(goal, !optimize));
    if optimize {
        compile::compile_with(&m, true)
    } else {
        compile::compile(&m)
    }
}

/// The report for `goal`: what the optimizer left undone and why, in a speed part (calls kept, and what each
/// loop does per pass) and a size part (what inlining did to the bytes, functions removed, data segments, and
/// where the bytes go). The speed goal shows the speed part, the size goal the size part, no goal both.
pub fn report(src: &str, goal: Goal) -> Result<String, String> {
    report_on(src, goal, None, &Extras::default()).map(|r| r.0)
}

/// Append a comparison of all three optimized builds to a source report. Benchmark counts
/// and wasm-opt comparisons apply only to the selected build.
pub fn report_compare_goals(src: &str, goal: Goal, extras: &Extras) -> Result<String, String> {
    let (mut out, selected) = report_on(src, goal, None, extras)?;
    out.push_str(&goal_comparison(src, goal, selected, &mut vec![])?);
    Ok(out)
}

fn goal_comparison(
    src: &str,
    goal: Goal,
    mut selected: Vec<u8>,
    rows: &mut Vec<serde_json::Value>,
) -> Result<String, String> {
    sizes::compare_goals(rows, |g| {
        if g == goal {
            Ok(std::mem::take(&mut selected))
        } else {
            compile_for(src, g).map_err(|e| format!("{} build: {e}", g.name()))
        }
    })
}

/// A report on `new` and what changed since `old`: sizes, the functions that grew or shrank, and the hints and
/// suggestions that came or went. Each is a source (`.vn` text) or a built module (wasm bytes or wat text), as
/// `is_source` says; a source is built for `goal`.
pub fn report_against(
    new: (&[u8], bool),
    old: (&[u8], bool),
    goal: Goal,
) -> Result<String, String> {
    let (mut out, wasm) = analyze(
        new,
        goal,
        &Extras::default(),
        &mut None,
        &mut Facts::default(),
    )?;
    against(&mut out, &wasm, old, goal, &mut vec![])?;
    Ok(out)
}

fn against(
    out: &mut String,
    new_wasm: &[u8],
    old: (&[u8], bool),
    goal: Goal,
    rows: &mut Vec<serde_json::Value>,
) -> Result<(), String> {
    let (old_report, old_wasm) = analyze(
        old,
        goal,
        &Extras::default(),
        &mut None,
        &mut Facts::default(),
    )
    .map_err(|e| format!("the module to compare against: {e}"))?;
    let earlier = sizes::measure(&old_wasm)?;
    let current = sizes::measure(new_wasm)?;
    rows.push(serde_json::json!({"earlier":earlier,"raw_delta":current.shipped as i64-earlier.shipped as i64,"gzip_delta":current.gzipped as i64-earlier.gzipped as i64}));
    out.push_str("\nagainst the earlier module:\n");
    for l in sizes::compare(&earlier, &current) {
        out.push_str(&format!("  {l}\n"));
    }
    out.push_str("  hints and suggestions, earlier -> now, by kind:\n");
    for l in sizes::compare_hints(&old_report, out) {
        out.push_str(&format!("    {l}\n"));
    }
    Ok(())
}

/// The report for a module someone already built (a `.wasm` file, or wat text): its code is decompiled and
/// looked at as it is, without optimizing it again, and the size part measures the file's own bytes. Useful for
/// seeing what the hints say about other compilers' output, or a submitted entry.
pub fn report_wasm(bytes: &[u8], goal: Goal) -> Result<String, String> {
    let wasm = wat::parse_bytes(bytes).map_err(|e| e.to_string())?;
    let src = print::print(&decompile::decompile(&wasm)?);
    report_on(&src, goal, Some(&wasm), &Extras::default()).map(|r| r.0)
}

/// The report on `src`; with `built`, the module it was decompiled from (left as it is, and measured).
fn report_on(
    src: &str,
    goal: Goal,
    built: Option<&[u8]>,
    extras: &Extras,
) -> Result<(String, Vec<u8>), String> {
    report_inner(src, goal, built, extras, &mut None, &mut Facts::default())
}

/// Return the first compiled branch experiment alongside its report.
/// This trial may change observable effects. Use only for differential benchmarking.
pub fn report_with_trial(
    src: &str,
    goal: Goal,
    extras: &Extras,
) -> Result<(String, Vec<u8>), String> {
    let mut trial = None;
    let (report, _) = report_inner(src, goal, None, extras, &mut trial, &mut Facts::default())?;
    Ok((
        report,
        trial.ok_or("no branch trial available for these counts")?,
    ))
}

fn report_inner(
    src: &str,
    goal: Goal,
    built: Option<&[u8]>,
    extras: &Extras,
    trial: &mut Option<Vec<u8>>,
    facts: &mut Facts,
) -> Result<(String, Vec<u8>), String> {
    let mut m = parser::parse(src)?;
    let (members, lowered) = usertypes::lower_noting(&mut m)?;
    let proofs = lowered.proofs;
    let mentions = reach::Mentions::of_module(&m);
    let addresses = sizes::address_consts(&m);
    let layout_source = (built.is_none() && goal != Goal::Speed).then(|| m.clone());
    let consts = comptime::resolve_keeping(&mut m)?;
    usertypes::inline_members(&mut m, &members)?;
    // the same checks as a build, so a report is only made for code that compiles
    compile::compile(&m)?;
    let (notes, wasm) = match built {
        // someone else's module: no optimizing, and its own bytes, but what the always-safe cleanups would save
        Some(b) => {
            let mut notes = opt::Notes::default();
            notes.size.extend(tidy_suggestion(b, facts)?);
            (notes, b.to_vec())
        }
        None => {
            let mut notes = opt::optimize_for_report(&mut m, goal, &lowered.entry, facts);
            let (wasm, stats) = compile::compile_optimized(&m)
                .map_err(|e| format!("internal error in the optimizer: {e}"))?;
            if stats.renumber_bytes > 0 {
                facts.findings.push(
                    Finding::new("locals", "Reordered locals", "applied")
                        .metric("body_bytes_saved", stats.renumber_bytes),
                );
            }
            notes.size.extend(stats.lines());
            (notes, wasm)
        }
    };
    let profile = extras
        .counts
        .as_deref()
        .map(|counts| loops::profile(&m, counts, &built_for(goal, built.is_some())))
        .transpose()?
        .unwrap_or_default();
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
        for n in opt::offset_report(&m, facts) {
            line(&mut out, &n);
        }
        // (for a source, the optimizer already inlined small functions, and said why it kept the rest)
        if built.is_some() {
            for n in opt::loop_call_report(&m, facts) {
                line(&mut out, &n);
            }
        }
        out.push_str(if built.is_some() {
            "\nspeed: loops (one pass, loops inside it counted on their own):\n"
        } else {
            "\nspeed: loops (after optimizing; one pass, loops inside it counted on their own):\n"
        });
        let (details, experiment) =
            loops::review(&m, &profile, built.is_none().then_some(&wasm), facts);
        *trial = experiment;
        out.push_str(&details);
        // (from the range facts, before optimizing: the loops as written)
        for n in &lowered.passes {
            line(&mut out, n);
        }
    }
    if goal != Goal::Speed {
        out.push_str("\nsize:\n");
        for n in &notes.size {
            line(&mut out, n);
        }
        for n in sizes::breakdown(&wasm, &consts, &addresses)? {
            line(&mut out, &n);
        }
        if let Some(n) = sizes::gzip_cost(&wasm)? {
            line(&mut out, &n);
        }
        for n in reach::lines(&mentions, &lowered.accesses, &consts, facts) {
            line(&mut out, &n);
        }
        for n in reach::field_lines(&parser::records(src)?, &lowered.ranges, facts) {
            line(&mut out, &n);
        }
        if let Some(source) = layout_source {
            for n in sizes::record_hints(&source, &consts, facts) {
                line(&mut out, &n);
            }
        }
        let layout = built
            .is_none()
            .then(|| layout_trials::suggestions(src, goal, &wasm, facts))
            .flatten();
        for n in layout.unwrap_or_else(|| opt::export_hints(&m)) {
            line(&mut out, &n);
        }
        for n in opt::number_report(&m, &consts, facts) {
            line(&mut out, &n);
        }
        // (the balanced report already gave it under speed)
        if goal == Goal::Size {
            for n in opt::offset_report(&m, facts) {
                line(&mut out, &n);
            }
        }
    }
    if extras.counts.is_some() {
        out.push_str("\nmeasured: what ran most in the benchmark (from the counting build)\n");
        out.push_str(&profile.text);
        if goal == Goal::Size {
            facts.loops = profile.rows(&m);
        }
        facts.counts = profile.counts;
        facts.partial = profile.partial;
    }
    let proof_start = out.len();
    if !proofs.is_empty() {
        // what the types cost at run time: each test kept, and each place where none was needed
        out.push_str("\nproofs: what the types left a test for, and what was proved\n");
        // (the same line from several places in one function is given once, with how many)
        let mut seen: Vec<(&String, usize)> = vec![];
        for n in &proofs {
            match seen.iter_mut().find(|s| s.0 == n) {
                Some(s) => s.1 += 1,
                None => seen.push((n, 1)),
            }
        }
        for (n, k) in seen {
            line(
                &mut out,
                &if k > 1 {
                    format!("{n} ({k} places)")
                } else {
                    n.clone()
                },
            );
        }
    }
    if !lowered.never_fail.is_empty() {
        out.push_str("\ntests that cannot fail: source conditions proved before optimization (some may already be removed)\n");
        for n in &lowered.never_fail {
            line(&mut out, n);
        }
    }
    facts.proofs = proofs;
    facts.never_fail = lowered.never_fail;
    facts.proof_text = out[proof_start..].to_owned();
    if extras.wasm_opt {
        out.push_str("\ncompared with wasm-opt (shipped bytes, names left out):\n");
        facts.wasm_opt = sizes::wasm_opt_report(&wasm, &mut facts.comparisons)?;
        for l in &facts.wasm_opt {
            line(&mut out, l);
        }
    }
    Ok((out, wasm))
}

/// What `tidy`'s cleanups (which never change what a module does) would do to a module someone else built,
/// measured on its shipped bytes.
fn tidy_suggestion(wasm: &[u8], facts: &mut Facts) -> Result<Vec<String>, String> {
    use wasm_encoder::reencode::Reencode;
    let (tidied, stats) = tidy::tidy(wasm)?;
    let lines = stats.lines();
    let a = without_custom_sections(wasm)?;
    let b = without_custom_sections(&tidied)?;
    if b.len() >= a.len() {
        return Ok(vec![]);
    }
    let compressed = sizes::gzipped(&b);
    let raw = b.len() as i64 - a.len() as i64;
    let gzip = compressed as i64 - sizes::gzipped(&a) as i64;
    facts
        .findings
        .push(Finding::new("tidy", "Apply binary cleanups", "measured").delta(raw, gzip));
    let delta = opt::size_delta(raw, gzip);
    let mut out = vec![format!(
        "suggestion: cleanups that never change what the module does would change size by {delta} \
         ({} and {compressed} after). This compiler applies them to its own builds:",
        b.len()
    )];
    out.extend(lines.into_iter().map(|l| format!("  {l}")));
    // Writing the module out again with nothing changed can already shrink it: another compiler may pad numbers
    // (a LEB128 with spare bytes, so it can patch them later) or size sections loosely.
    let mut same = wasm_encoder::Module::new();
    wasm_encoder::reencode::RoundtripReencoder
        .parse_core_module(&mut same, wasmparser::Parser::new(0), wasm)
        .map_err(|e| e.to_string())?;
    let same = without_custom_sections(&same.finish())?;
    let encoding = a.len() as i64 - same.len() as i64;
    if encoding > 0 {
        out.push(format!(
            "  {encoding} of those bytes come from writing the same module out again: it encodes some numbers \
             or sizes longer than they need to be (padded LEB128)"
        ));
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
