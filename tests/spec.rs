//! Round-trips every module in the WebAssembly spec test suite:
//! wasm -> WasmVeneer source -> wasm, which must give the same code.
//!
//! The suite is not committed. Put it in `testsuite/` (github.com/WebAssembly/testsuite),
//! then run:  cargo test --release --test spec -- --nocapture
//! Set SPEC_FILTER=simd to run only files whose path contains "simd".
//! SPEC_DUMP=1 writes failing round trips to target/spec-diff; SPEC_DUMP_WASM=1
//! writes every module's wasm to target/spec-wasm.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use wast::parser::{self, ParseBuffer};
use wast::{QuoteWat, Wast, WastDirective};

fn wast_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            wast_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "wast") {
            out.push(p);
        }
    }
}

/// The modules a .wast file defines that a validator accepts.
fn modules(path: &Path) -> Vec<Vec<u8>> {
    let text = std::fs::read_to_string(path).unwrap();
    let Ok(buf) = ParseBuffer::new(&text) else {
        return vec![];
    };
    let Ok(wast) = parser::parse::<Wast>(&buf) else {
        return vec![];
    };
    let mut out = Vec::new();
    for d in wast.directives {
        let WastDirective::Module(mut m) = d else {
            continue;
        };
        if !matches!(m, QuoteWat::Wat(_)) && !matches!(m, QuoteWat::QuoteModule(..)) {
            continue;
        }
        let Ok(bytes) = m.encode() else { continue };
        let ok = wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all())
            .validate_all(&bytes)
            .is_ok();
        if ok {
            out.push(bytes);
        }
    }
    out
}

/// Groups error messages: numbers and quoted names vary, the rest is the reason.
fn reason(e: &str) -> String {
    let e = e.lines().next().unwrap_or("");
    let e = e.split(" (at offset").next().unwrap();
    let mut s = String::new();
    let mut in_quote = false;
    for c in e.chars() {
        match c {
            '\'' => {
                in_quote = !in_quote;
                s.push(c);
            }
            _ if in_quote => {}
            c if c.is_ascii_digit() => {
                if !s.ends_with('N') {
                    s.push('N')
                }
            }
            c => s.push(c),
        }
    }
    // Long Debug dumps of operators: keep just the variant name.
    if let Some(i) = s.find(" {") {
        s.truncate(i);
    }
    s.chars().take(110).collect()
}

