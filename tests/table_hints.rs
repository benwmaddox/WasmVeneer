use wasmveneer::{Goal, report};

#[test]
fn http_date_keeps_the_scanned_tail_and_does_not_name_a_table_after_the_stride() {
    let r = report(include_str!("../examples/http_date/small.vn"), Goal::Size).unwrap();
    let tables = r.lines().find(|l| l.contains("data by table")).unwrap();
    assert!(
        tables.contains("RFC850 23")
            && tables.contains("FULL_NAMES 70")
            && !tables.contains("FULL_NAME_BYTES"),
        "{tables}"
    );
    let hint = r
        .lines()
        .find(|l| l.contains("FULL_NAMES: 7 rows"))
        .unwrap_or_else(|| panic!("{r}"));
    for part in ["stride 10", "+3", "stride 7", "21 data bytes"] {
        assert!(hint.contains(part), "{hint}");
    }
}

#[test]
fn packing_the_http_date_rows_preserves_the_example_and_reduces_size() {
    let src = include_str!("../examples/http_date/small.vn");
    let mut packed = src
        .replace("FULL_NAMES: 7 * 10", "FULL_NAMES: 7 * 7")
        .replace("FULL_NAME_BYTES = 10", "FULL_NAME_BYTES = 7")
        .replace("FULL_NAMES + 3 +", "FULL_NAMES +");
    for day in [
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
    ] {
        packed = packed.replace(&format!("\"{day},"), &format!("\"{},", &day[3..]));
    }
    let outcomes = wasmveneer::run_tests(&packed).unwrap();
    assert!(
        !outcomes.is_empty() && outcomes.iter().all(|t| t.failed.is_none()),
        "{outcomes:?}"
    );
    let size = |s| wasmveneer::compile_for(s, Goal::Size).unwrap().len();
    assert!(size(&packed) < size(src));
    assert!(
        !report(&packed, Goal::Size)
            .unwrap()
            .contains("FULL_NAMES: 7 rows")
    );
}

fn table(body: &str) -> String {
    report(&format!("memory 1; layout {{ T: 4 * 6; }} data mem[T] = \"  ab    cd    ef    gh  \"; export fn f(int i) : int {{ {body} }}"), Goal::Size).unwrap()
}

#[test]
fn combines_load_widths_and_offsets_across_rows() {
    let r = table("i32.load16_u(T + i * 6 + 2) + i32.load8_u[offset=4](T + i * 6)");
    assert!(r.contains("stride 3 could save 12 data bytes"), "{r}");
}

#[test]
fn skips_inconsistent_incomplete_or_untracked_reads() {
    for body in [
        "i32.load(T + i * 6 + 3)",
        "i32.load8_u(T + i * 6 + 2) + i32.load8_u(T + i * 3)",
        "i32.load8_u(T + i * 6 + 2) + i32.load8_u(T + i)",
        "i32.load8_u(T + i * 6 + 2) + i32.load8_u[offset=T](i)",
        "i32.load8_u(T + i * 6) + i32.load8_u(T + i * 6 + 5)",
        "i32.load8_u(T + i * 5 + 2)",
        "int p = T + i * 6 + 2; p = p - 1; i32.load8_u(p)",
        "int p = T + i * 6 + 2; i32.load8_u(p) + p",
        "i32.store8(T + i, 0); i32.load8_u(T + i * 6 + 2)",
    ] {
        let r = table(body);
        assert!(!r.contains("Packing to stride"), "{body}: {r}");
    }
}

#[test]
fn a_partially_initialized_region_is_not_a_packing_estimate() {
    let r = report(
        "memory 1; layout { T: 4 * 6; } data mem[T] = \"ab\"; \
         export fn f(int i) : int { i32.load8_u(T + i * 6 + 2) }",
        Goal::Size,
    )
    .unwrap();
    assert!(!r.contains("Packing to stride"), "{r}");
}
