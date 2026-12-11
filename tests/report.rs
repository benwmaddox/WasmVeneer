//! `wasmveneer report`: the optimizer's notes on what it left undone, and the loop report's counts and hints.
//! Each test pins one reason or hint to the code that should (or should not) produce it.

fn report(src: &str) -> String {
    wasmveneer::report(src, wasmveneer::Goal::Balanced).unwrap()
}

fn has(text: &str, part: &str) {
    assert!(text.contains(part), "expected {part:?} in:\n{text}");
}

fn lacks(text: &str, part: &str) {
    assert!(!text.contains(part), "did not expect {part:?} in:\n{text}");
}

// ---------------------------------------------------------------------------
// Why calls stay calls

/// A function too big to copy, called from two places, stays a call, and the note gives its size and callers.
#[test]
fn big_function_called_twice() {
    let r = report(
        "fn big(int x) : int {\n  int a = x * 3 + 1;\n  int b = a * a + x;\n  int c = b - a + x * 7;\n  c * c + a + b\n}\n\
         export fn f(int x) : int { big(x) + big(x + 1) }\n",
    );
    has(&r, "big stays a call, from f (2 calls)");
    has(&r, "kept to avoid copying");
    has(&r, "into 2 places");
}

/// A function that calls itself is never inlined.
#[test]
fn recursive_function() {
    let r = report(
        "fn down(int n) : int { if n > 0 { down(n - 1) } else { 0 } }\n\
         export fn f(int n) : int { down(n) }\n",
    );
    has(&r, "down stays a call");
    has(&r, "it calls itself");
}

/// Stack values (`let`) keep a function from being inlined.
#[test]
fn stack_values() {
    let r = report(
        "fn g(int x) : int {\n  let a = x + 1;\n  a * 2\n}\nexport fn f(int x) : int { g(x) }\n",
    );
    has(&r, "g stays a call");
    has(&r, "keeps values on the stack");
}

/// A callee that uses a global stays a call where the caller has a local of the same name.
#[test]
fn global_name_clash() {
    let r = report(
        "global mut int count = 0;\n\
         fn bump() { count = count + 1; }\n\
         export fn f() : int {\n  int count = 5;\n  bump();\n  count\n}\n",
    );
    has(&r, "bump stays a call, from f");
    has(
        &r,
        "uses the global `count`, and `f` has a local of that name",
    );
}

/// When every call is inlined, the helper is listed as removed and no call is reported.
#[test]
fn small_helper_inlined() {
    let r = report(
        "fn twice(int x) : int { x * 2 }\nexport fn f(int x) : int { twice(x) + twice(x) }\n",
    );
    lacks(&r, "stays a call");
    has(
        &r,
        "removed (inlined everywhere, or never called from anything exported): twice",
    );
}

// ---------------------------------------------------------------------------
// Data segments

#[test]
fn data_joined() {
    let r = report(
        "export memory 1;\ndata mem[0] = \"ab\";\ndata mem[4] = \"cd\";\nexport fn f() : int { 0 }\n",
    );
    has(&r, "2 data segments joined into 1");
}

#[test]
fn data_not_joined_in_imported_memory() {
    let r = report(
        "import \"env\" \"m\" memory mem 1;\ndata mem[4] = \"ab\";\ndata mem[0] = \"xy\";\nexport fn f() : int { 0 }\n",
    );
    has(&r, "the memory is imported or shared");
}

// ---------------------------------------------------------------------------
// Loops

/// A vector constant in a loop gets a hint; the same constant outside the loop does not.
#[test]
fn vector_constant_in_loop() {
    let r = report(
        "export memory 1;\n\
         export fn f(int n) {\n  int i = 0;\n  while i < n {\n    v128.store(i, i8x16.add(v128.load(i), i8x16.splat(1)));\n    i = i + 16;\n  }\n}\n",
    );
    has(
        &r,
        "hint: `i8x16.splat(1)` is a vector constant made on every pass",
    );
    let r = report(
        "export memory 1;\n\
         export fn f(int n) {\n  int i = 0;\n  v128 one = i8x16.splat(1);\n  while i < n {\n    v128.store(i, i8x16.add(v128.load(i), one));\n    i = i + 16;\n  }\n}\n",
    );
    lacks(&r, "vector constant");
}

