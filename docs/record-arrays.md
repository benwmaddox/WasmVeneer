# Checked record arrays

A record array gives a named view of an existing layout region. Declare the record, reference type and region before the view.

```vn
memory 1;
record Hero { int life; uint8 stars; }
type HeroRef = &Hero;
layout { PARTY at 128: 2 * Hero.size; }
array party: HeroRef[2] at PARTY;

fn heal(HeroRef target) {
  target.life = target.life + 1;
}

export fn prepare(int slot): int {
  HeroRef player = party.checked(slot);
  player.init(life=10, stars=1);
  heal(player);
  player.life
}
```

`party.count` is a constant. The count expression must evaluate to a nonnegative `int` and fit within the region, using the packed record size. The compiler checks capacity by division so that a very large count cannot overflow a byte multiplication. An empty view is legal.

## Explicit checked lookup

`party.checked(slot)` evaluates the argument once and calls the compiler-generated private function `array:party:checked` in exact mode. Each view used with `.checked` gets one such helper. A declaration, a count lookup or a test-only call emits no helper in a normal build. Its logic for this example is equivalent to the following VN function.

```vn
fn checkedParty(int slot): HeroRef {
  if slot < 0 || slot >= party.count { unreachable; }
  HeroRef.unchecked(PARTY + slot * Hero.size)
}
```

The signed lower and upper bounds checks happen before the address calculation. An invalid index traps. Validate input first when the application needs to recover. The optimizer may inline the function or remove provably redundant work. Both `party[slot]` and `party(slot)` are rejected. For an unchecked address use the raw calculation explicitly, such as `HeroRef.unchecked(PARTY + slot * Hero.size)`.

The view reserves no additional memory and clears no bytes. Two views of one region can intentionally alias. The reference is a nominally typed memory32 offset. The caller controls its lifetime.

## Field access and initialization

Use a named, explicitly typed local, parameter or previously declared global. The expression `player.life` lowers to the same load as `Hero[player].life`. There is no additional index check. Wasm memory operations retain their normal trap behavior.

The statement `player.init(life=10, stars=1);` expands in source order to these individual stores.

```vn
Hero[player].life = 10;
Hero[player].stars = 1;
```

The first emits `i32.store` at offset 0. The second emits `i32.store8` at offset 4. Every field must appear exactly once. Each store evaluates the target and its value separately, so a later expression observes earlier writes. If evaluation traps, earlier writes remain. This expansion performs no allocation, zero-fill, constructor call or rollback. Normal field types and narrowing rules apply.
