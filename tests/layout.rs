//! `layout` (memory regions placed for you) and `record` (named fields of something in memory).

use wasmveneer::{Mode, compile_source, decompile_bytes};

fn instance(wasm: &[u8]) -> (wasmi::Store<()>, wasmi::Instance) {
    let engine = wasmi::Engine::default();
    let module = wasmi::Module::new(&engine, wasm).unwrap();
    let mut store = wasmi::Store::new(&engine, ());
    let inst = wasmi::Linker::<()>::new(&engine)
        .instantiate_and_start(&mut store, &module)
        .unwrap();
    (store, inst)
}

const SRC: &str = "
export memory 2;
record Weekday { int name; uint8 weekday; uint16 len; long rest; uint flags; int8 small; }
layout {
  MONTHS: 128;
  WEEKDAYS: 8 * Weekday.size;
  VECTORS align 16: 64;
  INPUT at 1024: 65536;
}
export fn places() : long {
  (MONTHS as long) | (WEEKDAYS as long) << 16L | (VECTORS as long) << 32L | (INPUT as long) << 48L
}
export fn size() : int { Weekday.size }
export fn put(int i, int name, int wd, long rest) {
  int p = WEEKDAYS + i * Weekday.size;
  Weekday[p].name = name;
  Weekday[p].weekday = wd;
  Weekday[p].len = 300;
  Weekday[p].rest = rest;
  Weekday[p].flags = 7u;
  Weekday[p].small = -2;
}
export fn get(int i) : long {
  int p = WEEKDAYS + i * Weekday.size;
  (Weekday[p].name + Weekday[p].weekday + Weekday[p].len + Weekday[p].small) as long + Weekday[p].rest
    + (Weekday[p].flags as long)
}
export fn raw(int at) : long { i64.load(at) }
";

#[test]
fn regions_follow_one_another() {
    for mode in [Mode::Exact, Mode::Optimize] {
        let wasm = compile_source(SRC, mode).unwrap();
        let (mut store, inst) = instance(&wasm);
        let places = inst
            .get_typed_func::<(), i64>(&store, "places")
            .unwrap()
            .call(&mut store, ())
            .unwrap();
        // MONTHS at 0; WEEKDAYS after its 128 bytes; VECTORS after 8 * 20 bytes, moved up to 16; INPUT where placed
        assert_eq!(places, 0 | 128 << 16 | 288 << 32 | 1024 << 48);
        assert_eq!(
            inst.get_typed_func::<(), i32>(&store, "size")
                .unwrap()
                .call(&mut store, ())
                .unwrap(),
            20
        );
    }
}

#[test]
fn fields_read_and_write_in_place() {
    let wasm = compile_source(SRC, Mode::Optimize).unwrap();
    let (mut store, inst) = instance(&wasm);
    let put = inst
        .get_typed_func::<(i32, i32, i32, i64), ()>(&store, "put")
        .unwrap();
    put.call(&mut store, (2, 1000, 255, 1 << 40)).unwrap();
    let get = inst.get_typed_func::<i32, i64>(&store, "get").unwrap();
    // name + weekday (255, unsigned) + len + small (-2, signed) + rest + flags
    assert_eq!(
        get.call(&mut store, 2).unwrap(),
        1000 + 255 + 300 - 2 + (1 << 40) + 7
    );
    // the bytes are where the record says: rest at offset 7 of the third entry
    let raw = inst.get_typed_func::<i32, i64>(&store, "raw").unwrap();
    assert_eq!(raw.call(&mut store, 128 + 2 * 20 + 7).unwrap(), 1 << 40);
    // a field is a load with offset=, as written by hand
    let text = decompile_bytes(&wasm).unwrap();
    assert!(text.contains("i64.store[offset=7]"), "{text}");
    assert!(text.contains("i32.load8_u[offset=4]"), "{text}");
}

#[test]
fn layout_refuses_overlap() {
    let e = compile_source(
        "export memory 1;\nlayout { A: 100; B at 64: 8; }\nexport fn f() : int { B }\n",
        Mode::Optimize,
    )
    .unwrap_err();
    assert!(
        e.contains("layout: B is placed at an address inside A"),
        "{e}"
    );
}

#[test]
fn record_errors() {
    let e = compile_source(
        "record R { int x; }\nexport fn f(int p) : int { R[p].y }\n",
        Mode::Optimize,
    )
    .unwrap_err();
    assert!(e.contains("record R has no field y"), "{e}");
    let e = compile_source("record R { bool b; }\n", Mode::Optimize).unwrap_err();
    assert!(e.contains("a record field is int, uint"), "{e}");
    let e = compile_source("record R { int size; }\n", Mode::Optimize).unwrap_err();
    assert!(e.contains("no field may be called size"), "{e}");
}

