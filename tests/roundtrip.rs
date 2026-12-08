use std::path::Path;
use wasmi::{Engine, Linker, Module, Store};

use wasmveneer::Mode;

fn compile(src: &str) -> Vec<u8> {
    wasmveneer::compile_source(src, Mode::Exact)
        .unwrap_or_else(|e| panic!("compile failed: {e}\n{src}"))
}

fn compile_opt(src: &str) -> Vec<u8> {
    wasmveneer::compile_source(src, Mode::Optimize)
        .unwrap_or_else(|e| panic!("optimized compile failed: {e}\n{src}"))
}

fn strip_custom(bytes: &[u8]) -> Vec<u8> {
    wasmveneer::without_custom_sections(bytes).unwrap()
}

/// Source -> wasm -> source -> wasm must give the same bytes, and the
/// decompiled text must decompile to itself again.
fn check_roundtrip(wasm1: &[u8], compare: impl Fn(&[u8]) -> Vec<u8>, what: &str) {
    let src1 = wasmveneer::decompile_bytes(wasm1)
        .unwrap_or_else(|e| panic!("{what}: decompile failed: {e}"));
    let wasm2 = compile(&src1);
    assert!(
        compare(wasm1) == compare(&wasm2),
        "{what}: bytes differ after round trip\n{src1}"
    );
    let src2 = wasmveneer::decompile_bytes(&wasm2).unwrap();
    assert_eq!(src1, src2, "{what}: decompiled text is not stable");
}

#[test]
fn examples_round_trip_to_identical_bytes() {
    let mut n = 0;
    for entry in std::fs::read_dir("examples").unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "vn") {
            let wasm = compile(&std::fs::read_to_string(&path).unwrap());
            check_roundtrip(&wasm, |b| b.to_vec(), &path.display().to_string());
            n += 1;
        }
    }
    assert!(n > 0);
}

#[test]
fn wat_files_round_trip() {
    for entry in std::fs::read_dir("tests/wat").unwrap() {
        let path = entry.unwrap().path();
        let wasm = wat::parse_file(&path).unwrap();
        check_roundtrip(&wasm, strip_custom, &path.display().to_string());
    }
}

fn instance(wasm: &[u8]) -> (Store<Vec<i32>>, wasmi::Instance) {
    let mut config = wasmi::Config::default();
    config.wasm_simd(true);
    config.wasm_memory64(true);
    let engine = Engine::new(&config);
    let module = Module::new(&engine, wasm).unwrap();
    let mut store = Store::new(&engine, Vec::new());
    let mut linker = Linker::new(&engine);
    linker
        .func_wrap("env", "log", |mut c: wasmi::Caller<Vec<i32>>, v: i32| {
            c.data_mut().push(v)
        })
        .unwrap();
    linker
        .func_wrap("env", "pair", |v: i32| (v, v as i64 * 2))
        .unwrap();
    let inst = linker.instantiate_and_start(&mut store, &module).unwrap();
    (store, inst)
}

macro_rules! call {
    ($store:expr, $inst:expr, $name:literal, ($($p:ty),*) -> $r:ty, $args:expr) => {
        $inst
            .get_typed_func::<($($p,)*), $r>(&$store, $name)
            .unwrap()
            .call(&mut $store, $args)
            .unwrap()
    };
}

#[test]
fn basics_example_runs() {
    let src = std::fs::read_to_string(Path::new("examples/basics.vn")).unwrap();
    for wasm in [compile(&src), compile_opt(&src)] {
        basics_checks(&wasm);
    }
}

fn basics_checks(wasm: &[u8]) {
    let (mut s, i) = instance(wasm);
    assert_eq!(
        call!(s, i, "in_range", (i32, i32, i32) -> i32, (5, 0, 10)),
        1
    );
    assert_eq!(
        call!(s, i, "in_range", (i32, i32, i32) -> i32, (10, 0, 10)),
        0
    );
    assert_eq!(call!(s, i, "sum_squares", (i32, i32) -> i32, (3, 4)), 25);
    assert_eq!(call!(s, i, "multiply", (i32, i32) -> i32, (6, 7)), 42);
    assert_eq!(
        call!(s, i, "factorial", (i32) -> i64, (20,)),
        2432902008176640000
    );
    assert_eq!(call!(s, i, "udiv", (i32, i32) -> i32, (-2, 2)), 0x7fff_ffff);
    assert_eq!(
        call!(s, i, "half_unsigned", (i32) -> i32, (-2,)),
        0x7fff_ffff
    );
    assert_eq!(call!(s, i, "abs", (i32) -> i32, (-9,)), 9);
    assert!((call!(s, i, "area", (f64) -> f64, (2.0,)) - 31.4159).abs() < 1e-9);
    assert_eq!(call!(s, i, "bump", () -> i32, ()), 1);
    assert_eq!(call!(s, i, "bump", () -> i32, ()), 2);
    assert_eq!(s.data(), &vec![1, 2]);
    assert_eq!(call!(s, i, "mem_sum", (i32) -> i32, (10,)), 45);
    assert_eq!(
        call!(s, i, "first_multiple", (i32, i32) -> i32, (3, 100)),
        21
    );
    assert_eq!(
        call!(s, i, "first_multiple", (i32, i32) -> i32, (5, 12)),
        15
    );
    assert_eq!(call!(s, i, "classify", (i32) -> i32, (0,)), 100);
    assert_eq!(call!(s, i, "classify", (i32) -> i32, (-5,)), -1);
    assert_eq!(call!(s, i, "classify", (i32) -> i32, (5,)), 1);
    assert_eq!(call!(s, i, "to_float", (i64) -> f32, (9,)), 4.5);
}

