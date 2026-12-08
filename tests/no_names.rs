//! `without_names` drops only the debug names section: the code and other custom sections stay.

#[test]
fn drops_only_the_name_section() {
    let src = "custom \"keep\" = \"x\";\nexport fn add(int first, int second) : int { first + second }\n";
    let full = wasmveneer::compile_source(src, wasmveneer::Mode::Exact).unwrap();
    let bare = wasmveneer::without_names(&full).unwrap();
    assert!(bare.len() < full.len());
    wasmparser::validate(&bare).unwrap();
    let mut customs = vec![];
    for p in wasmparser::Parser::new(0).parse_all(&bare) {
        if let wasmparser::Payload::CustomSection(c) = p.unwrap() {
            customs.push(c.name().to_string());
        }
    }
    assert_eq!(customs, ["keep"]);
    assert_eq!(
        wasmveneer::without_custom_sections(&full).unwrap(),
        wasmveneer::without_custom_sections(&bare).unwrap()
    );
}
