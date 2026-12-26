# WasmVeneer

A thin, nicer syntax over WebAssembly. Source compiles to a wasm binary (and wat),
and wasm or wat decompiles back to source that compiles to the same bytes.

```
fn multiply(int a, int b) : int {
  a * b
}
```

The [Klondike example](examples/klondike/) is a playable browser game with a small Canvas 2D host.

[Cape Pines](examples/minigolf/) is a 3D mini golf game with a WebGL 2 host.

[Tideglass](examples/reef/) uses multiple WasmVeneer files to simulate a reef.
[Bellwake](examples/bellwake/) is a third-person platformer with a harbor, 12 islands,
a level editor, a Blender asset converter and deterministic campaign replays.
The separate [Bellwake Field Labs](examples/bellwake-labs/) let you compare
movement and camera settings on 12 practice courses without changing campaign saves.

## Projects and optional libraries

Use `use "island";` to share declarations from a sibling file or
`use "movement/physics" as physics;` to call `physics.step(dt)` through a local
namespace. Relative paths start at the importing file. Build the entry file
with the usual CLI. The compiler resolves each dependency once, checks for
cycles and optimizes the project as one module. See [project imports](docs/modules.md)
for visibility, diagnostics and the Rust API.

The [optional libraries](docs/libraries.md) cover arenas, reusable slots, seeded
random numbers, quaternions, geometry, joint animation, spatial cells, culling,
collision, camera movement and spatial sound. Choose individual libraries with
`use "std/geometry";` or `use "game/camera";`. Unused helpers disappear from
optimized builds.

## Commands

```
cargo run -- build file.vn [-o out.wasm]
cargo run -- wat file.vn
cargo run -- test file.vn          (run its `test` blocks, exact and optimized)
cargo run -- glue file.vn --text-at INPUT   (TypeScript wrappers for the exports)
cargo run -- report file.vn        (ranked opportunities and tradeoffs)
cargo run -- report file.vn --verbose    (full analysis and optimizer decisions)
cargo run -- report file.vn --proofs     (summary plus validation and range proofs)
cargo run -- report file.vn --json       (structured data for tools)
cargo run -- report file.vn --compare-goals  (balanced, size and speed side by side)
cargo run -- report file.vn --wasm-opt   (compared with Binaryen's wasm-opt -Oz and -O3)
cargo run -- build file.vn --count       (counters on each loop, for report --counts)
cargo run -- decompile file.wasm   (or file.wat)
cargo run -- decompile file.wasm --readable
cargo run -- decompile file.wasm --functions
cargo run -- decompile file.wasm --calls 3
cargo run -- decompile file.wasm --function resize --wrapper glue.js
cargo run -- roundtrip file        (.vn, .wasm or .wat)
```

## The language

Types are strict: nothing converts on its own, and every conversion is written with `as`.

**Types.** `bool`, `int`, `uint` (i32), `long`, `ulong` (i64), `float` (f32), `double` (f64).
Signed and unsigned share a wasm type. The sign picks the instruction:
`/` on `int` is `i32.div_s`, on `uint` it is `i32.div_u`. The same goes for `%`, `>>`, `<`, `<=`, `>` and `>=`.

**bool.** Comparisons give `bool`. `if`, `while`, `br_if` and `select` need a `bool`,
so write `x != 0` rather than `x` (it costs nothing: wasm already treats nonzero as true).
`!b`, `a && b` and `a || b` (both skip the right side when they can), and `&`, `|`, `^`,
`==`, `!=` on two bools. `b as int` gives 0 or 1. Externally callable functions
normalize boolean parameters before local initializers run. Direct calls to imports
returning one boolean also normalize a nonzero host value to 1.

**Operators** follow Rust's precedence: `* / %`, `+ -`, `<< >>`, `&`, `^`, `|`, comparisons, `&&`, `||`.
`-x`, `!b`, `x as long`. Both sides of an operator must have the same type.

**Literals** have a fixed type: `2` is `int`, `2.0` is `double`. Suffixes pick others:
`5u`, `5L`, `5uL`, `1.5f`, `5f`, `1.5d`, and `true`/`false`.
So with `x: long`, write `x * 2L`; `x * 2` is an error that suggests the fix.
Special floats: `float.inf`, `double.nan`, `float.nan:0x1`.

**Conversions** with `as`: between all number types (extend, wrap, convert, truncate,
promote, demote), and from `bool` to integer types. Nothing converts to `bool`; compare instead.
Bit-for-bit conversions are instruction calls: `f32.reinterpret_i32(x)`.

**Wasm instructions can also be called as functions**: `i32.popcnt(x)`, `i32.div_u(a, b)`,
`f64.sqrt(x)`, `select(a, b, cond)`, `memory.grow(1)`. This covers the core number
instructions, conversions, sign extension, saturating truncation, loads and stores,
`memory.size` and `memory.grow` (the list is in `src/ops.rs`). SIMD, bulk memory,
reference types and atomics are not in it yet.
Loads and stores take options: `i32.load[offset=16, align=1](p)`.

**Functions** return their last expression. A local is declared anywhere in the body
and is visible from there to the end of its block:

```
export fn sum(int n) : int {
  int i = 0;
  int total = 0;
  while i < n {
    total = total + i;
    i = i + 1;
  }
  total
}
```

**Control flow**: `if`/`else` (also as a value), `while` with `break`/`continue`
(labels: `while 'outer c { ... break 'outer; }`), `return`.
Raw wasm structure is available too:
`block 'L : int { ... br 'L value; ... }`, `loop 'L { ... }`, `br_if 'L c;`,
`br_table ['a, 'b] 'default index;`, `unreachable;`, `nop;`, `(x := e)` (local.tee).
Branches can carry values: `br_if 'L v if c` gives `v` when it does not jump, and
`br_table ['a] 'b v, index;`. An `if` takes a label when a branch targets it
(`if 'L c { ... }`), and `'fn` is the function body (`br 'fn v;`).

Separate blocks may reuse a typed local name, even with different types. For example,
`if c { int x = 1; log(x); } else { int x = 2; log(x); }` declares two locals.
Each has its own storage and may have a distinct name when decompiled. Redeclaring
an active local or parameter is an error. The rules for `let` and block parameters are unchanged.

Wasm locals belong to the whole function, so a declaration inside a loop does not reset
the local on each pass: `int x;` is zero only before its first assignment. Locals are
numbered in the order they are declared.

**Stack values**: `let s = e;` names a value computed at that point. It can be used
anywhere after its `let`, in its block and blocks inside it:

```
let more = n > 9;   // computed first
n = n / 10;         // then n changes
br_if 'again more;  // then the earlier result is used
```

When each `let` is used once, in the order the values were made, at the start of its
statement, the value stays on the wasm stack with no local. That is how optimizers such
as wasm-opt shape code, so decompiled output uses it. Any other use (twice, out of
order, after other code, inside a nested block) stores the value in a local instead.
A `let` that is never used is an error.

