;; GC types and instructions. wasmi can't run GC code, so this file only round-trips.
(module
  (rec)
  (type $point (struct (field $x (mut f64)) (field $y f64)))
  (type $bytes (array (mut i8)))
  (type $shape (sub (struct (field $sides i32))))
  (type $square (sub final $shape (struct (field $sides i32) (field $side f64))))
  (rec
    (type $node (struct (field $value i32) (field $next (ref null $node))))
    (type $visit (func (param (ref $node)) (result i32))))
  (type $binop (func (param i32 i32) (result i32)))

  (global $origin (ref $point) (struct.new $point (f64.const 0) (f64.const 0)))
  (global $small (ref i31) (ref.i31 (i32.const 7)))
  (table $ops 1 (ref null $binop))
  (elem declare func $add)

  (func $add (type $binop) (local.get 0) (local.get 1) (i32.add))

  (func (export "point") (param $x f64) (param $y f64) (result f64)
    (local $p (ref null $point))
    (local.set $p (struct.new $point (local.get $x) (local.get $y)))
    (struct.set $point $x (local.get $p) (f64.const 1.5))
    (f64.add (struct.get $point $x (local.get $p)) (struct.get $point $y (local.get $p))))

  (func (export "bytes") (param $n i32) (result i32)
    (local $a (ref $bytes))
    (local.set $a (array.new $bytes (i32.const 200) (local.get $n)))
    (array.set $bytes (local.get $a) (i32.const 0) (i32.const 1))
    (array.fill $bytes (local.get $a) (i32.const 1) (i32.const 9) (i32.const 2))
    (i32.add
      (array.get_u $bytes (local.get $a) (i32.const 0))
      (i32.add (array.get_s $bytes (local.get $a) (i32.const 1)) (array.len (local.get $a)))))

  (func (export "fixed") (result i32)
    (array.len (array.new_fixed $bytes 3 (i32.const 1) (i32.const 2) (i32.const 3))))

  (func (export "i31") (param $v i32) (result i32)
    (i31.get_s (ref.i31 (local.get $v))))

  (func (export "sides") (param $s (ref null $shape)) (result i32)
    (struct.get $shape $sides (local.get $s)))

  (func (export "is_square") (param $a anyref) (result i32)
    (ref.test (ref $square) (local.get $a)))

  (func (export "cast") (param $a anyref) (result f64)
    (struct.get $square $side (ref.cast (ref null $square) (local.get $a))))

  (func (export "same") (param $a eqref) (param $b eqref) (result i32)
    (ref.eq (local.get $a) (local.get $b)))

  (func (export "apply") (param $x i32) (result i32)
    (call_ref $binop (local.get $x) (local.get $x) (ref.func $add)))

  (func (export "count") (param $n (ref null $node)) (result i32)
    (block $null
      (return (struct.get $node $value (br_on_null $null (local.get $n)))))
    (i32.const 0))

  (func (export "first") (param $n (ref null $node)) (result (ref null $node))
    (block $found (result (ref $node))
      (br_on_non_null $found (local.get $n))
      (return (ref.null $node))))

  (func (export "as_square") (param $a anyref) (result (ref null $square))
    (block $yes (result (ref $square))
      (drop (br_on_cast $yes anyref (ref $square) (local.get $a)))
      (return (ref.null none))))

  (func (export "not_square") (param $a anyref) (result anyref)
    (block $no (result anyref)
      (drop (br_on_cast_fail $no anyref (ref $square) (local.get $a)))
      (ref.null any)))

  ;; The label takes an int besides the reference: it travels below it.
  (func (export "carry") (param $n i32) (param $r (ref null $node)) (result i32)
    (block $l (result i32)
      (br_on_null $l (local.get $n) (local.get $r))
      (drop)
      (return)))

  (func (export "convert") (param $e externref) (result externref)
    (extern.convert_any (any.convert_extern (local.get $e))))
)
