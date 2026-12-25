use wasmveneer::{Mode, compile_source, run_tests};

#[test]
fn utility_contracts_in_both_modes() {
    let tests = run_tests(include_str!("game_libraries.vn")).unwrap();
    assert_eq!(tests.len(), 18);
    for result in tests {
        assert_eq!(result.failed, None, "{} ({:?})", result.name, result.mode);
    }
}

#[test]
fn independently_optional_and_removed_when_unused() {
    let program = "export fn example() : int { 42 }";
    let expected = compile_source(program, Mode::Optimize).unwrap();
    for module in [
        "std/random",
        "std/quaternion",
        "std/geometry",
        "std/arena",
        "std/pool",
        "game/animation",
        "game/audio",
        "game/camera",
        "game/collision",
        "game/world",
        "game/render",
    ] {
        let memory = match module {
            "std/arena" | "std/pool" | "game/animation" => "memory 1;",
            _ => "",
        };
        let source = format!(r#"{memory} use "{module}"; use "{module}"; {program}"#);
        assert_eq!(
            compile_source(&source, Mode::Optimize).unwrap(),
            expected,
            "{module}"
        );
    }
}

#[test]
fn invalid_regions_and_indices_trap_before_writing() {
    let tests = run_tests(
        r#"
memory 1;
use "std/arena";
use "std/pool";
use "std/geometry";
use "game/world";
test "arena header overlaps data" { arena_init(0, 4, 20); }
test "arena extends past memory" { arena_init(0, 65535, 2); }
test "pool size wraps" { pool_init(0, 1073741824); }
test "quad final index overflows" { geom_quad(2147483645, 2); }
test "cache area overflows" { world_slot(2, -1, 46341); }
"#,
    )
    .unwrap();
    assert_eq!(tests.len(), 10);
    for result in tests {
        assert!(
            result
                .failed
                .as_deref()
                .is_some_and(|e| e.contains("unreachable")),
            "{}: {:?}",
            result.name,
            result.failed
        );
    }
}
