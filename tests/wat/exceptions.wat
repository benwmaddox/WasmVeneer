;; Exception handling: tags, throw, throw_ref and try_table with each clause.
(module
  (import "env" "outside" (tag $outside (param i64)))
  (tag $oops (export "oops") (param i32))
  (tag $pair (param i32 f64))
  (tag $empty)

  ;; Throws $oops with x when x is negative.
  (func $check (export "check") (param $x i32) (result i32)
    (if (i32.lt_s (local.get $x) (i32.const 0))
      (then (throw $oops (local.get $x))))
    (local.get $x))

  ;; catch: the tag's value arrives at the label.
  (func (export "safe") (param $x i32) (result i32)
    (block $caught (result i32)
      (try_table (result i32) (catch $oops $caught)
        (call $check (local.get $x)))
      (return))
    (i32.const 1000)
    (i32.add))

  ;; catch_ref and catch_all_ref carry the exception; throw_ref rethrows it.
  (func (export "again") (param $x i32) (result i32)
    (block $h (result i32 exnref)
      (try_table (result i32) (catch_ref $oops $h)
        (call $check (local.get $x)))
      (return))
    (throw_ref))

  (func (export "any") (param $x i32) (result i32)
    (block $all
      (block $allref (result exnref)
        (try_table (catch $empty $all) (catch_all_ref $allref) (catch_all $all)
          (if (local.get $x) (then (throw $pair (i32.const 1) (f64.const 2.5))))
          (if (i32.eq (local.get $x) (i32.const 2)) (then (throw $empty)))
          (throw $outside (i64.const 7)))
        (return (i32.const 0)))
      (drop)
      (return (i32.const 2)))
    (i32.const 1))

  ;; A try_table with params and no clauses.
  (func (export "plain") (param $a i32) (param $b i32) (result i32 i32)
    (local.get $a)
    (local.get $b)
    (try_table (param i32 i32) (result i32 i32))))
