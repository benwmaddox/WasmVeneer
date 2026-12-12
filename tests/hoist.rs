use wasmveneer::{Goal, compile_for, to_wat};

fn run(src: &str, goal: Goal, n: i32, x: i32) -> (i32, String) {
    let bytes = compile_for(src, goal).unwrap();
    let engine = wasmi::Engine::default();
    let module = wasmi::Module::new(&engine, &bytes[..]).unwrap();
    let mut store = wasmi::Store::new(&engine, ());
    let instance = wasmi::Linker::<()>::new(&engine)
        .instantiate_and_start(&mut store, &module)
        .unwrap();
    let f = instance
        .get_typed_func::<(i32, i32), i32>(&store, "f")
        .unwrap();
    (f.call(&mut store, (n, x)).unwrap(), to_wat(&bytes).unwrap())
}

#[test]
fn speed_reuses_pure_integer_work_before_the_loop() {
    let src = "export fn f(int n, int x) : int {
        int s = 0;
        while n > 0 {
            s = s + ((x * 5 + 3) ^ 7);
            s = s + ((x * 5 + 3) ^ 7);
            n = n - 1;
        }
        s
    }";
    for goal in [Goal::Speed, Goal::Balanced, Goal::Size] {
        let (s, wat) = run(src, goal, 4, 9);
        assert_eq!(s, 8 * ((9 * 5 + 3) ^ 7));
        assert_eq!(
            wat.find("i32.mul").unwrap() < wat.find("loop").unwrap(),
            goal == Goal::Speed,
            "{wat}"
        );
        if goal == Goal::Speed {
            assert_eq!(wat.matches("i32.mul").count(), 1, "{wat}");
        }
    }
}

#[test]
fn writes_in_the_test_or_a_branch_keep_values_inside() {
    let src = "export fn f(int n, int x) : int {
        int s = 0;
        while (n := n - 1) >= 0 {
            s = s + ((n * 5 + 3) ^ 7) + ((x * 5 + 3) ^ 7);
            if n == 2 { x = x + 2; }
        }
        s
    }";
    let (s, wat) = run(src, Goal::Speed, 4, 1);
    assert_eq!(s, run(src, Goal::Balanced, 4, 1).0);
    assert!(
        wat.find("i32.mul").unwrap() > wat.find("loop").unwrap(),
        "{wat}"
    );
}

#[test]
fn zero_passes_preserve_skipped_traps() {
    let src = "export memory 1;
        export fn f(int n, int x) : int {
            int s = 0;
            while n > 0 {
                s = s + ((i32.load(x - 1) * 5 + 3) ^ 7) + (((x / x) * 5 + 3) ^ 7);
                n = n - 1;
            }
            s
        }";
    assert_eq!(run(src, Goal::Speed, 0, 0).0, 0);
}
