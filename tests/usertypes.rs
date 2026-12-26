//! Types defined in source (`type Lane { stored int; ... }`): checked while compiling, gone in the wasm.

use wasmveneer::{Mode, compile_source};

const TYPES: &str = "
type Lane {
  stored int;
  check(int v) : bool { v >= 0 && v <= 64 }
  op + = stored;
  op < = stored;
  const Lane MAX = 64;
}

type Fixed16 {
  stored int;
  from(double d) : int { (d * 65536.0) as int }
  op + = stored;
  op *(Fixed16 a, Fixed16 b) : Fixed16 { ((a as long * b as long) >> 16L) as int }
  fn floor(Fixed16 self) : int { self >> 16 }
}
";

fn build(body: &str) -> Result<Vec<u8>, String> {
    compile_source(
        &format!("{TYPES}\nexport memory 1;\n{body}"),
        Mode::Optimize,
    )
}

fn fails(body: &str, part: &str) {
    match build(body) {
        Ok(_) => panic!("expected an error with {part:?} for:\n{body}"),
        Err(e) => assert!(e.contains(part), "expected {part:?} in: {e}"),
    }
}

fn run_i32(wasm: &[u8], name: &str, arg: i32) -> Result<i32, String> {
    let engine = wasmi::Engine::default();
    let module = wasmi::Module::new(&engine, wasm).unwrap();
    let mut store = wasmi::Store::new(&engine, ());
    let inst = wasmi::Linker::<()>::new(&engine)
        .instantiate_and_start(&mut store, &module)
        .unwrap();
    let f = inst.get_typed_func::<i32, i32>(&store, name).unwrap();
    f.call(&mut store, arg).map_err(|e| e.to_string())
}

/// The typed program and the same program written with plain ints and helper functions compile to the same
/// bytes: the types cost nothing.
#[test]
fn same_bytes_as_plain() {
    let typed = format!(
        "{TYPES}
fn shift(Lane n, long v) : long {{ v << (n as long) }}
export fn f(int x) : long {{ Lane a = 12; Lane b = Lane.unchecked(x); shift(a + b, 1L) + shift(Lane.MAX, 0L) }}
export fn g(int raw) : int {{ Fixed16 h = 1.5; Fixed16 r = Fixed16.unchecked(raw); (h * r + 2.0).floor() }}
"
    );
    let plain = "
fn fmul(int a, int b) : int { ((a as long * b as long) >> 16L) as int }
fn floor(int self) : int { self >> 16 }
fn shift(int n, long v) : long { v << (n as long) }
export fn f(int x) : long { int a = 12; int b = x; shift(a + b, 1L) + shift(64, 0L) }
export fn g(int raw) : int { int h = 98304; int r = raw; floor(fmul(h, r) + 131072) }
";
    let strip = |w: Vec<u8>| wasmveneer::without_custom_sections(&w).unwrap();
    let a = strip(compile_source(&typed, Mode::Optimize).unwrap());
    let b = strip(compile_source(plain, Mode::Optimize).unwrap());
    assert_eq!(
        wasmveneer::to_wat(&a).unwrap(),
        wasmveneer::to_wat(&b).unwrap()
    );
}

#[test]
fn literals_are_checked_while_compiling() {
    fails(
        "export fn t() : int { Lane a = 70; 0 }",
        "70 is not a Lane: its check is false",
    );
    fails("const Lane L = 65;", "const L: the value is not a Lane");
    assert!(build("export fn t() : int { Lane a = 64; a as int }").is_ok());
}

#[test]
fn plain_numbers_need_check_or_unchecked() {
    fails(
        "export fn t(int x) : int { Lane a = x; 0 }",
        "write Lane.check(x), which traps when x is not one, or Lane.unchecked(x)",
    );
    fails(
        "export fn t(int x) : int { Lane a = 3; as_int(a) }\nfn as_int(int v) : int { v }",
        "write `a as int`",
    );
    fails(
        "export fn t(int x) : int { (x as Lane) as int }",
        "`as Lane` is not allowed",
    );
}

/// `Lane.check(x)` tests at run time and traps; `Lane.unchecked(x)` does not test.
#[test]
fn check_traps_at_run_time() {
    let wasm = build(
        "export fn t(int x) : int { Lane a = Lane.check(x); a as int }\n\
         export fn u(int x) : int { Lane a = Lane.unchecked(x); a as int }",
    )
    .unwrap();
    assert_eq!(run_i32(&wasm, "t", 40), Ok(40));
    assert!(run_i32(&wasm, "t", 65).is_err());
    assert_eq!(run_i32(&wasm, "u", 65), Ok(65));
}

/// Only the operators a type lists, and == and != between two of its values.
#[test]
fn strict_operators() {
    fails(
        "export fn t() : int { Lane a = 3; Lane b = 4; (a * b) as int }",
        "Lane has no `*` for a Lane and a Lane: add `op * = stored;`",
    );
    fails(
        "export fn t(int x) : int { Lane a = 3; (a + x) as int }",
        "Lane has no `+` for a Lane and a plain number",
    );
    assert!(build("export fn t() : bool { Lane a = 3; a == Lane.MAX }").is_ok());
    assert!(build("export fn t() : bool { Lane a = 3; a < 5 }").is_ok());
}

#[test]
fn methods_and_from() {
    let wasm = build("export fn t(int x) : int { Fixed16 q = 2.5; Fixed16 r = 1.25; (q * r).floor() + q.floor() }")
        .unwrap();
    assert_eq!(run_i32(&wasm, "t", 0), Ok(3 + 2));
    fails(
        "export fn t() : int { Lane a = 3; a.floor() }",
        "Lane has no method floor",
    );
    fails("export fn t(int x) : int { x.floor() }", "has no methods");
}