#[test]
fn wat_files_run_the_same_after_round_trip() {
    let original = wat::parse_file("tests/wat/mixed.wat").unwrap();
    let again = compile(&wasmveneer::decompile_bytes(&original).unwrap());
    for wasm in [original, again] {
        let (mut s, i) = instance(&wasm);
        assert_eq!(call!(s, i, "pick", (i32, i32, i32) -> i32, (1, 2, 0)), 2);
        assert_eq!(call!(s, i, "ucmp", (i32, i32) -> i32, (1, -1)), 1);
        assert_eq!(call!(s, i, "tee", (i32) -> i32, (5,)), 30);
        assert_eq!(call!(s, i, "sw", (i32) -> i32, (0,)), 10);
        assert_eq!(call!(s, i, "sw", (i32) -> i32, (1,)), 20);
        assert_eq!(call!(s, i, "sw", (i32) -> i32, (7,)), 30);
        assert_eq!(call!(s, i, "bytes", (i32) -> i64, (8,)), 255);
        assert_eq!(call!(s, i, "grow", () -> i32, ()), 2);
        assert_eq!(call!(s, i, "cond", (i32) -> i32, (7,)), 1);
        assert_eq!(call!(s, i, "eq0", (i32) -> i32, (0,)), 1);
        assert_eq!(call!(s, i, "notne", (i32) -> i32, (3,)), 0);
        assert_eq!(call!(s, i, "both", (i32, i32) -> i32, (1, 2)), 1);
    }
}

#[test]
fn branches_with_values_run_the_same_after_round_trip() {
    let original = wat::parse_file("tests/wat/branches.wat").unwrap();
    let src = wasmveneer::decompile_bytes(&original).unwrap();
    for needed in [
        "br_if 'L0 10 if",
        "br_table ['L1, 'L0] 'L1 5, i;",
        "if 'L0 x",
        "br 'fn 4;",
    ] {
        assert!(
            src.contains(needed),
            "missing `{needed}` in
{src}"
        );
    }
    let again = compile(&src);
    let opt = compile_opt(&src);
    for wasm in [original, again, opt] {
        let (mut s, i) = instance(&wasm);
        assert_eq!(call!(s, i, "brif_value", (i32) -> i32, (1,)), 10);
        assert_eq!(call!(s, i, "brif_value", (i32) -> i32, (0,)), 1);
        assert_eq!(call!(s, i, "table_value", (i32) -> i32, (0,)), 105);
        assert_eq!(call!(s, i, "table_value", (i32) -> i32, (1,)), 5);
        assert_eq!(call!(s, i, "table_value", (i32) -> i32, (9,)), 105);
        assert_eq!(call!(s, i, "if_label", (i32) -> i32, (1,)), 7);
        assert_eq!(call!(s, i, "if_label", (i32) -> i32, (0,)), 8);
        assert_eq!(call!(s, i, "body", (i32) -> i32, (1,)), 3);
        assert_eq!(call!(s, i, "body", (i32) -> i32, (0,)), 4);
    }
}

#[test]
fn literals_keep_exact_bits() {
    let src = r#"
        export fn a() : int { -2147483648 }
        export fn b() : long { -9223372036854775808L }
        export fn c() : float { -0.0f }
        export fn d() : float { float.nan:0x1 }
        export fn e() : double { -double.inf }
        export fn f() : uint { 0xffffffffu }
        export fn g() : double { -(1.5) }
        export fn h() : float { 16777216f }
    "#;
    let wasm = compile(src);
    check_roundtrip(&wasm, |b| b.to_vec(), "literals");
    let (mut s, i) = instance(&wasm);
    assert_eq!(call!(s, i, "a", () -> i32, ()), i32::MIN);
    assert_eq!(call!(s, i, "b", () -> i64, ()), i64::MIN);
    assert_eq!(call!(s, i, "c", () -> f32, ()).to_bits(), 0x8000_0000);
    assert_eq!(call!(s, i, "d", () -> f32, ()).to_bits(), 0x7f80_0001);
    assert_eq!(call!(s, i, "e", () -> f64, ()), f64::NEG_INFINITY);
    assert_eq!(call!(s, i, "f", () -> i32, ()), -1);
    assert_eq!(call!(s, i, "g", () -> f64, ()), -1.5);
    assert_eq!(call!(s, i, "h", () -> f32, ()), 16777216.0);
}

#[test]
fn nested_loops_keep_labels_only_where_needed() {
    let src = r#"
        export fn find(int n) : int {
          int i = 0;
          int j = 0;
          int hits = 0;
          while 'outer i < n {
            j = 0;
            while j < n {
              if i * j == 12 { break 'outer; }
              if j == 2 { j = j + 1; continue; }
              hits = hits + 1;
              j = j + 1;
            }
            i = i + 1;
          }
          hits
        }
    "#;
    let wasm = compile(src);
    let out = wasmveneer::decompile_bytes(&wasm).unwrap();
    assert!(out.contains("while 'L0 i < n"), "{out}");
    assert!(out.contains("break 'L0;"), "{out}");
    assert!(out.contains("continue;"), "{out}");
    check_roundtrip(&wasm, |b| b.to_vec(), "nested loops");
}

fn compile_err(src: &str) -> String {
    wasmveneer::compile_source(src, Mode::Exact).expect_err("should not compile")
}

