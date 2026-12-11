//! The cleanups that never change what a module does (src/tidy.rs).

use wasmveneer::tidy::tidy;

fn run(wat: &str) -> (String, wasmveneer::tidy::Stats) {
    let wasm = wat::parse_str(wat).unwrap();
    let (out, stats) = tidy(&wasm).unwrap();
    wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all())
        .validate_all(&out)
        .unwrap();
    (wasmprinter::print_bytes(&out).unwrap(), stats)
}

#[test]
fn code_after_return_goes() {
    let (text, stats) = run(r#"(module (func (result i32)
        (block (br 0) (drop (i32.const 5)) (block (nop)))
        (return (i32.const 1))
        (drop (i32.const 2))
        (i32.const 3)))"#);
    assert_eq!(stats.dead, 8, "{text}");
    assert!(
        !text.contains("i32.const 5") && !text.contains("i32.const 2"),
        "{text}"
    );
}

#[test]
fn busy_locals_come_first() {
    // 200 quiet locals, then one used 50 times: numbered first, each use is one byte instead of two
    let mut body = String::new();
    for _ in 0..50 {
        body.push_str("(local.set 200 (i32.add (local.get 200) (i32.const 1)))");
    }
    let wat = format!(
        "(module (func (local {}) (local i32) {body}))",
        "i32 ".repeat(200)
    );
    let (text, stats) = run(&wat);
    assert_eq!(stats.renumbered, 1, "{text}");
    assert!(stats.renumber_bytes >= 100, "{stats:?}");
    assert!(text.contains("local.get 0"), "{text}");
}

#[test]
fn locals_keep_their_names() {
    let mut body = String::new();
    for _ in 0..3 {
        body.push_str("(local.set $b (local.get $b))");
    }
    let (text, _) = run(&format!(
        "(module (func (local $a i64) (local $b i32) (local $c i64) {body}))"
    ));
    // $b moves to 0 and the two i64 locals sit together after it
    assert!(
        text.contains("(local $b i32) (local $a i64) (local $c i64)"),
        "{text}"
    );
}

#[test]
fn zero_ends_of_data_go() {
    let (text, stats) = run(r#"(module (memory 1)
        (data (i32.const 100) "\00\00ab\00\00\00"))"#);
    assert_eq!(stats.zeros, 5);
    assert!(text.contains("(i32.const 102) \"ab\""), "{text}");
}

#[test]
fn zeros_over_an_earlier_segment_stay() {
    // the second segment's zeros overwrite the first one's "xyz", so they stay
    let (text, stats) = run(r#"(module (memory 1)
        (data (i32.const 10) "xyz")
        (data (i32.const 8) "q\00\00\00\00\00\00"))"#);
    assert_eq!(stats.zeros, 2, "{text}");
    assert!(
        text.contains("(i32.const 8) \"q\\00\\00\\00\\00\""),
        "{text}"
    );
}

#[test]
fn data_in_imported_or_too_small_memory_stays() {
    let (_, stats) = run(r#"(module (import "m" "m" (memory 1)) (data (i32.const 0) "a\00"))"#);
    assert_eq!(stats.zeros, 0);
    // would trap when made: trimming must not make it work
    let (_, stats) = run(r#"(module (memory 0) (data (i32.const 0) "\00"))"#);
    assert_eq!(stats.zeros, 0);
}

#[test]
fn unused_and_repeated_types_go() {
    let (text, stats) = run(r#"(module
        (type $unused (func (param f64)))
        (type $a (func (param i32)))
        (type $b (func (param i32)))
        (func (type $a))
        (func (type $b)))"#);
    assert_eq!((stats.types_dropped, stats.types_merged), (1, 1), "{text}");
    assert_eq!(text.matches("(type ").count(), 3, "{text}"); // one entry, two functions using it
}