/// A divide by a run-time value gets a hint; a divide by a constant does not.
#[test]
fn divides() {
    let r = report(
        "export fn f(int n, int d) : int {\n  int s = 0;\n  int i = 0;\n  while i < n {\n    s = s + i / d + i / 10;\n    i = i + 1;\n  }\n  s\n}\n",
    );
    has(
        &r,
        "hint: `i / d` divides by a value known only at run time",
    );
    lacks(&r, "`i / 10`");
}

/// Following a chain through memory: each pass's load needs the last pass's load, so passes cannot overlap.
/// A counter that only adds does not wait.
#[test]
fn carried_values() {
    let r = report(
        "export memory 1;\n\
         export fn f(int p, int n) : int {\n  int i = 0;\n  while i < n {\n    p = i32.load(p);\n    i = i + 1;\n  }\n  p\n}\n",
    );
    has(
        &r,
        "hint: `p` is carried to the next pass, and its new value can wait on a load",
    );
    has(&r, "carried to the next pass, no wait: i");
}

/// A value each pass sets before reading is not carried, even when it is later changed from itself.
#[test]
fn set_before_read_is_not_carried() {
    let r = report(
        "export memory 1;\n\
         export fn f(int n) : int {\n  int i = 0;\n  int s = 0;\n  while i < n {\n    int x = i32.load(i);\n    x = x * 2;\n    s = s + x;\n    i = i + 4;\n  }\n  s\n}\n",
    );
    has(&r, "carried to the next pass, no wait: i, s");
    lacks(&r, "`x` is carried");
}

/// A load whose address does not come from the carried value is no wait for it, even inside the same pass.
#[test]
fn load_from_counter_is_no_wait_for_sum() {
    let r = report(
        "export memory 1;\n\
         export fn f(int n) : int {\n  int i = 0;\n  int s = 0;\n  while i < n {\n    s = s + i32.load(i);\n    i = i + 4;\n  }\n  s\n}\n",
    );
    lacks(&r, "hint: `s`");
}

/// Calls left inside a loop are listed for it, and loops inside loops are reported on their own.
#[test]
fn calls_and_nesting() {
    let r = report(
        "fn down(int n) : int { if n > 0 { down(n - 1) } else { 0 } }\n\
         export fn f(int n) : int {\n  int s = 0;\n  int i = 0;\n  while i < n {\n    int j = 0;\n    while j < i { s = s + down(j); j = j + 1; }\n    i = i + 1;\n  }\n  s\n}\n",
    );
    has(&r, "loop 1: while i < n");
    has(&r, "loop 2: while j < i");
    has(&r, "calls: down");
}

#[test]
fn no_loops() {
    has(&report("export fn f(int x) : int { x + 1 }\n"), "no loops");
}

// ---------------------------------------------------------------------------
// Costs by part, byte scans, work before the `if` that needs it

/// A loop body with a big `if`/`else` gets each arm's cost, since a pass runs only one of them.
#[test]
fn costs_by_part() {
    let r = report(
        "export memory 1;\nexport fn f(int n) : int {\n  int s = 0;\n  int i = 0;\n  while i < n {\n    \
         if i & 1 == 0 {\n      s = s + i32.load(i * 4) * 3 + i32.load(i * 8) * 5 + i32.load(i * 12) * 7 + i32.load(i) * 9;\n    \
         } else {\n      s = s - 1;\n    }\n    i = i + 1;\n  }\n  s\n}\n",
    );
    has(&r, "by part (a pass runs only one arm of each `if`):");
    has(&r, "every pass:");
    has(&r, "if i & 1 == 0: ");
    has(&r, "else: ");
}

