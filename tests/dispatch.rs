use wasmveneer::{Goal, Mode, compile_for, compile_source};

fn answers(bytes: &[u8]) -> Vec<i32> {
    let engine = wasmi::Engine::default();
    let module = wasmi::Module::new(&engine, bytes).unwrap();
    let mut store = wasmi::Store::new(&engine, ());
    let inst = wasmi::Linker::new(&engine)
        .instantiate_and_start(&mut store, &module)
        .unwrap();
    let f = inst.get_typed_func::<i32, i32>(&store, "f").unwrap();
    [i32::MIN, -1, 0, 1, 2, 3, 4, 5, 6, 7, 32, i32::MAX]
        .into_iter()
        .map(|x| f.call(&mut store, x).unwrap())
        .collect()
}

#[test]
fn dense_integer_dispatch_keeps_default_and_arm_order() {
    for (v, instruction) in [(2, "i32.shr_u"), (123456, "br_table")] {
        let src = format!(
            "export fn f(int x) : int {{
          if x == 3 {{ {v} }} else if x == 1 {{ 4 }} else if x == 4 {{ 3 }}
          else if x == 2 {{ 5 }} else if x == 5 {{ 1 }} else {{ 99 }}
        }}"
        );
        let exact = compile_source(&src, Mode::Exact).unwrap();
        for goal in [Goal::Balanced, Goal::Size, Goal::Speed] {
            let bytes = compile_for(&src, goal).unwrap();
            let wat = wasmprinter::print_bytes(&bytes).unwrap();
            if goal == Goal::Speed {
                assert!(wat.contains(instruction), "{wat}");
            }
            assert_eq!(answers(&bytes), answers(&exact), "{goal:?}");
        }
    }
}

#[test]
fn enum_match_uses_packed_table() {
    let src = r#"use "std/types";
    type D = Enum(uint8, "A B C D E F");
    export fn f(D d) : int { match d { A => 2; B => 4; C => 1; D => 5; E => 3; F => 0; } }"#;
    let w = wasmprinter::print_bytes(compile_for(src, Goal::Speed).unwrap()).unwrap();
    assert!(w.contains("i32.shr_u") && w.contains("unreachable"), "{w}");
}