**Decompiling** declares each local right before its first use, in the innermost block
that holds every use, and folds a first assignment into the declaration (`int x = e;`).
A declaration with no value is kept out of loops. Because locals are numbered in
declaration order, a local the original numbers early moves up when needed, so
optimized code may still declare several locals together.

**Several values**: a function can give more than one value. `(a, b)` writes them,
and `let` names them:

```
fn divmod(uint a, uint b) : (uint, uint) {
  (a / b, a % b)
}

fn digits(uint n) : uint {
  let q, r = divmod(n, 10u);
  q + r
}
```

`return (a, b);` and `br 'fn (a, b);` carry several values too, and a call that gives
several can be returned or passed straight on. Anywhere else a value with several parts
is an error that says how to name them.

Blocks, loops and ifs can take params and give several results. A param is computed
before the block and is a stack value inside it; a branch to a loop carries its params,
so a loop can keep a counter on the stack:

```
loop 'next (int k = n) {
  i = k;
  total = total + i;
  br_if 'next i - 1 if i > 1;
}

if (int x = a, int y = b) add : int { x + y } else { x - y }

let lo, hi = block 'done : (int, int) { ... br 'done (a, b); ... };
```

`as T` after the results names a declared function type, when a block should use it
(`block 'L : int as T { ... }`). `br_if 'L (a, b) if c` and `br_on_null 'L (a, r)` carry
several values the same way. See [examples/multi_value.vn](examples/multi_value.vn).

**References**: `funcref` and `externref` (nullable), `ref func` and `ref extern` (never null),
and the GC names such as `anyref`. A non-null reference fits where a nullable one is expected.
`ref.null[func]()`, `ref.func[f]()`, `ref.is_null(r)` (a `bool`), `ref.as_non_null(r)`,
`table.get(i)`, `table.set(i, r)`, `table.grow(r, n)`, `table.fill(i, r, n)` (add `table=t` for
another table), and `select[funcref](a, b, c)` for references. Tables can start full:
`table ops : funcref[4] = ref.func[f]();`.

**GC types** (see `examples/gc.vn`): structs, arrays and function types that reference each
other by name. `ref Point` is never null; `ref null Point` may be.

```
rec {                                   // types that name each other go in one rec group
  type Node = struct { int value; ref null Node next; };
}
open type Shape = struct { int sides; };   // open: other types may extend it
type Square : Shape = struct { int sides; mut double side; };
type Bytes = array<mut byte>;            // byte and short are packed 8- and 16-bit fields
```

A `Square` fits where a `Shape` is expected; going the other way needs a cast. The
instructions are calls with the type (and field) in brackets: `struct.new[Node](v, next)`,
`struct.get[Square, side](s)`, `struct.set[Square, side](s, 2.0)` (only on `mut` fields),
`array.new[Bytes](0, n)`, `array.get_u[Bytes](b, i)`, `array.len(b)`, `ref.test[ref Square](a)`
(a `bool`), `ref.cast[ref null Square](a)`, `ref.eq(a, b)`, `ref.i31(v)`, `i31.get_s(r)`,
`call_ref[BinOp](x, y, f)`, `any.convert_extern(e)`.

Branches on references: `br_on_null 'L r` jumps when `r` is null and otherwise gives it, never
null; `br_on_non_null 'L r;` jumps carrying `r` when it is not null; `br_on_cast[anyref, ref Square]
'L r` jumps carrying `r` when it is a `Square` and otherwise gives it; `br_on_cast_fail[...]` is
the opposite.

**Custom sections** are kept: `module "name";` is the module's name, `custom "producers" = "...";`
holds a custom section's bytes, and `custom "name";` marks where the name section goes when
other custom sections come first.

**Module items**:

```
export memory 1, 16;              // min and max pages; export name "memory"
memory big 1L, 16L;               // 64-bit addresses: loads take long, memory.size() gives long
memory bytes 1 page 1;            // a custom page size, in bytes
table t : funcref[1L];            // a table with 64-bit indexes
export global mut int count = 0;  // global mut int; export it as "count"
import "env" "log" fn log(int v);
export "other_name" fn f() { }
```

**Data** puts bytes in memory at a fixed address; `\xx` is a byte in hex. Strings joined with
`+` make one, so a long table can be split into lines with comments between them:

```
data mem[0] =
  // month table: [name, month number]
  "Jan\01" + "Feb\02" +
  // weekday table
  "Mon\00" + "Tue\01";
```

**Strings as numbers.** In code, a string of 1 to 4 bytes is an `int` and 5 to 8 bytes a `long`:
the number a load of those bytes gives, first byte lowest. So `i32.load(p) == " GMT"` checks four
bytes of text at once.

**Characters.** `'0'` is 48, the byte of an ASCII character: `b - '0'` is a digit's value, and
`s.last(2) != ':'` tests a byte. `'\n'`, `'\t'`, `'\r'`, `'\0'`, `'\\'`, `'\''` and `'\x41'` are
escapes. (A label is a `'` and a name, with no closing quote.)

**Consts** name a value worked out while compiling. Each use becomes the value itself, so a
const costs nothing and fits anywhere a literal does, including `[offset=...]` and data addresses.
A const can call functions; they run while compiling:

```
// 0xF0 where a digit goes and 0xFF elsewhere: masking with it leaves 0x30 ('0') in each digit
fn digit_mask(long pattern) : long { ... }

const int  MONTHS     = 0;                        // where the month table starts
const long TIME_MASK  = digit_mask("dd:dd:dd");   // 0xF0F0FFF0F0FFF0F0L
const int  TABLE_END  = MONTHS + 128;
data mem[MONTHS] = ...;
fn month(int p) : int { i32.load8_u[offset=MONTHS](p) }
```

**Build blocks** are code run while compiling, on the memory as the data above leaves it. What
they change becomes data segments, so a table can be written as the loop that fills it:

```
build {
  int month = 1;
  while month <= 12 { i32.store8[offset=DAYS](month, days_in(month)); month = month + 1; }
}
```

Consts and builds see only what is written above them (functions, data, earlier consts and
builds), and may not use imports. A const is a number or a bool. A run that traps, or that
goes on for more than two billion steps, is a compile error.

**Layouts** place regions of memory so their addresses need not be worked out by hand. Each
region becomes an `int` const holding where it starts. A region follows the one before it (the
first starts at 0), `align N` moves it up to a multiple of N, and `at` places it, which is an
error if that is inside the region before it:

```
layout {
  MONTHS: 16 * Month.size;     // 0
  WEEKDAYS: 8 * Weekday.size;  // 128
  VECTORS align 16: 64;        // 288, after 8 * 20 bytes, moved up to 16
  INPUT at 1024: 65536;
}
```