/// A small loop gets no breakdown.
#[test]
fn no_parts_for_small_arms() {
    let r = report(
        "export fn f(int n) : int {\n  int s = 0;\n  while s < n {\n    if s > 3 { s = s + 2; }\n    s = s + 1;\n  }\n  s\n}\n",
    );
    lacks(&r, "by part");
}

#[test]
fn byte_at_a_time_scan() {
    let r = report(
        "export memory 1;\nexport fn f(int p) : int {\n  while i32.load8_u(p) != 10 { p = p + 1; }\n  p\n}\n",
    );
    has(&r, "hint: `p` moves on one byte per pass");
}

/// A step of 4 over 32-bit loads is not a byte scan.
#[test]
fn word_steps_are_no_byte_scan() {
    let r = report(
        "export memory 1;\nexport fn f(int p) : int {\n  while i32.load(p) != 10 { p = p + 4; }\n  p\n}\n",
    );
    lacks(&r, "moves on one byte");
}

const BEFORE_IF: &str = "export memory 1;\nexport fn f(int n) : int {\n  int s = 0;\n  int i = 0;\n  while i < n {\n    \
     int x = i32.load(i * 4) * 3 + 1;\n    MIDDLE\n    if i32.load(i) > 5 {\n      s = s + x;\n    }\n    AFTER\n    i = i + 1;\n  }\n  s\n}\n";

fn before_if(middle: &str, after: &str) -> String {
    report(&BEFORE_IF.replace("MIDDLE", middle).replace("AFTER", after))
}

#[test]
fn work_needed_only_in_arm() {
    let r = before_if("", "");
    has(&r, "hint: `x` (");
    has(
        &r,
        "is worked out before `if i32.load(i) > 5` but used only inside it",
    );
}

/// Not when the value is read after the `if` too, or a store between could change what it loads.
#[test]
fn work_needed_elsewhere_stays() {
    lacks(&before_if("", "s = s + x;"), "worked out before");
    lacks(&before_if("i32.store(i * 4, 9);", ""), "worked out before");
}

/// Reading a name after the `if` is fine when that code sets it first: the value from before is not seen.
#[test]
fn fresh_value_after_the_if() {
    has(
        &before_if("", "x = 2;\n    s = s + x;"),
        "worked out before",
    );
}

/// Data is named by the consts that address it; a const used only as a number is no table.
#[test]
fn data_by_table() {
    let r = wasmveneer::report(
        "export memory 1;\nconst int SQUARES = 64;\nconst int CUBES = 128;\nconst int NONE = 70;\n\
         build {\n  int i = 0;\n  while i < 16 {\n    i32.store8[offset=SQUARES](i, i * i);\n    \
         i32.store(CUBES + i * 4, i * i * i);\n    i = i + 1;\n  }\n}\n\
         export fn f(int i) : int { i32.load8_u[offset=SQUARES](i) + i32.load(CUBES + i * 4) + NONE }\n",
        wasmveneer::Goal::Size,
    )
    .unwrap();
    has(
        &r,
        "data by table (named by the const at its start; bytes): CUBES ",
    );
    has(&r, "SQUARES 15");
    lacks(&r, "below every named table");
    lacks(&r, "NONE");
}

// ---------------------------------------------------------------------------
// Suggestions: changes with a trade-off are shown, not made

#[test]
fn number_written_often() {
    let src = "export memory 1;\nconst int MASK = 0xFFFFFF;\nexport fn f(int p) : int {\n  \
               (i32.load(p) & MASK) + (i32.load(p + 4) & MASK) + (i32.load(p + 8) & MASK) + (i32.load(p + 12) & MASK) \
               + (i32.load(p + 16) & MASK) + (i32.load(p + 20) & MASK)\n}\n";
    let r = wasmveneer::report(src, wasmveneer::Goal::Size).unwrap();
    // measured in a trial build: smaller raw, but gzip already shrinks the repeats, so it is not suggested
    has(
        &r,
        "1 number(s) written many times were measured as immutable globals",
    );
    lacks(&r, "global int MASK");
    // only suggested: the module still has the literals
    let wasm = wasmveneer::compile_for(src, wasmveneer::Goal::Size).unwrap();
    assert!(
        !wasmveneer::decompile_bytes(&wasm)
            .unwrap()
            .contains("global ")
    );
}

