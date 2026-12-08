//! The syntax tree shared by the parser, compiler, decompiler and printer.

/// A WebAssembly value type. Only the four number types for now.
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
        }
    }

    pub fn from_word(w: &str) -> Option<Heap> {
        HEAPS.iter().copied().find(|h| h.word() == w)
    }

    /// True when every reference to `self` is also a reference to `other`.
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
            }
        }
    }

    /// `funcref`, or `ref func` given as two words.
    pub fn from_words(first: &str, second: Option<&str>) -> Option<RefTy> {
        if first == "ref" {
            return Some(RefTy {
                nullable: false,
                heap: Heap::from_word(second?)?,
            });
        }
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
            _ => return RefTy::from_words(s, None).map(Ty::Ref),
        })
    }

    /// True when a value of type `self` can be used where `want` is expected:
    /// the same type, or a reference type that is a subtype.
    pub fn fits(self, want: Ty) -> bool {
        match (self, want) {
            (Ty::Ref(a), Ty::Ref(b)) => a.sub(b),
            _ => self == want,
        }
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

#[derive(Clone, Debug, PartialEq)]
pub struct Module {
    pub items: Vec<Item>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    /// `type BinOp = fn(int, int) : int;`
    Type(TypeDef),
    Memory(Memory),
    Table(Table),
    Global(Global),
    /// An imported function: `import "env" "log" fn log(int x);`
    Import(Import),
    Func(Func),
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
}

/// Where an imported item comes from: `import "env" "memory" memory 1;`
pub type ImportFrom = Option<(String, String)>;

#[derive(Clone, Debug, PartialEq)]
pub struct TypeDef {
    pub name: String,
    pub params: Vec<Ty>,
    pub results: Vec<Ty>,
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
    pub result: Option<Ty>,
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
}

impl ExportKind {
    pub fn word(self) -> &'static str {
        match self {
            ExportKind::Func => "fn",
            ExportKind::Table => "table",
            ExportKind::Memory => "memory",
            ExportKind::Global => "global",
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
    pub result: Option<Ty>,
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
    Let(String, Expr),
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
    /// `(x := e)`: store into a local and also produce the value.
    Tee(String, Box<Expr>),
    If {
        /// `if 'L c { ... }`: set when a branch jumps to the end of the if.
        label: Option<String>,
        cond: Box<Expr>,
        then: Block,
        els: Option<Block>,
    },
    /// `br_if 'L v if c`: jumps to 'L carrying v when c holds, otherwise gives v.
    BrIf {
        label: String,
        value: Box<Expr>,
        cond: Box<Expr>,
    },
    Block {
        label: String,
        ty: Option<Ty>,
        body: Block,
    },
    Loop {
        label: String,
        ty: Option<Ty>,
        body: Block,
    },
}

impl Expr {
    pub fn is_blocklike(&self) -> bool {
        matches!(
            self,
            Expr::If { .. } | Expr::Block { .. } | Expr::Loop { .. }
        )
    }
}
