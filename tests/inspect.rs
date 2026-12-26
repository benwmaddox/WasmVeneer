use wasmveneer::{inspect, run_tests};

const SOURCE: &str = r#"
memory 1;
record Row { int first; int second; }
type RowRef = &Row;
layout { ROWS at 48: 2*Row.size; }
const int LOST=19;
fn old():int {1}
export fn read():int {Row[ROWS].second}
"#;
#[test]
fn declared_regions_and_reference_hints() {
    let report = inspect::report(SOURCE).unwrap();
    for line in [
        "65536 bytes",
        "ROWS [48, 64) 16 bytes",
        "Row.second +4 4 bytes",
        "possibly unused function old",
        "possibly unused constant LOST",
        "possibly unused field Row.first",
    ] {
        assert!(report.contains(line), "{report}");
    }
    assert!(!report.contains("unused field Row.second"));
    assert!(!report.contains("unused function read"));
}
#[test]
fn ordered_codec_round_trip() {
    let code = inspect::codec(SOURCE, "Row").unwrap();
    let src = format!(
        "{SOURCE}\n{code}\n{}",
        r#"
 test "save" {
 RowRef p=RowRef.unchecked(ROWS);
 decodeRow(p,1,-9); decodeRow(p,0,27);
 assert(encodeRow(p,0)==27 && encodeRow(p,1)==-9 && read()==-9);
 }"#
    );
    for t in run_tests(&src).unwrap() {
        assert_eq!(t.failed, None);
    }
    assert!(inspect::codec(&SOURCE.replace("int first", "float first"), "Row").is_err());
    assert!(inspect::codec(SOURCE, "Missing").is_err());
}
