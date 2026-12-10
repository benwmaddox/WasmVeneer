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