#[test]
fn exports_that_return_numbers() {
    let src =
        "export memory 1;\nexport fn input_ptr() : int { 256 }\nexport fn cap() : int { 65536 }\n";
    let r = wasmveneer::report(src, wasmveneer::Goal::Size).unwrap();
    has(
        &r,
        "suggestion: input_ptr returns 256, cap returns 65536: exported functions that only return a number",
    );
}

#[test]
fn chain_of_loads() {
    let r = report(
        "export memory 1;\nexport fn f(int n) : int {\n  int s = 0;\n  int i = 0;\n  while i < n {\n    \
         int a = i32.load(i * 4);\n    int b = i32.load(a);\n    int c = i32.load8_u(b + 8);\n    s = s + c;\n    \
         i = i + 1;\n  }\n  s\n}\n",
    );
    has(&r, "hint: a chain of 3 loads runs through each pass");
    has(&r, "(it ends at `i32.load8_u(b + 8)`)");
}

/// Two loads deep is a lookup keyed by the input: no hint.
#[test]
fn two_loads_are_no_chain() {
    let r = report(
        "export memory 1;\nexport fn f(int n) : int {\n  int s = 0;\n  int i = 0;\n  while i < n {\n    \
         s = s + i32.load(i32.load(i * 4));\n    i = i + 1;\n  }\n  s\n}\n",
    );
    lacks(&r, "chain of");
}

#[test]
fn scan_with_end_test() {
    let r = report(
        "export memory 1;\nexport fn f(int p, int end) : int {\n  while p < end && i32.load8_u(p) != 10 { p = p + 1; }\n  p\n}\n",
    );
    has(
        &r,
        "hint: each pass tests `p < end` and then the memory at `p`",
    );
    has(
        &r,
        "(`i32.store8(end, 10);`), lets the loop be `while i32.load8_u(p) != 10`",
    );
}

/// The size part gives the gzipped size, and what the debug names cost gzipped.
#[test]
fn gzipped_size() {
    let r = report(
        "export memory 1;
export fn f(int x) : int { x * 3 + 1 }
",
    );
    has(
        &r,
        " bytes gzipped (deflate at its highest level): code alone ",
    );
    has(&r, "bytes of debug names (");
    // repeats compress: a kilobyte of zeros gzips to a few dozen bytes
    assert!(wasmveneer::sizes::gzipped(&[0u8; 1024]) < 40);
}

#[test]
fn constant_added_to_address() {
    let r = report(
        "export memory 1;\nexport fn f(int p) : int { i32.load(p * 4 + 1024) + i32.load[offset=8](p) }\n",
    );
    has(
        &r,
        "suggestion: 1 load(s) and store(s) add a number to the address, as in `i32.load(p * 4 + 1024)`",
    );
    has(&r, "Written `i32.load[offset=1024](p * 4)`");
    has(&r, "the number rides in the instruction: measured, ");
}

/// All-zero and all-one vectors cost one instruction from a register: no hint for them.
#[test]
fn cheap_vectors_are_no_hint() {
    let r = report(
        "export memory 1;\nexport fn f(int n) : int {\n  int i = 0;\n  v128 s = i8x16.splat(0);\n  while i < n {\n    \
         s = v128.or(s, v128.and(v128.load(i), i8x16.splat(0)));\n    s = v128.or(s, i8x16.splat(-1));\n    i = i + 16;\n  }\n  \
         i8x16.bitmask(s)\n}\n",
    );
    lacks(&r, "is a vector constant made on every pass");
}

