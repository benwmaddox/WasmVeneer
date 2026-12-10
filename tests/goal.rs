//! `--goal speed|size`: what the inliner does for each goal, that every goal runs the same as the exact build,
//! and which parts of the report each goal shows.

use wasmveneer::{Goal, Mode, compile_for, compile_source, decompile_bytes, report};

/// A function too big for the balanced rule, called from two places, and a tiny one called with literals.
const SRC: &str = "
fn big(int x) : int {
  int a = x * 3 + 1;
  int b = a * a + x;
  int c = b - a + x * 7;
  c * c + a + b
}

fn tiny(int x) : int { x + 1 }

export fn run(int n) : int {
  int s = 0;
  int i = 0;
  while i < n {
    s = s + big(i) + big(s & 7) + tiny(3);
    i = i + 1;
  }
  s
}
";

fn call(wasm: &[u8], n: i32) -> i32 {
    let engine = wasmi::Engine::default();
    let module = wasmi::Module::new(&engine, wasm).unwrap();
    let mut store = wasmi::Store::new(&engine, ());
    let inst = wasmi::Linker::<()>::new(&engine)
        .instantiate_and_start(&mut store, &module)
        .unwrap();
    inst.get_typed_func::<i32, i32>(&store, "run")
        .unwrap()
        .call(&mut store, n)
        .unwrap()
}

/// How many functions a module still has.
fn functions(wasm: &[u8]) -> usize {
    decompile_bytes(wasm).unwrap().matches("fn ").count()
}

fn shipped(wasm: &[u8]) -> usize {
    wasmveneer::without_custom_sections(wasm).unwrap().len()
}

/// Every goal gives the same answers as the exact build.
#[test]
fn goals_keep_behavior() {
    let exact = compile_source(SRC, Mode::Exact).unwrap();
    for goal in [Goal::Balanced, Goal::Speed, Goal::Size] {
        let wasm = compile_for(SRC, goal).unwrap();
        for n in [0, 1, 4, 9] {
            assert_eq!(call(&exact, n), call(&wasm, n), "{goal:?}, n = {n}");
        }
    }
}

/// Speed inlines `big` into both calls; balanced keeps it (too big for two copies).
#[test]
fn speed_inlines_everything() {
    assert_eq!(functions(&compile_for(SRC, Goal::Speed).unwrap()), 1);
    assert_eq!(functions(&compile_for(SRC, Goal::Balanced).unwrap()), 2);
}

/// Size keeps `big` (two copies would add bytes) but inlines `tiny` (a literal argument folds away), and is
/// never bigger than speed's copy-everything build.
#[test]
fn size_inlines_only_what_does_not_grow() {
    let size = compile_for(SRC, Goal::Size).unwrap();
    let text = decompile_bytes(&size).unwrap();
    assert_eq!(functions(&size), 2, "{text}");
    let r = report(SRC, Goal::Size).unwrap();
    assert!(r.contains("big kept as a call: inlining it would add"), "{r}");
    assert!(r.contains("inlined, saving bytes: tiny"), "{r}");
    assert!(shipped(&size) <= shipped(&compile_for(SRC, Goal::Speed).unwrap()));
}

/// The report shows the part for the goal: speed the calls and loops, size the bytes; no goal both.
#[test]
fn report_parts_follow_the_goal() {
    let speed = report(SRC, Goal::Speed).unwrap();
    assert!(speed.contains("goal: speed") && speed.contains("speed: loops") && !speed.contains("\nsize:"));
    let size = report(SRC, Goal::Size).unwrap();
    assert!(size.contains("goal: size") && size.contains("bytes as shipped") && !size.contains("speed:"));
    let both = report(SRC, Goal::Balanced).unwrap();
    assert!(both.contains("speed: loops") && both.contains("bytes as shipped"));
    // the balanced reason says what each goal would do
    assert!(both.contains("big stays a call, from run (2 calls): kept to avoid copying"), "{both}");
}
