;; Branches that carry values, branches to an if, and branches to the function body.
(module
  ;; br_if with a value: gives 10 when x is nonzero, else x + 1.
  (func (export "brif_value") (param $x i32) (result i32)
    (block $out (result i32)
      (drop (br_if $out (i32.const 10) (local.get $x)))
      (i32.add (local.get $x) (i32.const 1))))
  ;; br_table with a value.
  (func (export "table_value") (param $i i32) (result i32)
    (block $b (result i32)
      (i32.add
        (block $a (result i32)
          (br_table $a $b $a (i32.const 5) (local.get $i)))
        (i32.const 100))))
  ;; br to an if.
  (func (export "if_label") (param $x i32) (result i32)
    (if $done (result i32) (local.get $x)
      (then (br $done (i32.const 7)))
      (else (i32.const 8))))
  ;; br and br_if to the function body.
  (func (export "body") (param $x i32) (result i32)
    (br_if 0 (i32.const 3) (local.get $x))
    (drop)
    (br 0 (i32.const 4)))
)
