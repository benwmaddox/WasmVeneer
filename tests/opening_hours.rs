//! examples/opening_hours.vn, run: the answers worked out by hand from its table, and the mistakes its types
//! catch while compiling.

use wasmveneer::{Mode, compile_source};

const SRC: &str = include_str!("../examples/opening_hours.vn");

struct Shop {
    store: wasmi::Store<()>,
    inst: wasmi::Instance,
}

impl Shop {
    fn new(mode: Mode) -> Shop {
        let wasm = compile_source(SRC, mode).unwrap();
        let engine = wasmi::Engine::default();
        let module = wasmi::Module::new(&engine, &wasm[..]).unwrap();
        let mut store = wasmi::Store::new(&engine, ());
        let inst = wasmi::Linker::<()>::new(&engine)
            .instantiate_and_start(&mut store, &module)
            .unwrap();
        Shop { store, inst }
    }

    fn call2(&mut self, name: &str, a: i32, b: i32) -> i32 {
        let f = self
            .inst
            .get_typed_func::<(i32, i32), i32>(&self.store, name)
            .unwrap();
        f.call(&mut self.store, (a, b)).unwrap()
    }

    /// is_open_at with the time written into memory, as a host would.
    fn open_at(&mut self, day: i32, time: &str) -> i32 {
        let mem = self.inst.get_memory(&self.store, "memory").unwrap();
        mem.write(&mut self.store, 4096, time.as_bytes()).unwrap();
        let f = self
            .inst
            .get_typed_func::<(i32, i32, i32), i32>(&self.store, "is_open_at")
            .unwrap();
        f.call(&mut self.store, (day, 4096, time.len() as i32))
            .unwrap()
    }
}

const MON: i32 = 0;
const THU: i32 = 3;
const SAT: i32 = 5;
const SUN: i32 = 6;

fn at(h: i32, m: i32) -> i32 {
    h * 60 + m
}

#[test]
fn answers() {
    for mode in [Mode::Optimize, Mode::Exact] {
        let mut shop = Shop::new(mode);
        // Mon 9:00 to 17:30: open at 9:00, closed at 17:30 itself
        assert_eq!(shop.call2("is_open", MON, at(8, 59)), 0);
        assert_eq!(shop.call2("is_open", MON, at(9, 0)), 1);
        assert_eq!(shop.call2("is_open", MON, at(17, 29)), 1);
        assert_eq!(shop.call2("is_open", MON, at(17, 30)), 0);
        // Thursday is late opening; Sunday is closed; out-of-range input is just "closed"
        assert_eq!(shop.call2("is_open", THU, at(19, 59)), 1);
        assert_eq!(shop.call2("is_open", SUN, at(12, 0)), 0);
        assert_eq!(shop.call2("is_open", 7, at(12, 0)), 0);
        assert_eq!(shop.call2("is_open", MON, -5), 0);

        // text from the host
        assert_eq!(shop.open_at(SAT, "13:45"), 1);
        assert_eq!(shop.open_at(SAT, "14:00"), 0);
        assert_eq!(shop.open_at(MON, "9:00"), 1);
        assert_eq!(shop.open_at(MON, "24:00"), 0);
        assert_eq!(shop.open_at(MON, "25:00"), -1);
        assert_eq!(shop.open_at(MON, "9:5"), -1);
        assert_eq!(shop.open_at(MON, "9:60"), -1);
        assert_eq!(shop.open_at(MON, "a9:00"), -1);

        // until it opens: Mon 8:00 -> 1 hour; Sat 15:00 -> Mon 9:00 (Sunday closed); Sun 10:00 -> Mon 9:00
        assert_eq!(shop.call2("minutes_until_open", MON, at(8, 0)), 60);
        assert_eq!(shop.call2("minutes_until_open", THU, at(19, 0)), 0);
        assert_eq!(
            shop.call2("minutes_until_open", SAT, at(15, 0)),
            2 * 1440 + at(9, 0) - at(15, 0)
        );
        assert_eq!(
            shop.call2("minutes_until_open", SUN, at(10, 0)),
            1440 + at(9, 0) - at(10, 0)
        );

        // 4 days of 8.5 hours, Thursday 11, Saturday 4
        let f = shop
            .inst
            .get_typed_func::<(), i32>(&shop.store, "minutes_per_week")
            .unwrap();
        assert_eq!(f.call(&mut shop.store, ()).unwrap(), 4 * 510 + 660 + 240);
        let f = shop
            .inst
            .get_typed_func::<i32, i32>(&shop.store, "staff_needed")
            .unwrap();
        let staff: Vec<i32> = (0..7)
            .map(|d| f.call(&mut shop.store, d).unwrap())
            .collect();
        assert_eq!(staff, [2, 2, 2, 3, 3, 4, 0]);
        // a number that is not a Weekday: the entry check traps
        assert!(f.call(&mut shop.store, 7).is_err());
        assert!(f.call(&mut shop.store, -1).is_err());
    }
}

fn fails(from: &str, to: &str, part: &str) {
    assert_eq!(
        SRC.matches(from).count(),
        1,
        "{from:?} should be in the example once"
    );
    let e = compile_source(&SRC.replace(from, to), Mode::Optimize).unwrap_err();
    assert!(e.contains(part), "expected {part:?} in: {e}");
}

/// The mistakes the types turn into compile errors.
#[test]
fn mistakes() {
    // a typo in the table
    fails(
        r#""Fri", "9:00", "17:30""#,
        r#""Fri", "9:00", "17:75""#,
        "Clock",
    );
    fails(r#"set_hours("Sat""#, r#"set_hours("Sta""#, "Weekday");
    // a guard left out: the weekday could be anything
    fails(
        "if day < 0 || day > 6 || minute < 0 || minute >= 1440 { return 0; }",
        "if minute < 0 || minute >= 1440 { return 0; }",
        "Weekday",
    );
    // the -1 for "not a time" let through: read_clock's result says it can be -1
    fails(
        "  if t < 0 { return -1; }\n",
        "",
        "`t` can be any number from -1 to 1440",
    );
    // read_clock's range wrong: its body can return 1440
    fails(
        "fn read_clock(text s) : int(-1 to 1440)",
        "fn read_clock(text s) : int(-1 to 1439)",
        "from 0 to 1440, and only -1 to 1439 can be given here",
    );
    // a weekday left out of the match
    fails(
        "    Sat => 4;\n",
        "",
        "match on Weekday leaves out Sat: add it, or an `else` arm",
    );
}

/// The example's own `test` blocks pass, exact and optimized.
#[test]
fn tests_in_source() {
    let results = wasmveneer::run_tests(SRC).unwrap();
    assert_eq!(results.len(), 6);
    for r in results {
        assert_eq!(r.failed, None, "{} ({:?})", r.name, r.mode);
    }
}
