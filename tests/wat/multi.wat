;; Functions that give several values (the multi-value proposal).
(module
  (import "env" "pair" (func $pair (param i32) (result i32 i64)))
  (func $divmod (export "divmod") (param $a i32) (param $b i32) (result i32 i32)
    (i32.div_u (local.get $a) (local.get $b))
    (i32.rem_u (local.get $a) (local.get $b)))

  (func $swap (param i32 i32) (result i32 i32)
    (local.get 1) (local.get 0))

  ;; Both values used, in order.
  (func (export "sum_divmod") (param $a i32) (param $b i32) (result i32)
    (call $divmod (local.get $a) (local.get $b))
    (i32.add))

  (func (export "swap_sub") (param $a i32) (param $b i32) (result i32)
    (call $swap (local.get $a) (local.get $b))
    (i32.sub))

  ;; Passed straight on as a function's two results.
  (func (export "forward") (param $a i32) (param $b i32) (result i32 i32)
    (call $swap (local.get $a) (local.get $b)))

  ;; return and br with two values.
  (func (export "early") (param $x i32) (result i32 i32)
    (block
      (br_if 0 (i32.ne (local.get $x) (i32.const 2)))
      (return (i32.const 1) (i32.const 2)))
    (block
      (br_if 0 (i32.ne (local.get $x) (i32.const 1)))
      (br 1 (i32.const 5) (i32.const 6)))
    (i32.const 3) (i32.const 4))

  ;; One value kept, one dropped.
  (func (export "first") (param $a i32) (param $b i32) (result i32)
    (call $divmod (local.get $a) (local.get $b))
    (drop))
)
