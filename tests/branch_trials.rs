use wasmveneer::{Extras, Goal, compile_for, report_with, report_with_trial};

const SRC: &str = "
export memory 1;
export fn f(int n) : int {
    int i = 0;
    int s = 0;
    while i < n {
        int x = i32.load(i * 4) + i;
        if i < 8 { s = s + x; }
        int y = i32.load(i * 4) + i;
        if i < 9 { s = s + 1; } else { s = s + y; }
        i = i + 1;
    }
    s
}";

fn counts(a: u64, b: u64) -> Extras {
    Extras {
        counts: Some(format!(
            "count fn f loop 1 10
count fn f loop 1 if 1 then {a}
count fn f loop 1 if 1 else {}
count fn f loop 1 if 2 then {b}
count fn f loop 1 if 2 else {}",
            10 - a,
            10 - b
        )),
        ..Default::default()
    }
}

#[test]
fn ranking_tracks_the_opposite_arm_and_the_trial_runs_without_counters() {
    let baseline = compile_for(SRC, Goal::Speed).unwrap();
    let (report, bytes) = report_with_trial(SRC, Goal::Speed, &counts(8, 9)).unwrap();
    assert!(
        report.contains("#1 fn f loop 1 if 2") && report.contains("9/10 skipped"),
        "{report}"
    );
    assert!(report.contains("#2 fn f loop 1 if 1") && report.contains("2/10 skipped"));
    assert_eq!(baseline, compile_for(SRC, Goal::Speed).unwrap());
    assert_ne!(bytes, baseline);
    let engine = wasmi::Engine::default();
    let module = wasmi::Module::new(&engine, &bytes[..]).unwrap();
    let mut store = wasmi::Store::new(&engine, ());
    let instance = wasmi::Linker::<()>::new(&engine)
        .instantiate_and_start(&mut store, &module)
        .unwrap();
    assert!(
        !instance
            .exports(&store)
            .any(|e| e.name().starts_with("count "))
    );
    let f = instance.get_typed_func::<i32, i32>(&store, "f").unwrap();
    assert_eq!(f.call(&mut store, 10).unwrap(), 46);
    let (report, _) = report_with_trial(SRC, Goal::Speed, &counts(1, 1)).unwrap();
    assert!(report.contains("#1 fn f loop 1 if 1"));
}

#[test]
fn nested_http_date_trial_reports_the_store_and_uses_visits_to_the_test() {
    let src = include_str!("../examples/http_date/fast.vn");
    let args = Extras {
        counts: Some("count fn render loop 2 2000\ncount fn render loop 2 if 7 then 1623\ncount fn render loop 2 if 7 else 267".into()),
        ..Default::default()
    };
    let (r, _) = report_with_trial(src, Goal::Speed, &args).unwrap();
    assert!(
        r.contains("267/1890 skipped") && r.contains("can skip a store"),
        "{r}"
    );
}

#[test]
fn partial_and_always_taken_profiles_do_not_create_trials() {
    assert!(report_with_trial(SRC, Goal::Speed, &counts(10, 0)).is_err());
    let mut partial = counts(10, 0);
    partial.counts = Some("count fn f loop 1 10\ncount fn f loop 1 if 1 then 3".into());
    let r = report_with(SRC.as_bytes(), true, Goal::Speed, &partial).unwrap();
    assert!(r.contains("worked out before") && !r.contains("isolated trial"));
}

#[test]
fn cold_loop_hints_are_filtered_only_for_measured_loops() {
    let src = format!(
        "{SRC} export fn scan(int p): int {{ while i32.load8_u(p) != 0 {{ p = p + 1; }} p }}"
    );
    for (extra, hidden) in [
        ("", false),
        ("count fn scan loop 1 0", true),
        ("count fn scan loop 1 4", true),
        ("count fn scan loop 1 100", false),
    ] {
        let args = Extras {
            counts: Some(format!("count fn f loop 1 10000\n{extra}")),
            ..Default::default()
        };
        let r = report_with(src.as_bytes(), true, Goal::Speed, &args).unwrap();
        assert_eq!(r.contains("cold in this run"), hidden, "{r}");
        assert_eq!(r.contains("moves on one byte"), !hidden, "{r}");
    }
}