#[test]
fn types_are_strict() {
    let cases = [
        (
            "fn f(long x) : long { x * 2 }",
            "found long and int; write 2L",
        ),
        (
            "fn f() { long x = 1; }",
            "expected long, found int; write 1L",
        ),
        ("fn f(double x) : double { x + 1 }", "write 1.0"),
        ("fn f(uint a, int b) : uint { a / b }", "found uint and int"),
        ("fn f(int a, long b) : long { a + b }", "found int and long"),
        (
            "fn f(int x) { if x { } }",
            "a condition must be bool, found int; compare instead",
        ),
        ("fn f(int x) { while x { } }", "a condition must be bool"),
        ("fn f(int x) : bool { !x }", "'!' needs a bool, found int"),
        (
            "fn f(int x) : bool { x as bool }",
            "does not convert to bool",
        ),
        (
            "fn f(bool b) : double { b as double }",
            "bool converts only to integer types",
        ),
        (
            "fn f(bool b) : int { i32.popcnt(b) }",
            "found bool (convert with `as int`)",
        ),
        (
            "fn f(long x) : long { i64.shl(x, 1) }",
            "takes long or ulong, found int; write 1L",
        ),
        (
            "fn f(bool a, bool b) : bool { a + b }",
            "'+' does not work on bool",
        ),
        (
            "fn f(int a) : bool { a && true }",
            "'&&' needs bool on both sides",
        ),
        (
            "fn f(bool c) : int { if c { 1 } else { 2L } }",
            "different types: int and long",
        ),
        ("global long g = 0;", "write 0L"),
    ];
    for (src, want) in cases {
        let e = compile_err(src);
        assert!(e.contains(want), "{src}\n  gave: {e}\n  wanted: {want}");
    }
}

#[test]
fn other_errors_are_clear() {
    let e = compile_err("fn f() : int { b = 2; int b; b }");
    assert!(e.contains("'b' is used before its declaration"), "{e}");
    let e = compile_err("fn f(bool c) : int { if c { int b = 1; } b }");
    assert!(e.contains("outside the block that declares it"), "{e}");
    let e = compile_err("fn f() { int b; if true { int b = 1; } }");
    assert!(e.contains("'b' is declared twice"), "{e}");
    let e = compile_err("fn f(double a) : double { a % 2.0 }");
    assert!(e.contains("'%' does not work on double"), "{e}");
    let e = compile_err("fn f() : int { i32.load(0) }");
    assert!(e.contains("needs a memory"), "{e}");
    let e = compile_err("fn f() : int { 5000000000 }");
    assert!(e.contains("does not fit in int"), "{e}");
    let e = compile_err("fn f() { break; }");
    assert!(e.contains("no enclosing while loop for break"), "{e}");
    let e = compile_err("global int g = 1; fn f() { g = 2; }");
    assert!(e.contains("not mutable"), "{e}");
}

#[test]
fn bools_and_short_circuit() {
    let src = r#"
        global mut int calls = 0;
        fn touch() : bool { calls = calls + 1; true }
        export fn and_skips(int x) : int {
          bool r = x > 0 && touch();
          calls * 10 + r as int
        }
        export fn or_skips(int x) : int {
          bool r = x > 0 || touch();
          calls * 10 + r as int
        }
        export fn flags(int x) : long {
          (x == 0) as long + ((x != 0) & (x < 5)) as long
        }
    "#;
    for wasm in [compile(src), compile_opt(src)] {
        let (mut s, i) = instance(&wasm);
        assert_eq!(call!(s, i, "and_skips", (i32) -> i32, (-1,)), 0);
        assert_eq!(call!(s, i, "and_skips", (i32) -> i32, (1,)), 11);
        assert_eq!(call!(s, i, "or_skips", (i32) -> i32, (1,)), 11);
        assert_eq!(call!(s, i, "or_skips", (i32) -> i32, (-1,)), 21);
        assert_eq!(call!(s, i, "flags", (i32) -> i64, (0,)), 1);
        assert_eq!(call!(s, i, "flags", (i32) -> i64, (3,)), 1);
        assert_eq!(call!(s, i, "flags", (i32) -> i64, (9,)), 0);
    }
    check_roundtrip(&compile(src), |b| b.to_vec(), "bools");
}

#[test]
fn x_not_zero_condition_is_free() {
    let wat = wasmveneer::to_wat(&compile(
        "export fn f(int x) : int { if x != 0 { 1 } else { 2 } }",
    ))
    .unwrap();
    assert!(!wat.contains("i32.ne"), "{wat}");
    let wat = wasmveneer::to_wat(&compile("export fn f(int x) : bool { x == 0 }")).unwrap();
    assert!(
        wat.contains("i32.eqz") && !wat.contains("i32.eq\n"),
        "{wat}"
    );
}

#[test]
fn dead_code_is_dropped_with_a_comment() {
    let wasm = wat::parse_str(
        r#"(module
          (func (export "f") (param $x i32) (result i32)
            (block $out
              (br $out)
              (drop (i32.load (i32.const 0)))
              (nop))
            (return (local.get $x))
            (i32.const 99))
          (memory 1))"#,
    )
    .unwrap();
    let src = wasmveneer::decompile_bytes(&wasm).unwrap();
    assert!(
        src.contains("// dropped 4 instructions here that could never run"),
        "{src}"
    );
    assert!(
        src.contains("// dropped 1 instruction here that could never run"),
        "{src}"
    );
    let again = compile(&src);
    let (mut s, i) = instance(&again);
    assert_eq!(call!(s, i, "f", (i32) -> i32, (7,)), 7);
}

fn wat_of(wasm: &[u8]) -> String {
    wasmveneer::to_wat(wasm).unwrap()
}

#[test]
fn small_functions_are_inlined_and_removed() {
    let src = r#"
        fn sq(int x) : int { x * x }
        fn unused() : int { 1 }
        global int never = 3;
        export fn f(int a) : int { sq(a) + sq(a + 1) }
    "#;
    let wasm = compile_opt(src);
    let wat = wat_of(&wasm);
    assert!(!wat.contains("call"), "{wat}");
    assert!(
        !wat.contains("$sq") && !wat.contains("$unused") && !wat.contains("$never"),
        "{wat}"
    );
    let (mut s, i) = instance(&wasm);
    assert_eq!(call!(s, i, "f", (i32) -> i32, (3,)), 25);
}

