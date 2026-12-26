//! Checked views over layout regions, typed stores and named initialization.
use wasmveneer::{Mode, compile_source};

const SOURCE: &str = r#"
use "std/types";
type Gear = Enum(int,"Sword Shield");
record Hero { int life; uint8 stars; Gear gear; }
type HeroRef = &Hero;
memory 1;
const int PARTY_SIZE=2;
layout { PARTY at 128: PARTY_SIZE*Hero.size; }
array party: HeroRef[PARTY_SIZE] at PARTY;
global mut int calls=0;

fn next(int index): int { calls=calls+1; index }
fn change(HeroRef h) { h.life=h.life+1; h.gear=Gear.Shield; }
export fn prepare(int i):int {
  HeroRef p=party.checked(next(i));
  p.init(stars=7,gear=Gear.Sword,life=12);
  change(p);
  p.life+p.stars+(p.gear as int)+party.count
}
export fn read(int i):int {
  HeroRef p=party.checked(i);
  p.life
}
export fn times():int {calls}
"#;

#[test]
fn arrays_trap_at_both_ends_and_evaluate_the_index_once() {
    for mode in [Mode::Exact, Mode::Optimize] {
        let wasm = compile_source(SOURCE, mode).unwrap();
        let engine = wasmi::Engine::default();
        let m = wasmi::Module::new(&engine, &wasm[..]).unwrap();
        let mut s = wasmi::Store::new(&engine, ());
        let instance = wasmi::Linker::<()>::new(&engine)
            .instantiate_and_start(&mut s, &m)
            .unwrap();
        let start = instance.get_typed_func::<i32, i32>(&s, "prepare").unwrap();
        let read = instance.get_typed_func::<i32, i32>(&s, "read").unwrap();
        let times = instance.get_typed_func::<(), i32>(&s, "times").unwrap();
        assert_eq!(start.call(&mut s, 1).unwrap(), 23);
        assert_eq!(times.call(&mut s, ()).unwrap(), 1);
        assert_eq!(read.call(&mut s, 0).unwrap(), 0);
        assert_eq!(read.call(&mut s, 1).unwrap(), 13);
        for i in [-1, 2, i32::MAX, i32::MIN] {
            assert!(start.call(&mut s, i).is_err());
        }
        assert_eq!(times.call(&mut s, ()).unwrap(), 5);
    }
}

#[test]
fn rejects_bad_views_and_incomplete_or_ill_typed_initializers() {
    for (from, to, diagnostic) in [
        ("party.checked(i)", "party[i]", "party.checked(index)"),
        ("party.checked(i)", "party(i)", "party.checked(index)"),
        (
            "party.checked(i)",
            "party.checked(i,i)",
            "exactly one index",
        ),
        ("HeroRef[PARTY_SIZE]", "HeroRef[3]", "fit in PARTY"),
        ("HeroRef[PARTY_SIZE]", "HeroRef[-1]", "nonnegative"),
        ("HeroRef[PARTY_SIZE]", "Gear[2]", "reference to a record"),
        ("at PARTY;", "at MISSING;", "layout region"),
        ("stars=7,", "", "missing field stars"),
        ("stars=7,", "stars=7,stars=8,", "repeated field stars"),
        ("stars=7,", "typo=7,", "unknown or repeated field typo"),
        ("gear=Gear.Sword", "gear=12", "Gear"),
        ("p.stars", "p.unknown", "no field unknown"),
    ] {
        let err = compile_source(&SOURCE.replace(from, to), Mode::Exact).unwrap_err();
        assert!(err.contains(diagnostic), "{to}: {err}");
    }
}

#[test]
fn block_scoped_references_keep_their_own_fields() {
    let src = r#"
    memory 1;
    record A { int left; }
    record B { int right; }
    type ARef = &A;
    type BRef = &B;
    export fn f(bool choose):int {
      if choose { ARef p=ARef.unchecked(4); p.left=2; p.left }
      else { BRef p=BRef.unchecked(8); p.right=3; p.right }
    }
    "#;
    compile_source(src, Mode::Optimize).unwrap();
}

#[test]
fn empty_views_and_internal_index_are_independent_of_source_names() {
    let src = r#"
    memory 1;
    record Hero { int life; }
    type HeroRef = &Hero;
    layout { index: 4; }
    array empty: HeroRef[0] at index;
    array one: HeroRef[1] at index;
    global mut HeroRef current=0;
    export fn read(int i):int {
      current=one.checked(i);
      current.init(life=11);
      current.life+empty.count
    }
    "#;
    compile_source(src, Mode::Exact).unwrap();
}

#[test]
fn documented_exact_lowering_has_one_checked_call_and_inline_stores() {
    let src = include_str!("../docs/record-arrays.md")
        .split("```vn")
        .nth(1)
        .unwrap()
        .split("```")
        .next()
        .unwrap();
    let bytes = compile_source(src, Mode::Exact).unwrap();
    let wat = wasmveneer::to_wat(&bytes).unwrap();
    assert_eq!(wat.matches("call $array:party:checked").count(), 1, "{wat}");
    let helper = wat
        .split("(func $array:party:checked")
        .nth(1)
        .unwrap()
        .split("(func $heal")
        .next()
        .unwrap();
    for op in ["i32.lt_s", "i32.ge_s", "unreachable", "i32.mul", "i32.add"] {
        assert!(helper.contains(op), "{helper}");
    }
    let stores = wat
        .split("call $array:party:checked")
        .nth(1)
        .unwrap()
        .split("call $heal")
        .next()
        .unwrap();
    assert!(
        !stores.contains("call ") && stores.matches("i32.store").count() == 2,
        "{stores}"
    );
    assert!(stores.contains("i32.store8 offset=4"), "{stores}");
}

#[test]
fn count_only_and_test_only_lookups_add_no_runtime_helpers() {
    let src = r#"
    memory 1;
    record Hero { int life; }
    type HeroRef = &Hero;
    layout { PARTY: 4; }
    array party: HeroRef[1] at PARTY;
    export fn count():int { party.count }
    test "test-only" { HeroRef p=party.checked(0); assert(p.life==0); }
    "#;
    let exact = compile_source(src, Mode::Exact).unwrap();
    let wat = wasmveneer::to_wat(&exact).unwrap();
    assert!(
        !wat.contains("array:") && !wat.contains("unreachable"),
        "{wat}"
    );
    let tests = wasmveneer::run_tests(src).unwrap();
    assert!(!tests.is_empty() && tests.iter().all(|test| test.failed.is_none()));
    let oversized = src.replace("HeroRef[1]", "HeroRef[2]");
    assert!(
        compile_source(&oversized, Mode::Exact)
            .unwrap_err()
            .contains("fit in PARTY")
    );
}