#[test]
fn spec_suite_round_trips() {
    let root = Path::new("testsuite");
    if !root.exists() {
        eprintln!("skipped: no testsuite/ folder (see the comment at the top of tests/spec.rs)");
        return;
    }
    let filter = std::env::var("SPEC_FILTER").ok();
    let mut files = Vec::new();
    wast_files(root, &mut files);
    files.sort();
    let (mut total, mut same, mut differ) = (0, 0, 0);
    let mut reasons: BTreeMap<String, (usize, String, String)> = BTreeMap::new();
    let mut per_file: Vec<(String, usize, usize)> = Vec::new();
    // Every failing module: reason, then file and module number.
    let mut failures: Vec<String> = Vec::new();
    for f in &files {
        let name = f
            .strip_prefix(root)
            .unwrap()
            .display()
            .to_string()
            .replace(std::path::MAIN_SEPARATOR, "/");
        if filter.as_ref().is_some_and(|x| !name.contains(x.as_str())) {
            continue;
        }
        let (mut n, mut ok) = (0, 0);
        for wasm in modules(f) {
            n += 1;
            let name = &name;
            // Ok(None): the same bytes; Ok(Some(dead)): different, and whether
            // the decompiler dropped dead code.
            if std::env::var("SPEC_DUMP_WASM").is_ok() {
                std::fs::create_dir_all("target/spec-wasm").ok();
                let stem = name.replace('/', "_");
                std::fs::write(format!("target/spec-wasm/{stem}.{n}.wasm"), &wasm).ok();
            }
            let result = std::panic::catch_unwind(|| -> Result<Option<bool>, String> {
                // (SPEC_TYPED=1: the typed decompile, which must round-trip the same)
                let src = if std::env::var("SPEC_TYPED").is_ok() {
                    wasmveneer::typed::decompile_typed(&wasm)?
                } else {
                    wasmveneer::decompile_bytes(&wasm)?
                };
                let back =
                    wasmveneer::compile_source(&src, wasmveneer::Mode::Exact).map_err(|e| {
                        if std::env::var("SPEC_DUMP").is_ok() {
                            std::fs::create_dir_all("target/spec-diff").ok();
                            let stem = name.replace('/', "_");
                            std::fs::write(format!("target/spec-diff/{stem}.{n}.err.vn"), &src)
                                .ok();
                        }
                        format!("recompile: {e}")
                    })?;
                let a = wasmveneer::without_custom_sections(&wasm)?;
                let b = wasmveneer::without_custom_sections(&back)?;
                if a == b {
                    // The optimizer must also give valid wasm for the same source.
                    let opt = wasmveneer::compile_source(&src, wasmveneer::Mode::Optimize)
                        .map_err(|e| format!("optimized compile failed: {e}"))?;
                    let ok =
                        wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all())
                            .validate_all(&opt)
                            .is_ok();
                    return if ok {
                        Ok(None)
                    } else {
                        Err("optimized output is invalid".into())
                    };
                }
                // Same instructions with a different byte encoding (such as padded LEB128 numbers)?
                let (ta, tb) = (
                    wasmprinter::print_bytes(&a).ok(),
                    wasmprinter::print_bytes(&b).ok(),
                );
                if ta.is_some() && ta == tb {
                    return Err("same code, different byte encoding (padded numbers)".into());
                }
                let dead = src.contains("could never run");
                if std::env::var("SPEC_DUMP").is_ok() {
                    let dir = Path::new("target/spec-diff");
                    std::fs::create_dir_all(dir).ok();
                    let stem = name.replace('/', "_");
                    std::fs::write(dir.join(format!("{stem}.{n}.vn")), &src).ok();
                    std::fs::write(
                        dir.join(format!("{stem}.{n}.a.wat")),
                        ta.unwrap_or_default(),
                    )
                    .ok();
                    std::fs::write(
                        dir.join(format!("{stem}.{n}.b.wat")),
                        tb.unwrap_or_default(),
                    )
                    .ok();
                }
                Ok(Some(dead))
            });
            let why = match &result {
                Ok(Ok(None)) => None,
                Ok(Ok(Some(true))) => Some("bytes differ: dead code was dropped".to_string()),
                Ok(Ok(Some(false))) => Some("bytes differ after round trip".to_string()),
                Ok(Err(e)) => Some(reason(e)),
                Err(_) => Some("panic".to_string()),
            };
            if let Some(w) = why {
                failures.push(format!("{w}	{name}.{n}
"));
            }
            match result {
                Ok(Ok(None)) => ok += 1,
                Ok(Ok(Some(dead))) => {
                    differ += 1;
                    let why = if dead {
                        "bytes differ: dead code was dropped"
                    } else {
                        "bytes differ after round trip"
                    };
                    reasons
                        .entry(why.into())
                        .or_insert((0, name.clone(), String::new()))
                        .0 += 1;
                }
                Ok(Err(e)) => {
                    reasons
                        .entry(reason(&e))
                        .or_insert((0, name.clone(), e.chars().take(300).collect()))
                        .0 += 1
                }
                Err(_) => {
                    reasons
                        .entry("panic".into())
                        .or_insert((0, name.clone(), String::new()))
                        .0 += 1
                }
            }
        }
        total += n;
        same += ok;
        per_file.push((name, ok, n));
    }
    let pct = |a: usize, b: usize| {
        if b == 0 {
            0.0
        } else {
            100.0 * a as f64 / b as f64
        }
    };
    eprintln!(
        "\n{same} of {total} valid modules round-trip ({:.1}%); {differ} decompiled but came back different",
        pct(same, total)
    );
    let mut rs: Vec<_> = reasons.into_iter().collect();
    rs.sort_by(|a, b| b.1.0.cmp(&a.1.0));
    eprintln!("\nWhy the rest fail (count, first file, reason):");
    let verbose = std::env::var("SPEC_VERBOSE").is_ok();
    for (r, (n, file, full)) in rs.iter().take(if verbose { 400 } else { 40 }) {
        eprintln!("{n:6}  {file:32}  {r}");
        if verbose && !full.is_empty() {
            eprintln!("          e.g. {full}");
        }
    }
    let full: Vec<_> = per_file
        .iter()
        .filter(|(_, ok, n)| *n > 0 && ok == n)
        .map(|(f, _, _)| f.as_str())
        .collect();
    eprintln!(
        "\n{} of {} files fully pass",
        full.len(),
        per_file.iter().filter(|p| p.2 > 0).count()
    );
    std::fs::write("target/spec-failures.txt", failures.concat()).ok();
    // Raise this as phases land, so a change that loses ground fails.
    if filter.is_none() {
        assert!(same >= 2379, "spec round trips fell to {same} (was 2379)");
    }
    std::fs::write(
        "target/spec-report.txt",
        per_file
            .iter()
            .map(|(f, ok, n)| format!("{ok:5}/{n:<5} {f}\n"))
            .collect::<String>(),
    )
    .ok();
}