`INPUT.size` and `INPUT.end` (the address just past it) are consts too. Once the addresses are
worked out, the compiler checks that each region fits in the first memory (its max, when it has
one), and that no data, written with `data` or by a `build` block, starts in a region and runs on
into bytes no region holds. (Zero bytes need no data, so a stray write of zeros is not seen.)

Each layout block starts at zero. Give later blocks an explicit base with `at`.
The compiler rejects overlapping nonempty regions across blocks.

For typed addresses, declare `type WeekdayRef = &Weekday;` after the record.
For example, `WeekdayRef p = WeekdayRef.unchecked(WEEKDAYS);` allows a read
or write through `Weekday[p]`. Using that reference to address a different
record is a compile error. References store an ordinary memory32 offset.
Raw integer addresses remain available. Check bounds and lifetime separately.

**Records** name the fields of something kept in memory. Fields follow one another with no
padding, so a record is exactly as written. `Weekday[p].rest` reads a field and
`Weekday[p].rest = r;` writes it: each is one load or store with the field's offset in
`offset=`, the same code as `i64.load[offset=8](p)` written by hand. `Weekday.size` is the
record's size in bytes. Besides the number types, a field can be a narrow `int8`, `uint8`,
`int16` or `uint16`, read as an `int`:

```
record Weekday { int name; uint8 weekday; uint8 full_length; uint16 unused; long rest; }

if Weekday[slot].name == name { weekday = Weekday[slot].weekday; }
```

Use `auto` on individual fields to let the compiler select storage independently
of the type used for arithmetic. For example,

```
use "std/types";
type Month = Range(1, 12);
record Date { int year; auto Month month; }
```

Here `Date.size` is 5, and reads and writes of `month` use one byte. The field
still requires a `Month`. This works with user types stored as `int` whose check
gives a nonempty range. The compiler picks the smallest signed or unsigned
byte or halfword that fits, otherwise four bytes. All build goals use the same
layout. Widening the range can move later fields and change the record stride,
so keep explicit widths for fixed host or file layouts.

A record or layout must come before its first use, as consts do. `record` and `layout` are only
words where one starts, so they still work as names elsewhere.

**Types** defined in source are checked while compiling and then vanish: wasm sees only what each
is stored as, and a program written with them compiles to the same bytes as the program written
with plain numbers (a test checks this, and `fast.vn` builds byte for byte the same with its `Day`).

```
type Lane {
  stored int;                                   // what wasm sees (or uint8, long, double, ...)
  check(int v) : bool { v >= 0 && v <= 64 }     // which values are Lanes
  op + = stored;                                // int's +, on two Lanes
  op < = stored;
  const Lane MAX = 64;                          // Lane.MAX
}

type Fixed16 {                                  // 16.16 fixed point
  stored int;
  from(double d) : int { (d * 65536.0) as int } // what a literal becomes: 1.5 is 98304
  op *(Fixed16 a, Fixed16 b) : Fixed16 { ((a as long * b as long) >> 16L) as int }
  fn floor(Fixed16 self) : int { self >> 16 }   // q.floor(), or Fixed16.floor(q)
}

Lane a = 12;                 // checked while compiling: 70 would be an error
Lane b = Lane.check(x);      // tested when it runs: traps when x is not a Lane
Lane c = Lane.unchecked(x);  // not tested: you say it is one
int n = (a + b) as int;      // back to a plain number, always with `as`
```

- A value of a type comes only from a literal or const (through `from`, with `check` run while
  compiling), another value of the type, a plain number the compiler can show passes the check
  (below), `T.check(x)` or `T.unchecked(x)`.
- A type has only the operators it lists, plus `==` and `!=` between two of its values: `a * b`
  on Lanes is an error until the type has `op * = stored;` or a written `op *`. A written operator
  can mix types (`op +(Offset a, int b) : Offset`), and one with one param is `-x` or `!x`.
- Operators and methods are always inlined, in every mode, and `check` and `from` run only while
  compiling (or inside `T.check`), so no member is left as a function.
- Inside its members a type is its stored value: they are how it is made.
- Params, results, locals, consts, module-defined globals and record fields can use a user type.
  Globals use the type's stored word. Initializers and assignments follow the same type checks as locals.
  You can export immutable typed globals. Imported globals and mutable global exports need plain Wasm
  types because the host can supply unchecked values. For writable state, expose a checked setter.
  Build blocks follow the same rules. An
  exported function tests its typed params when it starts (see Ranges in signatures, below).
- `x.method()` works on any expression of a type: `(q * r).floor()`.

For example, this module keeps the phase private. Calling `set_phase` from the host checks the
argument before storing it. Inside the module a different enum cannot be assigned to `phase`.

```vn
use "std/types";
type Phase = Enum(int, "Ready Running Finished");
global mut Phase phase = Phase.Ready;
export fn set_phase(Phase next) { phase = next; }
export fn is_running() : bool { phase == Phase.Running }
```

A plain number is taken as a value of a type, with no test when it runs, when every value it can
have passes the type's check. The compiler works out a range for each number, from literals,
masks, `%`, shifts, byte loads, what a local was last given, and the if-guards, early returns and
`while` conditions around it:

```
Lane a = x & 63;                                // 0 to 63
Day d = i32.load8_u(p) % 7;                     // 0 to 6
if x < 0 || x > 64 { return 0; }
Lane b = x;                                     // 0 to 64 here
int i = 0;
while i < 64 { Lane c = i; i = i + 1; }         // 0 to 63: i only grows from 0 and stays below 64
Lane e = x & 127;     // error: `x & 127` can be any number from 0 to 127, and a Lane is from 0 to 64
```

A check made of comparisons with literals (`v >= 0 && v <= 64`, as `Range`, `Enum` and `Bits`
write) gives its range outright; any other check is run on every value of the number's range while
compiling, up to 65,536 of them. In a `while`, a local keeps the bound it had before the loop when
no assignment in the body can take it past that bound, or overflow; each assignment is checked.

**Ranges in signatures.** A function's params and its result can say what range a plain number is
in, with `int(lo to hi)` (also `uint`, `long`, `ulong`):

```
fn digit(int p) : int(-1 to 9) {                 // every value it returns is checked against this
  int d = i32.load8_u(p) - 48;
  if d < 0 || d > 9 { return -1; }
  d
}
fn day_name(int(0 to 6) day) : int { ... }       // every call is checked against this

int a = digit(p);                                // the caller knows: -1 to 9
if a < 0 { return -1; }
int h = a * 10;                                  // 0 to 90
```

The value stays a plain number (every operator works on it), and the wasm is the same as with no
range written. The body is held to its result's range at each `return`, its last expression and
`br 'fn v`; a `br_if` or `br_table` out of the function with a value, or a tail call to a function
that gives something else, is refused. Each call is held to the params' ranges, and so is any
assignment to a param.

