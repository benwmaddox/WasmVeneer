use std::process::Command;
use wasmveneer::{Extras, Goal, compile_for, report, report_compare_goals, sizes};

const SRC: &str = "
fn big(int x) : int {
    int a = x * 3 + 1;
    int b = a * a + x;
    int c = b - a + x * 7;
    c * c + a + b
}
export fn run(int x) : int { big(x) + big(x + 1) }
";

#[test]
fn compare_actual_builds_relative_to_balanced() {
    let usual = report(SRC, Goal::Speed).unwrap();
    let out = report_compare_goals(SRC, Goal::Speed, &Extras::default()).unwrap();
    assert!(out.starts_with(&usual));
    assert!(!usual.contains("goal comparison"));
    assert!(out.contains("static") && out.contains("timing"), "{out}");
    let baseline = sizes::measure(&compile_for(SRC, Goal::Balanced).unwrap()).unwrap();
    for (goal, calls) in [(Goal::Balanced, 2), (Goal::Size, 2), (Goal::Speed, 0)] {
        let m = sizes::measure(&compile_for(SRC, goal).unwrap()).unwrap();
        let row = out
            .lines()
            .find(|l| l.split_whitespace().next() == Some(goal.name()))
            .unwrap();
        let columns: Vec<_> = row.split_whitespace().collect();
        let delta = |n: usize, base: usize| format!("{:+}", n as i64 - base as i64);
        assert_eq!(columns[1], m.shipped.to_string());
        assert_eq!(columns[2], delta(m.shipped, baseline.shipped));
        assert_eq!(columns[3], m.gzipped.to_string());
        assert_eq!(columns[4], delta(m.gzipped, baseline.gzipped));
        assert_eq!(columns[5], m.code.to_string());
        assert_eq!(columns[6], m.data.to_string());
        assert!(columns[7].parse::<usize>().unwrap() > 0);
        assert_eq!(columns[8], calls.to_string());
    }
}

#[test]
fn cli_compares_sources_and_explains_incompatible_inputs() {
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_wasmveneer"))
            .arg("report")
            .args(args)
            .arg("--compare-goals")
            .output()
            .unwrap()
    };
    let ok = run(&["examples/basics.vn", "--goal", "size"]);
    assert!(
        ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let report = String::from_utf8(ok.stdout).unwrap();
    assert!(report.contains("goal: size") && report.contains("goal comparison"));
    for args in [
        &["examples/basics.wasm"][..],
        &["examples/basics.vn", "--exact"],
        &["examples/basics.vn", "--against", "examples/basics.vn"],
    ] {
        let err = run(args);
        assert!(!err.status.success());
        assert!(String::from_utf8_lossy(&err.stderr).contains("--compare-goals"));
    }
}