#[test]
fn inlined_locals_reset_inside_loops() {
    // sum_to is called once, inside a loop: its locals must start at zero each time.
    let src = r#"
        fn sum_to(int n) : int {
          int s;
          int i;
          while i < n { s = s + i; i = i + 1; }
          s
        }
        export fn g() : int {
          int t = 0;
          int k = 0;
          while k < 3 { t = t + sum_to(4); k = k + 1; }
          t
        }
    "#;
    let wasm = compile_opt(src);
    assert!(!wat_of(&wasm).contains("call"));
    let (mut s, i) = instance(&wasm);
    assert_eq!(call!(s, i, "g", () -> i32, ()), 18);
}

#[test]
fn inlined_returns_and_recursion() {
    let src = r#"
        fn clamp(int x) : int {
          if x < 0 { return 0; }
          if x > 100 { return 100; }
          x
        }
        export fn fact(int n) : int {
          if n <= 1 { return 1; }
          n * fact(n - 1)
        }
        export fn h(int a) : int { clamp(a) + clamp(a * 50) }
    "#;
    let wasm = compile_opt(src);
    let wat = wat_of(&wasm);
    assert!(
        wat.contains("call 0") || wat.contains("call $fact"),
        "recursive calls stay calls\n{wat}"
    );
    assert!(!wat.contains("$clamp"), "{wat}");
    let (mut s, i) = instance(&wasm);
    assert_eq!(call!(s, i, "h", (i32) -> i32, (-3,)), 0);
    assert_eq!(call!(s, i, "h", (i32) -> i32, (1,)), 51);
    assert_eq!(call!(s, i, "h", (i32) -> i32, (5,)), 105);
    assert_eq!(call!(s, i, "fact", (i32) -> i32, (5,)), 120);
}

#[test]
fn constants_fold() {
    let src = r#"
        export fn k() : int { 2 * 3 + 1 }
        export fn m() : uint { 0u - 1u }
        export fn d() : int { 7 / 0 }
        export fn c(int x) : int { if 1 < 2 { x } else { 0 - x } }
        export fn w() : long { (5 as long) << 2L }
    "#;
    let wasm = compile_opt(src);
    let wat = wat_of(&wasm);
    assert!(
        wat.contains("i32.const 7") && !wat.contains("i32.mul"),
        "{wat}"
    );
    assert!(wat.contains("i32.const -1"), "{wat}");
    assert!(
        wat.contains("i32.div_s"),
        "division by zero must stay to trap at run time\n{wat}"
    );
    assert!(!wat.contains("if"), "{wat}");
    assert!(wat.contains("i64.const 20"), "{wat}");
}

#[test]
fn simd_and_immediates_run() {
    let src = r#"
        export memory 1;
        export fn sum4(int a, int b, int c, int d) : int {
          v128 v = i32x4.add(v128.const[i32x4, 1, 2, 3, 4](), i32x4.splat(10));
          v = i32x4.replace_lane[3](v, a + b + c + d);
          i32x4.extract_lane[0](v) + i32x4.extract_lane[3](v)
        }
        export fn stored(int x) : int {
          i32.store[offset=8](0, x);
          i32.load8_u[offset=8, align=1](0) + i32.load[offset=4](4)
        }
        export fn any(int x) : bool { v128.any_true(i32x4.splat(x)) }
    "#;
    for wasm in [compile_opt(src), compile(src)] {
        let (mut store, inst) = instance(&wasm);
        let f = inst
            .get_typed_func::<(i32, i32, i32, i32), i32>(&store, "sum4")
            .unwrap();
        assert_eq!(f.call(&mut store, (1, 2, 3, 4)).unwrap(), 11 + 10);
        let f = inst.get_typed_func::<i32, i32>(&store, "stored").unwrap();
        assert_eq!(f.call(&mut store, 0x1234).unwrap(), 0x34 + 0x1234);
        let f = inst.get_typed_func::<i32, i32>(&store, "any").unwrap();
        assert_eq!(
            (
                f.call(&mut store, 0).unwrap(),
                f.call(&mut store, 5).unwrap()
            ),
            (0, 1)
        );
    }
    check_roundtrip(&compile(src), |b| b.to_vec(), "simd");
}

#[test]
fn immediate_errors_are_clear() {
    let cases = [
        (
            "memory 1; fn f() : int { i32.load[align=8](0) }",
            "align=8 must be a power of two no larger than 4",
        ),
        (
            "memory 1; fn f() : int { i32.load[mem=1](0) }",
            "mem takes a memory name, found 1",
        ),
        (
            "memory 1; fn f() : int { i32.load[mem=mem1](0) }",
            "unknown memory 'mem1'",
        ),
        ("fn f() : int { i32.add[3](1, 2) }", "too many immediates"),
        (
            "fn f() : int { i32.add[offset=4](1, 2) }",
            "does not take offset=",
        ),
        (
            "fn f(v128 v) : int { i32x4.extract_lane(v) }",
            "missing immediate lane",
        ),
        (
            "fn f() : v128 { v128.const[i8x16, 300, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]() }",
            "300 does not fit in a 8-bit lane",
        ),
        (
            "fn f(v128 v) : int { i32x4.extract_lane[4](v) }",
            "lane 4 is out of range; it has lanes 0 to 3",
        ),
        (
            "fn f() { local.get(0); }",
            "cannot be written as an instruction call yet",
        ),
        ("fn f() { i32.bogus(); }", "unknown instruction 'i32.bogus'"),
        (
            "memory 1, 1 shared; fn f() { atomic.fence[sometimes](); }",
            "too many immediates",
        ),
    ];
    for (src, want) in cases {
        let e = compile_err(src);
        assert!(e.contains(want), "{src}\n  wanted: {want}\n  got:    {e}");
    }
}

