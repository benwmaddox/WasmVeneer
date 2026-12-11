//! Random programs against the range proofs (usertypes.rs, "Proving a plain number is a value of a type").
//!
//! Each program has guards, assignments, early returns, loops with breaks and continues, and one place where a plain expression is given
//! to a Range type. The compiler is asked what range it claims there (by giving it a type nothing fits, whose
//! error names the range), then the program is built with exactly that range and run on many inputs: every value
//! that reaches that place must be inside the range, or the proof was wrong.
//!
//! PROOF_FUZZ=n runs n programs instead of the default (each seed gives the same program every time).

use wasmveneer::{Mode, compile_source};

/// A small fast random number generator (xorshift), so the same seed gives the same programs.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

/// Numbers where arithmetic goes wrong: edges of masks, shifts and int's ends.
const EDGES: &[i64] = &[
    0,
    1,
    -1,
    2,
    3,
    5,
    7,
    8,
    13,
    31,
    32,
    33,
    63,
    64,
    65,
    100,
    127,
    128,
    255,
    256,
    1000,
    65535,
    65536,
    -128,
    -2,
    -64,
    -65,
    2147483647,
    -2147483648,
    2147483646,
    -2147483647,
    1073741824,
];

struct Gen {
    rng: Rng,
    /// whether the checked place is written yet
    placed: bool,
    /// loop depth: i is the outer counter, j the inner
    loops: usize,
    /// The loops around the statement being written: each one's counter and step, innermost last.
    steps: Vec<(&'static str, usize)>,
    /// When the checked place calls a function instead: its expression, for `fn h(...) : int(HLO to HHI)`
    helper: Option<String>,
}

impl Gen {
    fn lit(&mut self) -> String {
        let v = if self.rng.chance(70) {
            EDGES[self.rng.below(EDGES.len())]
        } else {
            (self.rng.next() % 300) as i64 - 100
        };
        if v < 0 {
            format!("({v})")
        } else {
            v.to_string()
        }
    }

    fn var(&mut self) -> String {
        ["x", "y", "i", "j"][self.rng.below(4)].to_string()
    }

    fn expr(&mut self, depth: usize) -> String {
        if depth == 0 || self.rng.chance(25) {
            return if self.rng.chance(60) {
                self.var()
            } else {
                self.lit()
            };
        }
        let a = self.expr(depth - 1);
        match self.rng.below(16) {
            0 => format!("({a} + {})", self.expr(depth - 1)),
            1 => format!("({a} - {})", self.expr(depth - 1)),
            2 => format!("({a} * {})", self.expr(depth - 1)),
            3 | 4 => format!("({a} & {})", self.expr(depth - 1)),
            5 => format!("({a} | {})", self.expr(depth - 1)),
            6 => format!("({a} ^ {})", self.expr(depth - 1)),
            7 => format!("({a} % {})", self.expr(depth - 1)),
            8 => format!("({a} / {})", self.expr(depth - 1)),
            9 => format!("({a} << {})", self.rng.below(34)),
            10 => format!("({a} >> {})", self.rng.below(34)),
            11 => format!("i32.shr_u({a}, {})", self.rng.below(34)),
            12 => format!("i32.rem_u({a}, {})", self.expr(depth - 1)),
            13 => format!("(-{a})"),
            14 => format!("(({a} < {}) as int)", self.expr(depth - 1)),
            _ => format!(
                "(if {} {{ {a} }} else {{ {} }})",
                self.cond(1),
                self.expr(depth - 1)
            ),
        }
    }

    fn cond(&mut self, depth: usize) -> String {
        if depth > 0 && self.rng.chance(35) {
            let a = self.cond(depth - 1);
            let b = self.cond(depth - 1);
            return match self.rng.below(3) {
                0 => format!("({a} && {b})"),
                1 => format!("({a} || {b})"),
                _ => format!("!({a})"),
            };
        }
        let v = self.var();
        let c = if self.rng.chance(80) {
            self.lit()
        } else {
            self.expr(1)
        };
        match self.rng.below(8) {
            0 => format!("{v} < {c}"),
            1 => format!("{v} <= {c}"),
            2 => format!("{v} > {c}"),
            3 => format!("{v} >= {c}"),
            4 => format!("{v} == {c}"),
            5 => format!("{v} != {c}"),
            6 => format!("i32.lt_u({v}, {c})"),
            _ => format!("i32.le_u({v}, {c})"),
        }
    }

