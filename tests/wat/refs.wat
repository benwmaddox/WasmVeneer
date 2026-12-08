;; Reference types: funcref and externref values, tables, ref instructions and typed select.
(module
  (type $ii (func (param i32) (result i32)))
  (func $double (type $ii) (i32.mul (local.get 0) (i32.const 2)))
  (func $square (type $ii) (i32.mul (local.get 0) (local.get 0)))
  (table $ops 2 funcref)
  (table $things 1 externref)
  (elem (table $ops) (i32.const 0) func $double $square)
  (global $saved (mut funcref) (ref.null func))
  (elem declare func $double)

  ;; Call through a table slot picked at run time.
  (func (export "call_slot") (param $slot i32) (param $x i32) (result i32)
    (call_indirect $ops (type $ii) (local.get $x) (local.get $slot)))
  ;; table.set / table.get, ref.func and ref.is_null.
  (func (export "swap_in_double") (param $x i32) (result i32)
    (table.set $ops (i32.const 1) (ref.func $double))
    (call_indirect $ops (type $ii) (local.get $x) (i32.const 1)))
  (func (export "slot_is_null") (param $slot i32) (result i32)
    (ref.is_null (table.get $ops (local.get $slot))))
  ;; table.grow with null, then table.size; table.fill.
  (func (export "grow") (result i32)
    (drop (table.grow $ops (ref.null func) (i32.const 3)))
    (table.fill $ops (i32.const 2) (ref.func $square) (i32.const 3))
    (table.size $ops))
  ;; A funcref local and global, and typed select.
  (func (export "pick") (param $c i32) (result i32)
    (local $f funcref)
    (local.set $f (select (result funcref) (ref.func $double) (ref.null func) (local.get $c)))
    (global.set $saved (local.get $f))
    (ref.is_null (global.get $saved)))
  ;; externref passes through.
  (func (export "keep") (param $e externref) (result i32)
    (table.set $things (i32.const 0) (local.get $e))
    (ref.is_null (table.get $things (i32.const 0))))
)
