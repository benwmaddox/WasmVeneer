;; Blocks and loops with params and several results (multi-value).
(module
  (type $pair (func (result i32 i32)))
  ;; Takes two values and gives their sum and difference.
  (func (export "sumdiff") (param $a i32) (param $b i32) (result i32 i32)
    (local.get $a) (local.get $b)
    (block (param i32 i32) (result i32 i32)
      (call $both)))

  (func $both (param i32 i32) (result i32 i32)
    (i32.add (local.get 0) (local.get 1))
    (i32.sub (local.get 0) (local.get 1)))

  ;; A block that gives two values, added afterwards.
  (func (export "two") (param $x i32) (result i32)
    (block (result i32 i32)
      (if (i32.eqz (local.get $x))
        (then (br 1 (local.get $x) (i32.const 10))))
      (i32.const 1) (i32.const 2))
    (i32.add))

  ;; Counts down with the counter carried by the loop, not stored in a local.
  (func (export "sum_to") (param $n i32) (result i32)
    (local $acc i32)
    (local.get $n)
    (loop $top (param i32)
      (local.set $n)
      (local.set $acc (i32.add (local.get $acc) (local.get $n)))
      (br_if $top (i32.sub (local.get $n) (i32.const 1)) (i32.gt_s (local.get $n) (i32.const 1)))
      (drop))
    (local.get $acc))

  ;; A block with no params and one result, written with a function type.
  (func (export "named") (result i32)
    (block (type $one) (i32.const 7)))
  (type $one (func (result i32)))

  ;; The same signature as $pair, which comes first.
  (func (export "pair") (result i32 i32)
    (block (type $pair) (i32.const 3) (i32.const 4)))

  ;; An if with params: each branch starts with them.
  (func (export "pick") (param $c i32) (param $a i32) (param $b i32) (result i32)
    (local.get $a) (local.get $b)
    (if (param i32 i32) (result i32) (local.get $c)
      (then (i32.sub))
      (else (i32.add))))

  ;; An if that gives three values.
  (func (export "three") (param $c i32) (result i32 i64 i32)
    (if (result i32 i64 i32) (local.get $c)
      (then (i32.const 1) (i64.const 2) (i32.const 3))
      (else (i32.const -1) (i64.const -2) (i32.const -3))))

  ;; br_if with two values: they stay when the branch is not taken.
  (func (export "brif2") (param $c i32) (result i32)
    (block (result i32 i32)
      (br_if 0 (i32.const 1) (i32.const 2) (local.get $c))
      (i32.mul)
      (i32.const 100))
    (i32.add))

  ;; An if with params and no else passes them through when false.
  (func (export "maybe_inc") (param $c i32) (param $x i32) (result i32)
    (local.get $x)
    (if (param i32) (result i32) (local.get $c)
      (then (i32.const 1) (i32.add))))
)