/// A record field of a type reads as one, and a store must be given one.
#[test]
fn record_fields() {
    let src = "type Lane { stored uint8; check(int v) : bool { v >= 0 && v <= 64 } }\n\
               record Slot { int at; Lane lane; }\n\
               export memory 1;\n\
               export fn t(int p) : int { Slot[p].lane = 9; Lane l = Slot[p].lane; l as int }\n";
    let wasm = compile_source(src, Mode::Optimize).unwrap();
    assert_eq!(run_i32(&wasm, "t", 100), Ok(9));
    let bad = src.replace("Slot[p].lane = 9;", "Slot[p].lane = 99;");
    let e = compile_source(&bad, Mode::Optimize).unwrap_err();
    assert!(e.contains("99 is not a Lane"), "{e}");
    let bad = src.replace("Slot[p].lane = 9;", "Slot[p].lane = p;");
    assert!(compile_source(&bad, Mode::Optimize).is_err());
}

/// Exact builds put the members in place too: no member is left as a function.
#[test]
fn members_never_stay_functions() {
    let wasm = compile_source(
        &format!("{TYPES}\nexport fn t(int x) : int {{ Fixed16 q = Fixed16.unchecked(x); (q * q).floor() }}"),
        Mode::Exact,
    )
    .unwrap();
    let wat = wasmveneer::to_wat(&wasm).unwrap();
    assert_eq!(wat.matches("\n  (func ").count(), 1, "{wat}");
}

/// Code run while compiling follows the same rules.
#[test]
fn build_blocks_are_checked() {
    fails(
        "fn put(Lane l) { i32.store(0, l as int); }\nbuild { put(70); }",
        "in a build block: 70 is not a Lane",
    );
    assert!(build("fn put(Lane l) { i32.store(0, l as int); }\nbuild { put(7); }").is_ok());
}

const STD: &str = r#"
use "std/types";
type Lane = Range(0, 64) { op + = stored; }
type Month = Enum(uint8, "Jan Feb Mar Apr May Jun Jul Aug Sep Oct Nov Dec", first: 1);
type Flags = Bits(uint8, "ready:1 lane:6");
type Fixed16 = Fixed(16);
type Offset = Distinct(int);
record Entry { Month month; Flags flags; }
export memory 1;
"#;

fn std_build(body: &str) -> Result<Vec<u8>, String> {
    compile_source(&format!("{STD}\n{body}"), Mode::Optimize)
}

fn std_fails(body: &str, part: &str) {
    match std_build(body) {
        Ok(_) => panic!("expected an error with {part:?} for:\n{body}"),
        Err(e) => assert!(e.contains(part), "expected {part:?} in: {e}"),
    }
}

/// The library's types, used together; the answer is worked out by hand in the comment.
#[test]
fn std_types_work() {
    let wasm = std_build(
        "export fn f(int x) : int {
           Lane b = Lane.check(x) + 12;                 // 15
           Month m = Month.Mar;                         // 3
           Flags fl = Flags.NONE.set_lane(5).set_ready(1);
           Fixed16 h = 1.5;
           Offset p = Offset.unchecked(100);
           Offset q = p + 8;
           Entry[q as int].month = Month.Dec;
           Entry[q as int].flags = fl;
           (b as int) + (m as int) * 100 + Entry[q as int].flags.lane() * 1000   // 5
             + (h * Fixed16.of(4)).floor() * 10000                              // 6
             + (q - p) * 100000 + Month.count * 1000000                         // 8, 12
         }",
    )
    .unwrap();
    assert_eq!(
        run_i32(&wasm, "f", 3),
        Ok(15 + 300 + 5000 + 60000 + 800000 + 12000000)
    );
}

#[test]
fn std_types_check() {
    std_fails(
        "export fn t() : int { Month m = 13; 0 }",
        "13 is not a Month",
    );
    std_fails("export fn t() : int { Month m = 0; 0 }", "0 is not a Month");
    std_fails("export fn t() : int { Lane a = 65; 0 }", "65 is not a Lane");
    std_fails(
        "export fn t() : int { Flags f = 128; 0 }",
        "128 is not a Flags",
    );
    std_fails(
        "export fn t() : int { Offset p = Offset.unchecked(4); (p * 2) as int }",
        "Offset has no `*` for an Offset and a plain number",
    );
    std_fails(
        "export fn t() : int { Month m = Month.Feb; (m + 1) as int }",
        "Month has no `+`",
    );
}

#[test]
fn template_errors() {
    let e = compile_source("use \"std/types\";\ntype T = Range(1);", Mode::Optimize).unwrap_err();
    assert!(e.contains("Range needs a value for hi"), "{e}");
    let e = compile_source("use \"std/nope\";", Mode::Optimize).unwrap_err();
    assert!(e.contains("no library std/nope"), "{e}");
    let e =
        compile_source("use \"std/types\";\ntype T = Enum(int, 3);", Mode::Optimize).unwrap_err();
    assert!(e.contains("Enum's names is a text"), "{e}");
    // `use` twice brings the library in once
    assert!(
        compile_source(
            "use \"std/types\";\nuse \"std/types\";\ntype L = Range(0, 3);",
            Mode::Optimize
        )
        .is_ok()
    );
}

/// A type with parameters can be written in a program too, with `for` over words.
#[test]
fn own_template() {
    let src = r#"
type Codes(text names, int step) {
  stored int;
  check(int v) : bool { v >= 0 && v < words(names).count * step && v % step == 0 }
  for w in words(names) { const Self w.name = w.index * step; fn is_w.name(Self self) : bool { self == Self.w.name } }
}
type Op = Codes("add sub mul", 4);
export fn t(int x) : int { Op o = Op.mul; (o as int) + (o.is_mul() as int) * 100 + (Op.check(x).is_sub() as int) * 1000 }
"#;
    let wasm = compile_source(src, Mode::Optimize).unwrap();
    assert_eq!(run_i32(&wasm, "t", 4), Ok(8 + 100 + 1000));
    assert!(run_i32(&wasm, "t", 5).is_err());
}

/// A month written as its name, "Mar" or "March": the type's own `from(text s)` works it out while compiling.
const MONTH: &str = r#"
export memory 1;

