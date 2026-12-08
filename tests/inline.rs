//! The optimizer inlines functions that declare locals after their first statement, and they behave as calls do:
//! every local starts at zero on each call, even inside a loop.

use wasmveneer::{Mode, compile_source};

const SRC: &str = "
fn step(int n) : int {
  n = n + 1;
  int bare;
  bare = bare + n;
  int doubled = bare * 2;
  if n > 3 { int late = 7; doubled = doubled + late; }
  doubled
}

export fn run(int count) : int {
  int total = 0;
  int i = 0;
  // the same name as a local `step` declares late: still two different locals
  int late = 1;
  while i < count {
    total = total * 3 + step(i) + late;
    i = i + 1;
  }
  total
}
";

fn run(wasm: &[u8], count: i32) -> i32 {
    let engine = wasmi::Engine::default();
    let module = wasmi::Module::new(&engine, wasm).unwrap();
    let mut store = wasmi::Store::new(&engine, ());
    let inst = wasmi::Linker::<()>::new(&engine)
        .instantiate_and_start(&mut store, &module)
        .unwrap();
    inst.get_typed_func::<i32, i32>(&store, "run")
        .unwrap()
        .call(&mut store, count)
        .unwrap()
}

#[test]
fn later_declarations_inline_and_reset() {
    let exact = compile_source(SRC, Mode::Exact).unwrap();
    let opt = compile_source(SRC, Mode::Optimize).unwrap();
    for count in [0, 1, 5, 9] {
        assert_eq!(run(&exact, count), run(&opt, count), "count {count}");
    }
    // `step` is gone: inlined into `run`
    let text = wasmveneer::decompile_bytes(&opt).unwrap();
    assert_eq!(text.matches("fn ").count(), 1, "{text}");
}
