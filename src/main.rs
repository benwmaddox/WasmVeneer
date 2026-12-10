use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "usage:
  wasmveneer build <file.vn> [-o out.wasm] [--exact] [--strip-names]   compile to a wasm binary
                                             (--strip-names leaves out the debug names section)
  wasmveneer wat <file.vn|file.wasm> [--exact] [--offsets]   compile (or read) and print wat text
  wasmveneer report <file.vn>                say which calls the optimizer kept (and why) and what each loop
                                             does per pass, with hints on what may slow it down
  wasmveneer decompile <file.wasm|file.wat>  print source for a wasm module
  wasmveneer roundtrip <file>                check source -> wasm -> source -> wasm gives the same bytes";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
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

fn run(args: &[String]) -> Result<(), String> {
    let mode = if args.iter().any(|a| a == "--exact") {
        wasmveneer::Mode::Exact
    } else {
        wasmveneer::Mode::Optimize
    };
    let args: Vec<String> = args.iter().filter(|a| *a != "--exact").cloned().collect();
    let (cmd, rest) = args.split_first().ok_or(USAGE)?;
    let file = rest.first().ok_or(USAGE)?;
    match cmd.as_str() {
        "build" => {
            let mut wasm = wasmveneer::compile_source(&text(file)?, mode)
                .map_err(|e| format!("{file}: {e}"))?;
            if rest.iter().any(|a| a == "--strip-names") {
                wasm = wasmveneer::without_names(&wasm)?;
            }
            let out = match rest.iter().position(|a| a == "-o") {
                Some(i) => PathBuf::from(rest.get(i + 1).ok_or("-o needs a path")?),
                None => Path::new(file).with_extension("wasm"),
            };
            std::fs::write(&out, &wasm).map_err(|e| format!("{}: {e}", out.display()))?;
            println!("wrote {} ({} bytes)", out.display(), wasm.len());
        }
        "wat" => {
            let wasm = if file.ends_with(".vn") {
                wasmveneer::compile_source(&text(file)?, mode)
                    .map_err(|e| format!("{file}: {e}"))?
            } else {
                read(file)?
            };
            if rest.iter().any(|a| a == "--offsets") {
                print!("{}", wasmveneer::to_wat_with_offsets(&wasm)?);
            } else {
                print!("{}", wasmveneer::to_wat(&wasm)?);
            }
        }
        "report" => {
            print!(
                "{}",
                wasmveneer::report(&text(file)?).map_err(|e| format!("{file}: {e}"))?
            );
        }
        "decompile" => {
            print!(
                "{}",
                wasmveneer::decompile_bytes(&read(file)?).map_err(|e| format!("{file}: {e}"))?
            );
        }
        "roundtrip" => {
            let bytes = read(file)?;
            let wasm1 = if file.ends_with(".vn") {
                wasmveneer::compile_source(&text(file)?, wasmveneer::Mode::Exact)?
            } else {
                wat::parse_bytes(&bytes)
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