// A month, 1 to 12. Written as its name: "Mar" or "March".
type Month {
  stored uint8;
  check(int v) : bool { v >= 1 && v <= 12 }
  from(text s) : int {
    // the first three letters pick the month; any more must be the rest of its full name
    int three = i32.load(s) & 0xFFFFFF;
    if s.len < 3 { three = 0; }
    int m = 0;
    long rest = 0L;
    if three == "Jan" { m = 1; rest = "uary" as long; }
    if three == "Feb" { m = 2; rest = "ruary"; }
    if three == "Mar" { m = 3; rest = "ch" as long; }
    if three == "Apr" { m = 4; rest = "il" as long; }
    if three == "May" { m = 5; rest = 0L; }
    if three == "Jun" { m = 6; rest = "e" as long; }
    if three == "Jul" { m = 7; rest = "y" as long; }
    if three == "Aug" { m = 8; rest = "ust" as long; }
    if three == "Sep" { m = 9; rest = "tember"; }
    if three == "Oct" { m = 10; rest = "ober" as long; }
    if three == "Nov" { m = 11; rest = "ember" as long; }
    if three == "Dec" { m = 12; rest = "ember" as long; }
    int more = s.len - 3;
    if more > 0 {
      long written = i64.load(s + 3) & ((1L << (more as long * 8L)) - 1L);
      if more > 6 || written != rest { m = 0; }
    }
    m
  }
}

"#;

fn month_build(body: &str) -> Result<Vec<u8>, String> {
    compile_source(&format!("{MONTH}\n{body}"), Mode::Optimize)
}

#[test]
fn from_text() {
    let wasm = month_build(
        r#"export fn t(int x) : int { Month a = "Mar"; Month b = "September"; Month c = "May"; (a as int) * 10000 + (b as int) * 100 + (c as int) }"#,
    )
    .unwrap();
    assert_eq!(run_i32(&wasm, "t", 0), Ok(30905));
    // nothing of the from is left: the function is three constants and the sum
    let wat = wasmveneer::to_wat(&wasm).unwrap();
    assert_eq!(wat.matches("\n  (func ").count(), 1, "{wat}");
    assert!(!wat.contains("i64.load"), "{wat}");
    for bad in ["\"Marc\"", "\"march\"", "\"Sept\"", "\"Ma\""] {
        let e = month_build(&format!("export fn t() : int {{ Month m = {bad}; 0 }}")).unwrap_err();
        assert!(e.contains(&format!("{bad} is not a Month")), "{e}");
    }
    // a function's param and a build block take names too
    assert!(
        month_build(
            r#"fn put(Month m) { i32.store8(0, m as int); }
build { put("Dec"); put("June"); }"#
        )
        .is_ok()
    );
}

