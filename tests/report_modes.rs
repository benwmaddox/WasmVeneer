use serde_json::Value;
use std::process::Command;
use wasmveneer::{Goal, compile_for, report, sizes};

const FAST: &str = "examples/http_date/fast.vn";
const SMALL: &str = "examples/http_date/small.vn";

fn cli(args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_wasmveneer"))
        .arg("report")
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn json(args: &[&str]) -> Value {
    serde_json::from_str(&cli(args)).unwrap()
}

#[test]
fn default_is_short_and_separates_measurements_from_estimates() {
    let out = cli(&[SMALL, "--goal", "size"]);
    assert!(
        out.contains("1392 B shipped") && out.contains("930 B gzip"),
        "{out}"
    );
    assert!(out.contains("1. Pack FULL_NAMES") && out.contains("Estimated  -21 B data"));
    assert!(
        out.contains("Move INPUT to 65536")
            && out.contains("Measured trial  -5 B shipped, -5 B gzip")
    );
    assert!(out.contains("Applied") && !out.contains("data by table"));
    assert!(out.lines().all(|l| l.len() <= 100));
    let balanced = cli(&[FAST]);
    assert_eq!(balanced, cli(&[FAST, "--goal", "balanced"]));
    assert!(balanced.contains("Suggestions") && balanced.contains("  3. "));
    assert!(!balanced.contains("  4. ") && !balanced.contains("global for INVALID"));
    let compact = json(&[FAST, "--json"]);
    let detailed = json(&[FAST, "--json", "--verbose"]);
    let suggestions = |d: &Value| {
        d["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["evidence"] != "applied")
            .count()
    };
    assert_eq!(suggestions(&compact), 3);
    assert!(suggestions(&detailed) > 3);
    assert!(
        detailed["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["kind"] == "global" && f["gzip_delta"] == 8)
    );
    assert!(!balanced.contains("proofs:") && !balanced.contains("each pass (every branch"));
    assert!(balanced.split_whitespace().count() < 220);
}

#[test]
fn proofs_are_selectable_and_verbose_keeps_the_library_report() {
    let src = std::fs::read_to_string(FAST).unwrap();
    let detail = cli(&[FAST, "--verbose"]);
    assert_eq!(detail, report(&src, Goal::Balanced).unwrap());
    let proofs = cli(&[FAST, "--proofs"]);
    assert!(proofs.contains("proofs:") && proofs.contains("fn weekday_of"));
    assert!(!proofs.contains("each pass (every branch"));
    let data = json(&[FAST, "--proofs", "--json"]);
    assert!(data["proofs"].as_array().unwrap().len() > 1);
    assert!(data.get("verbose").is_none());
    let full = json(&[FAST, "--verbose", "--json"]);
    assert_eq!(full["verbose"], detail);
}

#[test]
fn structured_size_and_comparisons_match_the_binaries() {
    let data = json(&[SMALL, "--goal", "size", "--json", "--compare-goals"]);
    assert_eq!(data["schema_version"], 1);
    assert_eq!(data["goal"], "size");
    assert!(data.get("proofs").is_none());
    let src = std::fs::read_to_string(SMALL).unwrap();
    let rows = data["comparisons"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    for (row, goal) in rows.iter().zip([Goal::Balanced, Goal::Size, Goal::Speed]) {
        let m = sizes::measure(&compile_for(&src, goal).unwrap()).unwrap();
        assert_eq!(row["goal"], goal.name());
        assert_eq!(row["shipped"], m.shipped);
        assert_eq!(row["gzipped"], m.gzipped);
    }
    let findings = data["findings"].as_array().unwrap();
    let packing = findings.iter().find(|f| f["kind"] == "packing").unwrap();
    assert!(packing["gzip_delta"].is_null() && packing["raw_delta"].is_null());
    assert_eq!(packing["metrics"]["data_bytes_saved"], 21);
    let layout = findings.iter().find(|f| f["kind"] == "layout").unwrap();
    assert_eq!(layout["raw_delta"], -5);
    assert_eq!(layout["gzip_delta"], -5);
    let against = json(&[SMALL, "--json", "--against", SMALL]);
    assert_eq!(against["comparisons"][0]["raw_delta"], 0);
    assert!(cli(&[SMALL, "--against", SMALL]).contains("against the earlier module"));
}

#[test]
fn profiled_branch_trial_keeps_stdout_parseable_and_warns_about_stores() {
    let dir = std::env::temp_dir().join(format!("veneer-report-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let counts = dir.join("counts.txt");
    let trial = dir.join("trial.wasm");
    std::fs::write(&counts,"count fn render loop 2 2000\ncount fn render loop 2 if 7 then 1623\ncount fn render loop 2 if 7 else 267\ncount fn render loop 3 4\n").unwrap();
    let args = [
        FAST,
        "--goal",
        "speed",
        "--counts",
        counts.to_str().unwrap(),
    ];
    let text = cli(&args);
    assert!(
        text.contains("267/1890 skipped") && text.contains("59007 fewer expressions"),
        "{text}"
    );
    assert!(text.contains("Partial profile") && text.contains("Cold loops omitted"));
    assert!(text.contains("May skip a store") && !text.contains("sentinel"));
    let mut cmd = args.to_vec();
    cmd.extend(["--json", "--trial-out", trial.to_str().unwrap()]);
    let data = json(&cmd);
    assert_eq!(data["findings"][0]["kind"], "branch_move");
    assert_eq!(data["findings"][0]["metrics"]["skipped"], 267);
    assert_eq!(data["findings"][0]["metrics"]["visits"], 1890);
    assert_eq!(data["loops"][0]["passes"], 2000);
    assert_eq!(data["partial_profile"], true);
    assert_eq!(data["trial_available"], true);
    let built = json(&[trial.to_str().unwrap(), "--json"]);
    assert_eq!(built["source"], false);
    assert_eq!(
        built["size"]["shipped"],
        std::fs::metadata(&trial).unwrap().len()
    );
    std::fs::remove_file(trial).unwrap();
    std::fs::remove_file(counts).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

#[test]
fn compact_keeps_one_example_of_each_action_per_loop() {
    let src = b"export fn f(int a, int b, int n) : int {
        int s = 0;
        int i = 0;
        while i < n {
            s = s + (a * b + a * 3 - b);
            s = s + (a * b + a * 7 - b);
            i = i + 1;
        }
        s
    }";
    let count = |verbose| {
        let options = wasmveneer::reports::Options {
            json: true,
            verbose,
            ..Default::default()
        };
        let (doc, _) = wasmveneer::reports::generate(
            (src, true),
            None,
            Goal::Balanced,
            &Default::default(),
            &options,
        )
        .unwrap();
        serde_json::from_str::<Value>(&doc).unwrap()["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["kind"] == "invariant")
            .count()
    };
    assert_eq!(count(true), 2);
    assert_eq!(count(false), 1);
}
