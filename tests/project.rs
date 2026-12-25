use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use wasmveneer::{Mode, Project, compile_source};

struct Fixture(PathBuf);
impl Fixture {
    fn new(files: &[(&str, &str)]) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "wasmveneer-project-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        for &(name, body) in files {
            let p = root.join(name);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, body).unwrap();
        }
        Self(root)
    }
    fn project(&self) -> Result<Project, String> {
        Project::load(self.0.join("main.vn"))
    }
    fn cli(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_wasmveneer"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn nested_and_diamond_imports_compile_as_one_module() {
    let f = Fixture::new(&[
        (
            "main.vn",
            r#"use "sub/left"; use "right.vn";
            export fn answer() : int { left() + right() }"#,
        ),
        (
            "sub/left.vn",
            r#"use "../common"; fn left() : int { twice(10) }"#,
        ),
        (
            "right.vn",
            r#"use "./common.vn"; fn right() : int {twice(11)}"#,
        ),
        (
            "common.vn",
            r#"/* use "bad"; */ use "std/math";
            fn twice(int n) : int { n * 2 }
            export fn keep() : double { math_cos(0.0) }"#,
        ),
    ]);
    let p = f.project().unwrap();
    assert_eq!(p.files().len(), 4);
    let flat = r#"use "std/math"; fn twice(int n) : int { n*2 }
        export fn keep() : double { math_cos(0.0) }
        fn left() : int { twice(10) } fn right() : int {twice(11)}
        export fn answer() : int { left() + right() }"#;
    for mode in [Mode::Exact, Mode::Optimize] {
        assert_eq!(
            p.compile(mode).unwrap(),
            compile_source(flat, mode).unwrap()
        );
    }
}

#[test]
fn namespaces_are_local_and_share_one_instance() {
    let f = Fixture::new(&[
        (
            "main.vn",
            r#"use "a" as x; use "b" as y; use "a.vn" as again;
           fn inc():int { 80 }
           export fn run():int { x.inc() + again.inc() + y.inc() + inc() }
           test "multiple aliases" {assert(run()==93);}"#,
        ),
        (
            "a.vn",
            r#"global mut int state = 0;
            fn helper():int { state = state+1; state }
            export fn inc():int { helper() }"#,
        ),
        (
            "b.vn",
            r#"const int N = 10; fn helper():int { N }
            export "public" fn inc():int { helper() }"#,
        ),
    ]);
    let p = f.project().unwrap();
    assert_eq!(p.files().len(), 3);
    for result in wasmveneer::run_tests(p.source()).unwrap() {
        assert_eq!(result.failed, None);
    }
    let wasm = p.compile(Mode::Optimize).unwrap();
    let wat = wasmveneer::to_wat(&wasm).unwrap();
    assert_eq!(wat.matches("(export ").count(), 1, "{wat}");
    assert!(wat.contains("(export \"run\""));
}

