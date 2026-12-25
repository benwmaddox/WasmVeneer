use wasmveneer::{Mode, compile_source, run_tests};

fn check(src: &str) {
    let results = run_tests(src).unwrap();
    assert_eq!(results.len(), 2);
    for result in results {
        assert_eq!(result.failed, None);
    }
}

#[test]
fn math() {
    check(
        r#"
use "std/math";
test "angles and interpolation" {
  assert(math_clamp(-2.0, 0.0, 1.0) == 0.0);
  assert(math_clamp(4.0, 0.0, 1.0) == 1.0);
  assert(math_lerp(3.0, 7.0, 0.25) == 4.0);
  assert(f64.abs(math_sin(-MATH_PI / 2.0) + 1.0) < 0.000000001);
  assert(f64.abs(math_cos(9.0 * MATH_PI) + 1.0) < 0.000000001);
  assert(f64.abs(math_sin(1.0) - 0.8414709848078965) < 0.000000001);
}
"#,
    );
}

#[test]
fn vectors() {
    check(
        r#"
use "std/vector";
test "vectors without memory" {
  let x, y = vec2_add(1.0, 2.0, 2.0, 2.0);
  assert(vec2_length(x, y) == 5.0);
  let a, b, c = vec3_cross(1.0, 0.0, 0.0, 0.0, 1.0, 0.0);
  assert(a == 0.0 && b == 0.0 && c == 1.0);
  let u, v = vec2_normalize(0.0, 0.0);
  assert(u == 0.0 && v == 0.0);
  let i, j, k, l = vec4_normalize(1.0, 1.0, 1.0, 1.0);
  assert(vec4_dot(i, j, k, l, 1.0, 2.0, 3.0, 4.0) == 5.0);
  let p, q, r = vec3_normalize(1.0e200, 1.0e200, 0.0);
  assert(p > 0.707 && q < 0.708 && r == 0.0);
}
"#,
    );
}

#[test]
fn matrices() {
    check(
        r#"
memory 1;
use "std/matrix";
layout { A: MAT4_BYTES; B: MAT4_BYTES; }
test "column order, aliasing and perspective divide" {
  mat4_translation(A, 2.0, 3.0, 4.0);
  mat4_scale(B, 2.0, 5.0, 7.0);
  mat4_mul(A, A, B);
  let x, y, z, w = mat4_transform(A, 1.0, 2.0, 3.0, 1.0);
  assert(x == 4.0 && y == 13.0 && z == 25.0 && w == 1.0);
  mat4_rotation_y(B, 1.0, 0.0);
  mat4_mul(B, A, B);
  let a, b, c, d = mat4_transform(B, 1.0, 0.0, 0.0, 0.0);
  assert(a == 0.0 && b == 0.0 && c == -7.0 && d == 0.0);
  mat4_perspective(A, 2.0, 2.0, 1.0, 3.0);
  let i, j, k, l = mat4_transform(A, 1.0, 1.0, -1.0, 1.0);
  assert(i == 1.0 && j == 2.0 && k / l == -1.0);
  let p, q, r, s = mat4_transform(A, 0.0, 0.0, -3.0, 1.0);
  assert(p == 0.0 && q == 0.0 && r / s == 1.0);
}
"#,
    );
}

#[test]
fn opt_in_and_dead_code() {
    let direct = "export fn f(double x) : double { x * 3.0 + x * 4.0 }";
    let call = "export fn f(double x) : double { vec2_dot(x, x, 3.0, 4.0) }";
    let uses = r#"memory 1; use "std/math"; use "std/vector"; use "std/matrix"; use "std/vector";"#;
    assert!(compile_source(call, Mode::Optimize).is_err());
    let expected = compile_source(direct, Mode::Optimize).unwrap();
    for body in [direct, call] {
        assert_eq!(
            compile_source(&format!("{uses}{body}"), Mode::Optimize).unwrap(),
            expected
        );
    }
}
