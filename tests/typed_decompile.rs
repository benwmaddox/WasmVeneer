//! The typed decompile: types put back from the code's shape, each function checked to compile to the same code.

use wasmveneer::{
    Mode, compile_source, typed::decompile_typed, without_custom_sections, without_names,
};

/// The opening-hours example, optimized and with no names: what comes back typed, and that it compiles to the
/// same code as the module it came from.
#[test]
fn shop_without_names() {
    let src = include_str!("../examples/opening_hours.vn");
    let wasm = without_names(&compile_source(src, Mode::Optimize).unwrap()).unwrap();
    let typed = decompile_typed(&wasm).unwrap();
    for part in [
        // a text param, found from its reads alone, with characters for the bytes it compares
        "export fn is_open_at(int p0, text p1) : int {",
        "if p1.last(2) != ':' {",
        "l3 = l2 - '0';",
        // the entry check read back as a ranged param
        "export fn staff_needed(int(0 to 6) p0) : int {",
        // every result a comparison
        "export fn is_open(int p0, int p1) : bool {",
        // the week's table, as a record
        "record R4 { uint16 at0; uint16 at2; }",
        "R4[l4].at2",
        "// typed: 5 functions given types",
    ] {
        assert!(typed.contains(part), "expected {part:?} in:\n{typed}");
    }
    let back = compile_source(&typed, Mode::Exact).unwrap();
    assert_eq!(
        without_custom_sections(&back).unwrap(),
        without_custom_sections(&wasm).unwrap()
    );
}

/// A function whose types would change its code keeps its plain form, and the output says so.
#[test]
fn types_that_change_code_are_left_out() {
    // byte 3 is read with only n >= 1 known: as `p.byte(3)` the compiler would add a length test
    let wasm = compile_source(
        "export memory 1;\nexport fn f(int p, int n) : int { if n < 1 { return 0; } i32.load8_u(p + 3) }\n\
         export fn g() : int { 0 }\n",
        Mode::Optimize,
    )
    .unwrap();
    let typed = decompile_typed(&wasm).unwrap();
    assert!(
        typed.contains("export fn f(int p, int n) : int {"),
        "{typed}"
    );
    assert!(
        typed.contains("// typed: 0 functions given types; 1 left as decompiled, as typed they would not compile to the same code: f"),
        "{typed}"
    );
    // only 0s and 1s is not taken for a bool
    assert!(typed.contains("export fn g() : int {"), "{typed}");
}

/// A record's name steps aside for a name the module already has.
#[test]
fn record_names_do_not_clash() {
    let wasm = compile_source(
        "export memory 1;\nexport fn R4() : int { 7 }\n\
         export fn f(int i) : int { int p = i * 4; i32.load16_u[offset=2](p) }\n",
        Mode::Optimize,
    )
    .unwrap();
    let typed = decompile_typed(&wasm).unwrap();
    assert!(
        typed.contains("record R4_ { uint8 at0; uint8 at1; uint16 at2; }"),
        "{typed}"
    );
    assert!(typed.contains("R4_[p].at2"), "{typed}");
}
