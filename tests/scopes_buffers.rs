use wasmveneer::{Mode, compile_source, decompile_bytes, run_tests};

fn passes(src: &str) {
    let results = run_tests(src).unwrap();
    assert_eq!(results.len(), 2);
    for r in results {
        assert_eq!(r.failed, None, "{}", r.name);
    }
}

#[test]
fn sibling_locals_have_independent_types_and_storage() {
    let src = r#"
export fn choose(bool flag) : int {
  int x__1 = 3;
  int value = if flag { int x = 5; x } else { double x = 2.5; (x * 4.0) as int };
  if flag { int x = 1; value = value + x; }
  if true {
    int x = 2;
    if flag { x = x + 1; }
    value = value + (x := x + x__1);
  }
  value
}
test "branches, assignments, tees and generated name collisions" {
  assert(choose(true) == 12 && choose(false) == 15);
}
"#;
    passes(src);
    for mode in [Mode::Exact, Mode::Optimize] {
        let wasm = compile_source(src, mode).unwrap();
        let text = decompile_bytes(&wasm).unwrap();
        assert_eq!(compile_source(&text, Mode::Exact).unwrap(), wasm);
    }
}

#[test]
fn scope_errors_remain_errors() {
    for body in [
        "int x; if true { int x; }",
        "if true { int x; int x; }",
        "if true { int x; } else { int x; if true { int x; } }",
        "if true { int x; } else { int x; } x = 1;",
        "if true { int x; } else { int x = x; }",
        "if true { int p; } else { int p; }",
    ] {
        for mode in [Mode::Exact, Mode::Optimize] {
            assert!(
                compile_source(&format!("fn f(int p) {{ {body} }}"), mode).is_err(),
                "{body}"
            );
        }
    }
}

#[test]
fn buffer_checks_and_record_layout() {
    passes(include_str!("../examples/vertex_buffer.vn"));
    let src = r#"
use "std/buffer";
type Samples = Buffer(4, 3);
type Empty = Buffer(4, 0);
test "valid" {
  Samples a = 64;
  assert(a.at(0) == 64 && a.at(2) == 72);
  assert(!a.contains(-1) && !a.contains(3));
}
test "negative" { Samples a = 64; a.at(-1); }
test "past end" { Samples a = 64; a.at(3); }
test "empty" { Empty a = 0; a.at(0); }
test "wrap" { Samples a = -4; a.at(1); }
test "partial" { Samples a = -2; a.at(0); }
"#;
    let results = run_tests(src).unwrap();
    assert_eq!(results.len(), 12);
    for r in results {
        if r.name == "valid" {
            assert_eq!(r.failed, None);
        } else {
            assert!(
                r.failed.as_deref().unwrap_or("").contains("trapped"),
                "{} {:?}",
                r.name,
                r.failed
            );
        }
    }
    let plain = "export fn f() : int { 7 }";
    for mode in [Mode::Exact, Mode::Optimize] {
        let with = format!("use \"std/buffer\"; {plain}");
        assert_eq!(
            compile_source(&with, mode).unwrap(),
            compile_source(plain, mode).unwrap()
        );
    }
}
