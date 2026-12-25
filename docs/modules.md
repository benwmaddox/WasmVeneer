# Project imports

Point the CLI at one entry file. Every local `use` resolves from the directory
of the file containing it, including in nested imports. The `.vn` suffix is
optional. Use forward slashes on all platforms.

```text
demo/
  main.vn
  world.vn
  math/
    score.vn
```

`demo/main.vn`

```vn
use "world";
use "math/score" as score;

export fn total(int coins) : int {
  score.points(coins) + bonus()
}
```

`demo/world.vn`

```vn
fn bonus() : int { 5 }
```

`demo/math/score.vn`

```vn
const int VALUE = 10;
fn points(int coins) : int { coins * VALUE }

test "three coins" {
  assert(points(3) == 30);
}
```

From the WasmVeneer repository root, run the commands below with the path
to your entry file.

```sh
cargo run -- build demo/main.vn -o demo/main.wasm
cargo run -- test demo/main.vn
cargo run -- report demo/main.vn --compare-goals
```

## What a file contributes

- `use "world";` brings declarations into the shared module at the import
  position. Its WebAssembly exports remain public. Put records, layouts and
  types before the declarations that need them.
- `use "math/score" as score;` gives this file a local name for a helper
  module. Write `score.points(3)` or `score.VALUE`. Each file that uses a
  namespace declares its own alias. Imports of the same file use the same
  globals. Helpers from different files can have the same name.
- In a file reached only through aliases, even `export fn` declarations
  remain internal. Use a shared import or a wrapper in the entry file to
  expose a WebAssembly export. A file imported both ways contributes one
  shared set of declarations, also accessible through the aliases.
- Namespace aliases apply to a file's own declarations. Use shared files
  for memory, data, layout regions, build blocks and other module-wide
  resources. Aliasing a file does not create a separate memory or instance.
- The built-in libraries such as `use "std/math";` retain their normal
  syntax. Use an explicit `./` prefix if a local file has a built-in name.

The compiler visits a file once, even when multiple paths in the import
graph lead to it. It reports cycles with the chain of files involved.
There is one type check and one optimization pass over the combined module,
so cross-file inlining and dead-code removal work as for a single source.
Tests in imported files run once in each compilation mode and are left out
of production builds.

## Tools

All CLI operations that accept a source file resolve imports. This includes
counting builds, both inputs of `report --against`, glue and round trips.
Diagnostics refer to the source file and original token position where
available. Type errors reported for a function use its declaration site.

From Rust, use `wasmveneer::Project::load(path)?`, then
`project.compile(wasmveneer::Mode::Optimize)?`. `project.files()` lists the
entry file and its dependencies in discovery order. `project.source()` works
with the existing string-based APIs, including `run_tests` and `compile_for`.
Pass their error strings through `project.diagnostic(&error)` to restore file
locations. The string-based compiler APIs themselves never read local files.