/// A built module (here wat text) is decompiled and reported on as it is, measured by its own bytes.
#[test]
fn report_on_built_module() {
    let wat = r#"(module (memory (export "memory") 1)
      (func (export "f") (param i32) (result i32) (i32.load (i32.add (local.get 0) (i32.const 4096)))))"#;
    let r = wasmveneer::report_wasm(wat.as_bytes(), wasmveneer::Goal::Balanced).unwrap();
    has(
        &r,
        "(a built module: decompiled and looked at as it is, not optimized again)",
    );
    has(&r, "Written `i32.load[offset=4096](");
    has(&r, " bytes gzipped");
}

/// A byte loop that stores is a copy: the hint points at memory.copy, not 16-lane compares.
#[test]
fn byte_copy_loop() {
    let r = report(
        "export memory 1;\nexport fn f(int to, int from, int n) {\n  int i = 0;\n  while i < n {\n    \
         i32.store8(to + i, i32.load8_u(from + i));\n    i = i + 1;\n  }\n}\n",
    );
    has(
        &r,
        "loading and storing one byte each time: if this copies or fills bytes, `memory.copy(to, from, count)`",
    );
    lacks(&r, "i8x16.eq");
}

/// `report --against`: sizes, the functions that changed, and the hints that came or went.
#[test]
fn report_against_earlier() {
    let old = "export memory 1;\nexport fn f(int p, int end) : int {\n  while p < end && i32.load8_u(p) != 10 { p = p + 1; }\n  p\n}\n";
    let new = "export memory 1;\nexport fn f(int p, int end) : int {\n  while i32.load8_u(p) != 10 { p = p + 1; }\n  p\n}\n";
    let r = wasmveneer::report_against(
        (new.as_bytes(), true),
        (old.as_bytes(), true),
        wasmveneer::Goal::Balanced,
    )
    .unwrap();
    has(&r, "against the earlier module:");
    has(&r, "shipped bytes: ");
    has(&r, "functions that changed most (bytes): f ");
    // the end test is gone, so the stop-byte hint is too
    has(
        &r,
        "1 -> 0: hint: each pass tests `p < end` and then the memory at `p`",
    );
}

// ---------------------------------------------------------------------------
// Repeated loads, work that does not change, gzip cost, small calls in loops, counts, wasm-opt

/// The same load twice in a pass with nothing between that could change it.
#[test]
fn repeated_load() {
    let r = report(
        "export memory 1;\nexport fn f(int p, int n) : int {\n  int s = 0;\n  while s < n {\n    \
         s = s + i32.load(p) + i32.load(p);\n  }\n  s\n}\n",
    );
    has(&r, "hint: `i32.load(p)` is loaded 2 times in one pass");
}

/// A store between the two loads may change what the second gives: no hint.
#[test]
fn store_between_loads() {
    let r = report(
        "export memory 1;\nexport fn f(int p, int n) : int {\n  int s = 0;\n  while s < n {\n    \
         s = s + i32.load(p);\n    i32.store(p, s);\n    s = s + i32.load(p);\n  }\n  s\n}\n",
    );
    lacks(&r, "is loaded 2 times");
}

/// Arithmetic on names the loop never sets is worked out on every pass; with a name it sets, it is not the
/// same each pass.
#[test]
fn loop_invariant_work() {
    let r = report(
        "export fn f(int a, int b, int n) : int {\n  int s = 0;\n  int i = 0;\n  while i < n {\n    \
         s = s + (a * b + a * 3 - b);\n    i = i + 1;\n  }\n  s\n}\n",
    );
    has(&r, "hint: `a * b + a * 3 - b` (");
    has(&r, "gives the same value on every pass");
    lacks(&r, "`s + (a * b");
}

/// A divide that may trap is never suggested for moving before the loop (the loop might not run).
#[test]
fn trapping_work_stays() {
    let r = report(
        "export fn f(int a, int b, int n) : int {\n  int s = 0;\n  while s < n {\n    \
         s = s + a / b + a / b + a / b;\n  }\n  s\n}\n",
    );
    lacks(&r, "gives the same value on every pass");
}

