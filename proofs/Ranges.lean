/-
The range proofs of src/usertypes.rs ("Proving a plain number is a value of a type"), modeled and proved sound.

What is proved: for a program of assignments, ifs, exits, breaks, continues and while loops, if the analysis
accepts it (every `check` place is shown to be in its range), then no run of it reaches a `check` place with a
value outside that range. Values are wasm's 32-bit ints (`BitVec 32`), so wrapping, traps and the exact
behavior of each instruction are those of wasm.

How the model follows the Rust, rule by rule:

- `span` is `Known::span`: each operator's rule, ending with `Width::fit` (a span past int's ends says nothing).
  An if that gives a value works out each branch with what `learn` takes from its condition coming out that
  way. The Rust does this only when the branches run no statements before their value and the condition sets
  nothing, which is every if this model's expressions can write.
- `learn` and `narrow` are `learn_into` (which `Lower::learn` calls) and the narrowing inside it. `span` and
  `learn` each use the other, so they are defined together and proved sound together (`both_sound`).
- A const worked out from numbers and the consts above it with `+ - * & | ^` (`const int NONE = 7;`, or a
  layout region's start) is that number wherever it is read, so the model writes it as a `lit`. The Rust
  keeps the value only when it fits the const's type, where it agrees with comptime's wrapping arithmetic
  (those operators agree on the low bits); that agreement is a fact about the compiler, not proved here.
- `Walk` is the walk in `Lower::block` and `Lower::stmt`: what an if learns in each branch, what is forgotten
  after a branch or a loop, what an if learns after it when one branch always exits and the other leaves what
  the condition reads as it was, and the loop-counter rule.
- A while loop's counters (`Stmt::While` in `Lower::stmt`) may be any locals assigned in the body, each keeping
  the bound it had before the loop. Here they are any choice at all, so the Rust's choice (`counter`) is one
  case; each assignment to a counter is checked against every bound taken for it (`Lower::remember`).

Not modeled: `|`, `^`, `<<` and `/`, which the random-program test in tests/proof_fuzz.rs covers against the
real code; and casts between widths, long, uint, loads, calls, tees and `let`, which only unit tests cover.
Labeled blocks and `br` to one are not modeled either (the Rust forgets, at a block's end, everything learned
inside it). `exit` stands for return and unreachable; `brk` and `cont` for break and continue of the loop
around them. A check the Rust settles by trying every value (`T:try{k}`) rests on `span` being sound, proved
here, and on that trial run. Calls are not modeled: a call's span is the range its function's result declares
(`fn f() : int(0 to 9)`), which holds because each function's body is held to it the same way a `check` place
is, return by return; the random-program test covers this with the real compiler.

Check with: lean proofs/Ranges.lean (Lean 4, no Mathlib).
-/
set_option linter.unusedSimpArgs false

namespace Ranges

abbrev Word := BitVec 32

def lo32 : Int := -2147483648
def hi32 : Int := 2147483647

/-- The values a number can have, both ends included. -/
structure Span where
  lo : Int
  hi : Int

def Span.has (s : Span) (v : Word) : Prop := s.lo ≤ v.toInt ∧ v.toInt ≤ s.hi

def full : Span := ⟨lo32, hi32⟩

/-- `Width::fit`: a span only says something while it stays within int; past that, the value wraps. -/
def fit (s : Span) : Option Span := if lo32 ≤ s.lo ∧ s.hi ≤ hi32 then some s else none

def meet (a b : Span) : Span := ⟨max a.lo b.lo, min a.hi b.hi⟩

inductive Cmp where
  | lt | le | gt | ge | eq | ne

/-- A plain int expression. Conditions are expressions too: wasm's `if` tests for not 0. -/
inductive Expr where
  | lit (v : Int)
  | var (n : Nat)
  | add (a b : Expr)
  | sub (a b : Expr)
  | mul (a b : Expr)
  | neg (a : Expr)
  /-- `a & b` -/
  | band (a b : Expr)
  /-- `a % b`: wasm's i32.rem_s -/
  | rem (a b : Expr)
  /-- `a >> k`, k a literal: wasm's i32.shr_s -/
  | shrS (a : Expr) (k : Nat)
  /-- `i32.shr_u(a, k)`, k a literal -/
  | shrU (a : Expr) (k : Nat)
  /-- `i32.rem_u(a, b)` -/
  | remU (a b : Expr)
  /-- a signed comparison, 1 or 0 -/
  | cmp (op : Cmp) (a b : Expr)
  /-- `i32.lt_u(a, b)` and `i32.le_u(a, b)` -/
  | ltu (a b : Expr)
  | leu (a b : Expr)
  /-- `a && b`, `a || b` (b runs only when needed) and `!a` -/
  | andAlso (a b : Expr)
  | orElse (a b : Expr)
  | not (a : Expr)
  /-- `if c { a } else { b }` -/
  | ite (c a b : Expr)

def Env := Nat → Word

def flag (b : Bool) : Word := if b then 1#32 else 0#32

def Cmp.test : Cmp → Word → Word → Bool
  | .lt, x, y => x.slt y
  | .le, x, y => x.sle y
  | .gt, x, y => y.slt x
  | .ge, x, y => y.sle x
  | .eq, x, y => x == y
  | .ne, x, y => x != y

/-- What wasm computes; none is a trap (a division by 0). -/
def eval (σ : Env) : Expr → Option Word
  | .lit v => some (BitVec.ofInt 32 v)
  | .var n => some (σ n)
  | .add a b => do let x ← eval σ a; let y ← eval σ b; pure (x + y)
  | .sub a b => do let x ← eval σ a; let y ← eval σ b; pure (x - y)
  | .mul a b => do let x ← eval σ a; let y ← eval σ b; pure (x * y)
  | .neg a => do let x ← eval σ a; pure (-x)
  | .band a b => do let x ← eval σ a; let y ← eval σ b; pure (x &&& y)
  | .rem a b => do
      let x ← eval σ a; let y ← eval σ b
      if y = 0#32 then none else pure (x.srem y)
  | .shrS a k => do let x ← eval σ a; pure (x.sshiftRight (k % 32))
  | .shrU a k => do let x ← eval σ a; pure (x >>> (k % 32))
  | .remU a b => do
      let x ← eval σ a; let y ← eval σ b
      if y = 0#32 then none else pure (x % y)
  | .cmp op a b => do let x ← eval σ a; let y ← eval σ b; pure (flag (op.test x y))
  | .ltu a b => do let x ← eval σ a; let y ← eval σ b; pure (flag (x.ult y))
  | .leu a b => do let x ← eval σ a; let y ← eval σ b; pure (flag (x.ule y))
  | .andAlso a b => do
      let x ← eval σ a
      if x = 0#32 then pure 0#32 else do let y ← eval σ b; pure (flag (y != 0#32))
  | .orElse a b => do
      let x ← eval σ a
      if x ≠ 0#32 then pure 1#32 else do let y ← eval σ b; pure (flag (y != 0#32))
  | .not a => do let x ← eval σ a; pure (flag (x == 0#32))
  | .ite c a b => do let x ← eval σ c; if x ≠ 0#32 then eval σ a else eval σ b

/-- What is known of each local: its span, if anything. -/
def Facts := Nat → Option Span

/-! The facts learned from conditions, used by `span` and `learn` below. -/

def Cmp.negate : Cmp → Cmp
  | .lt => .ge | .le => .gt | .gt => .le | .ge => .lt | .eq => .ne | .ne => .eq

def Cmp.flip : Cmp → Cmp
  | .lt => .gt | .le => .ge | .gt => .lt | .ge => .le | .eq => .eq | .ne => .ne

def Facts.get (F : Facts) (n : Nat) : Span := (F n).getD full

def Facts.set (F : Facts) (n : Nat) (s : Option Span) : Facts := fun m => if m = n then s else F m

/-- `n op c` holds, for c anywhere in the span given (none: nothing known of it): narrow what n can be. -/
def narrowBy (F : Facts) (n : Nat) (op : Cmp) : Option Span → Facts
  | none => F
  | some c =>
    let r := F.get n
    match op with
    | .lt => F.set n (some (meet r ⟨r.lo, c.hi - 1⟩))
    | .le => F.set n (some (meet r ⟨r.lo, c.hi⟩))
    | .gt => F.set n (some (meet r ⟨c.lo + 1, r.hi⟩))
    | .ge => F.set n (some (meet r ⟨c.lo, r.hi⟩))
    | .eq => F.set n (some (meet r c))
    | .ne => F

mutual

/-- `Known::span`: the values an expression can have, by each operator's rule; none says nothing. -/
def span (F : Facts) : Expr → Option Span
  | .lit v => fit ⟨v, v⟩
  | .var n =>
      let s := match F n with
        | some f => meet f full
        | none => full
      if s.lo > s.hi then none else fit s
  | .add a b => do let x ← span F a; let y ← span F b; fit ⟨x.lo + y.lo, x.hi + y.hi⟩
  | .sub a b => do let x ← span F a; let y ← span F b; fit ⟨x.lo - y.hi, x.hi - y.lo⟩
  | .mul a b => do
      let x ← span F a; let y ← span F b
      let p := x.lo * y.lo; let q := x.lo * y.hi; let r := x.hi * y.lo; let t := x.hi * y.hi
      fit ⟨min (min p q) (min r t), max (max p q) (max r t)⟩
  | .neg a => do let x ← span F a; fit ⟨-x.hi, -x.lo⟩
  | .band a b =>
      match span F a, span F b with
      | some x, some y => if 0 ≤ x.lo ∧ 0 ≤ y.lo then fit ⟨0, min x.hi y.hi⟩
          else if 0 ≤ x.lo then fit ⟨0, x.hi⟩
          else if 0 ≤ y.lo then fit ⟨0, y.hi⟩ else none
      | some x, none => if 0 ≤ x.lo then fit ⟨0, x.hi⟩ else none
      | none, some y => if 0 ≤ y.lo then fit ⟨0, y.hi⟩ else none
      | none, none => none
  | .rem a b => do
      let y ← span F b
      if y.lo ≤ 0 then none else
      let m := y.hi - 1
      match span F a with
      | some x => if 0 ≤ x.lo then fit ⟨0, min x.hi m⟩ else fit ⟨-m, m⟩
      | none => fit ⟨-m, m⟩
  | .shrS a k => do
      let x ← span F a
      if k < 32 then fit ⟨x.lo >>> k, x.hi >>> k⟩ else none
  | .shrU a k =>
      if 0 < k ∧ k < 32 then
        match span F a with
        | some x => if 0 ≤ x.lo then fit ⟨x.lo >>> k, x.hi >>> k⟩ else fit ⟨0, (2 ^ 32 - 1 : Int) >>> k⟩
        | none => fit ⟨0, (2 ^ 32 - 1 : Int) >>> k⟩
      else none
  | .remU a b => do
      let y ← span F b
      if y.lo ≤ 0 then none else
      match span F a with
      | some x => if 0 ≤ x.lo then fit ⟨0, min x.hi (y.hi - 1)⟩ else fit ⟨0, y.hi - 1⟩
      | none => fit ⟨0, y.hi - 1⟩
  | .cmp .. | .ltu .. | .leu .. | .andAlso .. | .orElse .. | .not .. => fit ⟨0, 1⟩
  | .ite c a b => do
      -- each branch knows how the condition came out
      let x ← span (learn F c true) a; let y ← span (learn F c false) b
      fit ⟨min x.lo y.lo, max x.hi y.hi⟩

/-- `learn_into`: what holds when condition `c` came out `h` (true: not 0). Defined with `span`, as each uses
the other: a comparison narrows by the span of its other side, and an if's branches know their condition. -/
def learn (F : Facts) : Expr → Bool → Facts
  | .not x, h => learn F x (!h)
  | .andAlso a b, true => learn (learn F a true) b true
  | .orElse a b, false => learn (learn F a false) b false
  | .cmp op a b, h =>
      let op := if h then op else op.negate
      -- `a op b` holds: narrow a when it is a local, then b (by what is then known of a)
      let F1 := match a with
        | .var n => narrowBy F n op (span F b)
        | _ => F
      match b with
        | .var n => narrowBy F1 n op.flip (span F1 a)
        | _ => F1
  | .ltu (.var n) e, true =>
      match span F e with
      | some c => if 0 ≤ c.lo then F.set n (some (meet (F.get n) ⟨0, c.hi - 1⟩)) else F
      | none => F
  | .leu (.var n) e, true =>
      match span F e with
      | some c => if 0 ≤ c.lo then F.set n (some (meet (F.get n) ⟨0, c.hi⟩)) else F
      | none => F
  | _, _ => F
end

/-- `n op e` holds: narrow what n can be. -/
def narrow (F : Facts) (n : Nat) (op : Cmp) (e : Expr) : Facts := narrowBy F n op (span F e)

/-- `a op b` holds: when a is a local, narrow it. -/
def narrowIf (F : Facts) (a : Expr) (op : Cmp) (b : Expr) : Facts :=
  match a with
  | .var n => narrow F n op b
  | _ => F

theorem learn_cmp (F : Facts) (op : Cmp) (a b : Expr) (h : Bool) :
    learn F (.cmp op a b) h =
      narrowIf (narrowIf F a (if h then op else op.negate) b) b (if h then op else op.negate).flip a := by
  simp only [learn, narrowIf, narrow]

/-- Every fact holds of the locals' values. -/
def Sound (F : Facts) (σ : Env) : Prop := ∀ n s, F n = some s → s.has (σ n)

/-! ## Each operator's rule is sound -/

theorem two32 : ((2 : Int) ^ 32) = 4294967296 := by decide

theorem toInt_range (v : Word) : lo32 ≤ v.toInt ∧ v.toInt ≤ hi32 := by
  have h1 := BitVec.le_toInt v
  have h2 := @BitVec.toInt_lt 32 v
  simp only [lo32, hi32]
  constructor <;> omega

/-- Inside int's range, wasm's wrapping changes nothing. -/
theorem bmod_id (x : Int) (h1 : lo32 ≤ x) (h2 : x ≤ hi32) : x.bmod (2 ^ 32) = x := by
  have e : (2 : Nat) ^ 32 = 4294967296 := by decide
  rw [e]; simp only [lo32, hi32] at h1 h2; simp only [Int.bmod]; split <;> omega

theorem fit_eq {s t : Span} (h : fit s = some t) : t = s ∧ lo32 ≤ s.lo ∧ s.hi ≤ hi32 := by
  unfold fit at h; split at h
  · rename_i hh; cases h; exact ⟨rfl, hh.1, hh.2⟩
  · cases h

theorem flag_range (b : Bool) : (0 : Int) ≤ (flag b).toInt ∧ (flag b).toInt ≤ 1 := by
  cases b <;> decide

/-- `x & y` is from 0 to y when y is not negative. -/
theorem and_le (x y : Word) (h : 0 ≤ y.toInt) : 0 ≤ (x &&& y).toInt ∧ (x &&& y).toInt ≤ y.toInt := by
  -- y is not negative, so its top bit is clear; x &&& y is no bigger than y as a natural number, so its top
  -- bit is clear too, and both read as their natural numbers
  have le : (x &&& y).toNat ≤ y.toNat := by rw [BitVec.toNat_and]; exact Nat.and_le_right
  have ry := BitVec.isLt y
  rw [BitVec.toInt_eq_toNat_cond] at h ⊢
  rw [BitVec.toInt_eq_toNat_cond]
  simp only [Nat.reducePow] at *
  split at h <;> split <;> omega

/-- w * k lies between u * k and v * k when w lies between u and v (which way round depends on k's sign). -/
theorem lin_right (u w v k : Int) (h1 : u ≤ w) (h2 : w ≤ v) :
    min (u * k) (v * k) ≤ w * k ∧ w * k ≤ max (u * k) (v * k) := by
  rcases Int.le_total 0 k with hk | hk
  · have p := Int.mul_le_mul_of_nonneg_right h1 hk
    have q := Int.mul_le_mul_of_nonneg_right h2 hk
    generalize u * k = a at *; generalize w * k = b at *; generalize v * k = c at *
    constructor <;> (simp only [Int.min_def, Int.max_def]; split <;> omega)
  · have p := Int.mul_le_mul_of_nonpos_right h1 hk
    have q := Int.mul_le_mul_of_nonpos_right h2 hk
    generalize u * k = a at *; generalize w * k = b at *; generalize v * k = c at *
    constructor <;> (simp only [Int.min_def, Int.max_def]; split <;> omega)

/-- A number from a to b times one from c to d lies between the smallest and largest of the four corner
products. -/
theorem mul_between (x y a b c d : Int) (hx : a ≤ x ∧ x ≤ b) (hy : c ≤ y ∧ y ≤ d) :
    min (min (a * c) (a * d)) (min (b * c) (b * d)) ≤ x * y ∧
      x * y ≤ max (max (a * c) (a * d)) (max (b * c) (b * d)) := by
  -- x * y lies between a * y and b * y; a * y between a * c and a * d; b * y between b * c and b * d
  have h1 := lin_right a x b y hx.1 hx.2
  have h2 := lin_right c y d a hy.1 hy.2
  have h3 := lin_right c y d b hy.1 hy.2
  rw [Int.mul_comm c a, Int.mul_comm y a, Int.mul_comm d a] at h2
  rw [Int.mul_comm c b, Int.mul_comm y b, Int.mul_comm d b] at h3
  generalize x * y = xy at *; generalize a * y = ay at *; generalize b * y = by' at *
  generalize a * c = p at *; generalize a * d = q at *; generalize b * c = r at *; generalize b * d = t at *
  simp only [Int.min_def, Int.max_def] at *
  constructor <;> (repeat' split) <;> (repeat' split at h1) <;> (repeat' split at h2) <;> (repeat' split at h3) <;> omega

theorem shr_mono (a b : Int) (k : Nat) (h : a ≤ b) : a >>> k ≤ b >>> k := by
  rw [Int.shiftRight_eq_div_pow, Int.shiftRight_eq_div_pow]
  exact Int.ediv_le_ediv (by have := Nat.two_pow_pos k; omega) h

theorem toNat_of_nonneg (v : Word) (h : 0 ≤ v.toInt) : (v.toNat : Int) = v.toInt := by
  rw [BitVec.toInt_eq_toNat_cond] at *
  split at h <;> split <;> omega

/-- A remainder of a number that is not negative is no bigger than it. -/
theorem tmod_le_self (x y : Int) (hx : 0 ≤ x) : x.tmod y ≤ x := by
  have h1 := Int.natAbs_tmod x y
  have h2 := Nat.mod_le x.natAbs y.natAbs
  have h3 := Int.natAbs_of_nonneg (Int.tmod_nonneg y hx)
  have h4 := Int.natAbs_of_nonneg hx
  omega

/-- wasm's i32.shr_u by 1 to 31, as an int. -/
theorem ushr_toInt (x : Word) (k : Nat) (h0 : 0 < k) (h1 : k < 32) :
    (x >>> (k % 32)).toInt = (x.toNat : Int) / ((2 ^ k : Nat) : Int) := by
  have hk0 : k ≠ 0 := by omega
  rw [Nat.mod_eq_of_lt h1, BitVec.toInt_ushiftRight]
  simp only [hk0, ↓reduceIte]
  rw [Nat.shiftRight_eq_div_pow, Int.natCast_ediv]

theorem flag_has {s : Span} {b : Bool} (h : fit ⟨0, 1⟩ = some s) : s.has (flag b) := by
  obtain ⟨rfl, -, -⟩ := fit_eq h; exact flag_range b

/-! ## What a condition teaches (`Lower::learn`, `Lower::narrow`) -/


/-- What a comparison says about two ints. -/
def Cmp.rel : Cmp → Int → Int → Prop
  | .lt, x, y => x < y | .le, x, y => x ≤ y | .gt, x, y => x > y
  | .ge, x, y => x ≥ y | .eq, x, y => x = y | .ne, x, y => x ≠ y

theorem Cmp.test_iff (op : Cmp) (x y : Word) : op.test x y = true ↔ op.rel x.toInt y.toInt := by
  cases op <;> simp only [Cmp.test, Cmp.rel, BitVec.slt_iff_toInt_lt, BitVec.sle_iff_toInt_le,
    beq_iff_eq, bne_iff_ne, ne_eq, BitVec.toInt_inj] <;> omega

theorem Cmp.test_false (op : Cmp) (x y : Word) : op.test x y = false ↔ op.negate.rel x.toInt y.toInt := by
  have := op.test_iff x y
  cases h : op.test x y <;> cases op <;> simp_all [Cmp.negate, Cmp.rel] <;> omega

theorem Cmp.rel_flip (op : Cmp) (x y : Int) : op.flip.rel y x ↔ op.rel x y := by
  cases op <;> simp only [Cmp.flip, Cmp.rel] <;> omega



def truth (v : Word) : Bool := v != 0#32

theorem get_has {F : Facts} {σ : Env} (hF : Sound F σ) (n : Nat) : (F.get n).has (σ n) := by
  unfold Facts.get
  cases h : F n with
  | none => exact toInt_range (σ n)
  | some f => exact hF n f h

theorem set_sound {F : Facts} {σ : Env} {n : Nat} {s : Span} (hF : Sound F σ) (hs : s.has (σ n)) :
    Sound (F.set n (some s)) σ := by
  intro m t ht
  unfold Facts.set at ht
  split at ht
  · subst m; cases ht; exact hs
  · exact hF m t ht

theorem narrow_sound {F : Facts} {σ : Env} (hF : Sound F σ) (n : Nat) (op : Cmp) (e : Expr) (y : Word)
    (he : eval σ e = some y) (hr : op.rel (σ n).toInt y.toInt)
    (hsp : ∀ s v, span F e = some s → eval σ e = some v → s.has v) : Sound (narrow F n op e) σ := by
  unfold narrow
  cases hc : span F e with
  | none => exact hF
  | some c =>
    simp only [narrowBy]
    have hy := hsp c y hc he
    have hg := get_has hF n
    simp only [Span.has] at hy hg
    cases op <;> simp only [Cmp.rel] at hr
    all_goals first
      | exact hF
      | (apply set_sound hF; simp only [Span.has, meet]; constructor <;> omega)

theorem narrowIf_sound {F : Facts} {σ : Env} (hF : Sound F σ) (a : Expr) (op : Cmp) (b : Expr) (x y : Word)
    (ha : eval σ a = some x) (hb : eval σ b = some y) (hr : op.rel x.toInt y.toInt)
    (hsp : ∀ s v, span F b = some s → eval σ b = some v → s.has v) :
    Sound (narrowIf F a op b) σ := by
  unfold narrowIf
  cases a with
  | var n =>
    simp only [eval, Option.some.injEq] at ha; subst ha
    exact narrow_sound hF n op b y hb hr hsp
  | _ => exact hF

theorem flag_truth (b : Bool) : truth (flag b) = b := by cases b <;> decide

/-! ## Spans and what conditions teach are sound

`span` and `learn` are defined together, so their soundness is proved together, by induction on the expression.
-/

theorem both_sound {σ : Env} : ∀ e : Expr,
    (∀ F, Sound F σ → ∀ s v, span F e = some s → eval σ e = some v → s.has v) ∧
    (∀ F v, Sound F σ → eval σ e = some v → Sound (learn F e (truth v)) σ) := by
  intro e
  induction e with
  | lit n =>
    constructor
    · intro F hF
      intro s v hs hv
      simp only [span] at hs; simp only [eval] at hv
      obtain ⟨rfl, h1, h2⟩ := fit_eq hs; cases hv
      simp only [Span.has, BitVec.toInt_ofInt]; rw [bmod_id n h1 h2]; omega
    · intro F v hF _; simp only [learn]; exact hF
  | var n =>
    constructor
    · intro F hF
      intro s v hs hv
      simp only [eval] at hv; cases hv
      have r := toInt_range (σ n)
      cases hFn : F n with
      | none =>
        simp only [span, hFn] at hs
        split at hs
        · cases hs
        · obtain ⟨rfl, -, -⟩ := fit_eq hs; exact r
      | some f =>
        simp only [span, hFn] at hs
        split at hs
        · cases hs
        · obtain ⟨rfl, -, -⟩ := fit_eq hs
          have := hF n f hFn
          simp only [Span.has, meet, full, lo32, hi32] at *
          constructor <;> omega
    · intro F v hF _; simp only [learn]; exact hF
  | add a b iha' ihb' =>
    constructor
    · intro F hF
      have iha := iha'.1 F hF; have ihb := ihb'.1 F hF
      intro s v hs hv
      simp only [span, Option.bind_eq_bind, Option.bind_eq_some_iff] at hs
      obtain ⟨x, hx, y, hy, hs⟩ := hs
      simp only [eval, Option.bind_eq_bind, Option.bind_eq_some_iff, Option.pure_def, Option.some.injEq] at hv
      obtain ⟨xv, hxv, yv, hyv, rfl⟩ := hv
      obtain ⟨rfl, h1, h2⟩ := fit_eq hs
      have := iha x xv hx hxv; have := ihb y yv hy hyv
      simp only [Span.has] at *
      rw [BitVec.toInt_add, bmod_id _ (by omega) (by omega)]; omega
    · intro F v hF _; simp only [learn]; exact hF
  | sub a b iha' ihb' =>
    constructor
    · intro F hF
      have iha := iha'.1 F hF; have ihb := ihb'.1 F hF
      intro s v hs hv
      simp only [span, Option.bind_eq_bind, Option.bind_eq_some_iff] at hs
      obtain ⟨x, hx, y, hy, hs⟩ := hs
      simp only [eval, Option.bind_eq_bind, Option.bind_eq_some_iff, Option.pure_def, Option.some.injEq] at hv
      obtain ⟨xv, hxv, yv, hyv, rfl⟩ := hv
      obtain ⟨rfl, h1, h2⟩ := fit_eq hs
      have := iha x xv hx hxv; have := ihb y yv hy hyv
      simp only [Span.has] at *
      rw [BitVec.toInt_sub, bmod_id _ (by omega) (by omega)]; omega
    · intro F v hF _; simp only [learn]; exact hF
  | mul a b iha' ihb' =>
    constructor
    · intro F hF
      have iha := iha'.1 F hF; have ihb := ihb'.1 F hF
      intro s v hs hv
      simp only [span, Option.bind_eq_bind, Option.bind_eq_some_iff] at hs
      obtain ⟨x, hx, y, hy, hs⟩ := hs
      simp only [eval, Option.bind_eq_bind, Option.bind_eq_some_iff, Option.pure_def, Option.some.injEq] at hv
      obtain ⟨xv, hxv, yv, hyv, rfl⟩ := hv
      obtain ⟨rfl, h1, h2⟩ := fit_eq hs
      have hx' := iha x xv hx hxv; have hy' := ihb y yv hy hyv
      simp only [Span.has] at *
      have m := mul_between xv.toInt yv.toInt x.lo x.hi y.lo y.hi hx' hy'
      rw [BitVec.toInt_mul, bmod_id _ (by omega) (by omega)]; omega
    · intro F v hF _; simp only [learn]; exact hF
  | neg a iha' =>
    constructor
    · intro F hF
      have iha := iha'.1 F hF
      intro s v hs hv
      simp only [span, Option.bind_eq_bind, Option.bind_eq_some_iff] at hs
      obtain ⟨x, hx, hs⟩ := hs
      simp only [eval, Option.bind_eq_bind, Option.bind_eq_some_iff, Option.pure_def, Option.some.injEq] at hv
      obtain ⟨xv, hxv, rfl⟩ := hv
      obtain ⟨rfl, h1, h2⟩ := fit_eq hs
      have := iha x xv hx hxv
      simp only [Span.has] at *
      rw [BitVec.toInt_neg, bmod_id _ (by omega) (by omega)]; omega
    · intro F v hF _; simp only [learn]; exact hF
  | band a b iha' ihb' =>
    constructor
    · intro F hF
      have iha := iha'.1 F hF; have ihb := ihb'.1 F hF
      intro s v hs hv
      simp only [eval, Option.bind_eq_bind, Option.bind_eq_some_iff, Option.pure_def, Option.some.injEq] at hv
      obtain ⟨xv, hxv, yv, hyv, rfl⟩ := hv
      have ax := and_le xv yv; have ay := and_le yv xv
      rw [BitVec.and_comm] at ay
      simp only [span] at hs
      split at hs <;> rename_i hsa hsb
      · rename_i x y
        have := iha x xv hsa hxv; have := ihb y yv hsb hyv
        simp only [Span.has] at *
        split at hs
        · obtain ⟨rfl, -, -⟩ := fit_eq hs; simp only [Span.has]
          have := ax (by omega); have := ay (by omega); omega
        · split at hs
          · obtain ⟨rfl, -, -⟩ := fit_eq hs; simp only [Span.has]; have := ay (by omega); omega
          · split at hs
            · obtain ⟨rfl, -, -⟩ := fit_eq hs; simp only [Span.has]; have := ax (by omega); omega
            · cases hs
      · rename_i x
        have := iha x xv hsa hxv; simp only [Span.has] at *
        split at hs
        · obtain ⟨rfl, -, -⟩ := fit_eq hs; simp only [Span.has]; have := ay (by omega); omega
        · cases hs
      · rename_i y
        have := ihb y yv hsb hyv; simp only [Span.has] at *
        split at hs
        · obtain ⟨rfl, -, -⟩ := fit_eq hs; simp only [Span.has]; have := ax (by omega); omega
        · cases hs
      · cases hs
    · intro F v hF _; simp only [learn]; exact hF
  | rem a b iha' ihb' =>
    constructor
    · intro F hF
      have iha := iha'.1 F hF; have ihb := ihb'.1 F hF
      intro s v hs hv
      simp only [eval, Option.bind_eq_bind, Option.bind_eq_some_iff, Option.pure_def] at hv
      obtain ⟨xv, hxv, yv, hyv, hv⟩ := hv
      split at hv
      · cases hv
      cases hv
      simp only [span, Option.bind_eq_bind, Option.bind_eq_some_iff] at hs
      obtain ⟨y, hy, hs⟩ := hs
      have hy' := ihb y yv hy hyv
      split at hs
      · cases hs
      rename_i hpos
      simp only [Span.has] at hy'
      have pos : 0 < yv.toInt := by omega
      have l1 := Int.tmod_lt_of_pos xv.toInt pos
      have l2 := Int.lt_tmod_of_pos xv.toInt pos
      have r := toInt_range xv
      simp only [Span.has, BitVec.toInt_srem]
      split at hs
      · rename_i x hx
        have hx' := iha x xv hx hxv
        simp only [Span.has] at hx'
        split at hs
        · obtain ⟨rfl, -, -⟩ := fit_eq hs
          have := Int.tmod_nonneg yv.toInt (show 0 ≤ xv.toInt by omega)
          have := tmod_le_self xv.toInt yv.toInt (by omega)
          simp only [Int.min_def]; split <;> omega
        · obtain ⟨rfl, -, -⟩ := fit_eq hs; simp only; omega
      · obtain ⟨rfl, -, -⟩ := fit_eq hs; simp only; omega
    · intro F v hF _; simp only [learn]; exact hF
  | shrS a k iha' =>
    constructor
    · intro F hF
      have iha := iha'.1 F hF
      intro s v hs hv
      simp only [eval, Option.bind_eq_bind, Option.bind_eq_some_iff, Option.pure_def, Option.some.injEq] at hv
      obtain ⟨xv, hxv, rfl⟩ := hv
      simp only [span, Option.bind_eq_bind, Option.bind_eq_some_iff] at hs
      obtain ⟨x, hx, hs⟩ := hs
      split at hs
      · rename_i hk
        obtain ⟨rfl, -, -⟩ := fit_eq hs
        have hx' := iha x xv hx hxv
        simp only [Span.has, BitVec.toInt_sshiftRight, Nat.mod_eq_of_lt hk]
        exact ⟨shr_mono _ _ k hx'.1, shr_mono _ _ k hx'.2⟩
      · cases hs
    · intro F v hF _; simp only [learn]; exact hF
  | shrU a k iha' =>
    constructor
    · intro F hF
      have iha := iha'.1 F hF
      intro s v hs hv
      simp only [eval, Option.bind_eq_bind, Option.bind_eq_some_iff, Option.pure_def, Option.some.injEq] at hv
      obtain ⟨xv, hxv, rfl⟩ := hv
      simp only [span] at hs
      split at hs
      · rename_i hk
        have pk : (0 : Int) < ((2 ^ k : Nat) : Int) := by have := Nat.two_pow_pos k; omega
        have lt := BitVec.isLt xv
        simp only [Span.has]; rw [ushr_toInt xv k hk.1 hk.2]
        -- every value: from 0 to (2^32 - 1) >>> k
        have top : ((xv.toNat : Int) / ((2 ^ k : Nat) : Int)) ≤ (2 ^ 32 - 1 : Int) >>> k := by
          rw [Int.shiftRight_eq_div_pow]
          exact Int.ediv_le_ediv pk (by have : ((2 : Nat) ^ 32 : Nat) = 4294967296 := by decide
                                        rw [this] at lt; omega)
        have bot : (0 : Int) ≤ (xv.toNat : Int) / ((2 ^ k : Nat) : Int) :=
          Int.ediv_nonneg (by omega) (by omega)
        split at hs
        · rename_i x hx
          have hx' := iha x xv hx hxv
          simp only [Span.has] at hx'
          split at hs
          · obtain ⟨rfl, -, -⟩ := fit_eq hs
            have e := toNat_of_nonneg xv (by omega)
            rw [e]
            constructor
            · show x.lo >>> k ≤ _; rw [Int.shiftRight_eq_div_pow]; exact Int.ediv_le_ediv pk hx'.1
            · show _ ≤ x.hi >>> k; rw [Int.shiftRight_eq_div_pow]; exact Int.ediv_le_ediv pk hx'.2
          · obtain ⟨rfl, -, -⟩ := fit_eq hs; exact ⟨bot, top⟩
        · obtain ⟨rfl, -, -⟩ := fit_eq hs; exact ⟨bot, top⟩
      · cases hs
    · intro F v hF _; simp only [learn]; exact hF
  | remU a b iha' ihb' =>
    constructor
    · intro F hF
      have iha := iha'.1 F hF; have ihb := ihb'.1 F hF
      intro s v hs hv
      simp only [eval, Option.bind_eq_bind, Option.bind_eq_some_iff, Option.pure_def] at hv
      obtain ⟨xv, hxv, yv, hyv, hv⟩ := hv
      split at hv
      · cases hv
      cases hv
      simp only [span, Option.bind_eq_bind, Option.bind_eq_some_iff] at hs
      obtain ⟨y, hy, hs⟩ := hs
      have hy' := ihb y yv hy hyv
      split at hs
      · cases hs
      simp only [Span.has] at hy'
      have ey := toNat_of_nonneg yv (by omega)
      have r1 := Int.emod_nonneg (xv.toNat : Int) (b := (yv.toNat : Int)) (by omega)
      have r2 := Int.emod_lt_of_pos (xv.toNat : Int) (b := (yv.toNat : Int)) (by omega)
      have r3 : ((xv.toNat : Int) % (yv.toNat : Int)) ≤ xv.toNat := by
        rw [← Int.natCast_emod]; exact Int.ofNat_le.mpr (Nat.mod_le _ _)
      simp only [Span.has, BitVec.toInt_umod]
      rw [bmod_id _ (by simp only [lo32]; omega) (by simp only [hi32] at *; have := toInt_range yv; simp only [hi32] at this; omega)]
      split at hs
      · rename_i x hx
        have hx' := iha x xv hx hxv
        simp only [Span.has] at hx'
        split at hs
        · obtain ⟨rfl, -, -⟩ := fit_eq hs
          have ex := toNat_of_nonneg xv (by omega)
          simp only [Int.min_def]; split <;> omega
        · obtain ⟨rfl, -, -⟩ := fit_eq hs; simp only; omega
      · obtain ⟨rfl, -, -⟩ := fit_eq hs; simp only; omega
    · intro F v hF _; simp only [learn]; exact hF
  | cmp op a b iha' ihb' =>
    constructor
    · intro F hF
      have iha := iha'.1 F hF; have ihb := ihb'.1 F hF
      intro s v hs hv
      simp only [eval, Option.bind_eq_bind, Option.bind_eq_some_iff, Option.pure_def, Option.some.injEq] at hv
      obtain ⟨_, _, _, _, rfl⟩ := hv
      exact flag_has hs
    · intro F v hF hv
      simp only [eval, Option.bind_eq_bind, Option.bind_eq_some_iff, Option.pure_def, Option.some.injEq] at hv
      obtain ⟨xv, hxv, yv, hyv, rfl⟩ := hv
      rw [flag_truth]
      -- the comparison that holds, as ints
      have hrel : (if op.test xv yv then op else op.negate).rel xv.toInt yv.toInt := by
        cases ht : op.test xv yv
        · simpa using (op.test_false xv yv).mp ht
        · simpa using (op.test_iff xv yv).mp ht
      rw [learn_cmp]
      generalize (if op.test xv yv then op else op.negate) = op' at hrel ⊢
      have s1 := narrowIf_sound hF a op' b xv yv hxv hyv hrel (ihb'.1 F hF)
      exact narrowIf_sound s1 b op'.flip a yv xv hyv hxv ((op'.rel_flip _ _).mpr hrel) (iha'.1 _ s1)
  | ltu a b iha' ihb' =>
    constructor
    · intro F hF
      have iha := iha'.1 F hF; have ihb := ihb'.1 F hF
      intro s v hs hv
      simp only [eval, Option.bind_eq_bind, Option.bind_eq_some_iff, Option.pure_def, Option.some.injEq] at hv
      obtain ⟨_, _, _, _, rfl⟩ := hv
      exact flag_has hs
    · intro F v hF hv
      simp only [eval, Option.bind_eq_bind, Option.bind_eq_some_iff, Option.pure_def, Option.some.injEq] at hv
      obtain ⟨xv, hxv, yv, hyv, rfl⟩ := hv
      rw [flag_truth]
      cases hl : xv.ult yv
      · cases a <;> simp only [learn] <;> exact hF
      · cases a with
        | var n =>
          simp only [eval, Option.some.injEq] at hxv; subst hxv
          simp only [learn]
          cases hc : span F b with
          | none => exact hF
          | some c =>
            simp only
            split
            · rename_i h0
              have hy := ihb'.1 F hF c yv hc hyv
              simp only [Span.has] at hy
              have lt : (σ n).toNat < yv.toNat := by simpa [BitVec.ult_iff_lt, BitVec.lt_def] using hl
              have ey := toNat_of_nonneg yv (by omega)
              have ry := toInt_range yv
              simp only [lo32, hi32] at ry
              have ex : (σ n).toInt = ((σ n).toNat : Int) := by
                rw [BitVec.toInt_eq_toNat_cond]; split <;> omega
              apply set_sound hF
              have hg := get_has hF n
              simp only [Span.has, meet] at hg ⊢; constructor <;> omega
            · exact hF
        | _ => simp only [learn]; exact hF
  | leu a b iha' ihb' =>
    constructor
    · intro F hF
      have iha := iha'.1 F hF; have ihb := ihb'.1 F hF
      intro s v hs hv
      simp only [eval, Option.bind_eq_bind, Option.bind_eq_some_iff, Option.pure_def, Option.some.injEq] at hv
      obtain ⟨_, _, _, _, rfl⟩ := hv
      exact flag_has hs
    · intro F v hF hv
      simp only [eval, Option.bind_eq_bind, Option.bind_eq_some_iff, Option.pure_def, Option.some.injEq] at hv
      obtain ⟨xv, hxv, yv, hyv, rfl⟩ := hv
      rw [flag_truth]
      cases hl : xv.ule yv
      · cases a <;> simp only [learn] <;> exact hF
      · cases a with
        | var n =>
          simp only [eval, Option.some.injEq] at hxv; subst hxv
          simp only [learn]
          cases hc : span F b with
          | none => exact hF
          | some c =>
            simp only
            split
            · rename_i h0
              have hy := ihb'.1 F hF c yv hc hyv
              simp only [Span.has] at hy
              have le : (σ n).toNat ≤ yv.toNat := by simpa [BitVec.ule_iff_le, BitVec.le_def] using hl
              have ey := toNat_of_nonneg yv (by omega)
              have ry := toInt_range yv
              simp only [lo32, hi32] at ry
              have ex : (σ n).toInt = ((σ n).toNat : Int) := by
                rw [BitVec.toInt_eq_toNat_cond]; split <;> omega
              apply set_sound hF
              have hg := get_has hF n
              simp only [Span.has, meet] at hg ⊢; constructor <;> omega
            · exact hF
        | _ => simp only [learn]; exact hF
  | not a iha' =>
    constructor
    · intro F hF
      have iha := iha'.1 F hF
      intro s v hs hv
      simp only [eval, Option.bind_eq_bind, Option.bind_eq_some_iff, Option.pure_def, Option.some.injEq] at hv
      obtain ⟨_, _, rfl⟩ := hv
      exact flag_has hs
    · intro F v hF hv
      simp only [eval, Option.bind_eq_bind, Option.bind_eq_some_iff, Option.pure_def, Option.some.injEq] at hv
      obtain ⟨xv, hxv, rfl⟩ := hv
      have := iha'.2 F xv hF hxv
      simp only [learn, flag_truth]
      have e : (!(truth xv)) = (xv == 0#32) := by simp only [truth, bne, Bool.not_not]
      rw [← e]; simpa using this
  | andAlso a b iha' ihb' =>
    constructor
    · intro F hF
      have iha := iha'.1 F hF; have ihb := ihb'.1 F hF
      intro s v hs hv
      simp only [eval, Option.bind_eq_bind, Option.bind_eq_some_iff] at hv
      obtain ⟨x, _, hv⟩ := hv
      split at hv
      · cases hv; exact flag_has (b := false) hs
      · simp only [Option.bind_eq_some_iff, Option.pure_def, Option.some.injEq] at hv
        obtain ⟨_, _, rfl⟩ := hv; exact flag_has hs
    · intro F v hF hv
      simp only [eval, Option.bind_eq_bind, Option.bind_eq_some_iff] at hv
      obtain ⟨xv, hxv, hv⟩ := hv
      split at hv
      · cases hv; simp only [truth]; exact hF
      · rename_i hx0
        simp only [Option.bind_eq_some_iff, Option.pure_def, Option.some.injEq] at hv
        obtain ⟨yv, hyv, rfl⟩ := hv
        rw [flag_truth]
        cases hy : (yv != 0#32)
        · exact hF
        · simp only [learn]
          have hta : truth xv = true := by simp [truth, hx0]
          have htb : truth yv = true := by simpa [truth] using hy
          have s1 := iha'.2 F xv hF hxv; rw [hta] at s1
          have s2 := ihb'.2 _ yv s1 hyv; rw [htb] at s2
          exact s2
  | orElse a b iha' ihb' =>
    constructor
    · intro F hF
      have iha := iha'.1 F hF; have ihb := ihb'.1 F hF
      intro s v hs hv
      simp only [eval, Option.bind_eq_bind, Option.bind_eq_some_iff] at hv
      obtain ⟨x, _, hv⟩ := hv
      split at hv
      · cases hv; exact flag_has (b := true) hs
      · simp only [Option.bind_eq_some_iff, Option.pure_def, Option.some.injEq] at hv
        obtain ⟨_, _, rfl⟩ := hv; exact flag_has hs
    · intro F v hF hv
      simp only [eval, Option.bind_eq_bind, Option.bind_eq_some_iff] at hv
      obtain ⟨xv, hxv, hv⟩ := hv
      split at hv
      · cases hv; exact hF
      · rename_i hx0
        simp only [Option.bind_eq_some_iff, Option.pure_def, Option.some.injEq] at hv
        obtain ⟨yv, hyv, rfl⟩ := hv
        rw [flag_truth]
        cases hy : (yv != 0#32)
        · simp only [learn]
          have hta : truth xv = false := by simp [truth]; simpa using hx0
          have htb : truth yv = false := by simpa [truth] using hy
          have s1 := iha'.2 F xv hF hxv; rw [hta] at s1
          have s2 := ihb'.2 _ yv s1 hyv; rw [htb] at s2
          exact s2
        · exact hF
  | ite c a b ihc' iha' ihb' =>
    constructor
    · intro F hF
      intro s v hs hv
      simp only [span, Option.bind_eq_bind, Option.bind_eq_some_iff] at hs
      obtain ⟨x, hx, y, hy, hs⟩ := hs
      obtain ⟨rfl, -, -⟩ := fit_eq hs
      simp only [eval, Option.bind_eq_bind, Option.bind_eq_some_iff] at hv
      obtain ⟨cv, hcv, hv⟩ := hv
      have hl := ihc'.2 F cv hF hcv
      split at hv
      · rename_i h0
        have ht : truth cv = true := by simp [truth, h0]
        rw [ht] at hl
        have := iha'.1 _ hl x v hx hv; simp only [Span.has] at *
        simp only [Int.min_def, Int.max_def]; constructor <;> split <;> omega
      · rename_i h0
        have ht : truth cv = false := by simp [truth]; simpa using h0
        rw [ht] at hl
        have := ihb'.1 _ hl y v hy hv; simp only [Span.has] at *
        simp only [Int.min_def, Int.max_def]; constructor <;> split <;> omega
    · intro F v hF _; simp only [learn]; exact hF

theorem span_sound {F : Facts} {σ : Env} (hF : Sound F σ) :
    ∀ (e : Expr) (s : Span) (v : Word), span F e = some s → eval σ e = some v → s.has v :=
  fun e => (both_sound e).1 F hF

theorem learn_sound {σ : Env} :
    ∀ (c : Expr) (F : Facts) (v : Word), Sound F σ → eval σ c = some v → Sound (learn F c (truth v)) σ :=
  fun c => (both_sound c).2

/-! ## Statements, and the walk over them (`Lower::block`, `Lower::stmt`) -/

inductive Stmt where
  | skip
  | assign (n : Nat) (e : Expr)
  | seq (a b : Stmt)
  | ite (c : Expr) (a b : Stmt)
  | while (c : Expr) (body : Stmt)
  /-- `return`, or a branch out of the function: leaves for good -/
  | exit
  /-- `break`, or a branch to the end of an enclosing block -/
  | brk
  | cont
  /-- `R r = e;`, where R's check allows lo to hi -/
  | check (e : Expr) (lo hi : Int)

/-- How running a statement ends. `wrong` is a check place reached with a value outside its range. -/
inductive Outcome where
  | normal (σ : Env)
  | exited
  | broke (σ : Env)
  | continued (σ : Env)
  | wrong
  | trapped

def Env.set (σ : Env) (n : Nat) (v : Word) : Env := fun m => if m = n then v else σ m

/-- What running a statement does, in wasm's terms. -/
inductive Exec : Env → Stmt → Outcome → Prop where
  | skip {σ : Env} : Exec σ .skip (.normal σ)
  | assign {σ : Env} {n : Nat} {e : Expr} {v : Word} :
      eval σ e = some v → Exec σ (.assign n e) (.normal (σ.set n v))
  | assignTrap {σ : Env} {n : Nat} {e : Expr} : eval σ e = none → Exec σ (.assign n e) .trapped
  | checkOk {σ : Env} {e : Expr} {lo hi : Int} {v : Word} :
      eval σ e = some v → lo ≤ v.toInt → v.toInt ≤ hi → Exec σ (.check e lo hi) (.normal σ)
  | checkWrong {σ : Env} {e : Expr} {lo hi : Int} {v : Word} :
      eval σ e = some v → ¬(lo ≤ v.toInt ∧ v.toInt ≤ hi) → Exec σ (.check e lo hi) .wrong
  | checkTrap {σ : Env} {e : Expr} {lo hi : Int} : eval σ e = none → Exec σ (.check e lo hi) .trapped
  | seqNormal {σ σ' : Env} {a b : Stmt} {o : Outcome} :
      Exec σ a (.normal σ') → Exec σ' b o → Exec σ (.seq a b) o
  | seqStop {σ : Env} {a b : Stmt} {o : Outcome} :
      Exec σ a o → (∀ σ', o ≠ .normal σ') → Exec σ (.seq a b) o
  | iteTrue {σ : Env} {c : Expr} {a b : Stmt} {v : Word} {o : Outcome} :
      eval σ c = some v → v ≠ 0#32 → Exec σ a o → Exec σ (.ite c a b) o
  | iteFalse {σ : Env} {c : Expr} {a b : Stmt} {o : Outcome} :
      eval σ c = some 0#32 → Exec σ b o → Exec σ (.ite c a b) o
  | iteTrap {σ : Env} {c : Expr} {a b : Stmt} : eval σ c = none → Exec σ (.ite c a b) .trapped
  | whileDone {σ : Env} {c : Expr} {body : Stmt} : eval σ c = some 0#32 → Exec σ (.while c body) (.normal σ)
  | whileTrap {σ : Env} {c : Expr} {body : Stmt} : eval σ c = none → Exec σ (.while c body) .trapped
  | whileNext {σ σ' : Env} {c : Expr} {body : Stmt} {v : Word} {o1 o : Outcome} :
      eval σ c = some v → v ≠ 0#32 → Exec σ body o1 → (o1 = .normal σ' ∨ o1 = .continued σ') →
      Exec σ' (.while c body) o → Exec σ (.while c body) o
  | whileBreak {σ σ' : Env} {c : Expr} {body : Stmt} {v : Word} :
      eval σ c = some v → v ≠ 0#32 → Exec σ body (.broke σ') → Exec σ (.while c body) (.normal σ')
  | whileStop {σ : Env} {c : Expr} {body : Stmt} {v : Word} {o : Outcome} :
      eval σ c = some v → v ≠ 0#32 → Exec σ body o → (o = .exited ∨ o = .wrong ∨ o = .trapped) →
      Exec σ (.while c body) o
  | exit {σ : Env} : Exec σ .exit .exited
  | brk {σ : Env} : Exec σ .brk (.broke σ)
  | cont {σ : Env} : Exec σ .cont (.continued σ)

/-- The locals a statement assigns anywhere inside (`assigned_in`). -/
def assigned : Stmt → List Nat
  | .assign n _ => [n]
  | .seq a b => assigned a ++ assigned b
  | .ite _ a b => assigned a ++ assigned b
  | .while _ b => assigned b
  | _ => []

/-- The locals an expression reads (`names_read`). -/
def vars : Expr → List Nat
  | .lit _ => []
  | .var n => [n]
  | .add a b => vars a ++ vars b
  | .sub a b => vars a ++ vars b
  | .mul a b => vars a ++ vars b
  | .band a b => vars a ++ vars b
  | .rem a b => vars a ++ vars b
  | .remU a b => vars a ++ vars b
  | .cmp _ a b => vars a ++ vars b
  | .ltu a b => vars a ++ vars b
  | .leu a b => vars a ++ vars b
  | .andAlso a b => vars a ++ vars b
  | .orElse a b => vars a ++ vars b
  | .neg a => vars a
  | .shrS a _ => vars a
  | .shrU a _ => vars a
  | .not a => vars a
  | .ite c a b => vars c ++ vars a ++ vars b

/-- The statement always ends by leaving (`exits`). -/
def exits : Stmt → Bool
  | .exit | .brk | .cont => true
  | .seq _ b => exits b
  | _ => false

def forget (F : Facts) (N : List Nat) : Facts := fun n => if n ∈ N then none else F n

/-- After `if c { a } else { b }`: what held before, less what either branch assigns; and when one branch always
leaves and the other assigns nothing the condition reads, how the condition came out. -/
def afterIf (F : Facts) (c : Expr) (a b : Stmt) : Facts :=
  let F' := forget F (assigned a ++ assigned b)
  if exits a && !exits b && (assigned b).all (fun n => !(vars c).contains n) then learn F' c false
  else if exits b && !exits a && (assigned a).all (fun n => !(vars c).contains n) then learn F' c true
  else F'

/-- A while loop's counters: each a local, the bound it keeps, and whether that bound is below (it only goes up)
or above. -/
abbrev Assume := List (Nat × Int × Bool)

def Holds (A : Assume) (σ : Env) : Prop :=
  ∀ n L up, (n, L, up) ∈ A → if up then L ≤ (σ n).toInt else (σ n).toInt ≤ L

/-- An assignment to n keeps every bound taken for n (`Lower::remember`). -/
def Keeps (A : Assume) (n : Nat) (s : Option Span) : Prop :=
  ∀ L up, (n, L, up) ∈ A → ∃ sp, s = some sp ∧ (if up then L ≤ sp.lo else sp.hi ≤ L)

/-- What is known at the top of each turn of a loop: what held before it, less what the body assigns, and each
counter's bound. -/
def head (F : Facts) (K : Assume) (body : Stmt) : Facts := fun n =>
  match K.find? (fun e => e.1 == n) with
  | some (_, L, up) => some (if up then ⟨L, hi32⟩ else ⟨lo32, L⟩)
  | none => if n ∈ assigned body then none else F n

/-- The counters are locals the body assigns, each with the bound it had before the loop. -/
def Counters (F : Facts) (K : Assume) (body : Stmt) : Prop :=
  (K.map (·.1)).Nodup ∧
  ∀ n L up, (n, L, up) ∈ K → n ∈ assigned body ∧ ∃ f, F n = some f ∧ L = (if up then f.lo else f.hi)

/-- The analysis: `Walk A F s F'` is the walk accepting s, with F known before it and F' after it, inside loops
whose counters keep the bounds A. -/
inductive Walk : Assume → Facts → Stmt → Facts → Prop where
  | skip {A F} : Walk A F .skip F
  | exit {A F} : Walk A F .exit F
  | brk {A F} : Walk A F .brk F
  | cont {A F} : Walk A F .cont F
  | assign {A F n e} : Keeps A n (span F e) → Walk A F (.assign n e) (F.set n (span F e))
  | check {A F e lo hi} {s : Span} : span F e = some s → lo ≤ s.lo → s.hi ≤ hi → Walk A F (.check e lo hi) F
  | seq {A F a b F1 F2} : Walk A F a F1 → Walk A F1 b F2 → Walk A F (.seq a b) F2
  | ite {A F c a b Fa Fb} :
      Walk A (learn F c true) a Fa → Walk A (learn F c false) b Fb → Walk A F (.ite c a b) (afterIf F c a b)
  /-- Any counters K at all (the Rust's choice is one), each keeping its bound from before the loop. -/
  | while {A F c body Fb} (K : Assume) :
      Counters F K body →
      Walk (K ++ A) (learn (head F K body) c true) body Fb →
      Walk A F (.while c body) (forget F (assigned body))

/-! ### Lemmas -/

theorem eval_frame (σ σ' : Env) : ∀ e, (∀ n ∈ vars e, σ' n = σ n) → eval σ' e = eval σ e := by
  intro e
  induction e with
  | lit => intro _; rfl
  | var n => intro h; simp [eval, h n (by simp [vars])]
  | add a b iha ihb | sub a b iha ihb | mul a b iha ihb | band a b iha ihb | rem a b iha ihb
  | remU a b iha ihb | cmp _ a b iha ihb | ltu a b iha ihb | leu a b iha ihb | andAlso a b iha ihb
  | orElse a b iha ihb =>
    intro h
    simp only [vars, List.mem_append] at h
    simp only [eval, iha (fun n hn => h n (Or.inl hn)), ihb (fun n hn => h n (Or.inr hn))]
  | neg a iha | shrS a _ iha | shrU a _ iha | not a iha =>
    intro h; simp only [vars] at h; simp only [eval, iha h]
  | ite c a b ihc iha ihb =>
    intro h; simp only [vars, List.mem_append] at h
    simp only [eval, ihc (fun n hn => h n (Or.inl (Or.inl hn))), iha (fun n hn => h n (Or.inl (Or.inr hn))),
      ihb (fun n hn => h n (Or.inr hn))]

/-- A statement leaves every local it does not assign as it was. -/
theorem exec_frame {σ : Env} {s : Stmt} {o : Outcome} (hx : Exec σ s o) :
    ∀ n, n ∉ assigned s → ∀ σ', (o = .normal σ' ∨ o = .broke σ' ∨ o = .continued σ') → σ' n = σ n := by
  induction hx with
  | skip => intro n _ σ' ho; rcases ho with h | h | h <;> cases h; rfl
  | @assign σ m e v he =>
    intro n hn σ' ho; rcases ho with h | h | h <;> cases h
    simp only [assigned, List.mem_singleton] at hn
    simp [Env.set, hn]
  | checkOk => intro n _ σ' ho; rcases ho with h | h | h <;> cases h; rfl
  | @seqNormal σ σ1 a b o ha hb iha ihb =>
    intro n hn σ' ho
    simp only [assigned, List.mem_append, not_or] at hn
    rw [ihb n hn.2 σ' ho, iha n hn.1 σ1 (Or.inl rfl)]
  | @seqStop σ a b o ha hstop iha =>
    intro n hn σ' ho
    simp only [assigned, List.mem_append, not_or] at hn
    exact iha n hn.1 σ' ho
  | @iteTrue σ c a b v o hc hv ha iha =>
    intro n hn σ' ho
    simp only [assigned, List.mem_append, not_or] at hn
    exact iha n hn.1 σ' ho
  | @iteFalse σ c a b o hc hb ihb =>
    intro n hn σ' ho
    simp only [assigned, List.mem_append, not_or] at hn
    exact ihb n hn.2 σ' ho
  | whileDone => intro n _ σ' ho; rcases ho with h | h | h <;> cases h; rfl
  | @whileNext σ σ1 c body v o1 o hc hv hb h1 hw ihb ihw =>
    intro n hn σ' ho
    rw [ihw n hn σ' ho]
    rcases h1 with h | h
    · exact ihb n hn σ1 (Or.inl h)
    · exact ihb n hn σ1 (Or.inr (Or.inr h))
  | @whileBreak σ σ1 c body v hc hv hb ihb =>
    intro n hn σ' ho; rcases ho with h | h | h <;> cases h
    exact ihb n hn _ (Or.inr (Or.inl rfl))
  | @whileStop σ c body v o hc hv hb hs ihb =>
    intro n hn σ' ho
    rcases hs with h | h | h <;> subst h <;> rcases ho with h' | h' | h' <;> cases h'
  | brk => intro n _ σ' ho; rcases ho with h | h | h <;> cases h; rfl
  | cont => intro n _ σ' ho; rcases ho with h | h | h <;> cases h; rfl
  | _ => intro n _ σ' ho; rcases ho with h | h | h <;> cases h

/-- A statement that always leaves never ends normally. -/
theorem exits_not_normal {σ : Env} {s : Stmt} {o : Outcome} (hx : Exec σ s o) :
    exits s = true → ∀ σ', o ≠ .normal σ' := by
  induction hx with
  | @seqNormal σ σ1 a b o ha hb iha ihb => intro he; simp only [exits] at he; exact ihb he
  | @seqStop σ a b o ha hstop iha => intro _; exact hstop
  | exit => intro _ σ' h; cases h
  | brk => intro _ σ' h; cases h
  | cont => intro _ σ' h; cases h
  | _ => intro he; simp [exits] at he

theorem forget_sound {F : Facts} {σ σ' : Env} {N : List Nat} (hF : Sound F σ)
    (hs : ∀ n, n ∉ N → σ' n = σ n) : Sound (forget F N) σ' := by
  intro n s h
  unfold forget at h
  split at h
  · cases h
  · rename_i hn; rw [hs n hn]; exact hF n s h

theorem assign_sound {F : Facts} {σ : Env} {n : Nat} {os : Option Span} {v : Word} (hF : Sound F σ)
    (hv : ∀ s, os = some s → s.has v) : Sound (F.set n os) (σ.set n v) := by
  intro m s h
  unfold Facts.set at h; unfold Env.set
  split at h
  · subst m; simp only [↓reduceIte]; exact hv s h
  · rename_i hm; simp only [hm, ↓reduceIte]; exact hF m s h

theorem assign_holds {A : Assume} {σ : Env} {n : Nat} {os : Option Span} {v : Word} (hA : Holds A σ)
    (hk : Keeps A n os) (hv : ∀ s, os = some s → s.has v) : Holds A (σ.set n v) := by
  intro m L up hm
  by_cases hmn : m = n
  · subst hmn
    obtain ⟨sp, hsp, hb⟩ := hk L up hm
    have := hv sp hsp
    simp only [Span.has] at this
    simp only [Env.set, ↓reduceIte]
    cases up <;> simp only [Bool.false_eq_true, ↓reduceIte] at hb ⊢ <;> omega
  · simp only [Env.set, hmn, ↓reduceIte]; exact hA m L up hm

theorem find_of_mem {K : Assume} (hnd : (K.map (·.1)).Nodup) {n : Nat} {L : Int} {up : Bool}
    (hm : (n, L, up) ∈ K) : K.find? (fun e => e.1 == n) = some (n, L, up) := by
  induction K with
  | nil => cases hm
  | cons e K ih =>
    simp only [List.map_cons, List.nodup_cons] at hnd
    simp only [List.find?_cons]
    rcases List.mem_cons.mp hm with h | h
    · subst h; simp
    · have hne : e.1 ≠ n := by
        intro he; apply hnd.1; rw [he]; exact List.mem_map.mpr ⟨_, h, rfl⟩
      have hb : (e.1 == n) = false := by simp [hne]
      simp only [hb]
      exact ih hnd.2 h

theorem head_sound {F : Facts} {K : Assume} {body : Stmt} {σ σ' : Env} (hF : Sound F σ)
    (hK : Holds K σ') (hs : ∀ n, n ∉ assigned body → σ' n = σ n) : Sound (head F K body) σ' := by
  intro n s h
  unfold head at h
  split at h
  · rename_i m L up hfind
    cases h
    have hm := List.mem_of_find?_eq_some hfind
    have hn := List.find?_some hfind
    simp only [beq_iff_eq] at hn; subst hn
    have hb := hK m L up hm
    have r := toInt_range (σ' m)
    cases up <;> simp only [Bool.false_eq_true, ↓reduceIte, Span.has] at hb ⊢ <;> constructor <;> omega
  · split at h
    · cases h
    · rename_i hn; rw [hs n hn]; exact hF n s h

theorem counters_holds {F : Facts} {K : Assume} {body : Stmt} {σ : Env} (hF : Sound F σ)
    (hK : Counters F K body) : Holds K σ := by
  intro n L up hm
  obtain ⟨_, f, hf, hL⟩ := hK.2 n L up hm
  have := hF n f hf
  simp only [Span.has] at this
  cases up <;> simp only [Bool.false_eq_true, ↓reduceIte] at hL ⊢ <;> omega

theorem head_head {F : Facts} {K : Assume} {body : Stmt} : head (head F K body) K body = head F K body := by
  funext n
  unfold head
  split <;> simp_all

theorem forget_head {F : Facts} {K : Assume} {body : Stmt} (hK : Counters F K body) :
    forget (head F K body) (assigned body) = forget F (assigned body) := by
  funext n
  unfold forget head
  split
  · rfl
  · rename_i hn
    split
    · rename_i m L up hfind
      have hm := List.mem_of_find?_eq_some hfind
      have he := List.find?_some hfind
      simp only [beq_iff_eq] at he; subst he
      exact absurd (hK.2 m L up hm).1 hn
    · simp [hn]

theorem counters_head {F : Facts} {K : Assume} {body : Stmt} (hK : Counters F K body) :
    Counters (head F K body) K body := by
  refine ⟨hK.1, fun n L up hm => ⟨(hK.2 n L up hm).1, ?_⟩⟩
  refine ⟨if up then ⟨L, hi32⟩ else ⟨lo32, L⟩, ?_, ?_⟩
  · unfold head; rw [find_of_mem hK.1 hm]
  · cases up <;> rfl

theorem holds_append {K A : Assume} {σ : Env} : Holds (K ++ A) σ ↔ Holds K σ ∧ Holds A σ := by
  constructor
  · intro h; exact ⟨fun n L up hm => h n L up (List.mem_append_left _ hm),
      fun n L up hm => h n L up (List.mem_append_right _ hm)⟩
  · intro ⟨hk, ha⟩ n L up hm
    rcases List.mem_append.mp hm with h | h
    · exact hk n L up h
    · exact ha n L up h

/-! ### The analysis is sound -/

/-- What `walk_sound` says of an outcome: never `wrong`; after it ends normally, what the walk knows holds and so
do the counters' bounds; after a break or continue, the bounds hold. -/
abbrev Good (A : Assume) (F' : Facts) (o : Outcome) : Prop :=
  o ≠ .wrong ∧ (∀ σ', o = .normal σ' → Sound F' σ' ∧ Holds A σ') ∧
    (∀ σ', (o = .broke σ' ∨ o = .continued σ') → Holds A σ')

theorem good_trapped {A : Assume} {F' : Facts} : Good A F' .trapped :=
  ⟨by simp, ⟨fun _ h => (by cases h), fun _ h => by rcases h with h | h <;> cases h⟩⟩

theorem good_exited {A : Assume} {F' : Facts} : Good A F' .exited :=
  ⟨by simp, ⟨fun _ h => (by cases h), fun _ h => by rcases h with h | h <;> cases h⟩⟩

theorem walk_sound {σ : Env} {s : Stmt} {o : Outcome} (hx : Exec σ s o) :
    ∀ A F F', Walk A F s F' → Sound F σ → Holds A σ → Good A F' o := by
  induction hx with
  | skip =>
    intro A F F' hw hF hA; cases hw
    exact ⟨by simp, fun σ' h => by cases h; exact ⟨hF, hA⟩, fun σ' h => by rcases h with h | h <;> cases h⟩
  | @assign σ n e v he =>
    intro A F F' hw hF hA; cases hw with
    | assign hk =>
      have hv : ∀ s, span F e = some s → s.has v := fun s hs => span_sound hF e s v hs he
      exact ⟨by simp, fun σ' h => by cases h; exact ⟨assign_sound hF hv, assign_holds hA hk hv⟩,
        fun σ' h => by rcases h with h | h <;> cases h⟩
  | assignTrap => intro A F F' _ _ _; exact good_trapped
  | checkOk =>
    intro A F F' hw hF hA; cases hw
    exact ⟨by simp, fun σ' h => by cases h; exact ⟨hF, hA⟩, fun σ' h => by rcases h with h | h <;> cases h⟩
  | @checkWrong σ e lo hi v he hout =>
    intro A F F' hw hF hA; cases hw with
    | check hs hlo hhi =>
      have := span_sound hF e _ v hs he
      simp only [Span.has] at this
      exact absurd ⟨by omega, by omega⟩ hout
  | checkTrap => intro A F F' _ _ _; exact good_trapped
  | @seqNormal σ σ1 a b o ha hb iha ihb =>
    intro A F F' hw hF hA; cases hw with
    | seq wa wb =>
      obtain ⟨-, hn, -⟩ := iha A F _ wa hF hA
      obtain ⟨hF1, hA1⟩ := hn σ1 rfl
      exact ihb A _ F' wb hF1 hA1
  | @seqStop σ a b o ha hstop iha =>
    intro A F F' hw hF hA; cases hw with
    | seq wa wb =>
      obtain ⟨hw', -, hbc⟩ := iha A F _ wa hF hA
      exact ⟨hw', fun σ' h => absurd h (hstop σ'), hbc⟩
  | @iteTrue σ c a b v o hc hv ha iha =>
    intro A F F' hw hF hA; cases hw with
    | ite wa wb =>
      have ht : truth v = true := by simp [truth, hv]
      have hl := learn_sound c F v hF hc; rw [ht] at hl
      obtain ⟨hw', hn, hbc⟩ := iha A _ _ wa hl hA
      refine ⟨hw', fun σ' h => ⟨?_, (hn σ' h).2⟩, hbc⟩
      have frame := exec_frame ha
      have hF' : Sound (forget F (assigned a ++ assigned b)) σ' :=
        forget_sound hF (fun n hn' => frame n (fun h' => hn' (List.mem_append_left _ h')) σ' (Or.inl h))
      unfold afterIf
      split
      · rename_i hx
        simp only [Bool.and_eq_true] at hx
        exact absurd h (exits_not_normal ha hx.1.1 σ')
      · split
        · rename_i _ hx
          simp only [Bool.and_eq_true, List.all_eq_true, Bool.not_eq_true', List.contains_eq_mem,
            decide_eq_false_iff_not] at hx
          have hc' : eval σ' c = some v := by
            rw [eval_frame σ σ' c (fun n hn' => frame n (fun h' => hx.2 n h' hn') σ' (Or.inl h))]; exact hc
          have := learn_sound c _ v hF' hc'; rw [ht] at this; exact this
        · exact hF'
  | @iteFalse σ c a b o hc hb ihb =>
    intro A F F' hw hF hA; cases hw with
    | ite wa wb =>
      have ht : truth 0#32 = false := by decide
      have hl := learn_sound c F _ hF hc; rw [ht] at hl
      obtain ⟨hw', hn, hbc⟩ := ihb A _ _ wb hl hA
      refine ⟨hw', fun σ' h => ⟨?_, (hn σ' h).2⟩, hbc⟩
      have frame := exec_frame hb
      have hF' : Sound (forget F (assigned a ++ assigned b)) σ' :=
        forget_sound hF (fun n hn' => frame n (fun h' => hn' (List.mem_append_right _ h')) σ' (Or.inl h))
      unfold afterIf
      split
      · rename_i hx
        simp only [Bool.and_eq_true, List.all_eq_true, Bool.not_eq_true', List.contains_eq_mem,
          decide_eq_false_iff_not] at hx
        have hc' : eval σ' c = some 0#32 := by
          rw [eval_frame σ σ' c (fun n hn' => frame n (fun h' => hx.2 n h' hn') σ' (Or.inl h))]; exact hc
        have := learn_sound c _ _ hF' hc'; rw [ht] at this; exact this
      · split
        · rename_i _ hx
          simp only [Bool.and_eq_true] at hx
          exact absurd h (exits_not_normal hb hx.1.1 σ')
        · exact hF'
  | iteTrap => intro A F F' _ _ _; exact good_trapped
  | whileDone =>
    intro A F F' hw hF hA; cases hw
    exact ⟨by simp, fun σ' h => by cases h; exact ⟨forget_sound hF (fun _ _ => rfl), hA⟩,
      fun σ' h => by rcases h with h | h <;> cases h⟩
  | whileTrap => intro A F F' _ _ _; exact good_trapped
  | @whileNext σ σ1 c body v o1 o hc hv hb h1 hw ihb ihw =>
    intro A F F' hwk hF hA; cases hwk with
    | @«while» _ _ _ _ Fb K hK wb =>
      -- this turn: the body runs from the loop's head, where the condition held
      have hKσ := counters_holds hF hK
      have hH : Sound (head F K body) σ := head_sound hF hKσ (fun _ _ => rfl)
      have ht : truth v = true := by simp [truth, hv]
      have hl := learn_sound c _ v hH hc; rw [ht] at hl
      obtain ⟨-, hn, hbc⟩ := ihb (K ++ A) _ Fb wb hl (holds_append.mpr ⟨hKσ, hA⟩)
      have hA1 : Holds (K ++ A) σ1 := by
        rcases h1 with h | h
        · exact (hn σ1 h).2
        · exact hbc σ1 (Or.inr h)
      have frame : ∀ n, n ∉ assigned body → σ1 n = σ n := by
        intro n hn'; rcases h1 with h | h
        · exact exec_frame hb n hn' σ1 (Or.inl h)
        · exact exec_frame hb n hn' σ1 (Or.inr (Or.inr h))
      -- the next turns: the same walk, from the head's facts, which hold again
      have hH1 : Sound (head F K body) σ1 := head_sound hF (holds_append.mp hA1).1 frame
      have wnext : Walk A (head F K body) (.while c body) (forget F (assigned body)) := by
        have := Walk.while (A := A) (c := c) K (counters_head hK) (by rw [head_head]; exact wb)
        rw [forget_head hK] at this; exact this
      exact ihw A _ _ wnext hH1 (holds_append.mp hA1).2
  | @whileBreak σ σ1 c body v hc hv hb ihb =>
    intro A F F' hwk hF hA; cases hwk with
    | @«while» _ _ _ _ Fb K hK wb =>
      have hKσ := counters_holds hF hK
      have hH : Sound (head F K body) σ := head_sound hF hKσ (fun _ _ => rfl)
      have ht : truth v = true := by simp [truth, hv]
      have hl := learn_sound c _ v hH hc; rw [ht] at hl
      obtain ⟨-, -, hbc⟩ := ihb (K ++ A) _ Fb wb hl (holds_append.mpr ⟨hKσ, hA⟩)
      have hA1 := hbc σ1 (Or.inl rfl)
      refine ⟨by simp, fun σ' h => ?_, fun σ' h => by rcases h with h | h <;> cases h⟩
      cases h
      exact ⟨forget_sound hF (fun n hn' => exec_frame hb n hn' σ1 (Or.inr (Or.inl rfl))),
        (holds_append.mp hA1).2⟩
  | @whileStop σ c body v o hc hv hb hs ihb =>
    intro A F F' hwk hF hA; cases hwk with
    | @«while» _ _ _ _ Fb K hK wb =>
      have hKσ := counters_holds hF hK
      have hH : Sound (head F K body) σ := head_sound hF hKσ (fun _ _ => rfl)
      have ht : truth v = true := by simp [truth, hv]
      have hl := learn_sound c _ v hH hc; rw [ht] at hl
      obtain ⟨hw', -, -⟩ := ihb (K ++ A) _ Fb wb hl (holds_append.mpr ⟨hKσ, hA⟩)
      refine ⟨hw', fun σ' h => ?_, fun σ' h => ?_⟩
      · rcases hs with h' | h' | h' <;> subst h' <;> cases h
      · rcases hs with h' | h' | h' <;> subst h' <;> rcases h with h | h <;> cases h
  | exit => intro A F F' _ _ _; exact good_exited
  | brk =>
    intro A F F' _ _ hA
    exact ⟨by simp, fun σ' h => (by cases h), fun σ' h => by rcases h with h | h <;> cases h; exact hA⟩
  | cont =>
    intro A F F' _ _ hA
    exact ⟨by simp, fun σ' h => (by cases h), fun σ' h => by rcases h with h | h <;> cases h; exact hA⟩

/-- The result: a program the analysis accepts, starting with nothing known, never reaches a check place with a
value outside its range. -/
theorem accepted_never_wrong {s : Stmt} {F' : Facts} (hw : Walk [] (fun _ => none) s F') (σ : Env) :
    ¬ Exec σ s .wrong := by
  intro hx
  exact (walk_sound hx [] _ F' hw (fun _ _ h => by cases h) (fun _ _ _ h => by cases h)).1 rfl

end Ranges
