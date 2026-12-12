use wasmveneer::{Goal, report};

#[test]
fn field_savings_include_every_use_of_the_same_type() {
    let r = report(
        r#"use "std/types";
           type Tiny = Range(0, 7);
           record Pair { Tiny a; Tiny b; int value; }
           memory 1;
           export fn get(int p) : int { Pair[p].value }"#,
        Goal::Size,
    )
    .unwrap();
    assert!(r.contains("Pair would be 6 bytes instead of 12"), "{r}");
    assert_eq!(r.matches("record Pair:").count(), 1);
    assert!(r.contains("host layout"), "{r}");
}

fn sizes(memory: &str, body: &str) -> String {
    report(
        &format!(
            "{memory}
             layout {{ TABLE: 64; }}
             export fn f(int(0 to 4) n, int p) : int {{
                 {body}
                 i32.load8_u(TABLE)
             }}"
        ),
        Goal::Size,
    )
    .unwrap()
}

#[test]
fn bulk_operations_track_every_memory_operand() {
    for body in [
        "memory.copy(TABLE + 63, TABLE, 1);",
        "memory.copy(TABLE, TABLE + 63, 1);",
        "memory.copy(TABLE, TABLE + p, 1);",
        "memory.copy(TABLE + p, TABLE, 1);",
        "memory.fill(TABLE, 0, p);",
        "i32.store8(p, 1);",
    ] {
        let r = sizes("memory 1;", body);
        assert!(!r.contains("TABLE is"), "{body}\n{r}");
    }
    let r = sizes(
        "memory 1; data d = \"abc\";",
        "memory.init[d](TABLE + 40, 0, 3);",
    );
    assert!(r.contains("bytes 0 to 42"), "{r}");
    assert!(r.contains("memory.init[d]"), "{r}");
}

#[test]
fn zero_length_and_bounded_length_are_distinct() {
    let r = sizes(
        "memory 1;",
        "memory.copy(TABLE + p, p, 0); memory.fill(TABLE + 20, 0, n);",
    );
    assert!(r.contains("bytes 0 to 23"), "{r}");
}

#[test]
fn explicit_memory_names_respect_the_layout_memory() {
    let r = sizes(
        "memory first 1; memory second 1;",
        "memory.copy[dst_mem=second, src_mem=first](TABLE + 63, TABLE + 20, 1);
         memory.copy[dst_mem=first, src_mem=second](TABLE + 30, TABLE + 63, 1);
         i32.store[mem=first, align=1](TABLE + 40, 0);",
    );
    assert!(r.contains("bytes 0 to 43"), "{r}");
}

#[test]
fn atomic_operands_use_their_actual_width() {
    for (op, end) in [
        ("i32.atomic.rmw8.add_u(TABLE + 32, 1)", 32),
        ("i32.atomic.rmw.cmpxchg(TABLE + 32, 0, 1)", 35),
        ("memory.atomic.notify(TABLE + 32, 1)", 35),
        ("memory.atomic.wait64(TABLE + 32, 0L, 0L)", 39),
    ] {
        let r = sizes("memory 1, 1 shared;", &format!("int ignored = {op};"));
        assert!(r.contains(&format!("bytes 0 to {end}")), "{op}\n{r}");
    }
}
