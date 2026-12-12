use wasmveneer::{Goal, Mode, compile_for, compile_source, report};

fn wat(s: &str, goal: Goal) -> String {
    wasmprinter::print_bytes(compile_for(s, goal).unwrap()).unwrap()
}

#[test]
fn plain_loop_reports_and_multiple_updates() {
    let src = "export fn f() : int {
      int i = 0;
      while i < 10 { i = i + 1; }
      int j = 2147483646;
      while j < 2147483647 { j = j + 1; j = j + 1; }
      i
    }";
    let r = report(src, Goal::Balanced).unwrap();
    assert!(r.contains("makes at most 10 passes"), "{r}");
    assert!(!r.contains("`while j < 2147483647` makes"), "{r}");
}

#[test]
fn no_removal_for_traps_or_effects() {
    let src = "export memory 1;
      export fn f(int(0 to 6) d, int p) : int {
        if i32.load8_u(p) + d < 300 { return 1; }
        0
      }";
    let r = report(src, Goal::Balanced).unwrap();
    assert!(!r.contains("the test can go"), "{r}");
    for goal in [Goal::Size, Goal::Speed, Goal::Balanced] {
        assert!(wat(src, goal).contains("i32.load8_u"));
    }
}

#[test]
fn simplify_only_proved_guards_and_nonwrapping_addresses() {
    let src = "export memory 1;
      export fn f(int(0 to 6) d) : int {
        if d > 9 { return 12345; }
        if d >= 0 && d < 3 { return i32.load(d * 4 + 256); }
        0
      }";
    let exact = wasmprinter::print_bytes(compile_source(src, Mode::Exact).unwrap()).unwrap();
    assert!(exact.contains("12345"));
    for goal in [Goal::Balanced, Goal::Size, Goal::Speed] {
        let w = wat(src, goal);
        assert!(!w.contains("12345") && !w.contains("i32.ge_s"), "{w}");
        assert!(
            w.contains("i32.load offset=256") && w.contains("unreachable"),
            "{w}"
        );
        let wrap = wat(
            "export memory 1; export fn f(int p) : int { i32.load(p + 256) }",
            goal,
        );
        assert!(
            wrap.contains("i32.add") && !wrap.contains("offset=256"),
            "{wrap}"
        );
    }
}

#[test]
fn invalidate_facts_across_mutation() {
    let src = "export fn f(int(0 to 6) d, int p) : int {
      int x = d;
      if p == 0 { x = 50; }
      if x > 9 { 12345 } else { 0 }
    }";
    assert!(wat(src, Goal::Balanced).contains("12345"));
}

#[test]
fn compare_effects_traps_and_wrapping_across_goals() {
    let src = "export memory 1;
      global mut int calls = 0;
      fn tick() : int(0 to 1) { calls = calls + 1; 1 }
      export fn f(int(1 to 12) month, int p) : int {
        if month < 1 || month > 12 { return 12345; }
        if tick() + month < 20 { i32.store8(month + 512, calls); }
        i32.load8_u(p + 512)
      }";
    let run = |bytes: &[u8]| {
        let engine = wasmi::Engine::default();
        let module = wasmi::Module::new(&engine, bytes).unwrap();
        let mut store = wasmi::Store::new(&engine, ());
        let instance = wasmi::Linker::new(&engine)
            .instantiate_and_start(&mut store, &module)
            .unwrap();
        let f = instance
            .get_typed_func::<(i32, i32), i32>(&store, "f")
            .unwrap();
        [
            (0, 0),
            (1, 1),
            (12, 12),
            (13, 13),
            (7, -512),
            (7, -513),
            (7, 7),
        ]
        .map(|args| f.call(&mut store, args).ok())
    };
    let baseline = run(&compile_source(src, Mode::Exact).unwrap());
    assert_eq!(
        baseline,
        [None, Some(1), Some(2), None, Some(0), None, Some(5)]
    );
    for goal in [Goal::Balanced, Goal::Size, Goal::Speed] {
        let bytes = compile_for(src, goal).unwrap();
        assert_eq!(run(&bytes), baseline);
        let w = wasmprinter::print_bytes(&bytes).unwrap();
        assert!(
            w.contains("i32.store8 offset=512") && !w.contains("12345"),
            "{w}"
        );
    }
}

#[test]
fn conditional_check_is_not_claimed_on_every_pass() {
    let src = "export memory 1;
        export fn f(text s, int d) : int {
            int i = 0;
            int n = 0;
            while i < 10 {
                if d > 4 { n = n + s.byte(i); }
                i = i + 1;
            }
            n
        }";
    let r = report(src, Goal::Balanced).unwrap();
    assert!(r.contains("frequency depends on control flow"), "{r}");
    assert!(!r.contains("so it runs on every pass"), "{r}");
}