#[test]
fn let_values_stay_on_the_stack() {
    // wasm-opt's shape: the loop test is computed, then n changes, then the test is used.
    let src = r#"
        export fn digits(int n) : int {
          int count;
          loop 'again {
            let more = n > 9;
            n = n / 10;
            count = count + 1;
            br_if 'again more;
          }
          count
        }
        export fn sub(int a, int b) : int {
          let x = a;
          let y = b;
          nop;
          x - y
        }
    "#;
    let exact = compile(src);
    let wat = wat_of(&exact);
    assert!(
        !wat.contains("local.tee"),
        "a let must not use a local:\n{wat}"
    );
    assert_eq!(
        wat.matches("(local ").count(),
        1,
        "only count is a local:\n{wat}"
    );
    check_roundtrip(&exact, |b| strip_custom(b), "let example");
    for wasm in [exact, compile_opt(src)] {
        let (mut s, i) = instance(&wasm);
        assert_eq!(call!(s, i, "digits", (i32) -> i32, (0,)), 1);
        assert_eq!(call!(s, i, "digits", (i32) -> i32, (12345,)), 5);
        assert_eq!(call!(s, i, "sub", (i32, i32) -> i32, (10, 3)), 7);
    }
}

#[test]
fn let_values_used_wrongly_are_refused() {
    let wrap = |body: &str| format!("fn f(int a, int b) : int {{ {body} }}");
    let cases = [
        ("let x = a; nop; b", "never used"),
        ("let x = a; let y = b; nop; x", "'y' is never used"),
        ("nop; x + let_after()", "unknown"),
        (
            "if a > 0 { let x = a; nop; } x",
            "used before its `let`, or outside the block that has it",
        ),
        ("let x = a; x = 1; b", "can't be assigned"),
    ];
    for (body, want) in cases {
        let e = compile_err(&wrap(body));
        assert!(e.contains(want), "{body}: expected '{want}' in: {e}");
    }
}

#[test]
fn let_values_used_anywhere_after_their_let() {
    // Uses that don't fit the stack store the value in a local instead.
    let cases = [
        ("let x = a; let y = b; nop; y - x", -7),
        ("let x = a; nop; x + x", 20),
        ("let x = a; nop; block 'L : int { x }", 10),
        ("let x = a; nop; b + x", 13),
        ("let q, r = pair(a, b); nop; q * 100 + r", 1003),
        ("let q, r = pair(a, b); r; q", 10),
        ("let x = a; int n = 0; while n < 3 { n = n + 1; } x + n", 13),
    ];
    for (body, want) in cases {
        let src = format!(
            "fn pair(int a, int b) : (int, int) {{ (a, b) }} export fn f(int a, int b) : int {{ {body} }}"
        );
        for wasm in [compile(&src), compile_opt(&src)] {
            let (mut s, i) = instance(&wasm);
            assert_eq!(call!(s, i, "f", (i32, i32) -> i32, (10, 3)), want, "{body}");
        }
    }
    // A let that fits the stack still leaves no local behind.
    let wasm = compile("export fn f(int a) : int { let x = a + 1; nop; x * 2 }");
    let wat = wasmprinter::print_bytes(&wasm).unwrap();
    assert!(!wat.contains("(local "), "{wat}");
}

#[test]
fn reference_types_run_the_same_after_round_trip() {
    let original = wat::parse_file("tests/wat/refs.wat").unwrap();
    let src = wasmveneer::decompile_bytes(&original).unwrap();
    for needed in [
        "global mut funcref saved = ref.null[func]();",
        "select[funcref](",
        "fn keep(externref e)",
    ] {
        assert!(src.contains(needed), "missing `{needed}` in\n{src}");
    }
    for wasm in [original, compile(&src), compile_opt(&src)] {
        let (mut s, i) = instance(&wasm);
        assert_eq!(call!(s, i, "call_slot", (i32, i32) -> i32, (0, 5)), 10);
        assert_eq!(call!(s, i, "call_slot", (i32, i32) -> i32, (1, 5)), 25);
        assert_eq!(call!(s, i, "slot_is_null", (i32) -> i32, (0,)), 0);
        assert_eq!(call!(s, i, "swap_in_double", (i32) -> i32, (5,)), 10);
        assert_eq!(call!(s, i, "grow", () -> i32, ()), 5);
        assert_eq!(call!(s, i, "slot_is_null", (i32) -> i32, (4,)), 0);
        assert_eq!(call!(s, i, "pick", (i32) -> i32, (1,)), 0);
        assert_eq!(call!(s, i, "pick", (i32) -> i32, (0,)), 1);
    }
}

#[test]
fn reference_type_errors_are_clear() {
    let cases = [
        (
            "fn f() { funcref x = 0; }",
            "has no number literal; write ref.null[func]()",
        ),
        (
            "fn f() : int { externref x; ref.is_null(1) as int }",
            "ref.is_null takes a reference, found int",
        ),
        (
            "fn f(funcref a, funcref b) : funcref { select(a, b, true) }",
            "select[funcref](a, b, c)",
        ),
        (
            "fn f(externref e) : funcref { e }",
            "expected funcref, found externref",
        ),
        (
            "fn f(funcref e) : ref func { e }",
            "expected ref func, found funcref",
        ),
    ];
    for (src, want) in cases {
        let e = compile_err(src);
        assert!(e.contains(want), "{src}: expected '{want}' in: {e}");
    }
    // A table's initial value (wasmi can't run these, so this only round-trips).
    let wasm = wat::parse_file("tests/wat/table_init.wat").unwrap();
    let src = wasmveneer::decompile_bytes(&wasm).unwrap();
    assert!(
        src.contains("table filled : funcref[3] = ref.func[square]();"),
        "{src}"
    );
    // A non-null reference fits where a nullable one is expected.
    compile("fn f() : funcref { ref.func[f]() } elem declare = [f];");
}

