use wasmveneer::{Mode, compile_source};

fn inferred(value: &str) -> String {
    format!(
        r#"use "std/types";
type D = Enum(uint8, "A B");
type Small = Range(0, 6);
fn identity(Small v) : Small {{ v }}
export fn f(D d, Small s, int x) : Small {{
  let v = {value};
  identity(v)
}}"#
    )
}

#[test]
fn every_arm_must_fit_the_inferred_type() {
    for expr in [
        "match d { A => 99; B => s; }",
        "match d { B => s; A => 99; }",
        "match d { A => x; else => s; }",
        "if x < 0 { 99 } else { s }",
        "if x < 0 { s } else { 99 }",
        "if x < 0 { x } else { s }",
        "if x < 0 { if x < -5 { 7 } else { 3 } } else { s }",
    ] {
        for mode in [Mode::Exact, Mode::Optimize] {
            let err = compile_source(&inferred(expr), mode).expect_err(expr);
            assert!(err.contains("Small"), "{expr}: {err}");
        }
    }
}

#[test]
fn inference_uses_each_arms_own_facts() {
    for expr in [
        "match d { A => 4; B => s; }",
        "match d { A => { int y = x & 3; y } B => s; }",
        "if x >= 0 && x <= 6 { x } else { s }",
        "if x < 0 || x > 6 { s } else { x }",
        "if x < 0 { if x < -5 { 1 } else { 3 } } else { s }",
    ] {
        for mode in [Mode::Exact, Mode::Optimize] {
            compile_source(&inferred(expr), mode).unwrap_or_else(|err| panic!("{expr}: {err}"));
        }
    }
}

#[test]
fn inferred_type_selects_text_conversion_before_packing() {
    for value in [
        r#"if b { v } else { "longer than a word" }"#,
        r#"if b { "longer than a word" } else { v }"#,
    ] {
        let src = format!(
            "memory 1;
type Length {{ stored int; from(text s) : int {{ s.len }} }}
export fn f(bool b, Length v) : Length {{ let x = {value}; x }}"
        );
        compile_source(&src, Mode::Optimize).unwrap_or_else(|err| panic!("{value}: {err}"));
    }
}

#[test]
fn bool_only_modules_normalize_only_external_parameters() {
    let wasm = compile_source(
        "fn inner(bool b) : int { b as int } export fn f(bool b) : int { inner(b) }",
        Mode::Exact,
    )
    .unwrap();
    let wat = wasmveneer::to_wat(&wasm).unwrap();
    assert_eq!(wat.matches("i32.eqz").count(), 2, "{wat}");
}

#[test]
fn booleans_from_the_host_are_zero_or_one() {
    for mode in [Mode::Exact, Mode::Optimize] {
        let wasm = compile_source(
            r#"import "env" "read" fn read() : bool;
export fn f(bool b) : int(0 to 1) { b as int }
export fn g(bool b) : int { int n = b as int; n + (b == true) as int }
export fn h() : int(0 to 1) { read() as int }"#,
            mode,
        )
        .unwrap();
        let engine = wasmi::Engine::default();
        let module = wasmi::Module::new(&engine, &wasm[..]).unwrap();
        let mut store = wasmi::Store::new(&engine, ());
        let mut linker = wasmi::Linker::new(&engine);
        linker.func_wrap("env", "read", || -42i32).unwrap();
        let instance = linker.instantiate_and_start(&mut store, &module).unwrap();
        let f = instance.get_typed_func::<i32, i32>(&store, "f").unwrap();
        let g = instance.get_typed_func::<i32, i32>(&store, "g").unwrap();
        let h = instance.get_typed_func::<(), i32>(&store, "h").unwrap();
        for raw in [0, 1, 2, -1, 42, i32::MIN] {
            let expected = i32::from(raw != 0);
            assert_eq!(f.call(&mut store, raw).unwrap(), expected);
            assert_eq!(g.call(&mut store, raw).unwrap(), 2 * expected);
        }
        assert_eq!(h.call(&mut store, ()).unwrap(), 1);
    }
}