    /// The checked place: the expression given to R, and a note in `bad` if its value is outside A to B.
    fn check(&mut self) -> String {
        self.placed = true;
        let e = self.expr(3);
        // sometimes the value comes from a function whose result has a range: the function's body is held to
        // it, and the place learns it from the call
        if self.rng.chance(30) {
            self.helper = Some(e);
            return "R r = h(x, y, i, j); if (r as int) < LO || (r as int) > HI { bad = 1; }"
                .into();
        }
        format!("R r = {e}; if (r as int) < LO || (r as int) > HI {{ bad = 1; }}")
    }

    fn stmts(&mut self, n: usize, depth: usize) -> Vec<String> {
        let mut out = vec![];
        for _ in 0..n {
            if !self.placed && self.rng.chance(20) {
                out.push(self.check());
            }
            out.push(self.stmt(depth));
        }
        out
    }

    fn assign(&mut self) -> String {
        // (only x and y: the counters change only by their loop, so every loop ends)
        let v = ["x", "y"][self.rng.below(2)];
        format!("{v} = {};", self.expr(2))
    }

    fn stmt(&mut self, depth: usize) -> String {
        // inside a loop: leave it, start its next turn (stepping its counter first, so every loop ends), or step
        // a counter early; these test what the walk forgets when a turn ends some other way than at the bottom
        if let Some(&(c, step)) = self.steps.last()
            && self.rng.chance(25)
        {
            return match self.rng.below(3) {
                0 => format!("if {} {{ break; }}", self.cond(2)),
                1 => format!("if {} {{ {c} = {c} + {step}; continue; }}", self.cond(2)),
                _ => format!("{c} = {c} + {};", 1 + self.rng.below(3)),
            };
        }
        let pick = self
            .rng
            .below(if depth > 0 && self.loops < 2 { 9 } else { 7 });
        let body = |g: &mut Gen| {
            if depth > 0 && g.rng.chance(40) {
                {
                    let n = 1 + g.rng.below(2);
                    g.stmts(n, depth - 1).join(" ")
                }
            } else {
                g.assign()
            }
        };
        match pick {
            0 | 1 => self.assign(),
            2 => format!("if {} {{ return bad; }}", self.cond(2)),
            3 => format!(
                "if {} {{ return bad; }} else {{ {} }}",
                self.cond(2),
                body(self)
            ),
            4 => format!(
                "if {} {{ {} }} else {{ return bad; }}",
                self.cond(2),
                body(self)
            ),
            5 => format!(
                "if {} {{ {} }} else {{ {} }}",
                self.cond(2),
                body(self),
                body(self)
            ),
            6 => format!("if {} {{ {} }}", self.cond(2), body(self)),
            _ => {
                let c = if self.loops == 0 { "i" } else { "j" };
                self.loops += 1;
                let limit = self.rng.below(80) as i64 - 10;
                let step = 1 + self.rng.below(5);
                let start = if self.rng.chance(50) {
                    format!("{c} = {};", self.lit())
                } else {
                    String::new()
                };
                let n = 1 + self.rng.below(3);
                self.steps.push((c, step));
                let inner = self.stmts(n, depth - 1).join(" ");
                self.steps.pop();
                self.loops -= 1;
                format!("{start} while {c} < {limit} {{ {inner} {c} = {c} + {step}; }}")
            }
        }
    }