#[test]
fn strings_without_from_text() {
    let e = build(r#"export fn t() : int { Lane a = "x"; 0 }"#).unwrap_err();
    assert!(
        e.contains(r#""x" cannot be written as a Lane: give Lane a `from(text s) : int { ... }`"#),
        "{e}"
    );
    // anywhere else a string is a number, as before
    let wasm = build(r#"export fn t(int x) : int { "ab" }"#).unwrap();
    assert_eq!(run_i32(&wasm, "t", 0), Ok(0x6261));
    let e = compile_source(
        "type T { stored int; from(text s) : int { s.len } }\nexport fn t() : int { T a = \"x\"; 0 }",
        Mode::Optimize,
    )
    .unwrap_err();
    assert!(e.contains("declare a memory"), "{e}");
}

/// The text methods: is, starts, ends (each also _any_case) and byte.
#[test]
fn text_methods() {
    let src = r#"export memory 1;

// A month, 1 to 12, written as its name: "Mar" or "March", in any case.
type Month {
  stored uint8;
  check(int v) : bool { v >= 1 && v <= 12 }
  from(text s) : int {
    if s.is_any_case("Jan") || s.is_any_case("January") { return 1; }
    if s.is_any_case("Feb") || s.is_any_case("February") { return 2; }
    if s.is_any_case("Mar") || s.is_any_case("March") { return 3; }
    if s.is_any_case("Apr") || s.is_any_case("April") { return 4; }
    if s.is_any_case("May") { return 5; }
    if s.is_any_case("Jun") || s.is_any_case("June") { return 6; }
    if s.is_any_case("Jul") || s.is_any_case("July") { return 7; }
    if s.is_any_case("Aug") || s.is_any_case("August") { return 8; }
    if s.is_any_case("Sep") || s.is_any_case("September") { return 9; }
    if s.is_any_case("Oct") || s.is_any_case("October") { return 10; }
    if s.is_any_case("Nov") || s.is_any_case("November") { return 11; }
    if s.is_any_case("Dec") || s.is_any_case("December") { return 12; }
    0
  }
}

type Ext {
  stored int;
  check(int v) : bool { v > 0 }
  from(text s) : int {
    if s.ends(".png") { return 1; }
    if s.starts("img_") && s.byte(4) == "7" { return 2; }
    if s.starts("Sept") { return 3; }
    0
  }
}

export fn t(int unused) : int {
  Month a = "march";
  Month b = "SEPTEMBER";
  Month c = "May";
  Ext x = "cat.png";
  Ext y = "img_7";
  Ext z = "September";
  (a as int) * 10000 + (b as int) * 100 + (c as int) + (x as int) * 1000000 + (y as int) * 10000000 + (z as int) * 100000000
}
"#;
    let wasm = compile_source(src, Mode::Optimize).unwrap();
    assert_eq!(run_i32(&wasm, "t", 0), Ok(321030905));
    let wat = wasmveneer::to_wat(&wasm).unwrap();
    assert!(!wat.contains("i64.load"), "{wat}");
    for (from, bad) in [
        ("Month c = \"May\"", "\"Marc\""),
        ("Month c = \"May\"", "\"Septembe\""),
        ("Month c = \"May\"", "\"\""),
        ("Month c = \"May\"", "\"[an\""),
        ("Ext x = \"cat.png\"", "\"png\""),
        ("Ext x = \"cat.png\"", "\"img_8\""),
    ] {
        let to = format!("{} = {bad}", from.split(" = ").next().unwrap());
        let e = compile_source(&src.replace(from, &to), Mode::Optimize).unwrap_err();
        assert!(e.contains(&format!("{bad} is not a")), "{e}");
    }
    let e = compile_source(
        &src.replace("s.ends(\".png\")", "s.has(\".png\")"),
        Mode::Optimize,
    )
    .unwrap_err();
    assert!(e.contains("text has no method has"), "{e}");
}

const PROOFS: &str = r#"
use "std/types";
type Lane = Range(0, 64);
type Day = Range(0, 6, uint8);
type NotThirteen { stored int; check(int v) : bool { v >= 0 && v != 13 } }
record Slot { int at; uint8 b; }
export memory 1;
"#;

fn proof(body: &str) -> Result<Vec<u8>, String> {
    compile_source(
        &format!("{PROOFS}\nexport fn t(int x) : int {{ {body} }}"),
        Mode::Optimize,
    )
}

/// A plain number is taken as a value of a type, with no test when it runs, when every value it can have passes
/// the type's check.
#[test]
fn plain_numbers_proved() {
    for body in [
        "Lane l = x & 63; l as int",
        "Lane l = i32.shr_u(x, 26); l as int",
        "Lane l = i32.rem_u(x, 65); l as int",
        "Lane l = (x & 31) + (x & 31); l as int",
        "int k = x & 7; Lane l = k * 8; l as int",
        "Day d = i32.load8_u(x) % 7; d as int",
        "if x >= 0 && x <= 64 { Lane l = x; return l as int; } 0",
        "if x < 0 || x > 64 { return 0; } Lane l = x; l as int",
        "if i32.lt_u(x, 65) { Lane l = x; return l as int; } 0",
        "if x == 5 { Lane l = x; return l as int; } 0",
        "Lane l = if x > 0 { 3 } else { 4 }; l as int",
        "int s = 0; int i = 0; while i < 64 { Lane l = i; s = s + (l as int); i = i + 1; } s",
        "int i = 64; while i > 0 { i = i - 1; Lane l = i; } i",
        "int i = 0; while i < 64 { Lane l = i; i = i + (x & 3) + 1; } i",
        // a check that is not only comparisons: tried on each of the 8 values while compiling
        "NotThirteen n = x & 7; n as int",
    ] {
        let wasm = proof(body).unwrap_or_else(|e| panic!("{body}: {e}"));
        assert!(
            !wasmveneer::to_wat(&wasm).unwrap().contains("unreachable"),
            "{body}: a test was left"
        );
    }
    let wasm = proof(
        "int s = 0; int i = 0; while i < 64 { Lane l = i; s = s + (l as int); i = i + 1; } s",
    )
    .unwrap();
    assert_eq!(run_i32(&wasm, "t", 0), Ok(63 * 64 / 2));
}

#[test]
fn plain_numbers_not_proved() {
    for (body, part) in [
        (
            "Lane l = x & 127; l as int",
            "`x & 127` can be any number from 0 to 127, and a Lane is from 0 to 64",
        ),
        ("Lane l = x % 65; l as int", "from -64 to 64"),
        (
            "if x > 64 { return 0; } Lane l = x; l as int",
            "from -2147483648 to 64",
        ),
        (
            "if x <= 64 { x = x + 1; Lane l = x; return l as int; } 0",
            "to 65",
        ),
        (
            "Day d = Slot[x].b; d as int",
            "from 0 to 255, and a Day is from 0 to 6",
        ),
        (
            "int i = 0; while i <= 64 { i = i + 1; Lane l = i; } 0",
            "from 1 to 65",
        ),
        (
            "int i = 0; while i < 64 { Lane l = i; i = i + x; } 0",
            "from -2147483648 to 63",
        ),
        (
            "int i = 0; while i < 64 { i = i + 1; i = i + 1; Lane l = i; } 0",
            "from 2 to 65",
        ),
        (
            "NotThirteen n = x & 15; n as int",
            "not all of those are NotThirteens",
        ),
        (
            "Lane l = x * x; l as int",
            "what values it has is not known here",
        ),
        // the branch that goes on changes what the condition read, so the condition says nothing after it
        (
            "if x < 0 || x > 64 { return 0; } else { x = x + 100; } Lane l = x; l as int",
            "can be any number",
        ),
        (
            "if x >= 0 && x <= 64 { x = x + 100; } else { return 0; } Lane l = x; l as int",
            "can be any number",
        ),
    ] {
        let e = proof(body).unwrap_err();
        assert!(e.contains(part), "{body}: expected {part:?} in: {e}");
        assert!(
            e.contains("write Lane.check(x)") || e.contains("check(x)"),
            "{e}"
        );
    }
}

/// A check that can return early gives no range: here 100 passes Odd's check, so an Odd is not 0 to 64.
#[test]
fn check_with_return_gives_no_range() {
    let src = format!(
        "{PROOFS}\ntype Odd {{ stored int; check(int v) : bool {{ if v == 100 {{ return true; }} v >= 0 && v <= 64 }} }}\n\
         export fn t(int x) : int {{ Odd a = 100; Lane b = a as int; b as int }}"
    );
    let e = compile_source(&src, Mode::Optimize).unwrap_err();
    assert!(e.contains("where a Lane is expected"), "{e}");
}

// ---------------------------------------------------------------------------
// Ranges in signatures: `fn f(int(0 to 6) day) : int(-1 to 1440)`

fn ranged(src: &str) -> Result<Vec<u8>, String> {
    compile_source(&format!("export memory 1;\n{src}"), Mode::Optimize)
}

fn ranged_fails(src: &str, part: &str) {
    match ranged(src) {
        Ok(_) => panic!("expected an error with {part:?} for:\n{src}"),
        Err(e) => assert!(e.contains(part), "expected {part:?} in: {e}"),
    }
}

/// The body is held to its result's range; callers learn it, and are held to the params' ranges. Values stay
/// plain numbers, and the wasm is the same as with no ranges written.
#[test]
fn ranges_in_signatures() {
    let typed = "fn clamp(int x) : int(0 to 100) { if x < 0 { return 0; } if x > 100 { br 'fn 100; } x }\n\
                 fn pick(int(0 to 6) d) : int { d * 4 }\n\
                 export fn f(int x) : int { int c = clamp(x); pick(c / 15) + pick(c % 7) }";
    let wasm = ranged(typed).unwrap();
    assert_eq!(run_i32(&wasm, "f", 50), Ok(3 * 4 + 1 * 4));
    assert_eq!(run_i32(&wasm, "f", -5), Ok(0));
    assert_eq!(run_i32(&wasm, "f", 1000), Ok(6 * 4 + 2 * 4));
    let plain = typed
        .replace("int(0 to 100)", "int")
        .replace("int(0 to 6)", "int");
    assert_eq!(wasm, ranged(&plain).unwrap());
}

#[test]
fn ranges_in_signatures_check() {
    // the body
    ranged_fails(
        "fn f(int x) : int(0 to 100) { x }",
        "`x` can be any number from -2147483648 to 2147483647, and only 0 to 100 can be given here",
    );
    ranged_fails(
        "fn f(int x) : int(0 to 100) { if x < 0 { return -1; } 0 }",
        "-1 is outside 0 to 100",
    );
    ranged_fails(
        "fn f(int x) : int(0 to 100) { br 'fn 101; }",
        "101 is outside 0 to 100",
    );
    ranged_fails(
        "fn f(int x) : int(0 to 100) { br_if 'fn x if x > 3; 0 }",
        "`br_if 'fn v if c` leaves it with v unchecked",
    );
    ranged_fails(
        "fn g() : int { 5 }\nfn f() : int(0 to 9) { return_call[g](); }",
        "a tail call leaves it with what the callee gives",
    );
    // callers, and assignments to a param
    ranged_fails(
        "fn pick(int(0 to 6) d) : int { d }\nexport fn f(int x) : int { pick((x & 255) / 36) }",
        "`(x & 255) / 36` can be any number from 0 to 7, and only 0 to 6 can be given here",
    );
    ranged_fails(
        "fn f(int(0 to 6) d) : int { d = d + 1; d }",
        "`d + 1` can be any number from 1 to 7",
    );
    // what a caller learns: 0 to 3 twice is 0 to 6
    assert!(ranged("fn f() : int(0 to 3) { 2 }\nfn pick(int(0 to 6) d) : int { d }\nexport fn g() : int { pick(f() + f()) }").is_ok());
    ranged_fails(
        "import \"env\" \"h\" fn h() : int(0 to 3);",
        "an import's params and result have no range",
    );
    // where a range can be written
    ranged_fails("fn f() : int(5 to 1) { 5 }", "int(5 to 1) has no values");
    ranged_fails(
        "fn f() : int(0 to 4294967296) { 5 }",
        "goes past what an int holds",
    );
    ranged_fails(
        "fn f() : int { int(0 to 3) x = 1; x }",
        "can be written only on a function's params and result",
    );
    ranged_fails(
        "fn f() : (int(0 to 3), int) { (1, 2) }",
        "only when it gives one value",
    );
}

/// A caller the compiler cannot see (the host, a call_indirect) is not held to a param's type or range, so the
/// function tests the param when it starts, and traps on a wrong one.
#[test]
fn exported_params_are_guarded() {
    let wasm = ranged("export fn pick(int(0 to 6) d) : int { int e = d * 2; e }").unwrap();
    assert_eq!(run_i32(&wasm, "pick", 6), Ok(12));
    assert!(run_i32(&wasm, "pick", 7).is_err());
    assert!(run_i32(&wasm, "pick", -1).is_err());
    let wasm = compile_source(
        &format!("{TYPES}\nexport memory 1;\nexport fn t(Lane l) : int {{ l as int }}"),
        Mode::Optimize,
    )
    .unwrap();
    assert_eq!(run_i32(&wasm, "t", 64), Ok(64));
    assert!(run_i32(&wasm, "t", 65).is_err());
    // a function only this module calls is not tested: its callers were
    let inner =
        ranged("fn pick(int(0 to 6) d) : int { d }\nexport fn f(int x) : int { pick(x & 3) }")
            .unwrap();
    let plain =
        ranged("fn pick(int d) : int { d }\nexport fn f(int x) : int { pick(x & 3) }").unwrap();
    assert_eq!(inner, plain);
    // one in a table is
    let wasm = ranged("table t : funcref[1];\nfn pick(int(0 to 6) d) : int { d }\nelem e = [pick];\nexport fn f(int x) : int { pick(x & 3) }").unwrap();
    assert!(wasm.len() > plain.len());
}

// ---------------------------------------------------------------------------
// Text params: `fn f(text s)`, two numbers (address, length), with s.len and its methods

fn text_run(wasm: &[u8], name: &str, at: u32, bytes: &[u8]) -> Result<i32, String> {
    let engine = wasmi::Engine::default();
    let module = wasmi::Module::new(&engine, wasm).unwrap();
    let mut store = wasmi::Store::new(&engine, ());
    let mut linker = wasmi::Linker::<()>::new(&engine);
    linker
        .func_wrap("env", "seen", |_: i32, len: i32| len)
        .unwrap();
    let inst = linker.instantiate_and_start(&mut store, &module).unwrap();
    let mem = inst.get_memory(&store, "memory").unwrap();
    mem.write(&mut store, at as usize, bytes).unwrap();
    let f = inst
        .get_typed_func::<(i32, i32), i32>(&store, name)
        .unwrap();
    f.call(&mut store, (at as i32, bytes.len() as i32))
        .map_err(|e| e.to_string())
}

const TEXTS: &str = r#"
export memory 1;
import "env" "seen" fn seen(text t) : int;
export fn month(text s) : int {
  if s.is_any_case("March") { return 3; }
  if s.starts("Ma") { return 5; }
  if s.ends(".png") { return 7; }
  0
}
export fn bytes(text s) : int { s.byte(0) + s.byte(5) * 1000 + s.byte(-1) * 100000 + s.last(0) * 1000000 }
export fn pass(text s) : int { seen(s) + inner(s) * 100 }
fn inner(text s) : int { s.len * 2 }
export fn part(text s) : int { inner(text(s + 1, s.len - 1)) }
"#;

#[test]
fn text_params() {
    let wasm = compile_source(TEXTS, Mode::Optimize).unwrap();
    // at the very end of memory: the compares load exactly their bytes, so nothing reads past the page
    let end = 65536;
    assert_eq!(text_run(&wasm, "month", end - 5, b"march"), Ok(3));
    assert_eq!(text_run(&wasm, "month", end - 3, b"Mad"), Ok(5));
    assert_eq!(text_run(&wasm, "month", end - 5, b"x.png"), Ok(7));
    assert_eq!(text_run(&wasm, "month", end - 1, b"M"), Ok(0));
    assert_eq!(text_run(&wasm, "month", end, b""), Ok(0));
    // a byte outside the text is 0, at either end
    assert_eq!(text_run(&wasm, "bytes", 100, b"ab"), Ok(97 + 98 * 1000000));
    assert_eq!(
        text_run(&wasm, "bytes", end - 6, b"abcdef"),
        Ok(97 + 102 * 1000 + 102 * 1000000)
    );
    // passed on: to an import (two i32s), to another function, and made with text(address, length)
    assert_eq!(text_run(&wasm, "pass", 10, b"hello"), Ok(5 + 1000));
    assert_eq!(text_run(&wasm, "part", 10, b"hello"), Ok(8));
}

/// A byte read proved inside the text is one load; one that is not keeps its test.
#[test]
fn text_bytes_proved() {
    let proved = "export memory 1;\nexport fn f(text s) : int { if s.len < 3 { return 0; } s.byte(2) + s.last(2) }";
    let unproved = "export memory 1;\nexport fn f(text s) : int { if s.len < 2 { return 0; } s.byte(2) + s.last(2) }";
    let wat =
        |src: &str| wasmveneer::to_wat(&compile_source(src, Mode::Optimize).unwrap()).unwrap();
    assert!(!wat(proved).contains("lt_u"), "{}", wat(proved));
    assert_eq!(
        wat(unproved).matches("lt_u").count(),
        2,
        "{}",
        wat(unproved)
    );
}

#[test]
fn text_param_errors() {
    let e = compile_source(
        "export memory 1;\nfn f(text s) : int { s.len }\nexport fn g(int x) : int { f(x) }",
        Mode::Optimize,
    )
    .unwrap_err();
    assert!(
        e.contains("f takes a text there: give a text param, or text(address, length)"),
        "{e}"
    );
    let e = compile_source(
        "export memory 1;\nexport fn f(text s) : int { s.width }",
        Mode::Optimize,
    )
    .unwrap_err();
    assert!(e.contains("text has no field width"), "{e}");
}

/// `'0'` is 48: one ASCII byte, or an escape. Labels, which also start with `'`, still read as labels.
#[test]
fn character_literals() {
    let wasm = compile_source(
        "export fn f(int x) : int { block 'b : int { if x == 1 { br 'b 'x'; } 'a' + '0' * 1000 + '\\n' * 1000000 + '\\x41' * 0 } }",
        Mode::Optimize,
    )
    .unwrap();
    assert_eq!(run_i32(&wasm, "f", 1), Ok(120));
    assert_eq!(run_i32(&wasm, "f", 0), Ok(97 + 48 * 1000 + 10 * 1000000));
}

const MATCH_TYPES: &str = "use \"std/types\";\ntype Weekday = Enum(uint8, \"Mon Tue Wed Thu Fri Sat Sun\");\n\
    type T { stored int; check(stored v) : bool { v >= 0 && v < 3 } const T A = 0; const T B = 0; const T C = 2; }\n";

/// `match` on a type's named values: complete with no `else` (the last arm untested), or with one; and the
/// arms that leave a value out, name one twice, or are not its names.
#[test]
fn match_on_names() {
    let src = format!(
        "{MATCH_TYPES}export fn f(int x) : int {{ if x < 0 || x > 6 {{ return -1; }} Weekday d = x;\n\
         match d {{ Sat, Sun => 0; Fri => 360; Mon, Tue, Wed, Thu => 480; }} }}\n\
         export fn g(int x) : int {{ int r = 0; Weekday d = Weekday.check(x);\n\
         match d {{ Sat, Sun => {{ r = 1; }} else => {{ r = 2; }} }} r }}\n"
    );
    for mode in [Mode::Exact, Mode::Optimize] {
        let wasm = compile_source(&src, mode).unwrap();
        let got: Vec<i32> = (-1..8).map(|x| run_i32(&wasm, "f", x).unwrap()).collect();
        assert_eq!(got, [-1, 480, 480, 480, 480, 360, 0, 0, -1]);
        assert_eq!(run_i32(&wasm, "g", 6), Ok(1));
        assert_eq!(run_i32(&wasm, "g", 2), Ok(2));
    }
    let fails = |body: &str, part: &str| {
        let e = compile_source(&format!("{MATCH_TYPES}{body}"), Mode::Optimize).unwrap_err();
        assert!(e.contains(part), "expected {part:?} in: {e}");
    };
    let w = "export fn f(int x) : int { Weekday d = Weekday.check(x); match d { ";
    fails(
        &format!("{w}Sat, Sun => 0; Mon, Tue, Thu, Fri => 480; }} }}"),
        "match on Weekday leaves out Wed: add it, or an `else` arm",
    );
    fails(
        &format!("{w}Sat, Sun => 0; else => 1; Mon => 2; }} }}"),
        "`else` is the last arm of a match",
    );
    fails(
        &format!("{w}Sat, Sun => 0; Sat => 1; else => 2; }} }}"),
        "match on Weekday: Sat is in two arms",
    );
    fails(
        &format!("{w}Saturday => 0; else => 1; }} }}"),
        "Saturday is not one of Weekday's names, which are Fri, Mon, Sat, Sun, Thu, Tue, Wed",
    );
    fails(
        "export fn f(int x) : int { match x { Sat => 0; else => 1; } }",
        "match takes a value of a type defined with `type`",
    );
    // T's A and B are both 0: three names, but 1 has none, which only shows once their values are known
    fails(
        "export fn f(int x) : int { T d = T.check(x); match d { A, B => 0; C => 1; } }",
        "match on T: two of its names have the same value, or one is outside 0 to 2",
    );
}

/// An unproved value's error says which test would prove it; the report lists what was proved, what was
/// left a test, and the checks added where exported functions start.
#[test]
fn guard_hints_and_proof_report() {
    let e = compile_source(
        "use \"std/types\";\ntype Weekday = Enum(uint8, \"Mon Tue Wed Thu Fri Sat Sun\");\n\
         export fn f(int x) : int { if x < 0 { return 0; } Weekday d = x; 0 }",
        Mode::Optimize,
    )
    .unwrap_err();
    assert!(
        e.ends_with("or prove it with `if x > 6 { return ...; }` above it"),
        "{e}"
    );
    let e = compile_source("export fn f(int x) : int(0 to 9) { x }", Mode::Optimize).unwrap_err();
    assert!(
        e.contains("test it first, with `if x < 0 || x > 9 { return ...; }` above it"),
        "{e}"
    );
    let shop = include_str!("../examples/opening_hours.vn");
    let report = wasmveneer::report_with(
        shop.as_bytes(),
        true,
        wasmveneer::Goal::Balanced,
        &Default::default(),
    )
    .unwrap();
    let proofs = &report[report.find("proofs:").expect("a proofs section")..];
    for part in [
        "fn read_clock: s.last(2): proved inside the text, one load",
        "fn is_open: `day` as a Weekday: proved, it is from 0 to 6 here; no test",
        // (one place: a loop's body checked twice, to settle its counters, says what it found once)
        "fn minutes_per_week: `day` as a Weekday: proved, it is from 0 to 6 here; no test\n",
        "fn staff_needed: match on Weekday `day`: names every Weekday, so the last arm needs no test",
        "fn staff_needed: checks day (Weekday) when it starts",
    ] {
        assert!(proofs.contains(part), "expected {part:?} in:\n{proofs}");
    }
    // a literal proves itself, so it gets no line
    assert!(!proofs.contains("`-1`"), "{proofs}");
}

/// `match` is a word only before a value and `{`: a function named match is still called as one.
#[test]
fn match_still_a_name() {
    let wasm = compile_source(
        "fn match(int x) : int { x * 2 }\nexport fn f(int x) : int { match(x) + match (1) }\n",
        Mode::Exact,
    )
    .unwrap();
    assert_eq!(run_i32(&wasm, "f", 5), Ok(12));
}

/// An if that gives a value knows, in each branch, how its condition came out: `a > 9 || a < 0` false leaves
/// a 0 to 9 in the else. A whole-number const counts as its value.
#[test]
fn if_values_learn_their_condition() {
    let ok = build(
        "const int NONE = -1;
fn pair(int a, int b) : int(-1 to 99) { if a > 9 || a < 0 || b > 9 || b < 0 { NONE } else { a * 10 + b } }
export fn f(int x) : int { pair(x, 3) }",
    )
    .unwrap();
    assert_eq!(run_i32(&ok, "f", 7), Ok(73));
    assert_eq!(run_i32(&ok, "f", 12), Ok(-1));
    // the then branch learns the condition held
    build("fn g(int a) : int(0 to 9) { if a >= 0 && a <= 9 { a } else { 0 } }\nexport fn f(int x) : int { g(x) }")
        .unwrap();
    // still checked: one guard short
    fails(
        "fn pair(int a) : int(-1 to 99) { if a > 9 { -1 } else { a * 10 } }\nexport fn f(int x) : int { pair(x) }",
        "int(-1 to 99)",
    );
    // a branch's statements are followed: doubled, b can reach 18
    fails(
        "fn g(int a) : int(0 to 9) { int b = a; if b >= 0 && b <= 9 { b = b * 2; b } else { 0 } }
export fn f(int x) : int { g(x) }",
        "from 0 to 18",
    );
    // a const worked out from numbers and other consts has its value too
    fails(
        "const int BIG = 5 * 9;\nfn g() : int(0 to 9) { BIG }\nexport fn f(int x) : int { g() }",
        "`BIG` is 45, outside 0 to 9",
    );
    build(
        "const int NINE = 3 * 3;\nfn g() : int(0 to 9) { NINE }\nexport fn f(int x) : int { g() }",
    )
    .unwrap();
    // wrapping on the way changes nothing when the result fits: + - * & | ^ agree on the low 32 bits
    let wraps = build(
        "const int WRAPS = 0x7FFFFFFF + 3 - 0x7FFFFFFF;\nfn g() : int(0 to 9) { WRAPS }\nexport fn f(int x) : int { g() }",
    )
    .unwrap();
    assert_eq!(run_i32(&wraps, "f", 0), Ok(3));
}

/// The report lists tests in the source that what is known decides (a whole test, or one part of an `&&`),
/// says why, and marks a kept test that sits in a loop. Tests the compiler adds itself are not listed.
#[test]
fn report_tests_that_cannot_fail() {
    let src = "export memory 1;
fn g(int(0 to 6) d) : int {
  if d > 9 { return 1; }
  if d >= 0 && d < 3 { 2 } else { 3 }
}
fn count(text s) : int {
  int n = 0;
  int i = 0;
  while i < 10 {
    if s.byte(i) == ' ' { n = n + 1; }
    i = i + 1;
  }
  n
}
export fn f(int(0 to 6) x, int p, int len) : int {
  if x < 3 || len < 0 { return 0; }
  g(x) + count(text(p, len))
}";
    let report = wasmveneer::report(src, wasmveneer::Goal::Balanced).unwrap();
    let section = &report[report
        .find("tests that cannot fail")
        .expect("a section for them")..];
    for part in [
        "fn g: `d > 9` is always false here (d is from 0 to 6): the test and what it guards can go",
        "fn g: in `d >= 0 && d < 3`, `d >= 0` is always true here (d is from 0 to 6), so that part can go",
    ] {
        assert!(section.contains(part), "{part:?} missing from:\n{section}");
    }
    // `x < 3` can go either way; f's own entry check on x is the compiler's, not listed
    assert!(!section.contains("fn f:"), "{section}");
    assert!(
        report.contains(
            "fn count: s.byte(i): not proved inside the text, so a length test is kept; \
             inside `while i < 10`, frequency depends on control flow"
        ),
        "{report}"
    );
}

/// The report says when a layout region is larger than every read and write of it can reach, and says nothing
/// for a region some read or write reaches by an address whose bytes are not known.
#[test]
fn report_regions_larger_than_reached() {
    let src = "export memory 1;
layout {
  TABLE: 64 * 4;
  SCRATCH: 64;
}
fn get(int(0 to 9) i) : int { i32.load(TABLE + i * 4) }
fn scratch(int p) : int { i32.load8_u(p) }
export fn f(int x, int k) : int {
  if x < 0 || x > 9 { return 0; }
  int at = SCRATCH + 1;
  get(x) + scratch(at + k)
}";
    let report = wasmveneer::report(src, wasmveneer::Goal::Balanced).unwrap();
    assert!(
        report.contains(
            "TABLE is 256 bytes, but every read and write of it reaches only bytes 0 to 39 (the furthest: \
             `i32.load(TABLE + i * 4)` in fn get), so the last 216 bytes are never used"
        ),
        "{report}"
    );
    // SCRATCH is reached through p, whose value is not known: no line, though one read is at SCRATCH + 1
    assert!(!report.contains("SCRATCH is"), "{report}");
}

/// The report says when a record field of a type with a range is kept in more bytes than the range needs.
#[test]
fn report_fields_wider_than_their_range() {
    let src = "use \"std/types\";
type MonthNumber = Range(1, 12);
type Day = Range(0, 6, uint8);
record Month { int name; MonthNumber month; Day first; }
export memory 1;
export fn f(int p) : int { Month[p].month as int + Month[p].first as int }";
    let report = wasmveneer::report(src, wasmveneer::Goal::Balanced).unwrap();
    assert!(
        report.contains(
            "record Month: field month is a MonthNumber (1 to 12) kept in 4 bytes, where uint8 would hold it in 1: \
             Month would be 6 bytes instead of 9"
        ),
        "{report}"
    );
    // already as narrow as it can be
    assert!(!report.contains("field first"), "{report}");
}

/// The report gives the most passes a counting loop makes, from what is known before it; and none for a loop
/// whose counter may not move on every pass.
#[test]
fn report_loop_passes() {
    let src = "export memory 1;
export fn f(int(0 to 6) d, int x) : int {
  int n = 0;
  int i = 2;
  while i <= d { n = n + i; i = i + 2; }
  int j = 0;
  while j < 5 { if x > 3 { continue; } j = j + 1; }
  int k = 0;
  while k < 5 { if x > 3 { k = k + 1; } }
  int z = 0;
  while z < 0 { z = z + 1; }
  n
}";
    let report = wasmveneer::report(src, wasmveneer::Goal::Balanced).unwrap();
    for part in [
        "fn f: `while i <= d` makes at most 3 passes each time it starts (i starts at 2, adds 2, and d is at most 6)",
        "fn f: `while z < 0` never runs (z starts at 0)",
    ] {
        assert!(report.contains(part), "{part:?} missing from:\n{report}");
    }
    // a continue can skip the step, and a step inside an if may not run
    assert!(!report.contains("`while j < 5`"), "{report}");
    assert!(!report.contains("`while k < 5`"), "{report}");
}

#[test]
fn module_globals_keep_their_type_and_lower_to_wasm_storage() {
    let src = format!(
        "{TYPES}
global mut Lane lane = Lane.MAX;
global Fixed16 half = 0.5;
export global Lane limit = 64;
export fn f(int raw):int {{
    Lane old = lane;
    lane = Lane.check(raw);
    (old as int) + (lane as int) + (half as int)
}}"
    );
    for mode in [Mode::Exact, Mode::Optimize] {
        let wasm = compile_source(&src, mode).unwrap();
        assert_eq!(run_i32(&wasm, "f", 2), Ok(64 + 2 + 32768));
        assert!(run_i32(&wasm, "f", 65).is_err());
    }
}

#[test]
fn globals_reject_invalid_initializers_writes_and_host_mutation() {
    fails("global mut Lane bad = 65;", "Lane");
    fails("global mut Lane n = 0; fn bad() { n = 90; }", "Lane");
    fails(
        "global mut Lane n = 0; fn bad(Fixed16 x) { n = x; }",
        "Lane",
    );
    fails("global Lane n = 0; fn bad():Fixed16 { n }", "Fixed16");
    fails("export global mut Lane n = 0;", "plain wasm type");
    fails(
        r#"global mut Lane n = 0; export "alias" global n;"#,
        "plain wasm type",
    );
    fails(
        r#"export "alias" global n; global mut Lane n = 0;"#,
        "plain wasm type",
    );
    fails(r#"import "env" "n" global Lane n;"#, "plain wasm type");
}

#[test]
fn enum_globals_survive_calls_and_keep_nominal_identity() {
    let wasm = std_build(
        "global mut Month current = Month.Jan;
         fn advance() { current = Month.Mar; }
         export fn f(int ignored):int {
             Month before = current;
             advance();
             (before as int) * 100 + (current as int)
         }",
    )
    .unwrap();
    assert_eq!(run_i32(&wasm, "f", 0), Ok(103));
    std_fails(
        "global mut Month current = Month.Jan; fn bad(Lane n) { current = n; }",
        "Month",
    );
    std_fails("global Month current = Flags.NONE;", "Month");
}