/// The size part ranks bodies by what each adds gzipped.
#[test]
fn gzip_cost_per_function() {
    let r = wasmveneer::report(
        "export fn f(int x) : int { x * 7 + 1 }\nexport fn g(int x) : int { x * 9 - 3 }\n",
        wasmveneer::Goal::Size,
    )
    .unwrap();
    has(&r, "function bodies by what each adds to the gzipped code");
}

/// In a module someone else built, a small function a loop calls is measured inlined.
#[test]
fn small_call_in_loop() {
    let wat = r#"(module
      (func $sq (param i32) (result i32) (i32.mul (local.get 0) (local.get 0)))
      (func (export "f") (param i32) (result i32) (local i32)
        (loop $l
          (local.set 1 (i32.add (local.get 1) (call $sq (local.get 0))))
          (br_if $l (i32.lt_u (local.get 1) (i32.const 1000))))
        (local.get 1)))"#;
    let r = wasmveneer::report_wasm(wat.as_bytes(), wasmveneer::Goal::Speed).unwrap();
    has(&r, "suggestion: `sq` (");
    has(
        &r,
        "is called in loops (f loop 1 x1): inlining it everywhere it is called measured",
    );
}

/// A built module whose numbers are padded: the report says what writing it out again saves.
#[test]
fn tidy_on_built_module() {
    let wat = r#"(module (memory 1) (data (i32.const 16) "ab\00\00\00\00"))"#;
    let r = wasmveneer::report_wasm(wat.as_bytes(), wasmveneer::Goal::Size).unwrap();
    has(
        &r,
        "suggestion: cleanups that never change what the module does",
    );
    has(&r, "4 zero bytes dropped");
}

/// The counting build numbers loops as the report does, and the counts come back ranked.
#[test]
fn counts_rank_loops() {
    let src = "export fn f(int n) : int {\n  int s = 0;\n  int i = 0;\n  while i < n {\n    int j = 0;\n    \
               while j < 10 { s = s + j; j = j + 1; }\n    i = i + 1;\n  }\n  s\n}\n";
    let wasm =
        wasmveneer::counting_build(src.as_bytes(), true, wasmveneer::Goal::Balanced).unwrap();
    let text = wasmveneer::to_wat(&wasm).unwrap();
    has(&text, "\"count fn f loop 1\"");
    has(&text, "\"count fn f loop 2\"");
    has(&text, "\"count built for goal balanced\"");
    // run f(3) with wasmi and read the counters
    let engine = wasmi::Engine::default();
    let module = wasmi::Module::new(&engine, &wasm[..]).unwrap();
    let mut store = wasmi::Store::new(&engine, ());
    let inst = wasmi::Linker::<()>::new(&engine)
        .instantiate_and_start(&mut store, &module)
        .unwrap();
    let f = inst.get_typed_func::<i32, i32>(&store, "f").unwrap();
    assert_eq!(f.call(&mut store, 3).unwrap(), 135);
    let mut counts = String::new();
    for e in inst.exports(&store) {
        if let Some(g) = e.clone().into_global() {
            let v = match g.get(&store) {
                wasmi::Val::I64(v) => v,
                _ => continue,
            };
            counts.push_str(&format!("{} {v}\n", e.name()));
        }
    }
    has(&counts, "count fn f loop 1 3\n");
    has(&counts, "count fn f loop 2 30\n");
    let extras = wasmveneer::Extras {
        counts: Some(counts.clone()),
        ..Default::default()
    };
    let r =
        wasmveneer::report_with(src.as_bytes(), true, wasmveneer::Goal::Balanced, &extras).unwrap();
    has(&r, "measured: what ran most in the benchmark");
    has(&r, "fn f loop 2 (while j < 10): 30 passes");
    // a report for another goal refuses them
    let e = wasmveneer::report_with(src.as_bytes(), true, wasmveneer::Goal::Speed, &extras)
        .unwrap_err();
    has(
        &e,
        "made for goal balanced, and this report is for goal speed",
    );
}