A caller the compiler cannot see is not held to anything: the host, or a `call_indirect` or
`call_ref`. So a function that is exported, in a table, or taken with `ref.func` tests each param of
a type or with a range when it starts, and traps on a wrong one. `export fn pick(int(0 to 6) d)`
begins with `if !i32.le_u(d, 6) { unreachable; }` (`d < 0 || d > 6` as one unsigned compare), and `export fn f(Weekday d)` with Weekday's check.
A function only this module calls has no such test: its callers were checked. An import's params
and result have no range, since the host gives any number.

These rules are checked two ways. [proofs/Ranges.lean](proofs/Ranges.lean) models them (the
operators, what conditions teach, ifs, an if's value knowing its condition in each branch, exits
and loops, on wasm's 32-bit ints) and proves in Lean
that a program they accept never reaches a type's place with a number outside its range: run
`lean proofs/Ranges.lean` (Lean 4, no other libraries). [tests/proof_fuzz.rs](tests/proof_fuzz.rs)
compiles random programs with the real compiler, runs each accepted one on edge and random inputs,
and fails if a number ever lands outside the range the compiler claimed; it also covers `|`, `^`, `<<`
and `/`, which the model leaves out, and calls to a function whose result has a range. Casts,
`long` and loads are in neither yet; unit tests in tests/usertypes.rs cover them. `PROOF_FUZZ=50000 cargo test --release --test
proof_fuzz` runs more programs than the default 1,500.

A type can also be written as text, with a `from(text s)` that works out the value while compiling:

```
type Month {
  stored uint8;
  check(int v) : bool { v >= 1 && v <= 12 }
  from(text s) : int {
    if s.is_any_case("Jan") || s.is_any_case("January") { return 1; }
    ...
    if s.is_any_case("Dec") || s.is_any_case("December") { return 12; }
    0                                           // not a month: the check says so
  }
}

Month a = "March";    // 3, and nothing of `from` is left in the wasm
Month b = "Marc";     // error: "Marc" is not a Month: its check is false
```

In it, `s` is the text's address in memory and `s.len` its length in bytes. While compiling, 16
zero bytes follow the text, so a load of your own past its end reads zeros. The module needs a
memory for this.

**Text params.** Any function can take a `text`: `fn read_clock(text s)`. It is two numbers, the
address of the first byte and the length (`s` and `s.len`), and in wasm two `i32` params, so an
exported `fn f(text s)` is called with an address and a length, and an import can take one too. A
text param is passed on as it is (`read_clock(s)`), or made from two numbers with
`text(address, length)`. Its methods:

- `s.is("March")`, `s.starts("Mar")`, `s.ends(".png")`, each also `_any_case` (a letter matches in
  either case): written out from the string's bytes. Each tests the length first and then loads
  exactly the bytes it compares, so it never reads past the text, wherever that is in memory.
- `s.byte(i)`, and `s.last(k)` (the byte k from the end): 0 when the place is outside the text.
  That is a test before the load, which the compiler leaves out when it can prove the place is
  inside: after `if s.len < 4 { return -1; }`, `s.byte(3)` and `s.last(3)` are one load each.

A string where a type without `from(text s)` is expected is an error; anywhere else a string is a
number, as before.

**Types with parameters** are written the same way, with parameters (an `int`, a `text` or a
`type`, each may have a default) whose values are put into the body. `Self` is the new type, and
`for w in words("...") { ... }` writes its inside once per word:

```
type Codes(text names, int step) {
  stored int;
  check(int v) : bool { v >= 0 && v < words(names).count * step && v % step == 0 }
  for w in words(names) { const Self w.name = w.index * step; }
}
type Op = Codes("add sub mul", 4);              // Op.add is 0, Op.sub 4, Op.mul 8
```

Inside a `for`, `w.name` is the word (also inside a longer name: `set_w.name`), `w.index` its place,
and for words written `name:width`, `w.width` and `w.at` (the widths before it added up).
`words("...").count` and `words("...").width` are the number of words and their widths added up.
An instance can add members of its own: `type Lane = Range(0, 64) { op + = stored; }`.

`use "std/types";` brings in the library built into the compiler ([std/types.vn](std/types.vn)):

```
type Lane    = Range(0, 64);                    // Lane.MIN, Lane.MAX, < <= > >=; Range(0, 6, uint8) in a byte
type Month   = Enum(uint8, "Jan Feb Mar", first: 1);   // Month.Jan is 1, Month.count is 3
type Flags   = Bits(uint8, "ready:1 lane:6");   // f.lane(), f.set_lane(5) (a copy), Flags.NONE
type Fixed16 = Fixed(16);                       // 1.5 is 98304; + - * / and compares; Fixed16.of(n), x.floor()
type Offset  = Distinct(int);                   // Offset + int is an Offset; Offset - Offset is an int
```

**Typed buffers.** With `use "std/buffer";`, instantiate a fixed-capacity view over existing
memory. The view stores only its base byte address. A record supplies the field types
and stride, as in [the vertex buffer example](examples/vertex_buffer.vn).

```
use "std/buffer";
memory 1;
record Sample { float value; int id; }
layout { DATA: 32 * Sample.size; }
type Samples = Buffer(Sample.size, 32);

export fn read(int index) : float {
  Samples samples = DATA;
  Sample[samples.at(index)].value
}
```

Use a positive byte stride and a nonnegative element count. `samples.contains(i)`
checks the index. `samples.at(i)` traps on an invalid index, a nonpositive stride or an
element crossing the 32-bit address space. The caller supplies the backing region
and must ensure it is large enough. Wasm bounds checks still apply to loads and stores.

**Optional numerical libraries.** Each `use` below is independent. Helpers are written in
WasmVeneer and have no host imports. The compiler embeds the library sources. Optimized
builds remove unreachable functions, while `--exact` keeps every function in a selected library.

```
use "std/math";
use "std/vector";

export fn direction(double angle) : (double, double) {
  vec2_scale(math_cos(angle), math_sin(angle), 2.0)
}
```

- [std/math](std/math.vn) provides `MATH_PI`, `math_clamp(x, lo, hi)` for ordered bounds,
  `math_lerp(a, b, t)` without clamping, and approximate `math_sin` and `math_cos` in radians.
  Keep angles small by wrapping accumulated rotations. Range reduction loses precision for large inputs.
- [std/vector](std/vector.vn) uses separate `double` components and multiple results.
  Each of `vec2_`, `vec3_` and `vec4_` supports `add`, `sub`, `scale`, `dot`, `length` and
  `normalize`. Normalizing zero returns zero. For example,
  `let x, y, z = vec3_cross(1.0, 0.0, 0.0, 0.0, 1.0, 0.0);` gives the positive Z axis.
- [std/matrix](std/matrix.vn) uses caller-supplied byte addresses. Declare memory and reserve
  `MAT4_BYTES` (64) per matrix. Values are stored as 16 column-major floats, with double
  arithmetic. Constructors overwrite the destination. `mat4_mul(dst, a, b)` applies B first,
  then A, and permits either input as the destination. `mat4_transform` returns four components
  before perspective division. Use w = 1 for points and w = 0 for directions.

```
memory 1;
use "std/matrix";
layout { MODEL: MAT4_BYTES; PROJECTION: MAT4_BYTES; }

export fn project(double x, double y, double z) : (double, double, double, double) {
  mat4_translation(MODEL, 0.0, 0.0, -5.0);
  mat4_perspective(PROJECTION, 1.0, 1.5, 0.1, 100.0);
  mat4_mul(MODEL, PROJECTION, MODEL);
  mat4_transform(MODEL, x, y, z, 1.0)
}
```

`mat4_perspective(dst, focal, aspect, near, far)` looks down negative Z with WebGL depth
from -1 to 1. Use positive cotangent of half the vertical field of view, width/height,
and 0 < near < far. Other constructors are `mat4_identity(dst)`, `mat4_scale(dst, x, y, z)`
and `mat4_rotation_y(dst, sine, cosine)`.

**Match.** `match` tests a value of such a type against its names, written without the type's
name. Each arm gives an expression and `;`, or a block:

```
int staff = match d {
  Mon, Tue, Wed => 2;
  Thu, Fri => 3;
  Sat => 4;
  else => 0;
};
```

With no `else`, the arms must name every value the type's check allows (for `Enum`, every name),
and leaving one out is an error that says which: `match on Weekday leaves out Sun`. The compiler
checks this from the check's range (`v >= 0 && v < 7`), so it also knows the last arm needs no
test. The match is a chain of ifs (`if d == 5 || d == 6 { ... } else ...`), and the value is
tested once per arm, so it must be one that can be worked out again: a local, not a call.

When an `if` or `match` infers a user-defined type from an arm, each value
must fit that type, including values written before that arm. Each arm uses
the facts established on its own path.

`fast.vn` uses `Range` for its weekday and month numbers, and builds byte for byte the same.

[examples/opening_hours.vn](examples/opening_hours.vn) puts these together: a shop's week written
as text (`set_hours("Thu", "9:00", "20:00")`, checked while compiling), and functions the host
calls with plain numbers or text that become a `Weekday` and a `Clock` with no test at run time.

**Exceptions**: a tag lists the values a throw carries. `throw[oops](x)` throws, and
`throw_ref(e)` throws an `exnref` again. A `try_table` is a block with catch clauses, written
before its body; each jumps to an outer label with what it carries:

```
tag oops(int);                          // also: export tag, import "env" "e" tag e(long);
let code, e = block 'h : (int, exnref) {
  return try_table 'body : int catch_ref oops 'h {
    check(x)                            // a throw of oops in here jumps to 'h
  };
};
```

`catch oops 'h` carries the tag's values, `catch_ref oops 'h` adds the exception, `catch_all 'h`
carries nothing, and `catch_all_ref 'h` carries just the exception. The older `try`/`catch`/
`delegate` form is refused.

**Glue for the host.** `wasmveneer glue file.vn` writes a TypeScript file with a `load()` that
instantiates the module and gives each export a wrapper typed from the source:

```ts
import { load, Weekday } from "./opening_hours.ts";
const shop = await load(fetch("opening_hours.wasm"));
shop.is_open_at(Weekday.Thu, "19:30");   // 1
shop.staff_needed(Weekday.Sat);          // 4
```

A type whose names cover every value its check allows (an `Enum`) becomes a const object and a
union of its values; another type's consts become a const object, and the type a `number`. A `text`
param takes a string: the wrapper writes its UTF-8 bytes into the layout region named with
`--text-at INPUT`, and throws when they do not fit (an export with a text and no region named is an
error, so where the bytes go is never a guess). A text an import is given arrives as a string.
`long` is a `bigint`, `bool` a `boolean`, `uint` an unsigned number. Each wrapper's doc comment
says what the source says of its params: a type's check, a number's range.

**Tests** are written next to the code and run with `wasmveneer test file.vn`:

```
test "times read from text" {
  i32.store(at, "9:05");                         // text a host would write
  assert(read_clock(text(at, 4)) == 545);
}
```

A test is statements; `assert(c);` fails the test when `c` is false, and the report gives its
line and condition. Each test runs in a fresh instance (data in place, start function run),
twice: compiled exactly and optimized, so a test also checks the optimizer kept what the code
does. A trap, a call to an import (nothing is there to answer it), or a loop that runs too long
fails the test too. A build leaves the tests out, byte for byte. `test` and `assert` are words
only there.

## Optimizing

`build` and `wat` optimize by default; add `--exact` to compile every function and
instruction as written. The optimizer:

- inlines functions at their call sites: with no goal given, small functions (16 syntax-tree
  nodes or fewer) and functions called from only one place;
- folds constants: `2 * 3 + 1` becomes `7`, `if true { a } else { b }` becomes `a`
  (it never folds anything that traps at run time, such as `7 / 0`);
- folds a range check into one unsigned compare: `x >= 1 && x <= 31` becomes
  `i32.le_u(x - 1, 30)`, since a value below 1 wraps around to a large unsigned one. Only when
  `x` has no side effects, and only for two tests next to each other in a chain;
- merges functions with the same type, params, locals and body: the others' calls and exports
  go to the first;
- removes functions, imports, globals and memory that nothing exported can reach;
- joins data segments that sit within 8 bytes of each other, when none overlap (each segment
  costs a few bytes of its own);
- then tidies the finished binary, in ways that never change what the module does:
  - drops code after a `return`, `br`, `br_table`, `throw` or `unreachable` in the same block;
  - numbers each function's locals most-used first, with locals of one type together: indexes
    up to 127 take one byte and later ones two, and each run of one type costs bytes in the
    declaration. Kept only when smaller (on `fast.vn`: 36 bytes);
  - drops zero bytes at either end of an active data segment with a fixed address, in an unshared
    memory the module makes (which starts as zeros). Not when an earlier segment writes there, or
    when the segment does not fit the memory's first size (it must still trap);
  - drops type entries nothing uses, and merges function types written twice (not in `rec`
    groups).

`report` also takes a built `.wasm` (or `.wat`) file: it is decompiled and looked at as it is,
not optimized again, and the size part measures the file's own bytes. That shows what the hints
say about another compiler's output. For a built module the report also measures what the tidy
steps above would save (and how much of that is only writing the module out again, when the
other compiler pads its numbers), and, for each small function a loop calls, what inlining it
everywhere does to the bytes.

`report --wasm-opt` adds a comparison with Binaryen's `wasm-opt` at `-Oz` and `-O3`, laid out
like `--against`: the totals and the functions it changed most. It runs `WASM_OPT`, else
`wasm-opt` on the PATH, and fails if neither runs. On `fast.vn` (wasm-opt 132), `-Oz` leaves
function bodies 9% smaller, mostly in `render`: a place to look for what this optimizer misses.

`build --count` adds exported `long` counters for functions, loops and
`if` arms in loop bodies, including fallthrough for a plain `if` without an
`else`. For example, `count fn render loop 2 if 1 then` counts
entries to the first then arm of the second loop. Run the instrumented build,
write each counter as a line `name value`, then use `report --counts that.txt`.
Use the same source and goal for both commands. The report checks the goal and
weights estimated expressions and loads by measured entries. Early exits,
short circuits and final failed loop tests can change the totals. With older
count files, unmeasured arms inherit the parent's count. To save counts in Node,

```js
const lines = Object.entries(instance.exports)
  .filter(([k]) => k.startsWith('count '))
  .map(([k, g]) => `${k} ${g.value}`);
fs.writeFileSync('counts.txt', lines.join('\n') + '\n');
```

With both arm counts, speed and balanced reports rank up to five branch moves
by skipped entries times the number of expressions in the candidate. The
denominator counts visits to that test, even inside a nested branch. The score
counts all nested paths and can overstate the work saved. An always-taken arm
gets no move hint. A loop keeps its summary but drops tuning hints if it never
ran or had both less than 1% of the busiest loop's passes and less than 1% of
the estimated loop work. Loops with missing pass counts keep their hints.

For source reports the compiler tries the first three moves independently
and reports each change in shipped and gzip bytes. To benchmark the first
successful experiment, give a new output filename.

```sh
wasmveneer report examples/http_date/fast.vn --goal speed --counts counts.txt --trial-out trial.wasm
```

The trial has no counters or debug names. Compare its outputs and timing
with the same goal's normal build on representative inputs. A move can skip
traps or stores, including cache updates, or change a value carried to the next
pass. Check these effects before adopting a change. Normal builds never apply
these experiments.

`report new.vn --against old.wasm` (either side a source or a built module) adds what changed:
shipped and gzipped bytes, code and data, the functions that grew or shrank most (matched by name),
and the hints and suggestions that came or went, counted by kind. Keep a build before a change
to see what the change did.

`report file.vn --compare-goals` builds all three variants and shows shipped
bytes, estimated gzip bytes, changes from balanced, code and data bytes, and
static Wasm operator and call counts. Time the uninstrumented builds on the
same inputs to compare speed. The option takes one source file. Any `--counts`
or `--wasm-opt` comparison applies to the selected goal.

`build`, `wat` and `report` accept `--goal balanced`, `--goal speed` and `--goal size`. Balanced is the default.

- **speed** inlines eligible functions regardless of size and moves repeated,
  nontrivial integer arithmetic outside `while` loops when its operands are
  stable and evaluation cannot trap. This can add work to a zero-pass loop.
- **size** tries inlining against the last accepted build and rejects increases
  in shipped bytes. Compressed size can move in the other direction.
- **balanced** favors small functions and single call sites. When extra copies of
  a helper exceed the 16-node budget, the compiler tries those helpers together
  once per round. It keeps the calls if both shipped and gzip bytes grow.
  Use the speed goal to prioritize call removal. Both balanced and
  size also try specializing individual calls with literal arguments when the
  result folds to a literal or local read.

Functions that call themselves, use `let`, make a tail call or give several results stay calls
under every goal.

Small functions are inlined from the inside out: a function that calls another small one is
judged by its size once that call is in place, so a tiny helper never makes its caller look small.

`build --strip-names` leaves out the debug names section (the names of functions, locals and
so on), so long, clear names cost nothing in the shipped module.

Errors never depend on the mode: the whole program is type-checked as written first.

After inlining, the optimizer checks ranges again. It can remove comparisons
whose evaluation has no effects and cannot trap, and fold an address addition
into a memory offset when it proves the addition cannot wrap. Dense integer
`match` or `if` chains with constant answers can become a packed lookup in
an integer literal or a `br_table`. Specialization and dispatch trials must
avoid shipped growth for size, and both shipped and gzip growth for balanced.

### Reading a report

Start with `wasmveneer report file.vn`. The summary ranks up to three suggestions
by likely impact. A tradeoff counts toward that limit. Use `--verbose` for the
remaining findings. Speed reports use `--counts` to put the
busiest loops and most frequently skipped work first. Size reports distinguish
estimated data or layout savings from measured changes to the whole module.
Balanced reports prioritize changes that remove work without increasing
shipped or gzip bytes. A timing benchmark is still needed to confirm speed.

For example, `report examples/http_date/small.vn --goal size` estimates
that packing `FULL_NAMES` could save 21 data bytes. Its separate layout trial
moves `INPUT` to 65536 and measures a five-byte reduction in both shipped and
gzip size. Each trial uses its own baseline. Avoid adding trial deltas together.
The **Applied** line describes work the compiler already performed.

| Option | Output |
| --- | --- |
| `--verbose` | Full optimizer decisions, loop detail, size breakdown and proofs |
| `--proofs` | Append validation and range proofs to the summary |
| `--json` | One structured document on standard output with the same suggestion limit |

JSON schema version 1 includes `goal`, `source` (true for a .vn input),
`size`, `loops`, `counts`, `partial_profile`, `findings`, `comparisons` and
`trial_available`. Each finding includes a `kind`, `action`, `evidence`
(`applied`, `measured` or `estimated`), optional location and warning, and
kind-specific `metrics`. Signed `raw_delta` and `gzip_delta` are bytes after
minus bytes before. A null delta means no measurement. Loop `expressions`
counts static expressions per pass, while `estimated` weights them by observed
entries. Large counters can exceed the exact integer range of JavaScript numbers.

Combine `--json` with `--proofs` for `proofs` and `proven_conditions`, or
with `--verbose` for those fields, all findings and the full text in `verbose`. The Rust
library's original report functions still return the detailed text.

### Detailed reports

`report --verbose` explains optimizer decisions in two parts. **Speed** covers calls kept and
what each loop does on one pass. **Size** covers what inlining did to the bytes and where they go.
`--goal speed` shows the speed part, `--goal size` the size part, no goal both. It points at
places to measure; a benchmark decides. For example:

```
goal: balanced

speed:
  days_of stays a call, from render (2 calls): kept to avoid copying 146 syntax-tree nodes into 2 places (with no goal, a function is inlined when it has 16 nodes or fewer, or one caller; --goal speed inlines it)

speed: loops (after optimizing; one pass, loops inside it counted on their own):
fn render
  loop 2: while line < input_end && times < 655360
    each pass (every branch counted): 573 expressions, 34 loads, 2 stores, 27 branches
    by part (a pass runs only one arm of each `if`):
      every pass: 28 expressions, 1 loads, 0 stores, 4 branches
      if (i32.load8_u[offset=29](line) == 10) & (line + 30 <= input_end) | (...: 121 expressions, 16 loads, 1 stores, 3 branches; calls days_of, month_of
      if !fast: 424 expressions, 17 loads, 1 stores, 20 branches; calls days_of, month_of
    vector-to-number moves: i16x8.extract_lane_u, i32x4.extract_lane x3, i8x16.bitmask x2, v128.any_true
    hint: `line` is carried to the next pass, and its new value can wait on a load and a vector-to-number move made from the old one (through feed_bits): passes cannot overlap there
    hint: `pairs`, `numbers`, `sums`, `imf_year`, `imf_minute`, `imf_time` and 4 more (68 expressions, 10 loads, 0 stores, 1 branches; calls days_of, month_of) are worked out before `if !v128.any_true(outside)` but used only inside it, so they run even when that arm does not. ...
    loop 3: while line_end < input_end && i32.load8_u(line_end) != 10
      hint: `line_end` moves on one byte per pass and each pass loads the byte at it: comparing 16 bytes at once (i8x16.eq, then i8x16.bitmask and i32.ctz for the first match) covers 16 per pass

size:
  11 data segments joined into 4 (those within 8 bytes of each other)
  4039 bytes as shipped: 2203 in function bodies, 1703 in data, the rest in types, imports, exports and the like
  2119 bytes gzipped (deflate at its highest level): code alone 1499, data alone 542. ...
  largest function bodies (bytes): render 1891, days_of 252, month_of 43
  data by table (named by the const at its start; bytes): DAY_MASKS 892 (129 zero), MONTH_GROUPS 224 (1 zero), MONTHS 128 (48 zero), ...
```

- **Speed, calls**: each function still called, from where, and why it was not inlined (copying
  it would cost too many bytes for the goal, it calls itself, uses `let`, a tail call, several
  results, or a caller local with the name of a global it uses).
- **Size**: for `--goal size`, which functions were inlined and the bytes each saved, and which
  were kept and the bytes inlining would have added. Then the functions removed or merged, the
  data segments, the shipped size split into code and data, the gzipped size (deflate at its
  highest level, within about 1% of `gzip -9`; contests such as calculated.world rank gzipped
  size), the debug names, and the largest functions. Then suggestions:
  - a number written many times, with the immutable global to declare in its place
    (`global int THREE_BYTES = 16777215;`), measured in a trial build raw and gzipped and shown
    only when the gzipped module gets smaller. Gzip already shrinks repeats (on `fast.vn` it saves
    7 bytes raw but adds 5 gzipped for the size goal), and in a hot loop a global is a load where a literal is free,
    so it is not done for you;
  - up to eight layout trials that move a buffer to let its exported pointer share
    a function body with a capacity getter. Check host pointers and absolute offsets
    even when region sizes and fixed getter results stay the same.
  - fixed-stride data tables with unused prefixes or trailing padding. The estimate
    covers data bytes alone. Check aliases, host reads and row bounds before packing.
  - loads and stores that add a number to the address (`i32.load(p * 4 + 1024)`), which
    `i32.load[offset=1024](p * 4)` writes smaller and with one add fewer. The optimizer needs
    proof that the sum fits. Past 4 GiB the add wraps around where `offset=` traps.
  Then the function bodies by what each adds to the gzipped code: raw size misleads, since a body
  much like the others costs little once gzipped (on SheepHerder, `render` is 44 KB raw and adds
  10 KB gzipped).
  Then the data by table: each const used to address memory (in a load, a store, an `offset=`,
  or a local or function result that ends up in one) names the bytes from its address up to the
  next one, with how many are zero. A table that is mostly zero, or that a short loop could fill,
  may cost fewer bytes made at start-up than shipped.
- **Speed, loops**, counted after inlining, so inlined code counts where it now runs:
  - loads, stores, branches and calls on one pass;
  - moves from a vector to a plain number (`extract_lane`, `bitmask`, `any_true`), which cost more
    on some processors than others;
  - vector constants made inside the loop: V8 builds a `v128.const` or a splat of a literal again
    on every pass, where a load from memory is one instruction;
  - integer divides by a value known only at run time (a divide by a constant becomes a multiply;
    float divides are left out, being only a few times slower than a multiply);
  - values carried from one pass to the next. One whose new value waits on a load, a vector move,
    a call or a divide made from its old value keeps passes from overlapping: following a chain of
    addresses through memory is the usual case. Values a pass sets before reading are not carried;
  - the cost of each arm of the `if`s at the top of the loop body, when an arm is big. A pass runs
    one arm of each, so the every-branch total can be far more than a pass does: above, the
    IMF-fixdate path is the 28 every-pass expressions plus its 121;
  - a value that moves on one byte per pass with a byte load at it: a scan that a vector compare
    does 16 bytes at a time. Only for small passes (40 expressions, 3 loads at most); when the
    pass also stores, it is a copy or fill, and the hint names `memory.copy` and `memory.fill`;
  - work done before an `if` that only one of its arms uses. It runs even when that arm does not,
    which costs time when the arm is often skipped; when the arm nearly always runs, working it
    out early lets it overlap with the test, so the hint names the trade rather than a fix. Only
    work that could move without changing what the program does is named: nothing between it and
    the `if` changes what it reads, and nothing after the `if` needs it;
  - a chain of three or more loads in a pass, each address made from the last load's value: a
    table keyed by another table's answer. One wider entry holding both answers takes one load;
  - a contiguous copy, including full words. Check overlap, bounds and any locals needed
    after the loop before trying `memory.copy`. A strided byte field within a record
    does not qualify as a contiguous scan;
  - a bounded loop that only updates locals while a value is outside its target range.
    Complete branch counts give a lower bound on passes with no update. Keep the loop
    limit and preserve the final counter if needed;
  - a scan that tests the end and then the byte (`p < end && i32.load8_u(p) != 10`): with the
    stop byte written just past the end once (`i32.store8(end, 10);`), the loop needs one test;
  - a load made more than once in a pass from the same address, with no store, call, loop or
    change to the address between: a local would keep the first. Engines often do this
    themselves, so it is a place to measure;
  - arithmetic of three operations or more that gives the same value on every pass (it reads only
    names the loop never sets, and no globals when the loop calls something) but is worked out
    each time. Only arithmetic that cannot trap, so moving it before the loop never adds one.

The checks err towards reporting: an assignment in any branch counts.

For a source with types, `--proofs` or `--verbose` shows what the types cost at run time, one line
for each place. A value given a type with no test because what is known proves it, a check tried
on each value while compiling, a text's byte read proved inside the text (or its length test
kept), a `match` that names every value, each `T.check(x)` and `T.unchecked(x)` as written, and
the check added where an exported function starts:

```
proofs: what the types left a test for, and what was proved
  fn read_clock: s.last(2): proved inside the text, one load
  fn is_open: `day` as a Weekday: proved, it is from 0 to 6 here; no test
  fn staff_needed: checks day (Weekday) when it starts, a test that traps (...)
```

When a value cannot be proved, the error says which test would: `x` can be any number from 0 to
2147483647, and a Weekday is from 0 to 6: ... or prove it with `if x > 6 { return ...; }` above it.

A kept test names its enclosing loop. Branches and early exits may skip it,
so use branch counters to check how often that path runs.

The same analysis reports four kinds of source facts, including for plain
integer code. Optimized builds can already have removed some of these tests.

- **tests that cannot fail**: an `if` or `while` test written in the source, or one part of its
  `&&` and `||`, that comes out the same way every time, with the ranges that decide it:
  ```
  tests that cannot fail: source conditions proved before optimization (some may already be removed)
    fn g: `d > 9` is always false here (d is from 0 to 6): the test and what it guards can go
    fn g: in `d >= 0 && d < 3`, `d >= 0` is always true here (d is from 0 to 6), so that part can go
  ```
  Tests the compiler adds itself (the checks where exported functions start) are not listed.
- **loop passes** (under speed): the most passes a counting loop makes each time it starts, or that
  it never runs: `fn f: \`while i <= d\` makes at most 3 passes each time it starts (i starts at 2,
  adds 2, and d is at most 6)`. Only for a counter that goes up by one fixed step on every pass (a
  statement of the loop body, with no `continue` that could skip it) against a bound the loop does
  not change.
