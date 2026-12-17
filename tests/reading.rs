use wasmveneer::reading::{Options, Show, view};
use wasmveneer::{Mode, compile_source};

const GRAPH: &[u8] = br#"(module
    (type $t (func))
    (import "host" "log" (func $log))
    (table 1 funcref)
    (func $worker call $log call $log)
    (func $entry (export "main") call $worker i32.const 0 call_indirect (type $t))
    (func $tail return_call $worker))"#;

fn show(what: Show) -> String {
    view(
        GRAPH,
        &Options {
            show: what,
            ..Default::default()
        },
    )
    .unwrap()
}

#[test]
fn original_indices_include_imports_and_calls_include_tail_calls() {
    let listing = show(Show::Functions);
    assert_eq!(listing.lines().count(), 4);
    assert!(listing.lines().next().unwrap().contains("import"));
    assert_eq!(show(Show::Function("worker")), show(Show::Function("1")));
    assert!(show(Show::Function("0")).contains("import"));
    assert!(!show(Show::Function("1")).contains("entry"));
    assert_eq!(
        show(Show::Calls("1")),
        "1  worker\nDirect callers\n  2  entry\n  3  tail\nDirect callees\n  0  log\n"
    );
    assert!(show(Show::Calls("entry")).contains("Indirect call sites  1"));
    assert!(
        view(
            GRAPH,
            &Options {
                show: Show::Function("4"),
                ..Default::default()
            }
        )
        .is_err()
    );
}

#[test]
fn debug_names_win_and_wrapper_order_follows_the_actual_call() {
    let wat = br#"(module (func (export "draw") (param $saved i32) (param i32 i32) (result i32)
        local.get 1 local.get 2 i32.add))"#;
    let src = view(wat, &Options{wrapper:Some("export function draw(width, height, flags) { return wasm.draw(flags, height, width); }"),..Default::default()}).unwrap();
    assert!(src.contains("int saved, int height, int width"), "{src}");
    assert!(src.contains("height + width"));
    compile_source(&src, Mode::Exact).unwrap();
}

#[test]
fn anonymous_addresses_get_roles_and_keep_collisions_distinct() {
    let wat = br#"(module (memory 1)
        (func (export "copy") (param i32 i32) (param $src i32)
          local.get 0 local.get 1 i32.load i32.store))"#;
    let src = view(
        wat,
        &Options {
            readable: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(src.contains("int dst, int src_2, int src"), "{src}");
    assert!(src.contains("i32.store(dst, i32.load(src_2))"));
    compile_source(&src, Mode::Exact).unwrap();
}

#[test]
fn short_symbols_stay_unique_in_calls_and_exports() {
    let wat = br#"(module
        (func $one::core::step::h123456789abcdef0)
        (func $two::core::step::h123456789abcdef1 (export "tick")
            call $one::core::step::h123456789abcdef0))"#;
    let src = view(
        wat,
        &Options {
            readable: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        src.contains("fn core__step_2(") && src.contains("core__step();"),
        "{src}"
    );
    compile_source(&src, Mode::Exact).unwrap();
    assert!(
        wasmveneer::decompile_bytes(wat)
            .unwrap()
            .contains("123456789abcdef0")
    );
}
