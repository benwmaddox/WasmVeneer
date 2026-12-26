//! The syntax tree shared by the parser, compiler, decompiler and printer.

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

/// Keeps one copy of each type name for the life of the program, so a
/// concrete reference type (`ref Point`) can be `Copy` like the others.
pub fn intern(s: &str) -> &'static str {
    static NAMES: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    let mut set = NAMES.get_or_init(Default::default).lock().unwrap();
    if let Some(x) = set.get(s) {
        return x;
    }
    let x: &'static str = Box::leak(s.to_string().into_boxed_str());
    set.insert(x);
    x
}

/// A WebAssembly value type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Val {
    I32,
    I64,
    F32,
    F64,
    V128,
    Ref(RefTy),
}

/// What a reference points at. These are wasm's abstract heap types.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Heap {
    Func,
    Extern,
    Any,
    Eq,
    I31,
    Struct,
    Array,
    Exn,
    /// The bottom types: only null has them.
    None,
    NoFunc,
    NoExtern,
    NoExn,
    /// A type the module declares, by name: `ref Point`.
    Type(&'static str),
}

pub const HEAPS: [Heap; 12] = [
    Heap::Func,
    Heap::Extern,
    Heap::Any,
    Heap::Eq,
    Heap::I31,
    Heap::Struct,
    Heap::Array,
    Heap::Exn,
    Heap::None,
    Heap::NoFunc,
    Heap::NoExtern,
    Heap::NoExn,
];

impl Heap {
    /// The word for the heap type, as in `ref.null[func]` and `ref func`.
    pub fn word(self) -> &'static str {
        match self {
            Heap::Func => "func",
            Heap::Extern => "extern",
            Heap::Any => "any",
            Heap::Eq => "eq",
            Heap::I31 => "i31",
            Heap::Struct => "struct",
            Heap::Array => "array",
            Heap::Exn => "exn",
            Heap::None => "none",
            Heap::NoFunc => "nofunc",
            Heap::NoExtern => "noextern",
            Heap::NoExn => "noexn",
            Heap::Type(n) => n,
        }
    }

    /// An abstract heap type's word; declared types are not found here.
    pub fn from_word(w: &str) -> Option<Heap> {
        HEAPS.iter().copied().find(|h| h.word() == w)
    }

    /// True when every reference to `self` is also a reference to `other`.
    /// Declared types need the module to answer; see `ModTypes::heap_sub`.
    pub fn sub(self, other: Heap) -> bool {
        use Heap::*;
        self == other
            || matches!(
                (self, other),
                (None, Any | Eq | I31 | Struct | Array)
                    | (I31 | Struct | Array, Eq | Any)
                    | (Eq, Any)
                    | (NoFunc, Func)
                    | (NoExtern, Extern)
                    | (NoExn, Exn)
            )
    }
}

/// A reference type: `funcref` is a nullable func reference, `ref func` one that is never null.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RefTy {
    pub nullable: bool,
    pub heap: Heap,
}

impl RefTy {
    pub const FUNCREF: RefTy = RefTy {
        nullable: true,
        heap: Heap::Func,
    };
    pub const EXTERNREF: RefTy = RefTy {
        nullable: true,
        heap: Heap::Extern,
    };

    pub fn sub(self, other: RefTy) -> bool {
        (other.nullable || !self.nullable) && self.heap.sub(other.heap)
    }

