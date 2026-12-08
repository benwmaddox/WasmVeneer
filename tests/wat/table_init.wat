;; A table whose slots start as a function instead of null.
(module
  (type $ii (func (param i32) (result i32)))
  (func $square (type $ii) (i32.mul (local.get 0) (local.get 0)))
  (table $filled 3 funcref (ref.func $square))
  (func (export "filled") (param $x i32) (result i32)
    (call_indirect $filled (type $ii) (local.get $x) (i32.const 2)))
)
