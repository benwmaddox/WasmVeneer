use wasmveneer::{Goal, compile_for, report, sizes};

#[test]
fn size_trial_matches_an_independent_http_date_build() {
    let src = include_str!("../examples/http_date/small.vn");
    let moved = src.replace("INPUT at 256", "INPUT at 65536");
    let measure = |s| sizes::measure(&compile_for(s, Goal::Size).unwrap()).unwrap();
    let before = measure(src);
    let after = measure(&moved);
    let r = report(src, Goal::Size).unwrap();
    assert!(
        r.contains("layout trial `INPUT at 65536` makes input_ptr match input_bytes_cap"),
        "{r}"
    );
    assert!(
        r.contains(&format!(
            "{} -> {} shipped bytes (-5), {} -> {} gzipped ({:+})",
            before.shipped,
            after.shipped,
            before.gzipped,
            after.gzipped,
            after.gzipped as i64 - before.gzipped as i64
        )),
        "{r}"
    );
    assert!(r.contains("host pointers"));
    assert!(!r.contains("INPUT at 524288"));
}

fn example(layout: &str) -> String {
    format!(
        "export memory 1, 2; layout {{ {layout} }}
        export fn position() : int {{ BUF }}
        export fn limit() : int {{ BUF.size }}"
    )
}

#[test]
fn balanced_reports_a_viable_move_and_speed_skips_trials() {
    let src = example("BUF at 64: 1024;");
    let r = report(&src, Goal::Balanced).unwrap();
    assert!(r.contains("layout trial `BUF at 1024`"), "{r}");
    assert!(!report(&src, Goal::Speed).unwrap().contains("layout trial"));
}

#[test]
fn preserve_derived_exports_and_initialized_bytes() {
    for extra in [
        "export fn available() : int { 65536 - BUF.end }",
        "data mem[BUF] = \"X\";",
        "data mem[1500] = \"X\";",
    ] {
        let src = example("BUF at 64: 1024;") + extra;
        let r = report(&src, Goal::Size).unwrap();
        assert!(!r.contains("layout trial"), "{extra}\n{r}");
    }
}

#[test]
fn reject_infeasible_or_capacity_changing_moves() {
    for layout in [
        "BUF at 64: 40000;", // Needs growth.
        "HEADER: 2000; BUF at 2048: 1024;",
        "BUF at 64: 1024; TAIL at 1500: 4;",
        "BUF at 64: 1024; TAIL: BUF + 1;",
        "HEADER: 32; BUF align 256: 1025;",
    ] {
        let r = report(&example(layout), Goal::Size).unwrap();
        assert!(
            !r.contains("layout trial")
                && !r.contains("exported functions that only return a number"),
            "{layout}\n{r}"
        );
    }
}
