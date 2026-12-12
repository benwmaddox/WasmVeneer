use wasmveneer::{Mode, compile_source, parser, to_wat};

const RECORDS: &str = r#"
use "std/types";
type Month = Range(1, 12);
type Code = Range(0, 255);
type Delta = Range(-128, 127);
type Index = Range(0, 65535);
type Signed = Range(-32768, 32767);
type Wide = Range(-1, 65535);
record R {
  auto Month month;
  auto Code code;
  auto Delta delta;
  auto Index index;
  auto Signed signed;
  auto Wide wide;
  Month original;
}
export memory 1;
export fn roundtrip() : int {
  R[0].month = 12;
  R[0].code = 255;
  R[0].delta = -128;
  R[0].index = 65535;
  R[0].signed = -32768;
  R[0].wide = 65535;
  R[0].original = 11;
  (R[0].month as int) + (R[0].code as int) + (R[0].delta as int) +
  (R[0].index as int) + (R[0].signed as int) + (R[0].wide as int) + (R[0].original as int)
}
export fn size() : int { R.size }
"#;

#[test]
fn inferred_widths_and_offsets_agree_with_the_generated_wasm() {
    let records = parser::records(RECORDS).unwrap();
    let fields = &records[0].fields;
    assert_eq!(
        fields.iter().map(|f| f.1).collect::<Vec<_>>(),
        [1, 1, 1, 2, 2, 4, 4]
    );
    assert_eq!(fields[0].2, Some("Month"));
    assert_eq!(fields[6].2, Some("Month"));
    for mode in [Mode::Exact, Mode::Optimize] {
        let wasm = compile_source(RECORDS, mode).unwrap();
        let wat = to_wat(&wasm).unwrap();
        for op in [
            "i32.load8_u offset=1",
            "i32.load8_s offset=2",
            "i32.load16_u offset=3",
            "i32.load16_s offset=5",
            "i32.load offset=7",
            "i32.load offset=11",
        ] {
            assert!(wat.contains(op), "missing {op} in {wat}");
        }
        let engine = wasmi::Engine::default();
        let module = wasmi::Module::new(&engine, &wasm[..]).unwrap();
        let mut store = wasmi::Store::new(&engine, ());
        let instance = wasmi::Linker::new(&engine)
            .instantiate_and_start(&mut store, &module)
            .unwrap();
        let mut run = |name| {
            instance
                .get_typed_func::<(), i32>(&store, name)
                .unwrap()
                .call(&mut store, ())
                .unwrap()
        };
        assert_eq!(run("size"), 15);
        assert_eq!(
            run("roundtrip"),
            12 + 255 - 128 + 65535 - 32768 + 65535 + 11
        );
    }
}

#[test]
fn report_counts_only_fields_that_are_still_wide() {
    let report = wasmveneer::report(RECORDS, wasmveneer::Goal::Size).unwrap();
    assert!(report.contains("field original is a Month"), "{report}");
    assert!(
        report.contains("R would be 12 bytes instead of 15"),
        "{report}"
    );
}

#[test]
fn additional_constraints_preserve_proved_bounds() {
    let src = "type Even { stored int; check(int v) : bool { v >= -8 && v < 8 && v % 2 == 0 } }
               record R { auto Even n; }
               export memory 1;
               export fn put() { R[0].n = -2; }";
    assert_eq!(parser::records(src).unwrap()[0].fields[0].1, 1);
    compile_source(src, Mode::Optimize).unwrap();
    let err = compile_source(&src.replace("= -2;", "= -3;"), Mode::Optimize).unwrap_err();
    assert!(err.contains("not an Even"), "{err}");
}

#[test]
fn auto_does_not_bypass_the_source_type() {
    let src = RECORDS.replace("R[0].month = 12;", "R[0].month = 13;");
    let error = compile_source(&src, Mode::Optimize).unwrap_err();
    assert!(error.contains("13 is not a Month"), "{error}");
    let src = RECORDS.replace("R[0].month = 12;", "R[0].month = R[0].code;");
    let error = compile_source(&src, Mode::Optimize).unwrap_err();
    assert!(error.contains("Code") && error.contains("Month"), "{error}");
}

#[test]
fn auto_is_contextual_and_only_changes_marked_fields() {
    let src = r#"use "std/types";
type auto = Range(0, 1);
record Example { auto a; auto auto b; int auto; }
export fn f(int auto) : int { Example.size + auto }"#;
    let records = parser::records(src).unwrap();
    assert_eq!(
        records[0].fields.iter().map(|f| f.1).collect::<Vec<_>>(),
        [4, 1, 4]
    );
    compile_source(src, Mode::Exact).unwrap();
}

#[test]
fn auto_requires_a_known_range_on_an_int_type() {
    for (decl, field) in [
        ("", "int"),
        ("", "Unknown"),
        ("type T { stored int; }", "T"),
        ("type T { stored int; check() : bool { true } }", "T"),
        (
            "type T { stored int; check(int v) : bool { v % 2 == 0 } }",
            "T",
        ),
        (
            "type T { stored long; check(long v) : bool { v == 1L } }",
            "T",
        ),
        (
            "type T { stored int; check(int v) : bool { v < 0 && v > 0 } }",
            "T",
        ),
    ] {
        let src = format!("{decl} record R {{ auto {field} n; }}");
        let err = compile_source(&src, Mode::Optimize).unwrap_err();
        assert!(err.contains(&format!("auto {field}")), "{err}");
    }
}