- **regions larger than reached** (under size): a layout region that every read and write of it
  stays well inside: `TABLE is 256 bytes, but every read and write of it reaches only bytes 0 to
  39 (...), so the last 216 bytes are never used by the tracked accesses`. The analysis includes
  both operands of a memory copy, bulk initialization and atomic operations. Unknown accesses
  suppress suggestions for their possible regions, or all regions when the address has no known
  origin. Check host access, data segments and offsets before shrinking a region. A layout
  saving in memory may have a different effect on shipped bytes.
- **fields wider than their range** (under size): a record field of a type with a range kept in
  more bytes than the range needs. On `fast.vn` this was `record Month: field month is a
  MonthNumber (1 to 12) kept in 4 bytes, where uint8 would hold it in 1`; storing MonthNumber as
  `uint8` took the module from 3,995 bytes to 3,947, at the same speed.

## How the decompiler works

### Reading an unfamiliar module

Start with `decompile file.wasm --readable --functions`. The columns give the original
function index, body size in bytes (or `import`), and source name. Indices include
imported functions and stay the same across views. Use `--calls 3` to see direct
callers and callees, including tail calls. Indirect calls made by the selected
function are counted separately because their targets depend on runtime values.
Use `--function 3` to print just its declaration and body. Both commands also
accept the source name shown by `--functions` with the same options.

