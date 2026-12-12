//! The two small optimizations made unasked, since they never cost speed or size: a range check becomes one
//! unsigned compare, and functions that are the same become one. Each test checks the optimized module gives the
//! exact build's answers, and that the change happened.

use wasmveneer::{Mode, compile_source, decompile_bytes};

fn instance(wasm: &[u8]) -> (wasmi::Store<()>, wasmi::Instance) {
    let engine = wasmi::Engine::default();
    let module = wasmi::Module::new(&engine, wasm).unwrap();
    let mut store = wasmi::Store::new(&engine, ());
    let inst = wasmi::Linker::<()>::new(&engine)
        .instantiate_and_start(&mut store, &module)
        .unwrap();
    (store, inst)
}

fn call<P: wasmi::WasmParams, R: wasmi::WasmResults>(wasm: &[u8], name: &str, p: P) -> R {
    let (mut store, inst) = instance(wasm);
    inst.get_typed_func::<P, R>(&store, name)
        .unwrap()
        .call(&mut store, p)
        .unwrap()
}

/// Every form of range check: bounds in either order, `<` and `>`, the literal on either side, in a longer
/// chain, with `&`, over the whole range, and an empty range (which must not fold).
const RANGES: &str = "
export fn f(int x) : int {
  int r = 0;
  if x >= 3 && x <= 10 { r = r | 1; }
  if x > -5 && x < 7 { r = r | 2; }
  if 0 <= x && 100 > x { r = r | 4; }
  if x < 50 && x >= 40 { r = r | 8; }
  if x >= -2147483647 - 1 && x <= 2147483647 { r = r | 16; }
  if x >= 5 && x <= 4 { r = r | 32; }
  if r > 0 && x >= 1 && x <= 2 { r = r | 64; }
  if (x >= 20) & (x <= 30) { r = r | 128; }
  r
}

export fn g(long x) : int {
  if x >= -3000000000L && x < 3000000000L { 1 } else { 0 }
}
";

#[test]
fn range_checks_fold_and_keep_answers() {
    let exact = compile_source(RANGES, Mode::Exact).unwrap();
    let opt = compile_source(RANGES, Mode::Optimize).unwrap();
    let mut xs: Vec<i32> = (-12..130).collect();
    xs.extend([i32::MIN, i32::MIN + 1, i32::MAX, i32::MAX - 1]);
    for x in xs {
        assert_eq!(
            call::<i32, i32>(&exact, "f", x),
            call::<i32, i32>(&opt, "f", x),
            "f({x})"
        );
    }
    for x in [
        i64::MIN,
        -3_000_000_001,
        -3_000_000_000,
        0,
        2_999_999_999,
        3_000_000_000,
        i64::MAX,
    ] {
        assert_eq!(
            call::<i64, i32>(&exact, "g", x),
            call::<i64, i32>(&opt, "g", x),
            "g({x})"
        );
    }
    let text = decompile_bytes(&opt).unwrap();
    // The full i32 range needs no test. Six other ranges fold in f and one in g.
    assert_eq!(text.matches("i32.le_u").count(), 6, "{text}");
    assert!(!text.contains("2147483647"), "{text}");
    assert_eq!(text.matches("i64.le_u").count(), 1, "{text}");
}

/// A side effect in `x` keeps the two tests: folding would run it once instead of twice.
#[test]
fn range_check_with_a_call_stays() {
    let src = "global mut int n = 0;\nfn bump() : int { n = n + 1; n }\n\
               export fn f() : int { if bump() >= 1 && bump() <= 9 { n } else { 0 } }\n";
    let opt = compile_source(src, Mode::Optimize).unwrap();
    assert!(!decompile_bytes(&opt).unwrap().contains("le_u"));
    assert_eq!(call::<(), i32>(&opt, "f", ()), 2);
}

#[test]
fn same_functions_merge() {
    let src = "export fn a() : int { 65536 }\nexport fn b() : int { 65536 }\n\
               export fn c(int x) : int { x + 1 }\nexport fn d(int x) : int { x + 1 }\n\
               export fn e(int y) : int { y + 1 }\n";
    let opt = compile_source(src, Mode::Optimize).unwrap();
    let text = decompile_bytes(&opt).unwrap();
    // a and b become one, c and d one; e names its param differently, so it stays apart
    // (definitions have bodies; `export "b" fn a;` lines give a function another name)
    let defs = text
        .lines()
        .filter(|l| l.contains("fn ") && l.contains('{'))
        .count();
    assert_eq!(defs, 3, "{text}");
    assert_eq!(call::<(), i32>(&opt, "a", ()), 65536);
    assert_eq!(call::<(), i32>(&opt, "b", ()), 65536);
    assert_eq!(call::<i32, i32>(&opt, "d", 4), 5);
    assert_eq!(call::<i32, i32>(&opt, "e", 4), 5);
    let r = wasmveneer::report(src, wasmveneer::Goal::Size).unwrap();
    assert!(
        r.contains("b merged into a") && r.contains("d merged into c"),
        "{r}"
    );
}