    pub fn name(self) -> &'static str {
        use Heap::*;
        if let Type(n) = self.heap {
            return intern(&if self.nullable {
                format!("ref null {n}")
            } else {
                format!("ref {n}")
            });
        }
        if self.nullable {
            match self.heap {
                Func => "funcref",
                Extern => "externref",
                Any => "anyref",
                Eq => "eqref",
                I31 => "i31ref",
                Struct => "structref",
                Array => "arrayref",
                Exn => "exnref",
                None => "nullref",
                NoFunc => "nullfuncref",
                NoExtern => "nullexternref",
                NoExn => "nullexnref",
                Type(_) => unreachable!(),
            }
        } else {
            match self.heap {
                Func => "ref func",
                Extern => "ref extern",
                Any => "ref any",
                Eq => "ref eq",
                I31 => "ref i31",
                Struct => "ref struct",
                Array => "ref array",
                Exn => "ref exn",
                None => "ref none",
                NoFunc => "ref nofunc",
                NoExtern => "ref noextern",
                NoExn => "ref noexn",
                Type(_) => unreachable!(),
            }
        }
    }

    /// `funcref`, `ref func`, `ref Point` or `ref null Point`, one word each.
    pub fn from_words(words: &[&str]) -> Option<RefTy> {
        let heap =
            |w: &str| Heap::from_word(w).or_else(|| is_type_name(w).then(|| Heap::Type(intern(w))));
        match words {
            ["ref", "null", h] => {
                return Some(RefTy {
                    nullable: true,
                    heap: heap(h)?,
                });
            }
            ["ref", h] => {
                return Some(RefTy {
                    nullable: false,
                    heap: heap(h)?,
                });
            }
            [_] => {}
            _ => return None,
        }
        let first = words[0];
        HEAPS
            .iter()
            .map(|&heap| RefTy {
                nullable: true,
                heap,
            })
            .find(|r| r.name() == first)
    }
}

/// A source-level type. Signed and unsigned integers share a wasm type;
/// the sign only picks which instruction an operator turns into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ty {
    /// True or false, stored as an i32 holding 0 or 1.
    Bool,
    Int,
    UInt,
    Long,
    ULong,
    Float,
    Double,
    /// 128 bits of SIMD lanes. Lane operations are instruction calls such as `i32x4.add(a, b)`.
    V128,
    /// A reference, such as `funcref` or `ref extern`.
    Ref(RefTy),
    /// A type defined in source (`type Lane { stored int; ... }`): checked while compiling and then replaced by
    /// its stored type (see usertypes.rs), so the rest of the compiler never sees one.
    User(&'static str),
}

impl Ty {
    pub fn val(self) -> Val {
        match self {
            Ty::Bool | Ty::Int | Ty::UInt => Val::I32,
            Ty::Long | Ty::ULong => Val::I64,
            Ty::Float => Val::F32,
            Ty::Double => Val::F64,
            Ty::V128 => Val::V128,
            Ty::Ref(r) => Val::Ref(r),
            // (lowered to its stored type before anything asks for a wasm type)
            Ty::User(n) => panic!("internal error: type {n} reached wasm before being lowered"),
        }
    }

    /// The signed or float type a bare wasm value type reads as.
    pub fn from_val(v: Val) -> Ty {
        match v {
            Val::I32 => Ty::Int,
            Val::I64 => Ty::Long,
            Val::F32 => Ty::Float,
            Val::F64 => Ty::Double,
            Val::V128 => Ty::V128,
            Val::Ref(r) => Ty::Ref(r),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Ty::Bool => "bool",
            Ty::Int => "int",
            Ty::UInt => "uint",
            Ty::Long => "long",
            Ty::ULong => "ulong",
            Ty::Float => "float",
            Ty::Double => "double",
            Ty::V128 => "v128",
            Ty::Ref(r) => r.name(),
            Ty::User(n) => n,
        }
    }

    pub fn from_name(s: &str) -> Option<Ty> {
        Some(match s {
            "bool" => Ty::Bool,
            "int" => Ty::Int,
            "uint" => Ty::UInt,
            "long" => Ty::Long,
            "ulong" => Ty::ULong,
            "float" => Ty::Float,
            "double" => Ty::Double,
            "v128" => Ty::V128,
            _ => return RefTy::from_words(&s.split(' ').collect::<Vec<_>>()).map(Ty::Ref),
        })
    }

    pub fn is_ref(self) -> bool {
        matches!(self, Ty::Ref(_))
    }

    pub fn is_float(self) -> bool {
        matches!(self, Ty::Float | Ty::Double)
    }

    /// int, uint, long or ulong.
    pub fn is_integer(self) -> bool {
        matches!(self, Ty::Int | Ty::UInt | Ty::Long | Ty::ULong)
    }

