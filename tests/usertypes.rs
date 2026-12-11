//! Types defined in source (`type Lane { stored int; ... }`): checked while compiling, gone in the wasm.

use wasmveneer::{Mode, compile_source};

const TYPES: &str = "
type Lane {
  stored int;
  check(int v) : bool { v >= 0 && v <= 64 }
  op + = stored;
  op < = stored;
  const Lane MAX = 64;
}

type Fixed16 {
  stored int;
  from(double d) : int { (d * 65536.0) as int }
  op + = stored;
  op *(Fixed16 a, Fixed16 b) : Fixed16 { ((a as long * b as long) >> 16L) as int }
  fn floor(Fixed16 self) : int { self >> 16 }
}
";

fn build(body: &str) -> Result<Vec<u8>, String> {
    compile_source(
        &format!("{TYPES}\nexport memory 1;\n{body}"),
        Mode::Optimize,
    )
}

fn fails(body: &str, part: &str) {
    match build(body) {
        Ok(_) => panic!("expected an error with {part:?} for:\n{body}"),
        Err(e) => assert!(e.contains(part), "expected {part:?} in: {e}"),
    }
}

fn run_i32(wasm: &[u8], name: &str, arg: i32) -> Result<i32, String> {
    let engine = wasmi::Engine::default();
    let module = wasmi::Module::new(&engine, wasm).unwrap();
    let mut store = wasmi::Store::new(&engine, ());
    let inst = wasmi::Linker::<()>::new(&engine)
        .instantiate_and_start(&mut store, &module)
        .unwrap();
    let f = inst.get_typed_func::<i32, i32>(&store, name).unwrap();
    f.call(&mut store, arg).map_err(|e| e.to_string())
}

/// The typed program and the same program written with plain ints and helper functions compile to the same
/// bytes: the types cost nothing.
#[test]
fn same_bytes_as_plain() {
    let typed = format!(
        "{TYPES}
fn shift(Lane n, long v) : long {{ v << (n as long) }}
export fn f(int x) : long {{ Lane a = 12; Lane b = Lane.unchecked(x); shift(a + b, 1L) + shift(Lane.MAX, 0L) }}
export fn g(int raw) : int {{ Fixed16 h = 1.5; Fixed16 r = Fixed16.unchecked(raw); (h * r + 2.0).floor() }}
"
    );
    let plain = "
fn fmul(int a, int b) : int { ((a as long * b as long) >> 16L) as int }
fn floor(int self) : int { self >> 16 }
fn shift(int n, long v) : long { v << (n as long) }
export fn f(int x) : long { int a = 12; int b = x; shift(a + b, 1L) + shift(64, 0L) }
export fn g(int raw) : int { int h = 98304; int r = raw; floor(fmul(h, r) + 131072) }
";
    let strip = |w: Vec<u8>| wasmveneer::without_custom_sections(&w).unwrap();
    let a = strip(compile_source(&typed, Mode::Optimize).unwrap());
    let b = strip(compile_source(plain, Mode::Optimize).unwrap());
    assert_eq!(
        wasmveneer::to_wat(&a).unwrap(),
        wasmveneer::to_wat(&b).unwrap()
    );
}

#[test]
fn literals_are_checked_while_compiling() {
    fails(
        "export fn t() : int { Lane a = 70; 0 }",
        "70 is not a Lane: its check is false",
    );
    fails("const Lane L = 65;", "const L: the value is not a Lane");
    assert!(build("export fn t() : int { Lane a = 64; a as int }").is_ok());
}

#[test]
fn plain_numbers_need_check_or_unchecked() {
    fails(
        "export fn t(int x) : int { Lane a = x; 0 }",
        "write Lane.check(x), which traps when x is not one, or Lane.unchecked(x)",
    );
    fails(
        "export fn t(int x) : int { Lane a = 3; as_int(a) }\nfn as_int(int v) : int { v }",
        "write `a as int`",
    );
    fails(
        "export fn t(int x) : int { (x as Lane) as int }",
        "`as Lane` is not allowed",
    );
}

/// `Lane.check(x)` tests at run time and traps; `Lane.unchecked(x)` does not test.
#[test]
fn check_traps_at_run_time() {
    let wasm = build(
        "export fn t(int x) : int { Lane a = Lane.check(x); a as int }\n\
         export fn u(int x) : int { Lane a = Lane.unchecked(x); a as int }",
    )
    .unwrap();
    assert_eq!(run_i32(&wasm, "t", 40), Ok(40));
    assert!(run_i32(&wasm, "t", 65).is_err());
    assert_eq!(run_i32(&wasm, "u", 65), Ok(65));
}

/// Only the operators a type lists, and == and != between two of its values.
#[test]
fn strict_operators() {
    fails(
        "export fn t() : int { Lane a = 3; Lane b = 4; (a * b) as int }",
        "Lane has no `*` for a Lane and a Lane: add `op * = stored;`",
    );
    fails(
        "export fn t(int x) : int { Lane a = 3; (a + x) as int }",
        "Lane has no `+` for a Lane and a plain number",
    );
    assert!(build("export fn t() : bool { Lane a = 3; a == Lane.MAX }").is_ok());
    assert!(build("export fn t() : bool { Lane a = 3; a < 5 }").is_ok());
}

#[test]
fn methods_and_from() {
    let wasm = build("export fn t(int x) : int { Fixed16 q = 2.5; Fixed16 r = 1.25; (q * r).floor() + q.floor() }")
        .unwrap();
    assert_eq!(run_i32(&wasm, "t", 0), Ok(3 + 2));
    fails(
        "export fn t() : int { Lane a = 3; a.floor() }",
        "Lane has no method floor",
    );
    fails("export fn t(int x) : int { x.floor() }", "has no methods");
}

/// A record field of a type reads as one, and a store must be given one.
#[test]
fn record_fields() {
    let src = "type Lane { stored uint8; check(int v) : bool { v >= 0 && v <= 64 } }\n\
               record Slot { int at; Lane lane; }\n\
               export memory 1;\n\
               export fn t(int p) : int { Slot[p].lane = 9; Lane l = Slot[p].lane; l as int }\n";
    let wasm = compile_source(src, Mode::Optimize).unwrap();
    assert_eq!(run_i32(&wasm, "t", 100), Ok(9));
    let bad = src.replace("Slot[p].lane = 9;", "Slot[p].lane = 99;");
    let e = compile_source(&bad, Mode::Optimize).unwrap_err();
    assert!(e.contains("99 is not a Lane"), "{e}");
    let bad = src.replace("Slot[p].lane = 9;", "Slot[p].lane = p;");
    assert!(compile_source(&bad, Mode::Optimize).is_err());
}

/// Exact builds put the members in place too: no member is left as a function.
#[test]
fn members_never_stay_functions() {
    let wasm = compile_source(
        &format!("{TYPES}\nexport fn t(int x) : int {{ Fixed16 q = Fixed16.unchecked(x); (q * q).floor() }}"),
        Mode::Exact,
    )
    .unwrap();
    let wat = wasmveneer::to_wat(&wasm).unwrap();
    assert_eq!(wat.matches("\n  (func ").count(), 1, "{wat}");
}

/// Code run while compiling follows the same rules.
#[test]
fn build_blocks_are_checked() {
    fails(
        "fn put(Lane l) { i32.store(0, l as int); }\nbuild { put(70); }",
        "in a build block: 70 is not a Lane",
    );
    assert!(build("fn put(Lane l) { i32.store(0, l as int); }\nbuild { put(7); }").is_ok());
}
