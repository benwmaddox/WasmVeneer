use serde_json::Value;
use wasmveneer::{
    Extras, Goal,
    reports::{Options, generate},
};

fn findings(src: &str) -> Vec<Value> {
    let (s, _) = generate(
        (src.as_bytes(), true),
        None,
        Goal::Balanced,
        &Extras::default(),
        &Options {
            json: true,
            verbose: true,
            ..Default::default()
        },
    )
    .unwrap();
    serde_json::from_str::<Value>(&s).unwrap()["findings"]
        .as_array()
        .unwrap()
        .clone()
}

const COPY: &str = "
export memory 1;
export fn tick() : int {
  int i;
  int v;
  i = 0;
  loop 'again {
    if i < 512 {
      v = i32.load((i << 2) + 4096);
      if i32.ge_u(i, 512) {
        unreachable;
      } else {
        i32.store((i << 2) + 108, v);
        i = i + 1;
        br 'again;
      }
      unreachable;
    };
  }
  v
}";

#[test]
fn counted_word_copy_with_bounds_guard_and_live_temporary() {
    let hints = findings(COPY);
    let hint = hints.iter().find(|h| h["kind"] == "bulk_copy").unwrap();
    assert_eq!(hint["metrics"]["copy_bytes"], 2048);
    assert_eq!(hint["metrics"]["bytes_per_pass"], 4);
    assert!(hint["warning"].as_str().unwrap().contains("non-overlap"));
    assert!(
        hint["warning"]
            .as_str()
            .unwrap()
            .contains("final local values")
    );
    let nonzero = findings(&COPY.replace("i = 0;", "i = 10;"));
    assert!(nonzero.iter().all(|h| h["metrics"]["copy_bytes"].is_null()));
}

#[test]
fn wide_loads_require_matching_address_strides_and_value_flow() {
    for src in [
        COPY.replace("<< 2", "<< 3"),
        COPY.replace("<< 2", "<< 1"),
        COPY.replace("108, v", "108, v + 1"),
        COPY.replace("108, v", "108, i"),
        COPY.replace("i32.store(", "i32.store16("),
        COPY.replace("ge_u(i, 512)", "ge_u(i, 123)"),
        COPY.replace("i = i + 1;", "i = i + 2;"),
        COPY.replace("i = i + 1;", "i32.store8(24, 0); i = i + 1;"),
    ] {
        assert!(
            !findings(&src).iter().any(|h| h["kind"] == "bulk_copy"),
            "{src}"
        );
    }
}

#[test]
fn fixed_copy_supports_element_and_byte_indices() {
    for (width, load, store) in [
        (2, "i32.load16_u", "i32.store16"),
        (4, "f32.load", "f32.store"),
        (8, "i64.load", "i64.store"),
    ] {
        for (step, stride) in [(1, width), (width, 1)] {
            let src = format!(
                "export memory 1; export fn f(int dst,int src) {{ int i = 0; while i < {} {{ {store}(dst + i * {stride}, {load}(src + i * {stride})); i = i + {step}; }} }}",
                step * 32
            );
            let hints = findings(&src);
            assert!(
                hints
                    .iter()
                    .any(|h| h["kind"] == "bulk_copy" && h["metrics"]["copy_bytes"] == 32 * width),
                "{src} {hints:?}"
            );
        }
    }
}

fn scan(address: &str, step: usize) -> Vec<Value> {
    findings(&format!(
        "export memory 1; export fn f(int i,int end,int base):int {{ while i < end && {address} != 10 {{ i = i + {step}; }} i }}"
    ))
}

#[test]
fn vector_scan_requires_unit_stride_and_sentinel_requires_direct_access() {
    for (address, step) in [
        ("i32.load8_u((i << 2) + 28448)", 1),
        ("i32.load8_u(i * 4)", 1),
        ("i32.load8_u(i + i)", 1),
        ("i32.load8_u(i)", 2),
        ("i32.load(i)", 1),
    ] {
        for h in scan(address, step) {
            assert!(
                h["kind"] != "byte_scan" && h["kind"] != "sentinel",
                "{address}: {h}"
            );
        }
    }
    for address in ["i32.load8_u(base + i)", "i32.load8_u[offset=5](i)"] {
        let hints = scan(address, 1);
        assert!(hints.iter().any(|h| h["kind"] == "byte_scan"));
        assert!(hints.iter().all(|h| h["kind"] != "sentinel"));
    }
    let hints = scan("i32.load8_u(i)", 1);
    assert!(hints.iter().any(|h| h["kind"] == "byte_scan"));
    assert!(hints.iter().any(|h| h["kind"] == "sentinel"));
}

#[test]
fn copy_with_temporary_keeps_the_proven_element_count() {
    let src = "export memory 1; export fn f() { int i = 0; int tmp; while i < 12 {
        tmp = i32.load(i * 4); i32.store(1000 + i * 4, tmp); i = i + 1;
    } }";
    let hints = findings(src);
    assert!(
        hints
            .iter()
            .any(|h| h["kind"] == "bulk_copy" && h["metrics"]["copy_bytes"] == 48),
        "{hints:?}"
    );
}