    pub fn is_unsigned(self) -> bool {
        matches!(self, Ty::UInt | Ty::ULong)
    }
}

/// True for a word that can name a declared type.
fn is_type_name(w: &str) -> bool {
    let mut cs = w.chars();
    cs.next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && cs.all(|c| c.is_alphanumeric() || c == '_')
        && w != "null"
}

#[derive(Clone, Debug, PartialEq)]
pub struct Module {
    pub items: Vec<Item>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    /// `type BinOp = fn(int, int) : int;`, or a struct or array type.
    Type(TypeDef),
    /// `rec { type A = ...; type B = ...; }`: types that may name each other.
    Rec(Vec<TypeDef>),
    Memory(Memory),
    Table(Table),
    Global(Global),
    /// `tag oops(int, long);`: an exception tag, with the values a throw carries.
    Tag(Tag),
    /// An imported function: `import "env" "log" fn log(int x);`
    Import(Import),
    Func(Func),
    /// A type defined in source; gone after usertypes::lower.
    UserType(UserType),
    Data(Data),
    Elem(Elem),
    /// `start init;`
    Start(String),
    /// `export "name" fn f;`: an export written apart from its item.
    Export(Export),
    /// `data count;`: the data count section, which bulk memory instructions need.
    DataCount,
    /// `module "name";`: the module's name in the name section.
    ModuleName(String),
    /// `custom "producers" = "...";`: a custom section, kept as bytes. Written after
    /// the name section, in source order.
    Custom {
        name: String,
        bytes: Vec<u8>,
    },
    /// `custom "name";`: where the name section goes among the custom sections,
    /// when it is not first.
    NamesHere,
    /// `const long MASK = 0xF0L;`: a named value worked out while compiling. Gone before
    /// code is made: every use becomes the value (see `comptime`).
    Const(Const),
    /// `build { ... }`: code run while compiling; the memory it writes becomes data segments.
    Build(Block),
}

/// `const int MONTHS = 0;`, or a value computed by calling functions: `const long M = mask("dd:dd");`
#[derive(Clone, Debug, PartialEq)]
pub struct Const {
    pub name: String,
    pub ty: Ty,
    pub value: Expr,
    /// A `bool` that must hold once the value is known, and the error when it does not. A `layout` uses it to
    /// refuse a region placed `at` an address inside the one before it.
    pub check: Option<(Expr, String)>,
}

/// `type Lane { stored int; check(int v) : bool { v >= 0 && v <= 64 } }`: a type defined in source. Wasm sees
/// only its stored type; the members say what the type allows, and run while compiling (`check`, `from`) or
/// are inlined where they are used (operators and methods). See usertypes.rs.
#[derive(Clone, Debug, PartialEq)]
pub struct UserType {
    /// Nominal target of a typed memory32 record address.
    pub record: Option<String>,
    pub name: String,
    pub stored: Ty,
    pub members: Vec<Member>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Member {
    /// `check(int v) : bool { ... }`: whether a value is one of this type.
    Check(Func),
    /// `from(double d) : int { ... }`: the stored value a literal of that type becomes.
    From(Func),
    /// `op + = stored;`: the stored type's operator, on two values of this type.
    OpStored(String),
    /// `op *(Fixed16 a, Fixed16 b) : Fixed16 { ... }`, or one param for `-x` and `!x`.
    Op(String, Func),
    /// `fn floor(Fixed16 self) : int { ... }`: called `x.floor()` or `Fixed16.floor(x)`.
    Method(Func),
    /// `const Lane MAX = 64;`: `Lane.MAX`.
    Const(Const),
}

/// Where an imported item comes from: `import "env" "memory" memory 1;`
pub type ImportFrom = Option<(String, String)>;

/// `type Circle : Shape = struct { double r; };`
#[derive(Clone, Debug, PartialEq)]
pub struct TypeDef {
    pub name: String,
    /// `open type`: other types may name this one as their supertype (wasm's non-final).
    pub open: bool,
    /// `: Shape`: the declared supertype.
    pub sup: Option<String>,
    pub comp: Comp,
}

/// What a declared type is.
#[derive(Clone, Debug, PartialEq)]
pub enum Comp {
    /// `fn(int, int) : int`
    Func { params: Vec<Ty>, results: Vec<Ty> },
    /// `struct { mut double x; double y; }`
    Struct(Vec<Field>),
    /// `array<mut byte>`
    Array(FieldTy),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub name: String,
    pub ty: FieldTy,
}

/// A struct field or array element: `mut byte`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FieldTy {
    pub mutable: bool,
    pub ty: Storage,
}

