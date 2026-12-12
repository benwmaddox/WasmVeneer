//! Trial deltas use stripped bytes and compare the same stage on both sides.

use wasmveneer::{Goal, compile_for, decompile_bytes, report};

const FAST: &str = include_str!("../examples/http_date/fast.vn");

#[test]
fn inlining_explains_both_tradeoff_directions_and_keeps_the_raw_size_choice() {
    let r = report(FAST, Goal::Size).unwrap();
    // Both trials follow other accepted inlines. Their baseline must advance.
    assert!(r.contains(
        "inlining trial for seconds_of_day (accepted on shipped size): -10 raw bytes, +3 gzipped bytes (smaller raw, larger compressed)"
    ));
    assert!(r.contains(
        "inlining trial for weekday_slot (rejected on shipped size): +4 raw bytes, -4 gzipped bytes (larger raw, smaller compressed)"
    ));
    let built = decompile_bytes(&compile_for(FAST, Goal::Size).unwrap()).unwrap();
    assert!(!built.contains("fn seconds_of_day("));
    assert!(built.contains("fn weekday_slot("));
}

#[test]
fn range_rewrites_and_optional_offset_trials_are_distinct() {
    let balanced = report(FAST, Goal::Balanced).unwrap();
    assert!(balanced.contains(
        "Range pass trial -3 raw bytes, +2 gzipped bytes (smaller raw, larger compressed)"
    ));
    let speed = report(FAST, Goal::Speed).unwrap();
    let offset = speed
        .lines()
        .find(|line| line.contains("rides in the instruction"))
        .unwrap();
    assert!(offset.contains("-6 raw bytes, +1 gzipped bytes (smaller raw, larger compressed)"));
    assert!(offset.contains("Check for overflow"));
}

#[test]
fn global_trials_identify_the_literal_without_recommending_a_gzip_loss() {
    let r = report(FAST, Goal::Size).unwrap();
    assert!(
        r.contains("16777215: -7 raw bytes, +5 gzipped bytes (smaller raw, larger compressed)")
    );
    assert!(!r.contains("suggestion: 16777215"));
}

#[test]
fn constant_exports_do_not_assume_all_results_can_change() {
    let r = report(
        "export memory 1; export fn input_ptr() : int { 256 } export fn cap() : int { 65536 }",
        Goal::Size,
    )
    .unwrap();
    assert!(r.contains("Keep capacities and other fixed results unchanged"));
    assert!(!r.contains("let them all return one number"));
}