/// `record` and `layout` are words only where they start one: they still work as names.
#[test]
fn record_and_layout_still_names() {
    let wasm = compile_source(
        "export fn f(int record, int layout) : int { record + layout }\n",
        Mode::Optimize,
    )
    .unwrap();
    let (mut store, inst) = instance(&wasm);
    assert_eq!(
        inst.get_typed_func::<(i32, i32), i32>(&store, "f")
            .unwrap()
            .call(&mut store, (2, 3))
            .unwrap(),
        5
    );
}

/// A region's `.size` and `.end`, and the checks made once addresses are known: each region fits in the memory,
/// and no data runs from one region past its end.
#[test]
fn layout_sizes_and_checks() {
    let wasm = compile_source(
        "export memory 1;\nlayout { TABLE: 28; INPUT at 4096: 1024; }\nbuild { i32.store(TABLE + 24, 7); }\n\
         export fn f() : int { INPUT.size + INPUT.end * 10 + TABLE.end * 100000 }\n",
        Mode::Optimize,
    )
    .unwrap();
    let (mut store, inst) = instance(&wasm);
    assert_eq!(
        inst.get_typed_func::<(), i32>(&store, "f")
            .unwrap()
            .call(&mut store, ())
            .unwrap(),
        1024 + 5120 * 10 + 28 * 100000
    );
    let e = compile_source(
        "export memory 1;\nlayout { TABLE: 28; INPUT at 4096: 1024; }\nbuild { i64.store(TABLE + 24, -1L); }\n",
        Mode::Optimize,
    )
    .unwrap_err();
    assert!(
        e.contains("layout: data at 24 to 32 runs past the end of TABLE (0 to 28), into bytes no region holds"),
        "{e}"
    );
    let e = compile_source(
        "export memory 1;\nlayout { INPUT at 65000: 1024; }\n",
        Mode::Optimize,
    )
    .unwrap_err();
    assert!(
        e.contains("layout: INPUT is 65000 to 66024, past the memory's 65536 bytes (1 page)"),
        "{e}"
    );
}

#[test]
fn typed_record_addresses_keep_nominal_identity_and_erase_to_offsets() {
    let defs = "memory 1; record Health { int hp; } record Mana { int mp; }
                type HeartPtr = &Health; type ManaPtr = &Mana;";
    let functions = "fn heal(HeartPtr p) { Health[p].hp = Health[p].hp + 2; }
                     export fn f(int p):int {
                         HeartPtr h = HeartPtr.unchecked(p);
                         Health[h].hp = 40; heal(h); Health[p].hp
                     }";
    for mode in [Mode::Exact, Mode::Optimize] {
        let bytes = compile_source(&format!("{defs}{functions}"), mode).unwrap();
        let (mut store, inst) = instance(&bytes);
        assert_eq!(
            inst.get_typed_func::<i32, i32>(&store, "f")
                .unwrap()
                .call(&mut store, 16)
                .unwrap(),
            42
        );
        for bad in [
            "fn bad(ManaPtr p):int { Health[p].hp }",
            "fn bad(ManaPtr p) { Health[p].hp = 3; }",
            "fn bad(ManaPtr p) { heal(p); }",
        ] {
            let error = compile_source(&format!("{defs}{functions}{bad}"), mode).unwrap_err();
            assert!(error.contains("ManaPtr"), "{error}");
        }
    }
    assert!(
        compile_source("type Unknown = &Missing;", Mode::Exact)
            .unwrap_err()
            .contains("record")
    );
}

#[test]
fn independent_layout_blocks_cannot_alias_or_wrap() {
    for mode in [Mode::Exact, Mode::Optimize] {
        let first = "memory 1; layout { A at 64: 16; }";
        compile_source(&format!("{first} layout {{ B at 32: 32; }}"), mode).unwrap();
        compile_source(&format!("{first} layout {{ EMPTY at 65: 0; }}"), mode).unwrap();
        let err = compile_source(&format!("{first} layout {{ B at 63: 2; }}"), mode).unwrap_err();
        assert!(
            err.contains("overlaps") && err.contains("A") && err.contains("B"),
            "{err}"
        );
        for bad in ["at 8: -1", "at -1: 1", "at 2147483647: 10"] {
            assert!(compile_source(&format!("memory 1; layout {{ BAD {bad}; }}"), mode).is_err());
        }
    }
}
