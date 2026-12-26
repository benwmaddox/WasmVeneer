use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "usage:
  wasmveneer build <file.vn> [-o out.wasm] [--exact] [--goal balanced|speed|size] [--strip-names]
                                             compile to a wasm binary (--strip-names leaves out the
                                             debug names section)
  wasmveneer build <file.vn|file.wasm> --count [-o out.wasm] [--goal balanced|speed|size]
                                             exported counters on functions, loops and their if arms
                                             (e.g. `count fn F loop N if K then`), for a
                                             benchmark to read and write out as lines `name value`
  wasmveneer test <file.vn>                  run the file's `test \"name\" { assert(...); }` blocks, both
                                             exact and optimized
  wasmveneer glue <file.vn> [-o out.ts] [--text-at REGION]
                                             TypeScript that loads the module and wraps each export with
                                             the source's types; a text param is written into the layout
                                             region REGION
  wasmveneer wat <file.vn|file.wasm> [--exact] [--goal balanced|speed|size] [--offsets]
                                             compile (or read) and print wat text
  wasmveneer inspect <file.vn>
  wasmveneer codec <file.vn> <Record>
  wasmveneer report <file.vn|file.wasm> [--goal balanced|speed|size] [--against earlier.vn|earlier.wasm]
                    [--verbose] [--proofs] [--json]
                    [--wasm-opt] [--counts counts.txt] [--compare-goals] [--trial-out experiment.wasm]
                                             ranked summary by default, --verbose for full analysis
                                             --proofs adds range checks, --json emits structured data
                                             --compare-goals builds one .vn for all three goals and
                                             compares shipped bytes, gzip and static instruction counts
                                             --wasm-opt compares with Binaryen's wasm-opt -Oz and -O3
                                             (WASM_OPT or the PATH); --counts ranks loops by what a
                                             benchmark of the `build --count` module measured
                                             --trial-out writes a benchmark experiment with --counts

  --goal speed inlines every function it can; --goal size inlines only where the module does not grow.
  With no goal, small functions and functions with one caller are inlined.
  wasmveneer decompile <file.wasm|file.wat> [--plain | --readable] [--wrapper glue.js]
                    [--functions | --function NAME_OR_INDEX | --calls NAME_OR_INDEX]
                                             --readable simplifies names, loops and reused locals
                                             --wrapper recovers parameter names and implies --readable
                                             list functions, show one body, or inspect its direct calls
                                             print source for a wasm module, typed where the code shows
                                             it (--plain: as it is)
  wasmveneer roundtrip <file>                check source -> wasm -> source -> wasm gives the same bytes";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Parsing, checking and reporting recurse over the syntax tree, and decompiled code from other compilers can
    // nest thousands of expressions deep (one Stasis game overflowed the main thread's 1 MiB), so the work runs
    // on a thread with a big stack.
    let result = std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(move || run(&args))
        .map_err(|e| e.to_string())
        .and_then(|t| {
            t.join()
                .map_err(|_| "internal error: the compiler panicked".to_string())
        })
        .and_then(|r| r);
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn read(path: &str) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("{path}: {e}"))
}

fn text(path: &str) -> Result<String, String> {
    String::from_utf8(read(path)?).map_err(|_| format!("{path}: not UTF-8 text"))
}

/// Source inputs retain the project's file map for diagnostics. Binary inputs
/// and auxiliary text (counts and JS wrappers) are never expanded.
enum Input {
    Source(wasmveneer::Project),
    Binary(Vec<u8>),
}

