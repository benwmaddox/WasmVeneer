//! `const` values, strings used as numbers, and `build` blocks: all worked out while compiling.

use wasmveneer::{Mode, compile_source};

fn same(a: &str, b: &str) {
    for mode in [Mode::Exact, Mode::Optimize] {
        let x = compile_source(a, mode).unwrap();
        let y = compile_source(b, mode).unwrap();
        assert_eq!(
            wasmveneer::without_names(&x).unwrap(),
            wasmveneer::without_names(&y).unwrap()
        );
    }
}

fn fails(src: &str, part: &str) {
    let e = compile_source(src, Mode::Exact).unwrap_err();
    assert!(e.contains(part), "{e}");
}

/// A const is its value wherever it is used: in code, in immediates and in data addresses.
#[test]
fn const_is_its_value() {
    same(
        "export memory 1;\nconst int AT = 16;\nconst long M = 0xF0L | 1L;\n\
         data mem[AT] = \"x\";\n\
         export fn f(int p) : long { (i32.load8_u[offset=AT](p) as long) & M }\n",
        "export memory 1;\ndata mem[16] = \"x\";\n\
         export fn f(int p) : long { (i32.load8_u[offset=16](p) as long) & 241L }\n",
    );
}

/// A const can call functions; the call runs while compiling.
#[test]
fn const_runs_functions() {
    same(
        "fn sq(int x) : int { x * x }\nconst int N = sq(12) + 1;\nexport fn f() : int { N }\n",
        "fn sq(int x) : int { x * x }\nexport fn f() : int { 145 }\n",
    );
}

/// Up to four bytes are an int, five to eight a long, the first byte lowest (memory order).
#[test]
fn strings_as_numbers() {
    same(
        "export fn a() : int { \"Jan\" }\nexport fn b() : long { \"Sunday\" }\n",
        "export fn a() : int { 0x6E614A }\nexport fn b() : long { 0x7961646E7553L }\n",
    );
    fails("export fn a() : long { \"Wednesday\" }", "1 to 8 bytes");
}

/// What a build block writes to memory becomes data.
#[test]
fn build_makes_data() {
    same(
        "export memory 1;\nbuild { int i = 0; while i < 4 { i32.store8[offset=8](i, i + 1); i = i + 1; } }\n",
        "export memory 1;\ndata mem[8] = \"\\01\\02\\03\\04\";\n",
    );
}

/// A build sees the data above it.
#[test]
fn build_sees_data_above() {
    same(
        "export memory 1;\ndata mem[0] = \"\\05\";\n\
         build { i32.store8(1, i32.load8_u(0) * 2); }\n",
        "export memory 1;\ndata mem[0] = \"\\05\";\ndata mem[1] = \"\\0a\";\n",
    );
}

#[test]
fn const_errors() {
    fails("const long X = 5;\n", "declared long");
    fails("const int X = 1;\nconst int X = 2;\n", "twice");
    fails(
        "export fn f() : int { X }\nconst int X = 1;\n",
        "used above",
    );
    fails(
        "const int X = 1;\nexport fn f() : int { X = 2; X }\n",
        "cannot be assigned",
    );
    fails(
        "const int x = 1;\nexport fn f(int x) : int { x }\n",
        "names something else",
    );
    fails("export const int X = 1;\n", "never exported");
    fails(
        "fn spin() : int { while true { } 0 }\nconst int X = spin();\n",
        "steps",
    );
    fails(
        "fn bad() : int { unreachable; }\nconst int X = bad();\n",
        "failed while compiling",
    );
    fails(
        "import \"env\" \"f\" fn f() : int;\nconst int X = f();\n",
        "needs the import",
    );
}

#[test]
fn build_errors() {
    fails("build { }\n", "a memory must be declared above");
    fails("export memory 1;\nbuild { memory.grow(1); }\n", "grow");
}

/// The optimizer joins data segments that sit close together and do not overlap.
#[test]
fn close_data_joins() {
    let split = "export memory 1;\ndata mem[4] = \"ab\";\ndata mem[0] = \"xy\";\n";
    let whole = "export memory 1;\ndata mem[0] = \"xy\\00\\00ab\";\n";
    let a = compile_source(split, Mode::Optimize).unwrap();
    let b = compile_source(whole, Mode::Optimize).unwrap();
    assert_eq!(
        wasmveneer::without_names(&a).unwrap(),
        wasmveneer::without_names(&b).unwrap()
    );
    // Overlapping segments keep their order, and an imported memory may already hold bytes in the
    // gaps, so both stay apart.
    for kept in [
        "export memory 1;\ndata mem[0] = \"xy\";\ndata mem[1] = \"z\";\n",
        "import \"env\" \"m\" memory mem 1;\ndata mem[4] = \"ab\";\ndata mem[0] = \"xy\";\n",
    ] {
        let o = compile_source(kept, Mode::Optimize).unwrap();
        let e = compile_source(kept, Mode::Exact).unwrap();
        assert_eq!(
            wasmveneer::without_names(&o).unwrap(),
            wasmveneer::without_names(&e).unwrap()
        );
    }
}