#[test]
fn custom_sections_and_module_name_are_kept() {
    let wasm = wat::parse_str(
        r#"(module $tool_output
             (func (export "one") (result i32) (i32.const 1))
             (@custom "producers" "made by hand")
             (@custom "target_features" "\01+\08sign-ext"))"#,
    )
    .unwrap();
    let src = wasmveneer::decompile_bytes(&wasm).unwrap();
    assert!(src.contains("module \"tool_output\";"), "{src}");
    assert!(
        src.contains("custom \"producers\" = \"made by hand\";"),
        "{src}"
    );
    let back = compile(&src);
    // Every byte, custom sections included.
    assert_eq!(wasm, back, "{src}");
}

#[test]
fn memory64_runs_the_same_after_round_trip() {
    // A 64-bit memory: addresses, sizes and data offsets are long.
    let src = r#"
        export memory 1L, 4L;
        data mem[16L] = "\2a";
        export fn read(long p) : int {
          i32.load8_u(p)
        }
        export fn write_read(long p, int v) : int {
          i32.store[offset=8](p, v);
          i32.load[offset=8](p)
        }
        export fn grow() : long {
          memory.grow(1L);
          memory.size()
        }
        export fn fill() : int {
          memory.fill(100L, 7, 4L);
          i32.load(100L)
        }
    "#;
    let exact = compile(src);
    check_roundtrip(&exact, |b| strip_custom(b), "memory64");
    let src2 = wasmveneer::decompile_bytes(&exact).unwrap();
    assert!(src2.contains("memory 1L, 4L;"), "{src2}");
    for wasm in [exact, compile_opt(src)] {
        let (mut s, i) = instance(&wasm);
        assert_eq!(call!(s, i, "read", (i64) -> i32, (16,)), 42);
        assert_eq!(call!(s, i, "write_read", (i64, i32) -> i32, (40, -5)), -5);
        assert_eq!(call!(s, i, "grow", () -> i64, ()), 2);
        assert_eq!(call!(s, i, "fill", () -> i32, ()), 0x07070707);
    }
}

#[test]
fn memory64_errors_are_clear() {
    let cases = [
        ("memory 1L, 4;", "both limits need L, or neither"),
        ("memory 1L; fn f() : int { i32.load(0) }", "found int"),
        ("memory 1; fn f() : int { i32.load(0L) }", "found long"),
        ("memory 1 page 3;", "a page size is a power of two"),
    ];
    for (src, want) in cases {
        let e = compile_err(src);
        assert!(e.contains(want), "{src}: expected '{want}' in: {e}");
    }
    // Custom page sizes round-trip.
    let wasm = compile("memory 1 page 1; export fn f() : int { memory.size() }");
    check_roundtrip(&wasm, |b| strip_custom(b), "page size");
}

#[test]
fn gc_errors_are_clear() {
    let types = "type P = struct { int x; mut int y; }; open type A = struct {}; type B : A = struct {}; type Fixed = array<int>;";
    let cases = [
        (
            "fn f(ref P p) : int { struct.get[P, z](p) }",
            "unknown field 'z'",
        ),
        (
            "fn f() : ref P { struct.new[P](1.5, 2) }",
            "struct.new takes int or uint, found double",
        ),
        (
            "fn f(anyref a) : ref P { ref.cast[P](a) }",
            "write ref.cast[ref P]",
        ),
        ("fn f(ref Q q) { }", "unknown type 'Q'"),
        (
            "fn f(ref P p) { struct.set[P, x](p, 1); }",
            "field x of P is not mut",
        ),
        (
            "fn f(ref Fixed a) { array.set[Fixed](a, 0, 1); }",
            "the elements of Fixed are not mut",
        ),
        (
            "fn f(ref A a) : ref B { a }",
            "expected ref B, found ref A (check it with ref.cast[ref B](...))",
        ),
        (
            "fn f(ref null P p) : int { block 'L : int { struct.get[P, x](br_on_null 'L p) } }",
            "the label takes int, but the branch carries no value; write the others first",
        ),
        (
            "fn f(ref P p) : int { array.len(p) }",
            "array.len takes arrayref, found ref P",
        ),
    ];
    for (body, want) in cases {
        let src = format!("{types} {body}");
        let e = compile_err(&src);
        assert!(e.contains(want), "{body}: expected '{want}' in: {e}");
    }
    let e = compile_err("type C : D = struct {}; open type D = struct {};");
    assert!(
        e.contains("its supertype D must be declared before it"),
        "{e}"
    );
    // A subtype fits where its supertype is expected, and casts go back down.
    compile(&format!(
        "{types} fn up(ref B b) : ref A {{ b }} fn down(ref A a) : ref B {{ ref.cast[ref B](a) }}"
    ));
}

