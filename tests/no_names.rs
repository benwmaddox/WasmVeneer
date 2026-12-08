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

/// Strings joined with `+` make one data segment, with comments between them.
#[test]
fn data_strings_join() {
    let split = "export memory 1;\ndata mem[0] =\n  // first\n  \"ab\\01\" +\n  // second\n  \"cd\";\n";
    let whole = "export memory 1;\ndata mem[0] = \"ab\\01cd\";\n";
    let a = wasmveneer::compile_source(split, wasmveneer::Mode::Exact).unwrap();
    let b = wasmveneer::compile_source(whole, wasmveneer::Mode::Exact).unwrap();
    assert_eq!(a, b);
}

/// Strings next to each other without `+` are an error, not joined.
#[test]
fn data_strings_need_plus() {
    let src = "export memory 1;\ndata mem[0] = \"ab\" \"cd\";\n";
    assert!(wasmveneer::compile_source(src, wasmveneer::Mode::Exact).is_err());
}
