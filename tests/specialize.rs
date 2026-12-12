use wasmveneer::{Goal, Mode, compile_for, compile_source, report, to_wat};

const SRC: &str = "
export fn mode(int k, int x) : int {
    if k == 0 { x } else { x * 13 + 5 + x * x + 8 * x + (x >> 3) + 6 }
}
export fn run(int x) : int { mode(0, x) + mode(x, x) + mode(x, 3) }
";

fn run(bytes: &[u8], x: i32) -> Result<i32, wasmi::Error> {
    let engine = wasmi::Engine::default();
    let m = wasmi::Module::new(&engine, bytes)?;
    let mut store = wasmi::Store::new(&engine, ());
    let inst = wasmi::Linker::<()>::new(&engine).instantiate_and_start(&mut store, &m)?;
    inst.get_typed_func::<i32, i32>(&store, "run")?
        .call(&mut store, x)
}

#[test]
fn only_specialize_the_literal_mode() {
    let exact = compile_source(SRC, Mode::Exact).unwrap();
    for goal in [Goal::Balanced, Goal::Size] {
        let wasm = compile_for(SRC, goal).unwrap();
        let wat = to_wat(&wasm).unwrap();
        let r = report(SRC, goal).unwrap();
        assert!(r.contains("specialized `mode(0, x)` in run to `x`"), "{r}");
        assert_eq!(wat.matches("call ").count(), 2, "{wat}");
        for x in [0, 1, 19, -5, i32::MAX] {
            assert_eq!(run(&exact, x).unwrap(), run(&wasm, x).unwrap());
        }
    }
}

#[test]
fn specializing_a_constant_result_must_preserve_argument_evaluation() {
    let src = SRC
        .replace("{ x }", "{ 99 }")
        .replace("mode(0, x)", "mode(0, 1 / x)");
    for goal in [Goal::Balanced, Goal::Size] {
        let wasm = compile_for(&src, goal).unwrap();
        assert!(run(&wasm, 0).is_err());
        assert!(!report(&src, goal).unwrap().contains("specialized"));
    }
}