#[test]
fn several_values_run_the_same_after_round_trip() {
    let original = wat::parse_file("tests/wat/multi.wat").unwrap();
    let src = wasmveneer::decompile_bytes(&original).unwrap();
    for needed in [
        "fn divmod(int a, int b) : (int, int)",
        "let s0, s1 = divmod(a, b);",
        "return (1, 2);",
        "br 'fn (5, 6);",
        "  swap(a, b)
",
    ] {
        assert!(
            src.contains(needed),
            "missing `{needed}` in
{src}"
        );
    }
    let again = compile(&src);
    let opt = compile_opt(&src);
    for wasm in [original, again, opt] {
        let (mut s, i) = instance(&wasm);
        assert_eq!(
            call!(s, i, "divmod", (i32, i32) -> (i32, i32), (17, 5)),
            (3, 2)
        );
        assert_eq!(call!(s, i, "sum_divmod", (i32, i32) -> i32, (17, 5)), 5);
        assert_eq!(call!(s, i, "swap_sub", (i32, i32) -> i32, (10, 3)), -7);
        assert_eq!(
            call!(s, i, "forward", (i32, i32) -> (i32, i32), (1, 2)),
            (2, 1)
        );
        assert_eq!(call!(s, i, "early", (i32) -> (i32, i32), (0,)), (3, 4));
        assert_eq!(call!(s, i, "early", (i32) -> (i32, i32), (1,)), (5, 6));
        assert_eq!(call!(s, i, "early", (i32) -> (i32, i32), (2,)), (1, 2));
        assert_eq!(call!(s, i, "first", (i32, i32) -> i32, (17, 5)), 3);
    }
}

#[test]
fn several_values_errors_are_clear() {
    let f = "fn two() : (int, int) { (1, 2) } ";
    let cases = [
        (
            "fn g() : int { two() + 1 }",
            "two gives 2 values; name them with `let v0, v1 = ...;`",
        ),
        ("fn g() : int { int x = two(); x }", "two gives 2 values"),
        (
            "fn g() : (int, long) { two() }",
            "needs (int, long), found (int, int)",
        ),
        ("fn g() : int { (1, 2) }", "(a, b) gives several values"),
        ("fn g() : (int, int) { 1 }", "needs (int, int)"),
        (
            "fn g() : int { let a, b, c = two(); a }",
            "names 3 values, but the expression gives 2: (int, int)",
        ),
    ];
    for (src, want) in cases {
        let e = compile_err(&format!("{f}{src}"));
        assert!(e.contains(want), "{src}: got {e}");
    }
}

#[test]
fn block_params_run_the_same_after_round_trip() {
    let original = wat::parse_file("tests/wat/block_params.wat").unwrap();
    let src = wasmveneer::decompile_bytes(&original).unwrap();
    for needed in [
        "block 'L0 (int s0 = a, int s1 = b) : (int, int) {",
        "let s0, s1 = block 'L0 : (int, int) {",
        "br 'L0 (x, 10);",
        "loop 'L0 (int s0 = n) {",
        "block 'L0 : int as one {",
        "block 'L0 : (int, int) {",
        "if (int s0 = a, int s1 = b) c != 0 : int {",
        "if c != 0 : (int, long, int) {",
        "let s0, s1 = br_if 'L0 (1, 2) if c != 0;",
    ] {
        assert!(
            src.contains(needed),
            "missing `{needed}` in
{src}"
        );
    }
    let again = compile(&src);
    let opt = compile_opt(&src);
    for wasm in [original, again, opt] {
        let (mut s, i) = instance(&wasm);
        assert_eq!(
            call!(s, i, "sumdiff", (i32, i32) -> (i32, i32), (7, 2)),
            (9, 5)
        );
        assert_eq!(call!(s, i, "two", (i32) -> i32, (0,)), 10);
        assert_eq!(call!(s, i, "two", (i32) -> i32, (5,)), 3);
        assert_eq!(call!(s, i, "sum_to", (i32) -> i32, (4,)), 10);
        assert_eq!(call!(s, i, "named", () -> i32, ()), 7);
        assert_eq!(call!(s, i, "pair", () -> (i32, i32), ()), (3, 4));
        assert_eq!(call!(s, i, "pick", (i32, i32, i32) -> i32, (1, 10, 3)), 7);
        assert_eq!(call!(s, i, "pick", (i32, i32, i32) -> i32, (0, 10, 3)), 13);
        assert_eq!(
            call!(s, i, "three", (i32) -> (i32, i64, i32), (1,)),
            (1, 2, 3)
        );
        assert_eq!(
            call!(s, i, "three", (i32) -> (i32, i64, i32), (0,)),
            (-1, -2, -3)
        );
        assert_eq!(call!(s, i, "brif2", (i32) -> i32, (1,)), 3);
        assert_eq!(call!(s, i, "brif2", (i32) -> i32, (0,)), 102);
        assert_eq!(call!(s, i, "maybe_inc", (i32, i32) -> i32, (1, 5)), 6);
        assert_eq!(call!(s, i, "maybe_inc", (i32, i32) -> i32, (0, 5)), 5);
    }
}

#[test]
fn block_params_from_source() {
    // A loop carries its counter as a param: `br 'L v` starts it again with v.
    let src = r"
        export fn count(int n) : int {
          int total = 0;
          int c = 0;
          loop 'next (int i = n) {
            c = i;
            total = total + c;
            br_if 'next c - 1 if c > 1;
          }
          total
        }
    ";
    for wasm in [compile(src), compile_opt(src)] {
        let (mut s, i) = instance(&wasm);
        assert_eq!(call!(s, i, "count", (i32) -> i32, (3,)), 6);
    }
    // A small function whose if has params is not inlined: its param names stay its own.
    let src = r"
        fn pick(int a, bool c) : int {
          if (int s0 = a) c : int { s0 + 1 } else { s0 - 1 }
        }
        export fn twice(int x) : int {
          if (int s0 = x) x > 0 : int { pick(s0, true) } else { pick(s0, false) }
        }
    ";
    for wasm in [compile(src), compile_opt(src)] {
        let (mut s, i) = instance(&wasm);
        assert_eq!(call!(s, i, "twice", (i32) -> i32, (5,)), 6);
        assert_eq!(call!(s, i, "twice", (i32) -> i32, (-5,)), -6);
    }
    let cases = [
        (
            "fn f() : int { block 'b (int a = 1) : int { 2 } }",
            "'a' is never used",
        ),
        (
            "fn f() : int { block 'b (int a = 1.5) : int { a } }",
            "found double",
        ),
        (
            "type t = fn(int) : int; fn f() : int { block 'b : int as t { 2 } }",
            "do not match type t",
        ),
        (
            "fn f() : int { int x = block 'b : (int, int) { (1, 2) }; x }",
            "this block gives 2 values",
        ),
        (
            "fn f() { loop 'l (int a = 1) { br 'l; } }",
            "needs a value of type int",
        ),
        (
            "fn f(bool c) : int { if (int a = 1) c { a } else { 2 } }",
            "an if with params writes its results",
        ),
        (
            "fn f(bool c) : long { if (int a = 1) c : long { 2L } }",
            "an if with no else must give back its params unchanged",
        ),
        (
            "fn f(bool c) : int { let a, b = block 'b : (int, int) { ((br_if 'b (1, 2) if c) + 1, 2) }; a + b }",
            "br_if 'b gives 2 values",
        ),
    ];
    for (src, want) in cases {
        let e = compile_err(src);
        assert!(e.contains(want), "{src}: got {e}");
    }
}