/// What a field holds. `byte` and `short` are packed: 8 and 16 bits, read back
/// as int with a sign or without (`struct.get_s`, `struct.get_u`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Storage {
    Byte,
    Short,
    Val(Ty),
}

impl Storage {
    pub fn name(self) -> &'static str {
        match self {
            Storage::Byte => "byte",
            Storage::Short => "short",
            Storage::Val(t) => t.name(),
        }
    }

    /// The type a read gives: packed fields read as int.
    pub fn unpacked(self) -> Ty {
        match self {
            Storage::Byte | Storage::Short => Ty::Int,
            Storage::Val(t) => t,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Memory {
    pub name: String,
    pub export: Option<String>,
    pub import: ImportFrom,
    pub min: u64,
    pub max: Option<u64>,
    /// Shared between threads (needs a max).
    pub shared: bool,
    /// 64-bit addresses (memory64), written with `L` limits: `memory 1L;`.
    pub long: bool,
    /// `page 1`: a custom page size in bytes, stored as its log2. None is the default 64 KiB.
    pub page_size_log2: Option<u32>,
}

/// `tag oops(int code);`: an exception tag. `throw[oops](1)` throws it with
/// its values; a `try_table` catch clause names it.
#[derive(Clone, Debug, PartialEq)]
pub struct Tag {
    pub name: String,
    pub export: Option<String>,
    pub import: ImportFrom,
    /// `as T`: the tag's function type, when it must be a particular type entry.
    pub ty: Option<String>,
    pub params: Vec<Ty>,
}

/// `table ops : funcref[4];` or `table ops : funcref[4, 8];`
#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    pub name: String,
    pub export: Option<String>,
    pub import: ImportFrom,
    pub elem: RefTy,
    pub min: u64,
    pub max: Option<u64>,
    /// 64-bit indexes (table64), written with `L` limits: `funcref[1L]`.
    pub long: bool,
    /// `= e`: the value every slot starts with, instead of null.
    pub init: Option<Expr>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Global {
    pub export: Option<String>,
    pub import: ImportFrom,
    pub mutable: bool,
    pub ty: Ty,
    pub name: String,
    /// None for an imported global.
    pub init: Option<Expr>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Import {
    pub module: String,
    pub field: String,
    pub name: String,
    /// `as T`: the function's type, when it must be a particular type entry.
    pub ty: Option<String>,
    pub params: Vec<Param>,
    /// `: int`, or `: (int, int)` for several results.
    pub results: Vec<Ty>,
}

/// `data memory[16] = "hi";` (active) or `data greeting = "hi";` (passive).
#[derive(Clone, Debug, PartialEq)]
pub struct Data {
    pub name: String,
    /// Active: the memory and the offset expression.
    pub active: Option<(String, Expr)>,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ElemMode {
    Passive,
    /// `elem declare = [f];`: declares functions for `ref.func`.
    Declared,
    /// `elem tbl[0] = ...`: the table and offset. `explicit` is wasm's longer
    /// encoding that names the table index, written `elem table tbl[0] = ...`.
    Active {
        table: String,
        explicit: bool,
        offset: Expr,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum ElemItems {
    /// `[f, g]`: function names.
    Funcs(Vec<String>),
    /// `funcref [ref.func[f](), ref.null[func]()]`: one expression per entry.
    Exprs(RefTy, Vec<Expr>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Elem {
    pub name: String,
    pub mode: ElemMode,
    pub items: ElemItems,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportKind {
    Func,
    Table,
    Memory,
    Global,
    Tag,
}

impl ExportKind {
    pub fn word(self) -> &'static str {
        match self {
            ExportKind::Func => "fn",
            ExportKind::Table => "table",
            ExportKind::Memory => "memory",
            ExportKind::Global => "global",
            ExportKind::Tag => "tag",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Export {
    pub name: String,
    pub kind: ExportKind,
    pub target: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    pub ty: Ty,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Func {
    pub export: Option<String>,
    pub name: String,
    /// `as T`: the function's type, when it must be a particular type entry.
    pub ty: Option<String>,
    pub params: Vec<Param>,
    /// `: int`, or `: (int, int)` for several results.
    pub results: Vec<Ty>,
    /// Locals are declared at the top of the function body, before any statement.
    pub locals: Vec<Local>,
    pub body: Block,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Local {
    pub ty: Ty,
    pub name: String,
    pub init: Option<Expr>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    /// The value the block produces, written last without a `;`.
    pub tail: Option<Box<Expr>>,
}

/// The label of a function's body: `br 'fn v;` leaves the function, like
/// `return v;` but written as wasm's `br` to the outermost block.
pub const FN_LABEL: &str = "fn";

#[derive(Clone, Debug, PartialEq)]
pub enum Stmt {
    Expr(Expr),
    Assign(String, Expr),
    /// `let s = e;`: a value left on the wasm stack, with no local behind it.
    /// It is used exactly once, and values are used in the order they were made.
    /// `let q, r = divmod(a, b);` names each value of an expression that gives several.
    Let(Vec<String>, Expr),
    /// `int x = e;` after the start of a function body: visible from here to
    /// the end of its block. (Declarations at the start are `Func::locals`.)
    Local(Local),
    While {
        label: Option<String>,
        cond: Expr,
        body: Block,
    },
    Break(Option<String>),
    Continue(Option<String>),
    Return(Option<Expr>),
    Br(String, Option<Expr>),
    BrIf(String, Expr),
    /// `br_table ['a, 'b] 'default idx;`, or `... 'default v, idx;` to carry a value.
    BrTable(Vec<String>, String, Option<Expr>, Expr),
    Unreachable,
    Nop,
    /// A note for the reader, printed as `// text`. Compiles to nothing.
    Comment(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    And,
    Or,
    Xor,
    Shl,
    Shr,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    /// `a && b`: b runs only when a is true.
    AndAlso,
    /// `a || b`: b runs only when a is false.
    OrElse,
}

impl BinOp {
    pub fn symbol(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Rem => "%",
            BinOp::And => "&",
            BinOp::Or => "|",
            BinOp::Xor => "^",
            BinOp::Shl => "<<",
            BinOp::Shr => ">>",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::AndAlso => "&&",
            BinOp::OrElse => "||",
        }
    }

    pub fn is_logical(self) -> bool {
        matches!(self, BinOp::AndAlso | BinOp::OrElse)
    }

    pub fn is_compare(self) -> bool {
        matches!(
            self,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
        )
    }

    /// Binding strength; higher binds tighter. Follows Rust's ordering.
    pub fn prec(self) -> u8 {
        match self {
            BinOp::OrElse => 1,
            BinOp::AndAlso => 2,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => 3,
            BinOp::Or => 4,
            BinOp::Xor => 5,
            BinOp::And => 6,
            BinOp::Shl | BinOp::Shr => 7,
            BinOp::Add | BinOp::Sub => 8,
            BinOp::Mul | BinOp::Div | BinOp::Rem => 9,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
}

/// A float literal that is not an ordinary number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Special {
    Inf,
    /// NaN with an optional explicit payload (mantissa bits).
    Nan(Option<u64>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum LitVal {
    Int(i128),
    /// Decimal text, sign included, e.g. "-1.5" or "1e20".
    Float(String),
    Special {
        neg: bool,
        kind: Special,
    },
}

impl LitVal {
    /// The type of a literal: its suffix, else `int` for whole numbers and
    /// `double` for decimals. Literals never take a type from their surroundings.
    pub fn ty(&self, suffix: Option<Ty>) -> Ty {
        suffix.unwrap_or(match self {
            LitVal::Int(_) => Ty::Int,
            _ => Ty::Double,
        })
    }
}

/// A positional immediate in an instruction call's brackets: `i8x16.extract_lane_s[3](v)`.
#[derive(Clone, Debug, PartialEq)]
pub enum Imm {
    Num(i128),
    Word(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    /// A literal. With no suffix it is `int` or `double`; see `LitVal::ty`.
    Lit(LitVal, Option<Ty>),
    Var(String),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Cast(Box<Expr>, Ty),
    Call(String, Vec<Expr>),
    /// A raw wasm instruction used as a function, e.g. `i32.div_u(a, b)`.
    Op {
        name: String,
        /// Positional immediates, in the order the binary format lists them.
        imms: Vec<Imm>,
        /// Named immediates that default when left out: `offset=`, `align=` (bytes),
        /// `mem=`, `dst_mem=`, `src_mem=`.
        keys: Vec<(String, Imm)>,
        args: Vec<Expr>,
    },
    /// `(a, b)`: several values, where a function, block, `return` or `br` gives them.
    Tuple(Vec<Expr>),
    /// `(x := e)`: store into a local and also produce the value.
    Tee(String, Box<Expr>),
    /// `if 'L (int a = x) c : (int, int) as T { ... } else { ... }`. Params,
    /// results and type name are written only when the if needs a function type.
    If {
        /// `if 'L c { ... }`: set when a branch jumps to the end of the if.
        label: Option<String>,
        /// Computed before the condition; each branch starts with them on its stack.
        params: Vec<BlockParam>,
        cond: Box<Expr>,
        /// None: the type comes from the branches.
        results: Option<Vec<Ty>>,
        ty: Option<String>,
        then: Block,
        els: Option<Block>,
    },
    /// `br_if 'L v if c`: jumps to 'L carrying v when c holds, otherwise gives v.
    BrIf {
        label: String,
        value: Box<Expr>,
        cond: Box<Expr>,
    },
    /// `br_on_null 'L x`, `br_on_cast[anyref, ref T] 'L x`, ...: branches on
    /// what a reference is. See `BrOn` for what each carries and gives.
    BrOn {
        on: BrOn,
        label: String,
        value: Box<Expr>,
    },
    /// `block 'L (int a = x) : (int, int) as T { ... }`: params, results and
    /// type name are all optional.
    ///
    /// With `catches` it is a `try_table`: `try_table 'L catch oops 'h { ... }`.
    /// An exception thrown inside that a clause matches jumps to the clause's
    /// label, an outer one, carrying what the clause says.
    Block {
        label: String,
        params: Vec<BlockParam>,
        results: Vec<Ty>,
        /// The declared function type to use, when it is not the one the compiler would pick.
        ty: Option<String>,
        /// Some for a `try_table`, with its clauses in order (maybe none).
        catches: Option<Vec<Catch>>,
        body: Block,
    },
    /// Like a block; a branch to a loop goes back to its start, carrying its params.
    Loop {
        label: String,
        params: Vec<BlockParam>,
        results: Vec<Ty>,
        ty: Option<String>,
        body: Block,
    },
}

/// A `try_table` clause. `catch oops 'h` jumps to 'h with the tag's values;
/// `catch_ref oops 'h` adds the exception itself (an `exnref`) after them;
/// `catch_all 'h` carries nothing; `catch_all_ref 'h` carries the exception.
#[derive(Clone, Debug, PartialEq)]
pub struct Catch {
    /// None for `catch_all` and `catch_all_ref`.
    pub tag: Option<String>,
    /// The `_ref` forms: the exception travels too.
    pub with_ref: bool,
    pub label: String,
}

impl Catch {
    pub fn word(&self) -> &'static str {
        match (self.tag.is_some(), self.with_ref) {
            (true, false) => "catch",
            (true, true) => "catch_ref",
            (false, false) => "catch_all",
            (false, true) => "catch_all_ref",
        }
    }
}

/// `int a = x` in a block's head: x is computed before the block, and inside it
/// `a` is a value on the stack, used once like a `let`.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockParam {
    pub ty: Ty,
    pub name: String,
    pub init: Expr,
}

/// The four branches on a reference.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BrOn {
    /// Jumps when the value is null; otherwise gives it, now never null.
    Null,
    /// Jumps carrying the value when it is not null; otherwise gives nothing.
    NonNull,
    /// `[from, to]`: jumps carrying the value when it is a `to`; otherwise gives it.
    Cast(RefTy, RefTy),
    /// `[from, to]`: jumps carrying the value when it is not a `to`; otherwise gives it as a `to`.
    CastFail(RefTy, RefTy),
}

impl BrOn {
    /// True when a taken branch carries the reference (null never is carried).
    pub fn carries_ref(self) -> bool {
        !matches!(self, BrOn::Null)
    }

    pub fn word(self) -> &'static str {
        match self {
            BrOn::Null => "br_on_null",
            BrOn::NonNull => "br_on_non_null",
            BrOn::Cast(..) => "br_on_cast",
            BrOn::CastFail(..) => "br_on_cast_fail",
        }
    }

    /// `from` without the values `to` takes: null only when `from` allows it and `to` does not.
    fn minus(from: RefTy, to: RefTy) -> RefTy {
        RefTy {
            nullable: from.nullable && !to.nullable,
            ..from
        }
    }

    /// What the branch carries to its label, for a value of type `v`.
    pub fn carries(self, v: RefTy) -> Option<RefTy> {
        match self {
            BrOn::Null => None,
            BrOn::NonNull => Some(RefTy {
                nullable: false,
                ..v
            }),
            BrOn::Cast(_, to) => Some(to),
            BrOn::CastFail(from, to) => Some(Self::minus(from, to)),
        }
    }

    /// What it gives when it does not jump.
    pub fn falls(self, v: RefTy) -> Option<RefTy> {
        match self {
            BrOn::Null => Some(RefTy {
                nullable: false,
                ..v
            }),
            BrOn::NonNull => None,
            BrOn::Cast(from, to) => Some(Self::minus(from, to)),
            BrOn::CastFail(_, to) => Some(to),
        }
    }
}

/// A function's locals in declaration order, including declarations
/// nested inside the initializers of leading locals.
pub fn all_locals(f: &Func) -> Vec<&Local> {
    let mut out = Vec::with_capacity(f.locals.len());
    for l in &f.locals {
        out.push(l);
        if let Some(init) = &l.init {
            stmts_in_expr(init, &mut |s| {
                if let Stmt::Local(inner) = s {
                    out.push(inner);
                }
            });
        }
    }
    stmts_in_order(&f.body, &mut |s| {
        if let Stmt::Local(l) = s {
            out.push(l);
        }
    });
    out
}

fn stmts_in_expr<'a>(e: &'a Expr, f: &mut dyn FnMut(&'a Stmt)) {
    match e {
        Expr::Lit(..) | Expr::Var(_) => {}
        Expr::Unary(_, x) | Expr::Cast(x, _) | Expr::Tee(_, x) => stmts_in_expr(x, f),
        Expr::Binary(_, a, b) => {
            stmts_in_expr(a, f);
            stmts_in_expr(b, f);
        }
        Expr::Call(_, xs) | Expr::Op { args: xs, .. } | Expr::Tuple(xs) => {
            xs.iter().for_each(|x| stmts_in_expr(x, f))
        }
        Expr::BrIf { value, cond, .. } => {
            stmts_in_expr(value, f);
            stmts_in_expr(cond, f);
        }
        Expr::BrOn { value, .. } => stmts_in_expr(value, f),
        Expr::If {
            params,
            cond,
            then,
            els,
            ..
        } => {
            params.iter().for_each(|p| stmts_in_expr(&p.init, f));
            stmts_in_expr(cond, f);
            stmts_in_order(then, f);
            if let Some(b) = els {
                stmts_in_order(b, f);
            }
        }
        Expr::Block { params, body, .. } | Expr::Loop { params, body, .. } => {
            params.iter().for_each(|p| stmts_in_expr(&p.init, f));
            stmts_in_order(body, f);
        }
    }
}

/// Calls `f` on every statement in `b` and in blocks inside it, in source order.
pub fn stmts_in_order<'a>(b: &'a Block, f: &mut dyn FnMut(&'a Stmt)) {
    for s in &b.stmts {
        f(s);
        match s {
            Stmt::Expr(e)
            | Stmt::Assign(_, e)
            | Stmt::Let(_, e)
            | Stmt::BrIf(_, e)
            | Stmt::Return(Some(e))
            | Stmt::Br(_, Some(e))
            | Stmt::Local(Local { init: Some(e), .. }) => stmts_in_expr(e, f),
            Stmt::BrTable(_, _, v, i) => {
                if let Some(v) = v {
                    stmts_in_expr(v, f);
                }
                stmts_in_expr(i, f);
            }
            Stmt::While { cond, body, .. } => {
                stmts_in_expr(cond, f);
                stmts_in_order(body, f);
            }
            _ => {}
        }
    }
    if let Some(t) = &b.tail {
        stmts_in_expr(t, f);
    }
}

/// Calls `f` on every block, loop and if in `b`, in the order the compiler
/// emits their instructions: a block's params come before it.
pub fn blocks_in_order<'a>(b: &'a Block, f: &mut dyn FnMut(&'a Expr)) {
    fn stmt<'a>(s: &'a Stmt, f: &mut dyn FnMut(&'a Expr)) {
        match s {
            Stmt::Expr(e)
            | Stmt::Assign(_, e)
            | Stmt::Let(_, e)
            | Stmt::BrIf(_, e)
            | Stmt::Local(Local { init: Some(e), .. }) => expr(e, f),
            Stmt::Return(Some(e)) | Stmt::Br(_, Some(e)) => expr(e, f),
            Stmt::BrTable(_, _, v, i) => {
                if let Some(v) = v {
                    expr(v, f);
                }
                expr(i, f);
            }
            Stmt::While { cond, body, .. } => {
                expr(cond, f);
                blocks_in_order(body, f);
            }
            _ => {}
        }
    }
    fn expr<'a>(e: &'a Expr, f: &mut dyn FnMut(&'a Expr)) {
        match e {
            Expr::Lit(..) | Expr::Var(_) => {}
            Expr::Unary(_, x) | Expr::Cast(x, _) | Expr::Tee(_, x) => expr(x, f),
            Expr::Binary(_, a, b) => {
                expr(a, f);
                expr(b, f);
            }
            Expr::Call(_, xs) | Expr::Op { args: xs, .. } | Expr::Tuple(xs) => {
                xs.iter().for_each(|x| expr(x, f))
            }
            Expr::BrIf { value, cond, .. } => {
                expr(value, f);
                expr(cond, f);
            }
            Expr::BrOn { value, .. } => expr(value, f),
            Expr::If {
                params,
                cond,
                then,
                els,
                ..
            } => {
                params.iter().for_each(|p| expr(&p.init, f));
                expr(cond, f);
                f(e);
                blocks_in_order(then, f);
                if let Some(b) = els {
                    blocks_in_order(b, f);
                }
            }
            Expr::Block { params, body, .. } | Expr::Loop { params, body, .. } => {
                params.iter().for_each(|p| expr(&p.init, f));
                f(e);
                blocks_in_order(body, f);
            }
        }
    }
    for s in &b.stmts {
        stmt(s, f);
    }
    if let Some(t) = &b.tail {
        expr(t, f);
    }
}

impl Expr {
    pub fn is_blocklike(&self) -> bool {
        matches!(
            self,
            Expr::If { .. } | Expr::Block { .. } | Expr::Loop { .. }
        )
    }
}