#[test]
fn cli_entry_points_load_identical_dependencies() {
    let f = Fixture::new(&[
        (
            "main.vn",
            r#"use "lib" as mod1; export fn run(int v):int { mod1.add(v) }"#,
        ),
        (
            "lib.vn",
            r#"fn add(int v):int { v + 1 } test "lib" { assert(add(3)==4); }"#,
        ),
    ]);
    for args in [
        &["build", "main.vn"][..],
        &["build", "main.vn", "--count"],
        &["wat", "main.vn", "--exact"],
        &["test", "main.vn"],
        &["glue", "main.vn"],
        &["report", "main.vn", "--against", "main.vn"],
        &["report", "main.vn", "--compare-goals"],
        &["roundtrip", "main.vn"],
    ] {
        let out = f.cli(args);
        assert!(
            out.status.success(),
            "{args:?}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn errors_identify_source_and_cycle() {
    for (main, lib, expected) in [
        ("use \"missing\";", "", "main.vn:1:1:"),
        ("use \"lib\";", "\nuse \"main\";", "import cycle:"),
        (
            "use \"lib\" as m; fn x(){m.no();}",
            "",
            "namespace 'm' has no member 'no'",
        ),
        ("use \"lib\";", "\nfn x():int { 1.0 }", "lib.vn:2:4:"),
        ("use \"lib\";", "\n\nfn x( { }", "lib.vn:3:"),
        ("use \"lib\";", "\n/* unclosed", "lib.vn:2:1:"),
        ("use \"lib\";", "\nuse \"missing\";", "lib.vn:2:1:"),
        ("use \"lib\";\nfn main( { }", "\n\nfn x() {}", "main.vn:2:"),
        ("use \"lib\";\nfn x() {}", "fn x() {}", "lib.vn:1:4"),
    ] {
        let f = Fixture::new(&[("main.vn", main), ("lib.vn", lib)]);
        let error = f
            .project()
            .and_then(|p| p.compile(Mode::Exact))
            .unwrap_err();
        assert!(error.contains(expected), "expected {expected} in {error}");
    }
}

#[test]
fn assertion_failure_uses_original_line() {
    let f = Fixture::new(&[
        ("main.vn", "\n\nuse \"lib\";"),
        ("lib.vn", "\ntest \"bad\" {\n  assert(false);\n}"),
    ]);
    let result = f.cli(&["test", "main.vn"]);
    assert!(!result.status.success());
    let text = String::from_utf8(result.stdout).unwrap();
    assert_eq!(text.matches("lib.vn:3:").count(), 2, "{text}");
}

#[test]
fn alias_scope_is_per_importer_and_shared_edges_keep_exports() {
    let f = Fixture::new(&[
        (
            "main.vn",
            r#"use "left"; use "right"; use "a";
           test "independent aliases" { assert(left() + right() == 3); }"#,
        ),
        (
            "left.vn",
            r#"use "a" as tools; fn left():int { tools.n() }"#,
        ),
        (
            "right.vn",
            r#"use "b" as tools; fn right():int { tools.n() }"#,
        ),
        ("a.vn", "export fn n():int { 1 }"),
        ("b.vn", "export fn n():int { 2 }"),
    ]);
    let p = f.project().unwrap();
    let wasm = p.compile(Mode::Exact).unwrap();
    assert_eq!(
        wasmveneer::to_wat(&wasm)
            .unwrap()
            .matches("(export \"n\"")
            .count(),
        1
    );
    for r in wasmveneer::run_tests(p.source()).unwrap() {
        assert_eq!(r.failed, None);
    }
}

#[test]
fn diagnostics_after_rewrites_point_to_the_original_token() {
    let main = "/* 珊瑚 */ use \"lib\" as m; fn caller() : int { m.score() + }";
    let f = Fixture::new(&[
        ("main.vn", main),
        ("lib.vn", "fn score() : int { 5 } // final comment"),
    ]);
    let error = f.project().unwrap().compile(Mode::Optimize).unwrap_err();
    assert!(
        error.contains(&format!("main.vn:1:{}:", main.chars().count())),
        "{error}"
    );

    let f = Fixture::new(&[
        ("main.vn", "use \"lib\" as m;"),
        ("lib.vn", "fn score() : int { unknown }"),
    ]);
    let error = f.project().unwrap().compile(Mode::Exact).unwrap_err();
    assert!(error.contains("lib.vn:1:4: in fn score:"), "{error}");
}

#[test]
fn against_uses_the_earlier_source_map() {
    let f = Fixture::new(&[
        ("main.vn", "export fn value() : int { 1 }"),
        ("old.vn", "use \"broken\";"),
        ("broken.vn", "\nfn value() : int { unknown }"),
    ]);
    let result = f.cli(&["report", "main.vn", "--against", "old.vn"]);
    assert!(!result.status.success());
    let text = String::from_utf8(result.stderr).unwrap();
    assert!(text.contains("broken.vn:2:4:"), "{text}");
}
