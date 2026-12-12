use wasmveneer::{
    Mode, compile_source, decompile_bytes, typed::decompile_typed, without_custom_sections,
};

fn check(wat: &str) {
    let original = wat::parse_str(wat).unwrap();
    for src in [
        decompile_bytes(&original).unwrap(),
        decompile_typed(&original).unwrap(),
    ] {
        let exact = compile_source(&src, Mode::Exact).unwrap_or_else(|e| panic!("{e}\n{src}"));
        assert_eq!(
            without_custom_sections(&original).unwrap(),
            without_custom_sections(&exact).unwrap(),
            "{src}"
        );
        compile_source(&src, Mode::Optimize).unwrap();
    }
}

#[test]
fn discarded_inner_if_does_not_turn_into_an_outer_result() {
    // The Stasis Brickout audio path discards a conditional call result
    // in one arm while the other arm has no value.
    check(
        r#"(module
        (import "host" "play" (func (result i32)))
        (func (export "run") (param i32)
            local.get 0
            if
                local.get 0
                if (result i32)
                    i32.const 0
                else
                    call 0
                end
                drop
            else
                local.get 0
                if
                    nop
                end
            end))"#,
    );
}

#[test]
fn keep_both_drops_when_both_arms_end_in_discarded_values() {
    // Omitting both semicolons would still type-check, but move the drop
    // outside the outer if and change its Wasm signature.
    check(
        r#"(module
        (func (export "run") (param i32)
            local.get 0
            if
                block (result i32) i32.const 2 end
                drop
            else
                loop (result i32) i32.const 3 end
                drop
            end))"#,
    );
}

#[test]
fn nested_initializer_locals_keep_their_wasm_index_and_scope() {
    let src = "export fn f() : int {
        int a = block 'b : int { int inner = 5; inner };
        int later = 6;
        a + later
    }";
    let wasm = compile_source(src, Mode::Exact).unwrap();
    let expected = wat::parse_str(
        r#"(module (func (export "f") (result i32) (local i32 i32 i32)
            block (result i32)
                i32.const 5 local.set 1 local.get 1
            end
            local.set 0
            i32.const 6 local.set 2
            local.get 0 local.get 2 i32.add))"#,
    )
    .unwrap();
    assert_eq!(without_custom_sections(&wasm).unwrap(), expected);
    let error =
        compile_source(&src.replace("a + later", "inner + later"), Mode::Exact).unwrap_err();
    assert!(
        error.contains("outside the block that declares it"),
        "{error}"
    );
}
