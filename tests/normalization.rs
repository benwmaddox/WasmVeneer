use serde_json::Value;
use wasmveneer::{
    Extras, Goal, report,
    reports::{self, Options},
};

const SOURCE: &str = "
export fn normalize(double x) : int {
    int i = 0;
    int exp = 0;
    while i < 400 {
        block 'work {
            if x >= 10.0 {
                x = x / 10.0;
                exp = exp + 1;
            }
            if x > 0.0 && x < 1.0 {
                x = x * 10.0;
                exp = exp - 1;
            };
        }
        i = i + 1;
    }
    exp
}";

fn finding(counts: &str) -> Option<Value> {
    let options = Options {
        json: true,
        verbose: true,
        ..Default::default()
    };
    let extras = Extras {
        counts: Some(counts.into()),
        ..Default::default()
    };
    let (text, _) = reports::generate(
        (SOURCE.as_bytes(), true),
        None,
        Goal::Balanced,
        &extras,
        &options,
    )
    .unwrap();
    let doc: Value = serde_json::from_str(&text).unwrap();
    doc["findings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["kind"] == "normalization")
        .cloned()
}

#[test]
fn counts_give_a_lower_bound_on_idle_passes() {
    let r = report(SOURCE, Goal::Balanced).unwrap();
    assert!(
        r.contains("no update to `x`") && r.contains("limit 400"),
        "{r}"
    );
    let base = "count fn normalize loop 1 2400\ncount fn normalize loop 1 if 1 then 1500\ncount fn normalize loop 1 if 1 else 900\n";
    let partial = finding(base).unwrap();
    assert!(partial["metrics"]["idle_passes"].is_null());
    let measured = finding(&format!(
        "{base}count fn normalize loop 1 if 2 then 300\ncount fn normalize loop 1 if 2 else 2100"
    ))
    .unwrap();
    assert_eq!(measured["metrics"]["idle_passes"], 600);
    assert_eq!(measured["metrics"]["bound"], 400);
    assert!(finding(&format!("{base}count fn normalize loop 1 if 2 then 900\ncount fn normalize loop 1 if 2 else 1500")).is_none());
}

#[test]
fn skips_existing_exits_and_loops_with_other_work() {
    for src in [
        SOURCE.replace("i < 400", "i < 400 && (x >= 10.0 || x < 1.0)"),
        SOURCE.replace("x >= 10.0", "i >= 10"),
        SOURCE.replace("i = i + 1;", "exp = exp + 1; i = i + 1;"),
        SOURCE.replace("exp = exp + 1;", "i = i + 1;"),
        SOURCE.replace("x = x / 10.0;", "exp = exp + 3;"),
        SOURCE.replace("x >= 10.0", "x >= 10.0 && i < 100"),
    ] {
        let r = report(&src, Goal::Balanced).unwrap();
        assert!(!r.contains("no update to"), "{r}");
    }
}