`--readable` starts from the plain decompilation. It shortens hashed Rust paths,
labels unnamed parameters by direct loads, stores and countdowns, and splits a
reused local when an independent assignment in the outer function body starts a
new lifetime. It writes a guarded loop as a `while` when the branch targets allow
it. More complex branches and assignments inside loops can retain their original
form. Inferred names describe observed uses and may differ from the author's names.

`--wrapper glue.js` implies `--readable`. It reads simple named JavaScript functions
that call `wasm.exportName(...)`, including common wasm-bindgen array pointer and
length pairs. The argument order at the call determines the names. Existing Wasm
debug names take precedence. The wrapper is never executed. Unsupported JavaScript
can leave parameters unnamed.

The reading view can change instructions and local counts. For byte comparisons
use the default decompile or `--plain`, then build with `--exact`. A single-function
listing is an excerpt and may depend on other declarations in the module.

### Reconstructing source

Wasm runs on a value stack. The decompiler replays the instructions with a
pretend stack of expression trees: `local.get a; local.get b; i32.mul` builds `a * b`.
It recognizes the shape the compiler gives `while`. Unsigned instructions come back
as explicit calls (`i32.div_u(a, b)`), because the decompiler types every value as signed.

Values are typed as `int`, `long`, `float` or `double`, so the decompiler adds what
strict typing needs: `(a < b) as int` where a comparison is stored in an int, and `x != 0`
where an int is used as a condition. Both compile to no extra instructions.