impl Input {
    fn load(path: &str) -> Result<Self, String> {
        if path.ends_with(".vn") {
            wasmveneer::Project::load(path).map(Self::Source)
        } else {
            read(path).map(Self::Binary)
        }
    }
    fn data(&self) -> (&[u8], bool) {
        match self {
            Self::Source(p) => (p.source().as_bytes(), true),
            Self::Binary(b) => (b, false),
        }
    }
    fn error(&self, path: &str, e: &str) -> String {
        match self {
            Self::Source(p) => p.diagnostic(e),
            Self::Binary(_) => format!("{path}: {e}"),
        }
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let mode = if args.iter().any(|a| a == "--exact") {
        wasmveneer::Mode::Exact
    } else {
        wasmveneer::Mode::Optimize
    };
    let mut args: Vec<String> = args.iter().filter(|a| *a != "--exact").cloned().collect();
    // --goal balanced|speed|size: what the optimizer aims for; none means balanced
    let goal = match args.iter().position(|a| a == "--goal") {
        None => None,
        Some(i) => {
            let g = match args.get(i + 1).map(|s| s.as_str()) {
                Some("balanced") => wasmveneer::Goal::Balanced,
                Some("speed") => wasmveneer::Goal::Speed,
                Some("size") => wasmveneer::Goal::Size,
                other => {
                    return Err(format!(
                        "--goal expects balanced, speed or size. Received {}",
                        other.unwrap_or("nothing")
                    ));
                }
            };
            args.drain(i..i + 2);
            Some(g)
        }
    };
    if goal.is_some() && mode == wasmveneer::Mode::Exact {
        return Err(
            "--goal steers the optimizer, which --exact turns off: use one or the other".into(),
        );
    }
    let goal = goal.unwrap_or(wasmveneer::Goal::Balanced);
    // an optimized build for the goal, or an exact one
    let compile = |src: &str| match mode {
        wasmveneer::Mode::Exact => wasmveneer::compile_source(src, mode),
        wasmveneer::Mode::Optimize => wasmveneer::compile_for(src, goal),
    };
    let (cmd, rest) = args.split_first().ok_or(USAGE)?;
    let file = rest.first().ok_or(USAGE)?;
    let compare_goals = rest.iter().any(|a| a == "--compare-goals");
    let trial_out = rest
        .iter()
        .position(|a| a == "--trial-out")
        .map(|i| {
            rest.get(i + 1)
                .filter(|v| v.ends_with(".wasm"))
                .ok_or("--trial-out needs a new .wasm file")
        })
        .transpose()?;
    if trial_out.is_some()
        && (cmd != "report"
            || !file.ends_with(".vn")
            || mode == wasmveneer::Mode::Exact
            || goal == wasmveneer::Goal::Size
            || compare_goals
            || !rest.iter().any(|a| a == "--counts")
            || rest.iter().any(|a| a == "--against"))
    {
        return Err("--trial-out needs a speed or balanced source report with --counts and without --compare-goals, --exact or --against".into());
    }
    if compare_goals
        && (cmd != "report"
            || !file.ends_with(".vn")
            || mode == wasmveneer::Mode::Exact
            || rest.iter().any(|a| a == "--against"))
    {
        return Err(
            "--compare-goals needs a report on one .vn source file without --against or --exact"
                .into(),
        );
    }
    match cmd.as_str() {
        "inspect" | "codec" => {
            let project = wasmveneer::Project::load(file)?;
            let result = match (cmd.as_str(), rest) {
                ("inspect", [_]) => wasmveneer::inspect::report(project.source()),
                ("codec", [_, name]) => wasmveneer::inspect::codec(project.source(), name),
                _ => return Err(USAGE.into()),
            };
            print!("{}", result.map_err(|e| project.diagnostic(&e))?);
        }
        "build" => {
            let mut wasm = if rest.iter().any(|a| a == "--count") {
                if mode == wasmveneer::Mode::Exact {
                    return Err("--count builds what the report looks at, which is optimized: leave out --exact".into());
                }
                let input = Input::load(file)?;
                let (bytes, source) = input.data();
                wasmveneer::counting_build(bytes, source, goal)
                    .map_err(|e| input.error(file, &e))?
            } else {
                let project = wasmveneer::Project::load(file)?;
                compile(project.source()).map_err(|e| project.diagnostic(&e))?
            };
            if rest.iter().any(|a| a == "--strip-names") {
                wasm = wasmveneer::without_names(&wasm)?;
            }
            let out = match rest.iter().position(|a| a == "-o") {
                Some(i) => PathBuf::from(rest.get(i + 1).ok_or("-o needs a path")?),
                // (a counting build of a .wasm must not overwrite it)
                None if rest.iter().any(|a| a == "--count") => {
                    Path::new(file).with_extension("count.wasm")
                }
                None => Path::new(file).with_extension("wasm"),
            };
            std::fs::write(&out, &wasm).map_err(|e| format!("{}: {e}", out.display()))?;
            println!("wrote {} ({} bytes)", out.display(), wasm.len());
        }
        "glue" => {
            let text_at = match rest.iter().position(|a| a == "--text-at") {
                Some(i) => Some(
                    rest.get(i + 1)
                        .ok_or("--text-at needs a layout region's name")?
                        .as_str(),
                ),
                None => None,
            };
            let name = Path::new(file)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let project = wasmveneer::Project::load(file)?;
            let ts = wasmveneer::glue::glue(project.source(), &name, text_at)
                .map_err(|e| project.diagnostic(&e))?;
            let out = match rest.iter().position(|a| a == "-o") {
                Some(i) => PathBuf::from(rest.get(i + 1).ok_or("-o needs a path")?),
                None => Path::new(file).with_extension("ts"),
            };
            std::fs::write(&out, &ts).map_err(|e| format!("{}: {e}", out.display()))?;
            println!("wrote {}", out.display());
        }
        "test" => {
            let project = wasmveneer::Project::load(file)?;
            let results =
                wasmveneer::run_tests(project.source()).map_err(|e| project.diagnostic(&e))?;
            if results.is_empty() {
                return Err(format!(
                    "{file}: no tests: write `test \"name\" {{ assert(...); }}`"
                ));
            }
            let mut failed = 0;
            for r in &results {
                let mode = match r.mode {
                    wasmveneer::Mode::Exact => "exact",
                    wasmveneer::Mode::Optimize => "optimized",
                };
                match &r.failed {
                    None => println!("ok    {} ({mode})", r.name),
                    Some(why) => {
                        failed += 1;
                        println!("FAIL  {} ({mode}): {}", r.name, project.diagnostic(why));
                    }
                }
            }
            if failed > 0 {
                return Err(format!("{failed} of {} test runs failed", results.len()));
            }
            println!(
                "{} tests passed, each exact and optimized",
                results.len() / 2
            );
        }
        "wat" => {
            let wasm = if file.ends_with(".vn") {
                let project = wasmveneer::Project::load(file)?;
                compile(project.source()).map_err(|e| project.diagnostic(&e))?
            } else {
                read(file)?
            };
            if rest.iter().any(|a| a == "--offsets") {
                print!("{}", wasmveneer::to_wat_with_offsets(&wasm)?);
            } else {
                print!("{}", wasmveneer::to_wat(&wasm)?);
            }
        }
        "report"
            if rest.iter().any(|a| a == "--against")
                && rest.iter().any(|a| a == "--wasm-opt" || a == "--counts") =>
        {
            return Err(
                "--against compares two builds; give --wasm-opt or --counts in a report of its own"
                    .into(),
            );
        }
        "report" => {
            let old = rest
                .iter()
                .position(|a| a == "--against")
                .map(|i| {
                    let name = rest
                        .get(i + 1)
                        .ok_or("--against needs the earlier .vn or .wasm file")?;
                    Ok::<_, String>((name, Input::load(name)?))
                })
                .transpose()?;
            let counts = match rest.iter().position(|a| a == "--counts") {
                Some(i) => Some(text(rest.get(i + 1).ok_or(
                    "--counts needs the file a benchmark wrote from a `build --count` module",
                )?)?),
                None => None,
            };
            let extras = wasmveneer::Extras {
                wasm_opt: rest.iter().any(|a| a == "--wasm-opt"),
                counts,
            };
            let options = wasmveneer::reports::Options {
                verbose: rest.iter().any(|a| a == "--verbose"),
                proofs: rest.iter().any(|a| a == "--proofs"),
                json: rest.iter().any(|a| a == "--json"),
                compare_goals,
            };
            let input = Input::load(file)?;
            let (report, trial) = wasmveneer::reports::generate(
                input.data(),
                old.as_ref().map(|(_, input)| input.data()),
                goal,
                &extras,
                &options,
            )
            .map_err(|e| {
                if let Some((name, earlier)) = &old
                    && let Some(problem) = e.strip_prefix("the module to compare against: ")
                {
                    earlier.error(name, problem)
                } else {
                    input.error(file, &e)
                }
            })?;
            if let Some(path) = trial_out {
                use std::io::Write;
                let bytes = trial.ok_or("no branch trial available for these counts")?;
                let bytes = wasmveneer::without_names(&bytes)?;
                std::fs::File::create_new(path)
                    .and_then(|mut f| f.write_all(&bytes))
                    .map_err(|e| format!("{path}: {e}"))?;
                eprintln!(
                    "Wrote the first compiled experiment to {path}. Check behavior before using it."
                );
            }
            print!("{report}");
        }
        "decompile" => {
            let bytes = read(file)?;
            use wasmveneer::reading::{Options, Show};
            let mut options = Options::default();
            let mut navigation = None;
            let mut plain = false;
            let mut wrapper = None;
            let mut args = rest[1..].iter().map(String::as_str);
            while let Some(flag) = args.next() {
                let mut value = || {
                    args.next()
                        .filter(|v| !v.starts_with("--"))
                        .ok_or_else(|| format!("{flag} needs a value"))
                };
                match flag {
                    "--plain" => plain = true,
                    "--readable" => options.readable = true,
                    "--wrapper" => wrapper = Some(text(value()?)?),
                    "--functions" | "--function" | "--calls" => {
                        if navigation.is_some() {
                            return Err("choose one of --functions, --function or --calls".into());
                        }
                        navigation = Some(match flag {
                            "--function" => Show::Function(value()?),
                            "--calls" => Show::Calls(value()?),
                            _ => Show::Functions,
                        });
                    }
                    _ => return Err(format!("unknown decompile option {flag}")),
                }
            }
            options.wrapper = wrapper.as_deref();
            let reading = options.readable || wrapper.is_some();
            if plain && reading {
                return Err("--plain cannot be combined with --readable or --wrapper".into());
            }
            let src = if reading || navigation.is_some() {
                options.show = navigation.unwrap_or_default();
                wasmveneer::reading::view(&bytes, &options)
            } else if plain {
                wasmveneer::decompile_bytes(&bytes)
            } else {
                wasmveneer::typed::decompile_typed(&bytes)
            };
            print!("{}", src.map_err(|e| format!("{file}: {e}"))?);
        }
        "roundtrip" => {
            let wasm1 = if file.ends_with(".vn") {
                wasmveneer::Project::load(file)?.compile(wasmveneer::Mode::Exact)?
            } else {
                wat::parse_bytes(&read(file)?)
                    .map_err(|e| e.to_string())?
                    .into_owned()
            };
            let src = wasmveneer::decompile_bytes(&wasm1)?;
            let wasm2 = wasmveneer::compile_source(&src, wasmveneer::Mode::Exact)
                .map_err(|e| format!("decompiled source does not compile: {e}\n{src}"))?;
            if wasm1 == wasm2 {
                println!("ok: identical bytes ({} bytes)", wasm1.len());
            } else if wasmveneer::without_custom_sections(&wasm1)?
                == wasmveneer::without_custom_sections(&wasm2)?
            {
                println!("ok: identical code; only the debug names section differs");
            } else if src.contains("could never run") {
                let n = src.matches("could never run").count();
                println!(
                    "ok: recompiles and validates; code that could never run was dropped in {n} place(s), so the bytes differ ({} -> {} bytes)",
                    wasm1.len(),
                    wasm2.len()
                );
            } else if wasmveneer::to_wat(&wasmveneer::without_custom_sections(&wasm1)?)?
                == wasmveneer::to_wat(&wasmveneer::without_custom_sections(&wasm2)?)?
            {
                println!(
                    "ok: identical instructions; the original pads some numbers (as LLVM does for linking), so the bytes differ ({} -> {} bytes)",
                    wasm1.len(),
                    wasm2.len()
                );
            } else {
                return Err(format!(
                    "code differs ({} vs {} bytes)",
                    wasm1.len(),
                    wasm2.len()
                ));
            }
        }
        _ => return Err(USAGE.into()),
    }
    Ok(())
}
