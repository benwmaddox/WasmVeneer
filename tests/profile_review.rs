use wasmveneer::{Extras, Goal, counting_build, report_with};

const NESTED: &str = "
export memory 1;
export fn f(int n) : int {
    int i = 0;
    int result = 0;
    while i < n {
        if i < 2 {
            if i == 1 { result = result + i32.load(i); }
            else { result = result + 10; }
        } else {
            int j = 0;
            while j < 2 {
                if j == 0 { result = result + 1; }
                j = j + 1;
            }
        }
        result = result + if i == 0 { 100 } else { 1 };
        i = i + 1;
    }
    result
}";

fn profile(counts: String) -> String {
    report_with(
        NESTED.as_bytes(),
        true,
        Goal::Balanced,
        &Extras {
            counts: Some(counts),
            ..Default::default()
        },
    )
    .unwrap()
}

#[test]
fn branch_entries_follow_nested_arms_and_restore_the_outer_loop_number() {
    let bytes = counting_build(NESTED.as_bytes(), true, Goal::Balanced).unwrap();
    let engine = wasmi::Engine::default();
    let module = wasmi::Module::new(&engine, &bytes[..]).unwrap();
    let mut store = wasmi::Store::new(&engine, ());
    let instance = wasmi::Linker::<()>::new(&engine)
        .instantiate_and_start(&mut store, &module)
        .unwrap();
    let f = instance.get_typed_func::<i32, i32>(&store, "f").unwrap();
    assert_eq!(f.call(&mut store, 5).unwrap(), 117);
    let mut counts = String::new();
    for e in instance.exports(&store) {
        if let Some(g) = e.clone().into_global()
            && let wasmi::Val::I64(n) = g.get(&store)
        {
            counts.push_str(&format!("{} {n}\n", e.name()));
        }
    }
    for expected in [
        "loop 1 if 1 then 2",
        "loop 1 if 1 else 3",
        "loop 1 if 2 then 1",
        "loop 1 if 2 else 1",
        "loop 1 if 3 then 1",
        "loop 1 if 3 else 4",
        "loop 2 if 1 then 3",
        "loop 2 if 1 else 3",
    ] {
        assert!(
            counts.contains(&format!("count fn f {expected}\n")),
            "{counts}"
        );
    }
    let r = profile(counts);
    assert!(r.contains("if 1 (i < 2): then 2, else 3"), "{r}");
    assert!(r.contains("if 2 (i == 1): then 1, else 1"), "{r}");
    assert!(r.contains("if 1 (j == 0): then 3"), "{r}");
    assert!(r.contains("expressions and 1 load"), "{r}");
    assert!(!r.contains("Missing arm counters"), "{r}");
}

#[test]
fn older_and_partial_files_label_estimates_and_keep_measured_zeros() {
    let r = profile("count fn f loop 1 5\n".into());
    assert!(r.contains("Missing arm counters"), "{r}");
    assert!(r.contains("expressions and 5 loads"), "{r}");
    let r = profile("count fn f loop 1 5\ncount fn f loop 1 if 1 then 0\n".into());
    assert!(r.contains("if 1 (i < 2): then 0"), "{r}");
    assert!(r.contains("expressions and 0 loads"), "{r}");
    assert!(!r.contains("expressions run"), "{r}");
}