    fn program(&mut self) -> String {
        self.placed = false;
        self.loops = 0;
        self.steps.clear();
        self.helper = None;
        let n = 1 + self.rng.below(4);
        let mut body = self.stmts(n, 2);
        if !self.placed {
            body.push(self.check());
        }
        let helper = match &self.helper {
            Some(e) => format!("fn h(int x, int y, int i, int j) : int(HLO to HHI) {{ {e} }}\n"),
            None => String::new(),
        };
        format!(
            "use \"std/types\";\ntype R = Range(LO, HI);\n{helper}export fn f(int x, int y) : int {{\n  int bad = 0;\n  int i = 0;\n  int j = 0;\n  {}\n  bad\n}}\n",
            body.join("\n  ")
        )
    }
}

/// The range in an error such as "`x & 7` can be any number from 0 to 7, and an R is ...".
fn claimed(e: &str) -> Option<(i64, i64)> {
    // (for one value, a range in a signature says "`e` is 5, outside ..." or "5 is outside ...")
    if let Some(before) = e
        .split(" is outside ")
        .next()
        .filter(|_| e.contains(" is outside "))
    {
        let v: i64 = before
            .rsplit([' ', ','])
            .find(|w| !w.is_empty())?
            .parse()
            .ok()?;
        return Some((v, v));
    }
    if let Some(after) = e.split("` is ").nth(1).filter(|a| a.contains(", outside ")) {
        let v: i64 = after.split(',').next()?.parse().ok()?;
        return Some((v, v));
    }
    let rest = e.split("can be any number ").nth(1)?;
    let rest = rest.split(',').next()?;
    let nums: Vec<i64> = rest.split(' ').filter_map(|w| w.parse().ok()).collect();
    match nums.as_slice() {
        [v] => Some((*v, *v)),
        [a, b] => Some((*a, *b)),
        _ => None,
    }
}

fn run(wasm: &[u8], x: i32, y: i32) -> Option<i32> {
    let mut config = wasmi::Config::default();
    config.consume_fuel(true);
    let engine = wasmi::Engine::new(&config);
    let module = wasmi::Module::new(&engine, wasm).unwrap();
    let mut store = wasmi::Store::new(&engine, ());
    store.set_fuel(10_000_000).unwrap();
    let inst = wasmi::Linker::<()>::new(&engine)
        .instantiate_and_start(&mut store, &module)
        .unwrap();
    let f = inst.get_typed_func::<(i32, i32), i32>(&store, "f").unwrap();
    // (a trap, such as a division by zero, means the value never reached the place)
    f.call(&mut store, (x, y)).ok()
}

#[test]
fn range_proofs_hold_on_random_programs() {
    // wasmi 2.0.5 uses native stack for each call a loop makes until the loop ends (here, until the fuel runs
    // out), so a program calling a function in a long loop needs far more stack than a test thread has
    std::thread::Builder::new()
        .stack_size(1 << 30)
        .spawn(random_programs)
        .unwrap()
        .join()
        .unwrap();
}

fn random_programs() {
    let count: u64 = std::env::var("PROOF_FUZZ")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1500);
    let (mut proved, mut unknown, mut refused, mut calls) = (0, 0, 0, 0);
    for seed in 1..=count {
        let mut g = Gen {
            rng: Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1),
            placed: false,
            loops: 0,
            steps: vec![],
            helper: None,
        };
        let mut src = g.program();
        if src.contains("HLO") {
            // what the compiler claims for the function's expression on its own, as its result's range
            let probe = src
                .replace("HLO to HHI", "2147483647 to 2147483647")
                .replace("LO", "0")
                .replace("HI", "0");
            let (a, b) = match compile_source(&probe, Mode::Exact) {
                Err(e) if e.contains("in fn h:") => match claimed(&e) {
                    Some(r) => r,
                    None => {
                        unknown += 1;
                        continue;
                    }
                },
                // (h's expression is exactly 2147483647)
                _ => (2147483647, 2147483647),
            };
            src = src.replace("HLO to HHI", &format!("{a} to {b}"));
        }
        // a range nothing fits makes the compiler say what range it claims
        let ask = src
            .replace("Range(LO, HI)", "Range(2147483647, 2147483647)")
            .replace("LO", "0")
            .replace("HI", "0");
        let Err(e) = compile_source(&ask, Mode::Exact) else {
            // (the expression is exactly 2147483647: nothing to learn)
            continue;
        };
        let Some((lo, hi)) = claimed(&e) else {
            unknown += 1;
            continue;
        };
        if lo <= -2147483648 && hi >= 2147483647 {
            unknown += 1;
            continue;
        }
        let built = src
            .replace("Range(LO, HI)", &format!("Range({lo}, {hi})"))
            .replace("LO", &format!("({lo})"))
            .replace("HI", &format!("({hi})"));
        // (refusing is over-caution, not a wrong proof: an `if` hands R to each branch, and a literal in one
        // is checked on its own, so `if c { 87 } else { x & 2 }` is refused even where 87 cannot happen)
        let Ok(wasm) = compile_source(&built, Mode::Exact) else {
            refused += 1;
            continue;
        };
        proved += 1;
        if built.contains("fn h(") {
            calls += 1;
        }
        let mut inputs: Vec<(i32, i32)> = vec![];
        for &a in EDGES {
            inputs.push((a as i32, g.rng.next() as i32));
            inputs.push((g.rng.next() as i32, a as i32));
        }
        for _ in 0..60 {
            let small = |r: &mut Rng| (r.next() % 400) as i32 - 200;
            inputs.push((small(&mut g.rng), small(&mut g.rng)));
            inputs.push((g.rng.next() as i32, g.rng.next() as i32));
        }
        for (x, y) in inputs {
            if run(&wasm, x, y) == Some(1) {
                panic!(
                    "seed {seed}: a value outside the claimed range {lo} to {hi} reached the place, with x = {x}, y = {y}:\n{built}"
                );
            }
        }
    }
    eprintln!(
        "{count} programs: {proved} with a range claimed and checked ({calls} through a call to a function \
         whose result has a range), {unknown} with none, {refused} refused"
    );
    assert!(
        proved > count / 10,
        "too few programs had a range to check: {proved}"
    );
}