#[test]
fn multi_value_example_runs() {
    let src = std::fs::read_to_string("examples/multi_value.vn").unwrap();
    for wasm in [compile(&src), compile_opt(&src)] {
        let (mut s, i) = instance(&wasm);
        assert_eq!(call!(s, i, "digit_sum", (i32) -> i32, (1234,)), 10);
        assert_eq!(call!(s, i, "triangle", (i32) -> i32, (4,)), 10);
        assert_eq!(call!(s, i, "apply", (i32, i32, i32) -> i32, (1, 5, 3)), 8);
        assert_eq!(call!(s, i, "apply", (i32, i32, i32) -> i32, (0, 5, 3)), 2);
        assert_eq!(
            call!(s, i, "min_max", (i32, i32) -> (i32, i32), (5, 3)),
            (3, 5)
        );
        assert_eq!(
            call!(s, i, "min_max", (i32, i32) -> (i32, i32), (2, 9)),
            (2, 9)
        );
    }
}

#[test]
fn locals_are_declared_near_their_first_use() {
    let original = wat::parse_file("tests/wat/locals.wat").unwrap();
    let src = wasmveneer::decompile_bytes(&original).unwrap();
    for needed in [
        "  int total = 0;
  int i = 0;
  block",
        "      int tmp = i * i;",
        "  long unused;
  total
",
        "  if c != 0 {
    int x;
",
    ] {
        assert!(
            src.contains(needed),
            "missing `{needed}` in
{src}"
        );
    }
    let again = compile(&src);
    for wasm in [original, again] {
        let (mut s, i) = instance(&wasm);
        assert_eq!(call!(s, i, "places", (i32) -> i32, (4,)), 14);
        assert_eq!(call!(s, i, "inner", (i32) -> i32, (1,)), 1);
    }
}

/// wasmi does not run exception handling, so these check the round trip and
/// that the wasm validates, exact and optimized.
#[test]
fn exceptions_from_source() {
    let src = r#"
import "env" "fail" tag fail(long);
export tag oops(int);
tag pair(int, double);

fn check(int x) : int {
  if x < 0 {
    throw[oops](x);
  }
  x
}

export fn safe(int x) : int {
  (block 'caught : int {
    return try_table 'body : int catch oops 'caught {
      check(x)
    };
  }) + 1000
}

export fn again(int x) : int {
  let code, e = block 'h : (int, exnref) {
    return try_table 'body : int catch_ref oops 'h {
      check(x)
    };
  };
  if code > 5 {
    throw_ref(e);
  }
  code
}

export fn any(int x) : int {
  block 'none {
    block 'all : exnref {
      try_table 'body catch_all_ref 'all catch_all 'none {
        throw[fail](7L);
      }
      return 0;
    };
    return 2;
  }
  1
}

fn pair_of(int x) {
  try_table 'body catch_all 'fn {
    throw[pair](x, 2.5);
  }
}

// The optimizer inlines pair_of: its clause must then leave the inlined block.
export fn call_pair(int x) : int {
  pair_of(x);
  x
}
"#;
    let validate = |w: &[u8]| {
        wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all())
            .validate_all(w)
            .unwrap_or_else(|e| panic!("invalid wasm: {e}"));
    };
    let exact = compile(src);
    validate(&exact);
    let opt = compile_opt(src);
    validate(&opt);
    let opt_src = wasmveneer::decompile_bytes(&opt).unwrap();
    assert!(
        !opt_src.contains("fn pair_of") && opt_src.contains("catch_all 'L"),
        "pair_of should be inlined, its clause renamed:
{opt_src}"
    );
    check_roundtrip(&exact, |b| b.to_vec(), "exceptions");
}

#[test]
fn exception_errors_are_clear() {
    for (src, want) in [
        (
            "tag oops(int);
fn f() { block 'h { try_table 'b catch oops 'h { } } }",
            "catch 'h: the label takes no value, but the clause carries int",
        ),
        (
            "fn f() { block 'h { try_table 'b catch nope 'h { } } }",
            "unknown tag 'nope'",
        ),
        (
            "fn f() { block 'h catch_all 'h { } }",
            "goes on a try_table",
        ),
        (
            "fn f() : int { block 'h : int { try_table 'b catch_all_ref 'h { } 0 } }",
            "catch_all_ref 'h: the label takes int, but the clause carries ref exn",
        ),
    ] {
        let e = wasmveneer::compile_source(src, Mode::Exact).unwrap_err();
        assert!(e.contains(want), "for {src}\nwanted `{want}`, got: {e}");
    }
}