Code that can never run, after a jump that always leaves, is dropped. A comment says
how many instructions were dropped and where.

Anything else that would not compile back to the same instructions is an error that
names what is missing, never a guess.

**Typed output.** `decompile` then puts back the types wasm erased, where the code's shape shows
them, names or no names (`decompile --plain` leaves them out):

- an address and a length used only to read bytes is a `text` param: `p.byte(0)`, `p.last(2)`,
  `p.len`; a call passing them passes the text;
- an exported function that starts by trapping when a param is outside 0 to 6 takes an
  `int(0 to 6)`: that is the check the compiler adds for one;
- an exported function whose results are comparisons gives a `bool`;
- a byte compared with, or less, a printable character's number shows the character: `l2 - '0'`;
- loads and stores at fixed offsets from `i * 4` are fields of a record 4 bytes long, typed by
  the loads: `record R4 { uint16 at0; uint16 at2; }` and `R4[l0].at2`.

From the opening-hours module built with `--strip-names`:

```
export fn is_open_at(int p0, text p1) : int {
  ...
    if p1.last(2) != ':' {
export fn staff_needed(int(0 to 6) p0) : int {
```

Each typed function is compiled and must come out as the same code as its plain form; one that
would not (a byte read the compiler cannot prove inside the text gains a test) stays plain, and a
last comment says how many were typed and which were left. Code from other compilers rarely has
these shapes, so it mostly comes back plain.

## Not supported yet

- Legacy exceptions (`try`/`catch`/`delegate`), stack switching, custom descriptors and exact types
- `br_table` targets that take different types
- Code after an unconditional jump is dropped when decompiling, so such modules come back smaller
- Numbers padded to a fixed width (as LLVM writes them for linking) come back unpadded
- Working out `uint` from how a value is used, when decompiling

## License

Copyright 2026 Maddox Labs LLC. Licensed under the [Apache License, Version 2.0](LICENSE).

## Record views and source inspection

[Record arrays and initialization](docs/record-arrays.md) describe the checked operation, its cost and store order. Ordinary references keep their existing raw-address representation.

Run `wasmveneer inspect game.vn` for an address-sorted list of declared regions, gaps, record offsets and possible unused symbols. The analysis runs ordinary compile-time blocks in the compiler interpreter. Gaps may hold data addressed by hand. The unused hints count source mentions, including tests, and treat equal field names conservatively. They can miss dead code or flag fields accessed through raw offsets. They never change the build.

Run `wasmveneer codec schema.vn Loadout` to print VN column accessors for a record of plain signed int fields. Declare `type LoadoutRef = &Loadout;` and import the schema before the emitted source. The functions read or write one zero-based column in declaration order. An invalid column traps. Validate incoming values and column numbers before calling them. Reordering fields changes the format. The tool emits source only when requested and never edits a file. Review and version the output with its schema.
