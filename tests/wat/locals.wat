;; Where the decompiler declares locals: near their first use.
(module
  (func (export "places") (param $n i32) (result i32)
    (local $total i32) (local $i i32) (local $tmp i32) (local $unused i64)
    ;; $total and $i are set first: they fold into their declarations.
    (local.set $total (i32.const 0))
    (local.set $i (i32.const 0))
    (block $done
      (loop $next
        (br_if $done (i32.ge_s (local.get $i) (local.get $n)))
        ;; $tmp is only used in the loop, set before it is read.
        (local.set $tmp (i32.mul (local.get $i) (local.get $i)))
        (local.set $total (i32.add (local.get $total) (local.get $tmp)))
        (local.set $i (i32.add (local.get $i) (i32.const 1)))
        (br $next)))
    (local.get $total))

  (func (export "inner") (param $c i32) (result i32)
    (local $x i32)
    ;; $x is only used in one branch, and read before any write there.
    (if (result i32) (local.get $c)
      (then (local.set $x (i32.add (local.get $x) (i32.const 1))) (local.get $x))
      (else (i32.const 0))))
)
