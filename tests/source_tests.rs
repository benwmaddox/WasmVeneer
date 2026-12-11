//! `test "name" { assert(...); }` blocks, run by `wasmveneer test` through `run_tests`.

use wasmveneer::{Mode, compile_source, run_tests};

const SRC: &str = r#"
import "env" "log" fn log(int x);
export memory 1;
fn add(int a, int b) : int { a + b }
test "adds" { assert(add(2, 3) == 5); int x = add(1, 1); assert(x == 2); }
test "wrong" { assert(add(2, 2) == 4); assert(add(2, 2) == 5); }
test "traps" { assert(add(1, 1) / add(0, 0) == 0); }
test "import" { log(1); }
test "endless" { while true { } }
export fn f() : int { add(1, 2) }
"#;

#[test]
fn results_in_both_modes() {
    let got: Vec<(String, Mode, Option<String>)> = run_tests(SRC)
        .unwrap()
        .into_iter()
        .map(|r| (r.name, r.mode, r.failed))
        .collect();
    for mode in [Mode::Exact, Mode::Optimize] {
        let of = |name: &str| {
            got.iter()
                .find(|g| g.0 == name && g.1 == mode)
                .unwrap()
                .2
                .clone()
        };
        assert_eq!(of("adds"), None);
        assert_eq!(
            of("wrong").as_deref(),
            Some("line 6: assert(add(2, 2) == 5) is false")
        );
        assert!(
            of("traps")
                .unwrap()
                .contains("trapped: integer divide by zero")
        );
        assert!(
            of("import")
                .unwrap()
                .contains("called the import env log, which is not there in a test")
        );
        assert!(of("endless").unwrap().contains("loop that never ends"));
    }
}

/// A build leaves the tests out: the same bytes as with no tests.
#[test]
fn build_leaves_tests_out() {
    let without: String = SRC
        .lines()
        .filter(|l| !l.starts_with("test "))
        .map(|l| format!("{l}\n"))
        .collect();
    for mode in [Mode::Exact, Mode::Optimize] {
        assert_eq!(
            compile_source(SRC, mode).unwrap(),
            compile_source(&without, mode).unwrap()
        );
    }
}

/// `test` and `assert` are words only where a test is: they still work as names.
#[test]
fn test_and_assert_still_names() {
    let wasm = compile_source(
        "fn assert(int test) : int { test }\nexport fn f(int test) : int { assert(test) }\n",
        Mode::Optimize,
    )
    .unwrap();
    assert!(!wasm.is_empty());
    let e = compile_source("test \"t\" { 1 }\n", Mode::Optimize).unwrap_err();
    assert!(e.contains("a test is statements"), "{e}");
}
