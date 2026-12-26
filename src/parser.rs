//! Recursive-descent parser: tokens to syntax tree.

use crate::ast::*;
use crate::lexer::{Tok, Token, lex};
use std::collections::{HashMap, HashSet};

pub fn parse(src: &str) -> Result<Module, String> {
    let (mut m, tests, _) = parse_all(src, false)?;
    // a build leaves the tests out
    if !tests.is_empty() {
        m.items
            .retain(|i| !matches!(i, Item::Func(f) if f.name.starts_with(TEST_PREFIX)));
    }
    Ok(m)
}

/// The name a test's function gets: `test:0`, `test:1`, ... (no name written in source has a `:`).
pub const TEST_PREFIX: &str = "test:";

/// A `test "name" { ... }` in source: the function it became, and each `assert(c)` in it, by number from 1
/// (the number the function returns when that assert is false; it returns 0 when they all hold).
#[derive(Clone, Debug)]
pub struct TestInfo {
    pub name: String,
    pub func: String,
    /// The line of each assert, and its condition as text.
    pub asserts: Vec<(u32, String)>,
}

/// Like `parse`, keeping the tests: each a function (see `TestInfo`), not exported.
pub fn parse_with_tests(src: &str) -> Result<(Module, Vec<TestInfo>), String> {
    parse_all(src, true).map(|(m, tests, _)| (m, tests))
}

/// A `record`'s fields, for the report: each one's name, bytes, and the type defined in source it holds, if any.
pub struct RecordInfo {
    /// Parallel to fields: true only for a plain, full-width signed int.
    pub plain_int: Vec<bool>,
    pub name: String,
    pub fields: Vec<(String, u32, Option<&'static str>)>,
}

/// The records `src` declares (they make no item of their own), in the order written.
pub fn records(src: &str) -> Result<Vec<RecordInfo>, String> {
    parse_all(src, false).map(|r| r.2)
}

fn parse_all(
    src: &str,
    keep_tests: bool,
) -> Result<(Module, Vec<TestInfo>, Vec<RecordInfo>), String> {
    let toks = lex(src)?;
    let mut p = Parser {
        toks,
        pos: 0,
        memories: 0,
        datas: 0,
        elems: 0,
        records: HashMap::new(),
        record_refs: HashMap::new(),
        ref_bindings: vec![],
        arrays: HashSet::new(),
        checked_accessors: HashSet::new(),
        keep_tests,
        regions: HashSet::new(),
        user_types: HashMap::new(),
        templates: HashMap::new(),
        used: vec![],
        stored_here: None,
        text_params: vec![],
        ranged_here: false,
        tests: vec![],
        asserts: None,
    };
    let mut m = p.module()?;
    // Keep capacity checks for all views. Only a requested checked operation
    // introduces an accessor, even in exact mode and with test-only usage.
    if !p.arrays.is_empty() {
        m.items.retain(|item| {
            !matches!(item, Item::Func(f)
            if f.name.starts_with("array:") && !p.checked_accessors.contains(&f.name))
        });
    }
    // Only index source identifiers if a local actually needs a new name.
    let reserved = std::cell::LazyCell::new(|| {
        p.toks
            .iter()
            .filter_map(|t| match &t.tok {
                Tok::Ident(n) => Some(n.as_str()),
                _ => None,
            })
            .collect::<HashSet<_>>()
    });
    let taken = |name: &str| reserved.contains(name);
    for item in &mut m.items {
        match item {
            Item::Func(f) => LocalNames::resolve(f, &taken)?,
            Item::Build(b) => LocalNames::new(&taken).block(b)?,
            Item::UserType(t) => {
                for member in &mut t.members {
                    match member {
                        Member::Check(f)
                        | Member::From(f)
                        | Member::Op(_, f)
                        | Member::Method(f) => LocalNames::resolve(f, &taken)?,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    let mut records: Vec<RecordInfo> = p
        .records
        .into_iter()
        .map(|(name, fields)| RecordInfo {
            plain_int: fields
                .iter()
                .map(|f| f.ty == Ty::Int && f.size == 4 && f.user.is_none())
                .collect(),
            name,
            fields: fields
                .into_iter()
                .map(|f| (f.name, f.size, f.user))
                .collect(),
        })
        .collect();
    records.sort_by(|a, b| a.name.cmp(&b.name));
    Ok((m, p.tests, records))
}

// Later passes key locals by name. Give disjoint declarations distinct, printable
// names before type inference, preserving the original spelling on first use.
struct LocalNames<'a> {
    taken: &'a dyn Fn(&str) -> bool,
    seen: HashSet<String>,
    active: HashMap<String, String>,
    serial: usize,
}

impl<'a> LocalNames<'a> {
    fn new(taken: &'a dyn Fn(&str) -> bool) -> Self {
        Self {
            taken,
            seen: HashSet::new(),
            active: HashMap::new(),
            serial: 0,
        }
    }

    fn resolve(f: &mut Func, taken: &'a dyn Fn(&str) -> bool) -> R<()> {
        let mut names = Self::new(taken);
        if all_locals(f)
            .iter()
            .all(|l| names.seen.insert(l.name.clone()))
        {
            return Ok(());
        }
        names.seen.clear();
        for local in &mut f.locals {
            if let Some(init) = &mut local.init {
                names.expr(init)?;
            }
        }
        names
            .block(&mut f.body)
            .map_err(|e| format!("in fn {}: {e}", f.name))
    }

    fn expr(&mut self, e: &mut Expr) -> R<()> {
        let (mut uses, mut children) = (vec![], vec![]);
        crate::place::expr_parts(e, &mut uses, &mut children);
        self.parts(uses, children)
    }

    fn parts(&mut self, uses: Vec<&mut String>, children: Vec<(&mut Block, bool)>) -> R<()> {
        for name in uses {
            if let Some(alias) = self.active.get(name) {
                name.clone_from(alias);
            }
        }
        for (child, _) in children {
            self.block(child)?;
        }
        Ok(())
    }

    fn block(&mut self, b: &mut Block) -> R<()> {
        let mut declared = vec![];
        for stmt in &mut b.stmts {
            if let Stmt::Local(l) = stmt {
                if self.active.contains_key(&l.name) {
                    return Err(format!("'{}' is declared twice", l.name));
                }
                if let Some(init) = &mut l.init {
                    self.expr(init)?;
                }
                let source = l.name.clone();
                if !self.seen.insert(source.clone()) {
                    loop {
                        self.serial += 1;
                        let alias = format!("{source}__{}", self.serial);
                        if !(self.taken)(&alias) {
                            l.name = alias;
                            break;
                        }
                    }
                }
                self.active.insert(source.clone(), l.name.clone());
                declared.push(source);
            } else {
                let (uses, children) = crate::place::stmt_parts(stmt);
                self.parts(uses, children)?;
            }
        }
        if let Some(tail) = &mut b.tail {
            self.expr(tail)?;
        }
        for name in declared {
            self.active.remove(&name);
        }
        Ok(())
    }
}

struct Parser {
    toks: Vec<Token>,
    pos: usize,
    /// Counts for default names: memories `mem`, `mem1`; data `d0`; elements `e0`.
    memories: u32,
    datas: u32,
    elems: u32,
    /// The tests so far.
    tests: Vec<TestInfo>,
    /// Inside a test: its asserts so far (`assert` is a word only there).
    asserts: Option<Vec<(u32, String)>>,
    /// The layouts' regions so far, whose `.size` and `.end` read their consts.
    regions: HashSet<String>,
    /// The `record`s declared so far, by name: their fields in order.
    records: HashMap<String, Vec<RecordField>>,
    record_refs: HashMap<String, String>,
    /// Explicitly typed parameters, locals and globals currently in scope, with their target records.
    ref_bindings: Vec<(String, String)>,
    arrays: HashSet<String>,
    checked_accessors: HashSet<String>,
    keep_tests: bool,
    /// The types defined in source so far (`type Lane { ... }`), by name: the name as `Ty::User` holds it, and
    /// the word for its stored type (`uint8`, say), which a record field of the type is stored as.
    user_types: HashMap<String, (&'static str, String)>,
    /// Types with parameters (`type Range(int lo, int hi) { ... }`), by name.
    templates: HashMap<String, Template>,
    /// The libraries `use` has brought in, so each comes in once.
    used: Vec<String>,
    /// Inside a type's body: its stored type, which the word `stored` names there.
    stored_here: Option<Ty>,
    /// The `text` params of the function being read, whose methods `text_method` writes out.
    text_params: Vec<String>,
    /// Reading a function's params and result, where a number may carry a range: `int(0 to 6) day`.
    ranged_here: bool,
}

/// A type with parameters: what each parameter is, and the body's tokens, which an instance gets with the
/// arguments put in (see `Parser::instance`).
#[derive(Clone)]
struct Template {
    params: Vec<TemplateParam>,
    body: Vec<Token>,
}

#[derive(Clone)]
struct TemplateParam {
    /// `int` (any value worked out while compiling), `text` (a string) or `type`
    kind: String,
    name: String,
    default: Option<Vec<Token>>,
}

pub(crate) fn built_in(path: &str) -> bool {
    LIBRARIES.iter().any(|(name, _)| *name == path)
}

/// The libraries `use` can bring in, built into the compiler.
const LIBRARIES: &[(&str, &str)] = &[
    ("std/arena", include_str!("../std/arena.vn")),
    ("std/pool", include_str!("../std/pool.vn")),
    ("std/random", include_str!("../std/random.vn")),
    ("std/quaternion", include_str!("../std/quaternion.vn")),
    ("std/geometry", include_str!("../std/geometry.vn")),
    ("game/animation", include_str!("../game/animation.vn")),
    ("game/world", include_str!("../game/world.vn")),
    ("game/render", include_str!("../game/render.vn")),
    ("game/camera", include_str!("../game/camera.vn")),
    ("game/collision", include_str!("../game/collision.vn")),
    ("game/audio", include_str!("../game/audio.vn")),
    ("std/buffer", include_str!("../std/buffer.vn")),
    ("std/types", include_str!("../std/types.vn")),
    ("std/math", include_str!("../std/math.vn")),
    ("std/vector", include_str!("../std/vector.vn")),
    ("std/matrix", include_str!("../std/matrix.vn")),
];

/// The words of a `for f in words("a b:3 c")` in a type with parameters: each name, its place, its width (after
/// a colon, else 1) and where it starts (the widths before it added up).
fn template_words(text: &[u8]) -> Result<Vec<(String, usize, u64, u64)>, String> {
    let text = std::str::from_utf8(text).map_err(|_| "words(...) takes text".to_string())?;
    let mut out = vec![];
    let mut at = 0u64;
    for (i, w) in text.split_whitespace().enumerate() {
        let (name, width) = match w.split_once(':') {
            Some((n, k)) => (
                n,
                k.parse::<u64>()
                    .map_err(|_| format!("`{w}`: the width after : is a number"))?,
            ),
            None => (w, 1),
        };
        let mut cs = name.chars();
        if !cs.next().is_some_and(|c| c.is_alphabetic() || c == '_')
            || !cs.all(|c| c.is_alphanumeric() || c == '_')
        {
            return Err(format!("`{name}` in words(...) is not a name"));
        }
        out.push((name.to_string(), i, width, at));
        at += width;
    }
    Ok(out)
}

/// A field of a `record`: where it sits from the record's start, and how it is read and written.
#[derive(Clone)]
struct RecordField {
    name: String,
    offset: u32,
    size: u32,
    load: &'static str,
    store: &'static str,
    /// The type a read gives, and the type the store instruction takes (they differ for `uint` and `ulong`,
    /// which share the instructions of `int` and `long`).
    ty: Ty,
    stored: Ty,
    /// A field of a type defined in source: reads give that type, and stores must be one.
    user: Option<&'static str>,
}

/// A field type: what it reads as, its bytes, and its load and store. `int8` to `uint16` are narrow fields,
/// read as `int`.
fn field_kind(name: &str) -> Option<(Ty, u32, &'static str, &'static str)> {
    Some(match name {
        "int" => (Ty::Int, 4, "i32.load", "i32.store"),
        "uint" => (Ty::UInt, 4, "i32.load", "i32.store"),
        "long" => (Ty::Long, 8, "i64.load", "i64.store"),
        "ulong" => (Ty::ULong, 8, "i64.load", "i64.store"),
        "float" => (Ty::Float, 4, "f32.load", "f32.store"),
        "double" => (Ty::Double, 8, "f64.load", "f64.store"),
        "v128" => (Ty::V128, 16, "v128.load", "v128.store"),
        "int8" => (Ty::Int, 1, "i32.load8_s", "i32.store8"),
        "uint8" => (Ty::Int, 1, "i32.load8_u", "i32.store8"),
        "int16" => (Ty::Int, 2, "i32.load16_s", "i32.store16"),
        "uint16" => (Ty::Int, 2, "i32.load16_u", "i32.store16"),
        _ => return None,
    })
}

/// The smallest record word covering the entire range. The report uses the same
/// choice as an `auto` field, including unsigned loads for nonnegative ranges.
pub(crate) fn narrow_word((lo, hi): crate::usertypes::Span) -> Option<(&'static str, u32)> {
    if lo > hi {
        return None;
    }
    let (word, ..) = [
        ("uint8", 0, 255),
        ("int8", -128, 127),
        ("uint16", 0, 65535),
        ("int16", -32768, 32767),
        ("int", -2147483648, 2147483647),
        ("uint", 0, 4294967295),
    ]
    .into_iter()
    .find(|&(_, min, max)| min <= lo && hi <= max)?;
    Some((word, field_kind(word)?.1))
}

/// The words before the dot in wasm's instruction names: a dotted name starting with one is an instruction
/// (so a misspelled one is reported as an unknown instruction), any other names a member of a type.
const WASM_PREFIXES: &[&str] = &[
    "i32", "i64", "f32", "f64", "v128", "i8x16", "i16x8", "i32x4", "i64x2", "f16x8", "f32x4",
    "f64x2", "memory", "table", "ref", "struct", "array", "global", "local", "data", "elem",
    "atomic", "any", "extern", "i31",
];

/// The name an unnamed item gets: `mem`, `mem1`, ... or `d0`, `d1`, ...
pub fn default_name(base: &str, k: u32) -> String {
    match base {
        "mem" | "tbl" if k == 0 => base.to_string(),
        _ => format!("{base}{k}"),
    }
}

fn export_kind(w: &str) -> Option<ExportKind> {
    Some(match w {
        "fn" => ExportKind::Func,
        "table" => ExportKind::Table,
        "memory" => ExportKind::Memory,
        "global" => ExportKind::Global,
        "tag" => ExportKind::Tag,
        _ => return None,
    })
}

const STMT_KEYWORDS: &[&str] = &[
    "let",
    "while",
    "break",
    "continue",
    "return",
    "br",
    "br_if",
    "br_table",
    "unreachable",
    "nop",
];

type R<T> = Result<T, String>;

impl Parser {
    fn peek(&self) -> &Tok {
        &self.toks[self.pos].tok
    }

    fn peek_at(&self, n: usize) -> &Tok {
        let i = (self.pos + n).min(self.toks.len() - 1);
        &self.toks[i].tok
    }

    fn next(&mut self) -> Tok {
        let t = self.toks[self.pos].tok.clone();
        if self.pos < self.toks.len() - 1 {
            self.pos += 1;
        }
        t
    }

    fn err<T>(&self, msg: impl AsRef<str>) -> R<T> {
        let t = &self.toks[self.pos];
        Err(format!("{}:{}: {}", t.line, t.col, msg.as_ref()))
    }

    fn is_punct(&self, p: &str) -> bool {
        matches!(self.peek(), Tok::Punct(q) if *q == p)
    }

    fn is_kw(&self, k: &str) -> bool {
        matches!(self.peek(), Tok::Ident(s) if s == k)
    }

    fn eat_punct(&mut self, p: &str) -> bool {
        if self.is_punct(p) {
            self.next();
            true
        } else {
            false
        }
    }

    fn eat_kw(&mut self, k: &str) -> bool {
        if self.is_kw(k) {
            self.next();
            true
        } else {
            false
        }
    }

    fn expect_punct(&mut self, p: &str) -> R<()> {
        if self.eat_punct(p) {
            Ok(())
        } else {
            self.err(format!("expected '{p}', found {}", describe(self.peek())))
        }
    }

    fn expect_kw(&mut self, k: &str) -> R<()> {
        if self.eat_kw(k) {
            Ok(())
        } else {
            self.err(format!("expected '{k}', found {}", describe(self.peek())))
        }
    }

    fn ident(&mut self) -> R<String> {
        match self.peek().clone() {
            Tok::Ident(s) if !s.contains('.') && !is_keyword(&s) => {
                self.next();
                Ok(s)
            }
            t => self.err(format!("expected a name, found {}", describe(&t))),
        }
    }

    fn label(&mut self) -> R<String> {
        match self.peek().clone() {
            Tok::Label(s) => {
                self.next();
                Ok(s)
            }
            t => self.err(format!(
                "expected a label like 'name, found {}",
                describe(&t)
            )),
        }
    }

    fn string(&mut self) -> R<String> {
        let b = self.bytes()?;
        String::from_utf8(b).or_else(|_| self.err("a name must be valid UTF-8"))
    }

    /// One or more strings joined with `+`: `"abc" + "def"`.
    fn byte_strings(&mut self) -> R<Vec<u8>> {
        let mut bytes = self.bytes()?;
        while self.eat_punct("+") {
            bytes.extend(self.bytes()?);
        }
        Ok(bytes)
    }

    fn bytes(&mut self) -> R<Vec<u8>> {
        match self.peek().clone() {
            Tok::Str(s) => {
                self.next();
                Ok(s)
            }
            t => self.err(format!("expected a string, found {}", describe(&t))),
        }
    }

    /// The type starting here, and how many tokens it takes (`ref func` is two,
    /// `ref null Point` three).
    fn peek_ty_len(&self) -> Option<(Ty, usize)> {
        self.peek_ty_len_at(0)
    }

    /// The same, `k` tokens ahead.
    fn peek_ty_len_at(&self, k: usize) -> Option<(Ty, usize)> {
        match (self.peek_at(k), self.peek_at(k + 1)) {
            (Tok::Ident(r), Tok::Ident(n)) if r == "ref" && n == "null" => {
                match self.peek_at(k + 2) {
                    Tok::Ident(h) => {
                        RefTy::from_words(&["ref", "null", h]).map(|t| (Ty::Ref(t), 3))
                    }
                    _ => None,
                }
            }
            (Tok::Ident(r), Tok::Ident(h)) if r == "ref" => {
                RefTy::from_words(&["ref", h]).map(|t| (Ty::Ref(t), 2))
            }
            (Tok::Ident(s), _) => Ty::from_name(s)
                .or_else(|| self.user_types.get(s).map(|t| Ty::User(t.0)))
                .or_else(|| self.stored_here.filter(|_| s == "stored"))
                .map(|t| (t, 1)),
            _ => None,
        }
    }

    fn peek_ty(&self) -> Option<Ty> {
        self.peek_ty_len().map(|x| x.0)
    }

    fn ty(&mut self) -> R<Ty> {
        match self.peek_ty_len() {
            Some((t, n)) => {
                for _ in 0..n {
                    self.next();
                }
                if matches!(t, Ty::Int | Ty::UInt | Ty::Long | Ty::ULong)
                    && self.is_punct("(")
                    && matches!(self.peek_at(1), Tok::Num { .. } | Tok::Punct("-"))
                {
                    if !self.ranged_here {
                        return self.err(format!(
                            "a range such as {}(0 to 6) can be written only on a function's params and result",
                            t.name()
                        ));
                    }
                    return self.range_ty(t);
                }
                Ok(t)
            }
            None => self.err(format!("expected a type, found {}", describe(self.peek()))),
        }
    }

    /// `(lo to hi)` after a number type: a plain number known to be from lo to hi, both included. It is a
    /// `Ty::User` named as written, which usertypes.rs checks and then replaces by the number type.
    fn range_ty(&mut self, t: Ty) -> R<Ty> {
        self.expect_punct("(")?;
        let lo = self.range_end()?;
        if !self.eat_kw("to") {
            return self.err(format!(
                "expected `to` between a range's ends, as in {}(0 to 6), found {}",
                t.name(),
                describe(self.peek())
            ));
        }
        let hi = self.range_end()?;
        self.expect_punct(")")?;
        let bits = if matches!(t, Ty::Int | Ty::UInt) {
            32
        } else {
            64
        };
        let (min, max) = if matches!(t, Ty::Int | Ty::Long) {
            (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1)
        } else {
            (0, (1i128 << bits) - 1)
        };
        if lo > hi {
            return self.err(format!(
                "{}({lo} to {hi}) has no values: the first end is the lower",
                t.name()
            ));
        }
        if lo < min || hi > max {
            return self.err(format!(
                "{}({lo} to {hi}) goes past what an {} holds",
                t.name(),
                t.name()
            ));
        }
        Ok(Ty::User(crate::ast::intern(&format!(
            "{}({lo} to {hi})",
            t.name()
        ))))
    }

    /// One end of a range: a whole number, maybe negative.
    fn range_end(&mut self) -> R<i128> {
        let neg = self.eat_punct("-");
        match self.next() {
            Tok::Num {
                text,
                float: false,
                suffix: None,
            } => {
                let v = parse_int_text(&text)?;
                Ok(if neg { -v } else { v })
            }
            t => self.err(format!(
                "expected a whole number for a range's end, found {}",
                describe(&t)
            )),
        }
    }

    /// `min[, max]`, both plain or both with `L` for 64-bit addresses.
    fn limits(&mut self) -> R<(u64, Option<u64>, bool)> {
        let (min, long) = self.uint_l()?;
        let max = if self.eat_punct(",") {
            let (m, l) = self.uint_l()?;
            if l != long {
                return self.err("both limits need L, or neither: 1L, 4L for 64-bit addresses");
            }
            Some(m)
        } else {
            None
        };
        Ok((min, max, long))
    }

    /// A whole number, with an optional `L` suffix.
    fn uint_l(&mut self) -> R<(u64, bool)> {
        if let Tok::Num {
            text,
            float: false,
            suffix: Some(s),
        } = self.peek().clone()
            && s == "L"
        {
            self.next();
            let v = parse_int_text(&text).map_err(|e| e.to_string())?;
            return Ok((
                u64::try_from(v).or_else(|_| self.err("number too large"))?,
                true,
            ));
        }
        Ok((self.uint()?, false))
    }

    fn uint(&mut self) -> R<u64> {
        match self.peek().clone() {
            Tok::Num {
                text,
                float: false,
                suffix: None,
            } => {
                self.next();
                let v = parse_int_text(&text).map_err(|e| e.to_string())?;
                u64::try_from(v).or_else(|_| self.err("number too large"))
            }
            t => self.err(format!("expected a whole number, found {}", describe(&t))),
        }
    }

    // ---- module level ----

    fn module(&mut self) -> R<Module> {
        let mut items = Vec::new();
        while *self.peek() != Tok::Eof {
            // `record` and `layout` are words only here, so programs may still use them as names
            if self.is_kw("record")
                && matches!(self.peek_at(1), Tok::Ident(_))
                && matches!(self.peek_at(2), Tok::Punct("{"))
            {
                self.record(&items)?;
                continue;
            }
            if self.is_kw("array")
                && matches!(self.peek_at(1), Tok::Ident(_))
                && matches!(self.peek_at(2), Tok::Punct(":"))
            {
                items.extend(self.record_array()?);
                continue;
            }
            if self.is_kw("layout") && matches!(self.peek_at(1), Tok::Punct("{")) {
                items.extend(self.layout()?);
                continue;
            }
            // `test "name" { assert(...); }`: run by `wasmveneer test`, left out of a build
            if self.is_kw("test")
                && matches!(self.peek_at(1), Tok::Str(_))
                && matches!(self.peek_at(2), Tok::Punct("{"))
            {
                items.push(self.test()?);
                continue;
            }
            // `use "std/types";`: a library built into the compiler, read here as if written here
            if self.is_kw("use") && matches!(self.peek_at(1), Tok::Str(_)) {
                self.use_library()?;
                continue;
            }
            // `type Range(int lo, int hi) { ... }`: a type with parameters
            if self.is_kw("type")
                && matches!(self.peek_at(1), Tok::Ident(_))
                && matches!(self.peek_at(2), Tok::Punct("("))
            {
                self.template()?;
                continue;
            }
            // A nominal memory32 address. Its target is checked at record
            // accesses before lowering to the same loads and stores as an int.
            if self.is_kw("type")
                && matches!(self.peek_at(1), Tok::Ident(_))
                && matches!(self.peek_at(2), Tok::Punct("="))
                && matches!(self.peek_at(3), Tok::Punct("&"))
            {
                self.next();
                let name = self.ident()?;
                if self.user_types.contains_key(&name) || self.records.contains_key(&name) {
                    return self.err(format!("{name} is declared twice"));
                }
                self.expect_punct("=")?;
                self.expect_punct("&")?;
                let target = self.ident()?;
                if !self.records.contains_key(&target) {
                    return self.err(format!(
                        "{name} requires a previously declared record, got {target}"
                    ));
                }
                self.expect_punct(";")?;
                self.record_refs.insert(name.clone(), target.clone());
                let ty: &'static str = Box::leak(name.clone().into_boxed_str());
                self.user_types.insert(name.clone(), (ty, "int".into()));
                items.push(Item::UserType(UserType {
                    name,
                    stored: Ty::Int,
                    record: Some(target),
                    members: vec![],
                }));
                continue;
            }
            // `type Lane = Range(0, 64);`: an instance, which becomes `type Lane { ... }` right here
            if self.is_kw("type")
                && matches!(self.peek_at(1), Tok::Ident(_))
                && matches!(self.peek_at(2), Tok::Punct("="))
                && matches!(self.peek_at(3), Tok::Ident(t) if self.templates.contains_key(t))
                && matches!(self.peek_at(4), Tok::Punct("("))
            {
                self.instance()?;
                continue;
            }
            // `type Lane { ... }`: a type defined in source (`type X = ...` is a wasm type)
            if self.is_kw("type")
                && matches!(self.peek_at(1), Tok::Ident(_))
                && matches!(self.peek_at(2), Tok::Punct("{"))
            {
                items.push(Item::UserType(self.user_type()?));
                continue;
            }
            items.push(self.item()?);
        }
        Ok(Module { items })
    }

    /// Look at the expanded declaration, so a template instance and a handwritten type
    /// get identical layouts. Only the field's encoding changes, never the type itself.
    fn auto_word(&self, name: &str, items: &[Item]) -> R<&'static str> {
        if self
            .user_types
            .get(name)
            .is_none_or(|(_, word)| word != "int")
        {
            return self.err(format!(
                "auto {name} needs a type defined with `stored int;` before this record"
            ));
        }
        let check = items.iter().find_map(|item| match item {
            Item::UserType(t) if t.name == name => t.members.iter().find_map(|m| match m {
                Member::Check(f)
                    if matches!(f.params.as_slice(), [Param { ty: Ty::Int, .. }])
                        && f.results == [Ty::Bool] =>
                {
                    Some(f)
                }
                _ => None,
            }),
            _ => None,
        });
        if let Some(f) = check
            && let (Some(span), whole) = crate::usertypes::check_range(f)
            // An opaque check gives the entire i32 range by default.
            && (whole || span != (i32::MIN as i128, i32::MAX as i128))
            && let Some((word, _)) = narrow_word(span)
        {
            return Ok(word);
        }
        self.err(format!(
            "auto {name} needs a nonempty range proved by `check(int v) : bool`; supply bounds or omit `auto`"
        ))
    }

    /// `record Weekday { int name; uint8 weekday; long rest; }`: names for the fields of something kept in
    /// memory. Fields follow one another with no padding, so the record is exactly as written;
    /// `Weekday[p].rest` is then `i64.load[offset=5](p)`, and `Weekday.size` is 13. It makes no item of its own.
    fn record(&mut self, items: &[Item]) -> R<()> {
        self.next();
        let name = self.ident()?;
        if self.records.contains_key(&name) {
            return self.err(format!("record {name} is declared twice"));
        }
        self.expect_punct("{")?;
        let mut fields: Vec<RecordField> = vec![];
        let mut offset = 0u32;
        while !self.eat_punct("}") {
            // With two words, `auto` can still be a type or a field name.
            let auto = self.is_kw("auto")
                && matches!(self.peek_at(1), Tok::Ident(_))
                && matches!(self.peek_at(2), Tok::Ident(_));
            if auto {
                self.next();
            }
            // (the type is a type word such as `int`, which `ident` refuses as a name)
            let ty_name = match self.peek().clone() {
                Tok::Ident(w) => {
                    self.next();
                    w
                }
                t => return self.err(format!("expected a field type, found {}", describe(&t))),
            };
            // a field of a type defined in source is stored as that type's stored word
            let user = self.user_types.get(&ty_name).cloned();
            let kind_name = if auto {
                self.auto_word(&ty_name, items)?
            } else {
                user.as_ref().map_or(ty_name.as_str(), |u| u.1.as_str())
            };
            let Some((ty, size, load, store)) = field_kind(kind_name) else {
                return self.err(format!(
                    "a record field is int, uint, long, ulong, float, double, v128, or a narrow int8, uint8, int16 \
                     or uint16, not {ty_name}"
                ));
            };
            let field = self.ident()?;
            self.expect_punct(";")?;
            if field == "size" {
                return self.err(format!(
                    "{name}.size is the record's size in bytes, so no field may be called size"
                ));
            }
            if fields.iter().any(|f| f.name == field) {
                return self.err(format!("record {name} has two fields called {field}"));
            }
            let stored = match ty {
                Ty::UInt => Ty::Int,
                Ty::ULong => Ty::Long,
                t => t,
            };
            fields.push(RecordField {
                name: field,
                offset,
                size,
                load,
                store,
                ty,
                stored,
                user: user.map(|u| u.0),
            });
            offset += size;
        }
        if fields.is_empty() {
            return self.err(format!("record {name} has no fields"));
        }
        self.records.insert(name, fields);
        Ok(())
    }

    /// `type Lane { stored int; check(int v) : bool { ... } op + = stored; fn f(Lane self) {...} const Lane X = 1; }`
    /// (see `UserType`). The name is usable as a type from here on, inside the body too.
    fn user_type(&mut self) -> R<UserType> {
        self.next();
        let name = self.ident()?;
        if self.user_types.contains_key(&name) || self.records.contains_key(&name) {
            return self.err(format!("{name} is declared twice"));
        }
        self.expect_punct("{")?;
        // `stored` comes first, so the members can be read knowing what the type is
        if !self.eat_kw("stored") {
            return self.err(format!(
                "type {name} starts with what it is stored as: `stored int;` (or uint8, long, double, ...)"
            ));
        }
        let word = match self.peek().clone() {
            Tok::Ident(w) => {
                self.next();
                w
            }
            t => return self.err(format!("expected a stored type, found {}", describe(&t))),
        };
        let Some((stored, ..)) = field_kind(&word) else {
            return self.err(format!(
                "a type is stored as int, uint, long, ulong, float, double, v128, int8, uint8, int16 or uint16, \
                 not {word}"
            ));
        };
        self.expect_punct(";")?;
        let leaked: &'static str = Box::leak(name.clone().into_boxed_str());
        self.user_types.insert(name.clone(), (leaked, word));
        self.stored_here = Some(stored);
        let mut members = vec![];
        while !self.eat_punct("}") {
            if self.is_kw("check") && matches!(self.peek_at(1), Tok::Punct("(")) {
                self.next();
                members.push(Member::Check(self.func_rest(format!("{name}:check"))?));
            } else if self.is_kw("from") && matches!(self.peek_at(1), Tok::Punct("(")) {
                self.next();
                if let (Tok::Ident(k), Tok::Ident(_), Tok::Punct(")")) = (
                    self.peek_at(1).clone(),
                    self.peek_at(2).clone(),
                    self.peek_at(3).clone(),
                ) && k == "text"
                {
                    let f = self.func_rest(format!("{name}:fromtext"))?;
                    members.push(Member::From(f));
                } else {
                    members.push(Member::From(self.func_rest(format!("{name}:from"))?));
                }
            } else if self.eat_kw("op") {
                let sym = match self.peek().clone() {
                    Tok::Punct(p)
                        if [
                            "+", "-", "*", "/", "%", "&", "|", "^", "<<", ">>", "==", "!=", "<",
                            "<=", ">", ">=", "!",
                        ]
                        .contains(&p) =>
                    {
                        self.next();
                        p.to_string()
                    }
                    t => {
                        return self.err(format!(
                            "expected an operator after op, found {}",
                            describe(&t)
                        ));
                    }
                };
                if self.eat_punct("=") {
                    self.expect_kw("stored")?;
                    self.expect_punct(";")?;
                    members.push(Member::OpStored(sym));
                } else {
                    let f = self.func_rest(format!("{name}:op{sym}"))?;
                    members.push(Member::Op(sym, f));
                }
            } else if self.eat_kw("fn") {
                let m = self.ident()?;
                members.push(Member::Method(self.func_rest(format!("{name}.{m}"))?));
            } else if self.eat_kw("const") {
                let ty = self.ty()?;
                let c = self.ident()?;
                self.expect_punct("=")?;
                let value = self.expr()?;
                self.expect_punct(";")?;
                members.push(Member::Const(Const {
                    name: format!("{name}.{c}"),
                    ty,
                    value,
                    check: None,
                }));
            } else {
                return self.err(format!(
                    "expected check, from, op, fn or const in type {name}, found {}",
                    describe(self.peek())
                ));
            }
        }
        self.stored_here = None;
        Ok(UserType {
            name,
            stored,
            record: None,
            members,
        })
    }

    /// A method of a `text s` param, with `(` next. Each compares with a string written in the source, so it is
    /// written out here from that string's bytes:
    ///
    /// - `s.is("March")`: the text is exactly this; `s.starts("Mar")`, `s.ends("ber")`: it starts or ends so
    /// - `s.is_any_case("march")` (and `starts_any_case`, `ends_any_case`): the same, with a letter matching it in
    ///   either case
    /// - `s.byte(i)`: its byte at i, 0 when i is outside it; `s.last(k)`: the byte k from its end, the same way
    ///
    /// The compares test the length first and then load exactly the bytes they compare (eight at a time, the last
    /// load overlapping the one before), so they never read past the text, wherever it is in memory.
    fn text_method(&mut self, p: &str, method: &str) -> R<Expr> {
        let at = Expr::Var(p.to_string());
        let len = Expr::Var(format!("{p}__len"));
        let bin = |op, a: Expr, b: Expr| Expr::Binary(op, Box::new(a), Box::new(b));
        let int = |v: i128| Expr::Lit(LitVal::Int(v), None);
        self.expect_punct("(")?;
        if method == "byte" || method == "last" {
            let i = self.expr()?;
            self.expect_punct(")")?;
            let from_end = int((method == "last") as i128);
            return Ok(Expr::Call(TEXT_BYTE.into(), vec![at, len, i, from_end]));
        }
        let (kind, any_case) = match method.strip_suffix("_any_case") {
            Some(k) => (k, true),
            None => (method, false),
        };
        if !["is", "starts", "ends"].contains(&kind) {
            return self.err(format!(
                "text has no method {method}: it has is, starts, ends (each also _any_case), byte and last, and len"
            ));
        }
        let Tok::Str(want) = self.next() else {
            return self.err(format!("{p}.{method} takes a string in quotes"));
        };
        self.expect_punct(")")?;
        let n = want.len();
        let (fits, base) = match kind {
            "is" => (bin(BinOp::Eq, len.clone(), int(n as i128)), at),
            "starts" => (bin(BinOp::Ge, len.clone(), int(n as i128)), at),
            _ => (
                bin(BinOp::Ge, len.clone(), int(n as i128)),
                bin(BinOp::Sub, bin(BinOp::Add, at, len), int(n as i128)),
            ),
        };
        // the loads: (offset, bytes), covering the string exactly
        let mut pieces = vec![];
        if n >= 8 {
            pieces.extend((0..n / 8).map(|k| (8 * k, 8)));
            if n % 8 != 0 {
                pieces.push((n - 8, 8));
            }
        } else {
            if n >= 4 {
                pieces.push((0, 4));
                if n > 4 {
                    pieces.push((n - 4, 4));
                }
            } else if n >= 2 {
                pieces.push((0, 2));
                if n == 3 {
                    pieces.push((2, 1));
                }
            } else if n == 1 {
                pieces.push((0, 1));
            }
        }
        let mut test = fits;
        for (off, width) in pieces {
            let (mut value, mut fold) = (0u64, 0u64);
            for (i, &b) in want[off..off + width].iter().enumerate() {
                let letter = any_case && b.is_ascii_alphabetic();
                value |= (if letter { b.to_ascii_lowercase() } else { b } as u64) << (8 * i);
                fold |= (if letter { 0x20 } else { 0 }) << (8 * i);
            }
            let (op, lit): (&str, Box<dyn Fn(u64) -> Expr>) = match width {
                8 => (
                    "i64.load",
                    Box::new(|v: u64| Expr::Lit(LitVal::Int(v as i64 as i128), Some(Ty::Long))),
                ),
                4 => (
                    "i32.load",
                    Box::new(|v: u64| {
                        Expr::Lit(LitVal::Int(v as u32 as i32 as i128), Some(Ty::Int))
                    }),
                ),
                2 => (
                    "i32.load16_u",
                    Box::new(|v: u64| Expr::Lit(LitVal::Int(v as i128), Some(Ty::Int))),
                ),
                _ => (
                    "i32.load8_u",
                    Box::new(|v: u64| Expr::Lit(LitVal::Int(v as i128), Some(Ty::Int))),
                ),
            };
            let address = if off == 0 {
                base.clone()
            } else {
                bin(BinOp::Add, base.clone(), int(off as i128))
            };
            let mut load = Expr::Op {
                name: op.into(),
                imms: vec![],
                keys: vec![],
                args: vec![address],
            };
            if fold != 0 {
                load = bin(BinOp::Or, load, lit(fold));
            }
            test = bin(BinOp::AndAlso, test, bin(BinOp::Eq, load, lit(value)));
        }
        Ok(test)
    }

    /// The tokens up to the `}` that closes the `{` just read, which is consumed; nested braces included.
    fn braced_tokens(&mut self) -> R<Vec<Token>> {
        let mut depth = 0;
        let mut out = vec![];
        loop {
            match self.peek() {
                Tok::Eof => return self.err("this `{` is never closed"),
                Tok::Punct("{") => depth += 1,
                Tok::Punct("}") if depth == 0 => {
                    self.next();
                    return Ok(out);
                }
                Tok::Punct("}") => depth -= 1,
                _ => {}
            }
            out.push(self.toks[self.pos].clone());
            self.next();
        }
    }

    /// Tokens up to a `,` or `)` outside brackets (not consumed): one argument.
    fn arg_tokens(&mut self) -> R<Vec<Token>> {
        let mut depth = 0;
        let mut out = vec![];
        loop {
            match self.peek() {
                Tok::Eof => return self.err("expected `)`"),
                Tok::Punct("(") | Tok::Punct("[") => depth += 1,
                Tok::Punct(")") | Tok::Punct(",") if depth == 0 => return Ok(out),
                Tok::Punct(")") | Tok::Punct("]") => depth -= 1,
                _ => {}
            }
            out.push(self.toks[self.pos].clone());
            self.next();
        }
    }

    /// `type Range(int lo, int hi, type store = int) { ... }`: kept as tokens, for `instance` to fill in.
    fn template(&mut self) -> R<()> {
        self.next();
        let name = self.ident()?;
        if self.templates.contains_key(&name) || self.user_types.contains_key(&name) {
            return self.err(format!("{name} is declared twice"));
        }
        self.expect_punct("(")?;
        let mut params: Vec<TemplateParam> = vec![];
        while !self.eat_punct(")") {
            let kind = match self.peek().clone() {
                Tok::Ident(k) if ["int", "text", "type"].contains(&k.as_str()) => {
                    self.next();
                    k
                }
                t => {
                    return self.err(format!(
                        "a parameter of a type is an int, a text or a type, not {}",
                        describe(&t)
                    ));
                }
            };
            let pname = self.ident()?;
            let default = if self.eat_punct("=") {
                Some(self.arg_tokens()?)
            } else {
                None
            };
            params.push(TemplateParam {
                kind,
                name: pname,
                default,
            });
            if !self.is_punct(")") {
                self.expect_punct(",")?;
            }
        }
        self.expect_punct("{")?;
        let body = self.braced_tokens()?;
        self.templates.insert(name, Template { params, body });
        Ok(())
    }

    /// `type Lane = Range(0, 64);`, or with members of its own after it, `type Lane = Range(0, 64) { op + = stored; }`:
    /// the template's body with the arguments put in for its parameters, `Self` for the new type, and each
    /// `for` written out, put in place of this as `type Lane { ... }` and then read as one.
    fn instance(&mut self) -> R<()> {
        let start = self.pos;
        let here = self.toks[start].clone();
        self.next();
        let name = self.ident()?;
        self.expect_punct("=")?;
        let tname = self.ident()?;
        let t = self.templates[&tname].clone();
        self.expect_punct("(")?;
        let mut given: Vec<Option<Vec<Token>>> = vec![None; t.params.len()];
        let mut k = 0;
        while !self.eat_punct(")") {
            // `first: 1` names the parameter
            let slot = if let (Tok::Ident(n), Tok::Punct(":")) =
                (self.peek().clone(), self.peek_at(1).clone())
            {
                let Some(i) = t.params.iter().position(|p| p.name == n) else {
                    return self.err(format!("{tname} has no parameter {n}"));
                };
                self.next();
                self.next();
                i
            } else {
                if k >= t.params.len() {
                    return self.err(format!("{tname} takes {} values", t.params.len()));
                }
                k += 1;
                k - 1
            };
            let arg = self.arg_tokens()?;
            if arg.is_empty() {
                return self.err("expected a value");
            }
            given[slot] = Some(arg);
            if !self.is_punct(")") {
                self.expect_punct(",")?;
            }
        }
        let extra = if self.eat_punct("{") {
            self.braced_tokens()?
        } else {
            self.expect_punct(";")?;
            vec![]
        };
        let end = self.pos;
        // the value for each parameter, as the tokens to put in
        let mut values: HashMap<String, Vec<Token>> = HashMap::new();
        for (p, g) in t.params.iter().zip(given) {
            let Some(toks) = g.or(p.default.clone()) else {
                return self.err(format!("{tname} needs a value for {}", p.name));
            };
            let one = toks.len() == 1;
            let ok = match p.kind.as_str() {
                "text" => one && matches!(toks[0].tok, Tok::Str(_)),
                "type" => one && matches!(&toks[0].tok, Tok::Ident(_)),
                _ => true,
            };
            if !ok {
                return self.err(format!(
                    "{}'s {} is a {}: {}",
                    tname,
                    p.name,
                    p.kind,
                    if p.kind == "text" {
                        "a string in quotes"
                    } else {
                        "one type word, such as int or uint8"
                    }
                ));
            }
            let mut v = toks;
            if p.kind == "int" && !one {
                // (an expression stays one value wherever it goes)
                let mut wrapped = vec![Token {
                    tok: Tok::Punct("("),
                    ..v[0].clone()
                }];
                wrapped.append(&mut v);
                wrapped.push(Token {
                    tok: Tok::Punct(")"),
                    ..here.clone()
                });
                v = wrapped;
            }
            values.insert(p.name.clone(), v);
        }
        let mut body: Vec<Token> = vec![];
        for tok in t.body.iter().chain(extra.iter()) {
            match &tok.tok {
                Tok::Ident(n) if values.contains_key(n) => body.extend(values[n].iter().cloned()),
                Tok::Ident(n) if n == "Self" => body.push(Token {
                    tok: Tok::Ident(name.clone()),
                    ..tok.clone()
                }),
                Tok::Ident(n) if n.starts_with("Self.") => body.push(Token {
                    tok: Tok::Ident(format!("{name}{}", &n[4..])),
                    ..tok.clone()
                }),
                _ => body.push(tok.clone()),
            }
        }
        let body = expand_fors(&body)
            .map_err(|e| format!("{}:{}: in {name} = {tname}(...): {e}", here.line, here.col))?;
        let mut out = vec![
            Token {
                tok: Tok::Ident("type".into()),
                ..here.clone()
            },
            Token {
                tok: Tok::Ident(name),
                ..here.clone()
            },
            Token {
                tok: Tok::Punct("{"),
                ..here.clone()
            },
        ];
        out.extend(body);
        out.push(Token {
            tok: Tok::Punct("}"),
            ..here.clone()
        });
        self.toks.splice(start..end, out);
        self.pos = start;
        Ok(())
    }

    /// `use "std/types";`: the library's tokens put in place of this, once.
    fn use_library(&mut self) -> R<()> {
        let start = self.pos;
        self.next();
        let Tok::Str(path) = self.next() else {
            unreachable!()
        };
        let path = String::from_utf8_lossy(&path).to_string();
        self.expect_punct(";")?;
        let end = self.pos;
        if self.used.contains(&path) {
            self.toks.drain(start..end);
            self.pos = start;
            return Ok(());
        }
        let Some((_, src)) = LIBRARIES.iter().find(|l| l.0 == path) else {
            return self.err(format!(
                "no library {path}: the libraries are {}",
                LIBRARIES.iter().map(|l| l.0).collect::<Vec<_>>().join(", ")
            ));
        };
        let mut toks = lex(src).map_err(|e| format!("in library {path}: {e}"))?;
        toks.retain(|t| t.tok != Tok::Eof);
        self.used.push(path);
        self.toks.splice(start..end, toks);
        self.pos = start;
        Ok(())
    }

    /// A function after its name: params, results, then the body with its leading declarations.
    fn func_rest(&mut self, name: String) -> R<Func> {
        let params = self.params()?;
        let results = self.results()?;
        let (locals, body) = self.function_body(&params)?;
        Ok(Func {
            export: None,
            name,
            ty: None,
            params,
            results,
            locals,
            body,
        })
    }

    fn function_body(&mut self, params: &[Param]) -> R<(Vec<Local>, Block)> {
        self.expect_punct("{")?;
        let scope = self.ref_bindings.len();
        for p in params {
            self.bind_ref(&p.name, p.ty);
        }
        let mut locals = Vec::new();
        while self.peek_ty().is_some() {
            let ty = self.ty()?;
            let lname = self.ident()?;
            let init = if self.eat_punct("=") {
                Some(self.expr()?)
            } else {
                None
            };
            self.expect_punct(";")?;
            self.bind_ref(&lname, ty);
            locals.push(Local {
                ty,
                name: lname,
                init,
            });
        }
        let body = self.block_rest()?;
        self.text_params.clear();
        self.ref_bindings.truncate(scope);
        Ok((locals, body))
    }

    /// `layout { MONTHS: 128; INPUT at 1024: 65536; VECTORS align 16: 64; }`: regions of memory, each a const
    /// `int` holding where it starts, with `NAME.size` and `NAME.end` (where the next byte after it is). A region
    /// follows the one before it (the first starts at 0), moved up to a multiple of `align`, or starts `at` an
    /// address, which must not fall inside the region before it. (`lib.rs` checks, once the consts are worked
    /// out, that they fit in the memory and that no data runs from one region into another.)
    fn layout(&mut self) -> R<Vec<Item>> {
        self.next();
        self.expect_punct("{")?;
        let mut items = vec![];
        // the region before: its name and size
        let mut before: Option<(String, Expr)> = None;
        while !self.eat_punct("}") {
            let name = self.ident()?;
            let mut at = None;
            let mut align = None;
            if self.is_kw("at") {
                self.next();
                at = Some(self.expr()?);
            } else if self.is_kw("align") {
                self.next();
                let a = self.uint()?;
                if !a.is_power_of_two() {
                    return self.err(format!("align takes a power of two, not {a}"));
                }
                align = Some(a as i128);
            }
            self.expect_punct(":")?;
            let size = self.expr()?;
            self.expect_punct(";")?;
            let int = |v: i128| Expr::Lit(LitVal::Int(v), None);
            let bin = |op, a: Expr, b: Expr| Expr::Binary(op, Box::new(a), Box::new(b));
            let end = match &before {
                Some((prev, prev_size)) => {
                    bin(BinOp::Add, Expr::Var(prev.clone()), prev_size.clone())
                }
                None => int(0),
            };
            let (value, check) = match (at, align) {
                (Some(at), _) => {
                    let check = before.as_ref().map(|(prev, _)| {
                        (
                            bin(BinOp::Ge, Expr::Var(name.clone()), end.clone()),
                            format!("layout: {name} is placed at an address inside {prev}, which comes before it"),
                        )
                    });
                    (at, check)
                }
                (None, Some(a)) => (
                    bin(BinOp::And, bin(BinOp::Add, end, int(a - 1)), int(-a)),
                    None,
                ),
                (None, None) => (end, None),
            };
            items.push(Item::Const(Const {
                name: name.clone(),
                ty: Ty::Int,
                value,
                check,
            }));
            items.push(Item::Const(Const {
                name: format!("{name}.size"),
                ty: Ty::Int,
                value: size.clone(),
                check: None,
            }));
            items.push(Item::Const(Const {
                name: format!("{name}.end"),
                ty: Ty::Int,
                value: bin(BinOp::Add, Expr::Var(name.clone()), size.clone()),
                check: None,
            }));
            self.regions.insert(name.clone());
            before = Some((name, size));
        }
        Ok(items)
    }

    /// A typed view of a named layout region. Keep the bounds check in a
    /// helper so that even a side-effecting index is evaluated exactly once.
    fn record_array(&mut self) -> R<[Item; 2]> {
        self.next();
        let name = self.ident()?;
        if !self.arrays.insert(name.clone()) || self.records.contains_key(&name) {
            return self.err(format!("array {name} is declared twice"));
        }
        self.expect_punct(":")?;
        let ty = self.ident()?;
        let Some(target) = self.record_refs.get(&ty) else {
            return self.err(format!(
                "array {name} needs a reference to a record, got {ty}"
            ));
        };
        let stride: u32 = self.records[target].iter().map(|f| f.size).sum();
        self.expect_punct("[")?;
        let count = self.expr()?;
        self.expect_punct("]")?;
        if !self.eat_kw("at") {
            return self.err("a record array needs 'at' and a layout region");
        }
        let region = self.ident()?;
        if !self.regions.contains(&region) {
            return self.err(format!(
                "array {name} needs a previously declared layout region, got {region}"
            ));
        }
        self.expect_punct(";")?;
        let lit = |n: u32| Expr::Lit(LitVal::Int(n.into()), None);
        let bin = |op, a: Expr, b: Expr| Expr::Binary(op, Box::new(a), Box::new(b));
        let count_name = format!("{name}.count");
        let len = || Expr::Var(count_name.clone());
        let capacity = bin(BinOp::Div, Expr::Var(format!("{region}.size")), lit(stride));
        let valid = bin(
            BinOp::AndAlso,
            bin(BinOp::Ge, len(), lit(0)),
            bin(BinOp::Le, len(), capacity),
        );
        let size = Item::Const(Const {
            name: count_name.clone(),
            ty: Ty::Int,
            value: count,
            check: Some((
                valid,
                format!("array {name} count must be nonnegative and fit in {region}"),
            )),
        });
        // A source-inaccessible name cannot collide with a user const named index.
        let slot = "array:index";
        let i = || Expr::Var(slot.into());
        let invalid = bin(
            BinOp::OrElse,
            bin(BinOp::Lt, i(), lit(0)),
            bin(BinOp::Ge, i(), len()),
        );
        let guard = Stmt::Expr(Expr::If {
            label: None,
            params: vec![],
            cond: Box::new(invalid),
            results: None,
            ty: None,
            then: Block {
                stmts: vec![Stmt::Unreachable],
                tail: None,
            },
            els: None,
        });
        let address = bin(
            BinOp::Add,
            Expr::Var(region),
            bin(BinOp::Mul, i(), lit(stride)),
        );
        let ptr = Expr::Call(format!("{ty}.unchecked"), vec![address]);
        let accessor = Item::Func(Func {
            export: None,
            name: format!("array:{name}:checked"),
            ty: None,
            params: vec![Param {
                ty: Ty::Int,
                name: slot.into(),
            }],
            results: vec![Ty::User(self.user_types[&ty].0)],
            locals: vec![],
            body: Block {
                stmts: vec![guard],
                tail: Some(Box::new(ptr)),
            },
        });
        Ok([size, accessor])
    }

    fn bind_ref(&mut self, name: &str, ty: Ty) {
        if let Ty::User(t) = ty
            && let Some(record) = self.record_refs.get(t)
        {
            self.ref_bindings.push((name.into(), record.clone()));
        }
    }

    fn direct_field(&self) -> Option<(&str, &str, &str)> {
        let Tok::Ident(n) = self.peek() else {
            return None;
        };
        let (base, field) = n.split_once('.')?;
        let (_, record) = self.ref_bindings.iter().rev().find(|(n, _)| n == base)?;
        Some((base, record, field))
    }

    fn store_field(field: &RecordField, at: Expr, mut value: Expr) -> Stmt {
        if let Some(u) = field.user {
            value = Expr::Call(format!("expect:{u}"), vec![value]);
        }
        if field.stored != field.ty {
            value = Expr::Cast(Box::new(value), field.stored);
        }
        Stmt::Expr(Self::field_op(field.store, field, vec![at, value]))
    }

    fn init_record(&mut self, base: String, record: String, stmts: &mut Vec<Stmt>) -> R<()> {
        self.next();
        self.expect_punct("(")?;
        let mut fields = self.records[&record].clone();
        if !self.eat_punct(")") {
            loop {
                let name = self.ident()?;
                let Some(i) = fields.iter().position(|f| f.name == name) else {
                    return self.err(format!(
                        "{record} initializer has unknown or repeated field {name}"
                    ));
                };
                let field = fields.remove(i);
                self.expect_punct("=")?;
                let value = self.expr()?;
                let at = Expr::Call(format!("address:{record}"), vec![Expr::Var(base.clone())]);
                stmts.push(Self::store_field(&field, at, value));
                if self.eat_punct(")") {
                    break;
                }
                self.expect_punct(",")?;
            }
        }
        if let Some(missing) = fields.first() {
            return self.err(format!(
                "{record} initializer is missing field {}",
                missing.name
            ));
        }
        self.expect_punct(";")
    }

    /// `Weekday[p].rest` after the record's name: the field, and the address expression.
    fn record_place(&mut self) -> R<(RecordField, Expr)> {
        if let Some((base, record, field)) = self.direct_field() {
            let Some(f) = self.records[record]
                .iter()
                .find(|f| f.name == field)
                .cloned()
            else {
                return self.err(format!("record {record} has no field {field}"));
            };
            let at = Expr::Call(format!("address:{record}"), vec![Expr::Var(base.into())]);
            self.next();
            return Ok((f, at));
        }
        let Tok::Ident(record) = self.peek().clone() else {
            return self.err("expected a record");
        };
        let fields = self.records.get(&record).cloned().unwrap_or_default();
        self.next();
        self.expect_punct("[")?;
        let mut at = self.expr()?;
        if !self.record_refs.is_empty() {
            at = Expr::Call(format!("address:{record}"), vec![at]);
        }
        self.expect_punct("]")?;
        self.expect_punct(".")?;
        // `Entry[p].flags.lane()`: the field is `flags`, and `.lane()` a method on it (split from the one name the
        // lexer made of `flags.lane`)
        if let Tok::Ident(n) = self.peek().clone()
            && let Some((field, rest)) = n.split_once('.')
        {
            let t = self.toks[self.pos].clone();
            let parts = [
                Token {
                    tok: Tok::Ident(field.to_string()),
                    ..t.clone()
                },
                Token {
                    tok: Tok::Punct("."),
                    ..t.clone()
                },
                Token {
                    tok: Tok::Ident(rest.to_string()),
                    ..t
                },
            ];
            self.toks.splice(self.pos..self.pos + 1, parts);
        }
        let field = self.ident()?;
        match fields.into_iter().find(|f| f.name == field) {
            Some(f) => Ok((f, at)),
            None => self.err(format!("record {record} has no field {field}")),
        }
    }

    /// Whether a record's name starts here, followed by `[`.
    fn at_record_place(&self) -> bool {
        matches!(self.peek(), Tok::Ident(n) if self.records.contains_key(n))
            && matches!(self.peek_at(1), Tok::Punct("["))
    }

    /// The load or store of a field: offset 0 is left out, as written by hand.
    fn field_op(name: &str, field: &RecordField, args: Vec<Expr>) -> Expr {
        let keys = if field.offset == 0 {
            vec![]
        } else {
            vec![("offset".to_string(), Imm::Num(field.offset as i128))]
        };
        Expr::Op {
            name: name.to_string(),
            imms: vec![],
            keys,
            args,
        }
    }

    fn item(&mut self) -> R<Item> {
        if self.is_kw("export") && matches!(self.peek_at(1), Tok::Str(_)) {
            // `export "name" fn f;`: an export written apart from its item.
            if let Tok::Ident(k) = self.peek_at(2).clone()
                && let Some(kind) = export_kind(&k)
                && matches!(self.peek_at(3), Tok::Ident(_))
                && matches!(self.peek_at(4), Tok::Punct(";"))
            {
                self.next();
                let name = self.string()?;
                self.next();
                let target = self.ident()?;
                self.expect_punct(";")?;
                return Ok(Item::Export(Export { name, kind, target }));
            }
        }
        let mut export: Option<Option<String>> = None;
        if self.eat_kw("export") {
            export = Some(if let Tok::Str(_) = self.peek() {
                Some(self.string()?)
            } else {
                None
            });
        }
        let mut import: ImportFrom = None;
        if self.is_kw("import") {
            if export.is_some() {
                return self
                    .err("an import is exported with `export \"name\" fn f;` on its own line");
            }
            self.next();
            let module = self.string()?;
            let field = self.string()?;
            import = Some((module, field));
        }
        let named = |e: Option<Option<String>>, name: &str| {
            e.map(|e| e.unwrap_or_else(|| name.to_string()))
        };
        if self.is_kw("const") || self.is_kw("build") {
            if export.is_some() || import.is_some() {
                return self.err(
                    "a const or build block is never exported or imported: it is worked out while compiling",
                );
            }
        }
        if self.eat_kw("const") {
            // `const long MASK = 0xF0F0L;`: a value worked out while compiling.
            let ty = self.ty()?;
            let name = self.ident()?;
            self.expect_punct("=")?;
            let value = self.expr()?;
            self.expect_punct(";")?;
            return Ok(Item::Const(Const {
                name,
                ty,
                value,
                check: None,
            }));
        }
        if self.eat_kw("build") {
            // `build { ... }`: code run while compiling; what it writes to memory becomes data.
            return Ok(Item::Build(self.block()?));
        }
        if self.eat_kw("memory") {
            let name = match self.peek() {
                Tok::Ident(_) => self.ident()?,
                _ => default_name("mem", self.memories),
            };
            self.memories += 1;
            let (min, max, long) = self.limits()?;
            let shared = matches!(self.peek(), Tok::Ident(w) if w == "shared");
            if shared {
                self.next();
                if max.is_none() {
                    return self.err("a shared memory needs a maximum: memory 1, 4 shared;");
                }
            }
            let page_size_log2 = if matches!(self.peek(), Tok::Ident(w) if w == "page") {
                self.next();
                let bytes = self.uint()?;
                if !bytes.is_power_of_two() {
                    return self
                        .err("a page size is a power of two, in bytes: page 1 or page 65536");
                }
                Some(bytes.trailing_zeros())
            } else {
                None
            };
            self.expect_punct(";")?;
            let export = named(export, "memory");
            return Ok(Item::Memory(Memory {
                name,
                export,
                import,
                min,
                max,
                shared,
                long,
                page_size_log2,
            }));
        }
        if self.eat_kw("table") {
            let name = self.ident()?;
            self.expect_punct(":")?;
            let elem = self.ref_kind()?;
            self.expect_punct("[")?;
            let (min, max, long) = self.limits()?;
            self.expect_punct("]")?;
            let init = if self.eat_punct("=") {
                Some(self.expr()?)
            } else {
                None
            };
            self.expect_punct(";")?;
            let export = named(export, &name);
            return Ok(Item::Table(Table {
                init,
                name,
                export,
                import,
                elem,
                min,
                max,
                long,
            }));
        }
        if self.eat_kw("tag") {
            // `tag oops(int, long) as T;`
            let name = self.ident()?;
            self.expect_punct("(")?;
            let mut params = Vec::new();
            if !self.eat_punct(")") {
                loop {
                    params.push(self.ty()?);
                    if self.eat_punct(")") {
                        break;
                    }
                    self.expect_punct(",")?;
                }
            }
            let ty = if self.eat_kw("as") {
                Some(self.ident()?)
            } else {
                None
            };
            self.expect_punct(";")?;
            let export = named(export, &name);
            return Ok(Item::Tag(Tag {
                name,
                export,
                import,
                ty,
                params,
            }));
        }
        if self.eat_kw("global") {
            let mutable = self.eat_kw("mut");
            let ty = self.ty()?;
            let name = self.ident()?;
            let init = if import.is_some() {
                None
            } else {
                self.expect_punct("=")?;
                Some(self.expr()?)
            };
            self.expect_punct(";")?;
            let export = named(export, &name);
            self.bind_ref(&name, ty);
            return Ok(Item::Global(Global {
                export,
                import,
                mutable,
                ty,
                name,
                init,
            }));
        }
        if self.eat_kw("fn") {
            let name = self.ident()?;
            // (a range on a number is written only here: `fn f(int(0 to 6) day) : int(-1 to 1440)`)
            self.ranged_here = true;
            let params = self.params();
            let results = params.is_ok().then(|| self.results());
            self.ranged_here = false;
            let params = params?;
            let results = results.unwrap()?;
            if results.len() > 1
                && results
                    .iter()
                    .any(|t| matches!(t, Ty::User(n) if n.contains('(')))
            {
                return self.err(
                    "a range can be written on a function's result only when it gives one value",
                );
            }
            let ty = if self.eat_kw("as") {
                Some(self.ident()?)
            } else {
                None
            };
            if let Some((module, field)) = import {
                self.expect_punct(";")?;
                return Ok(Item::Import(Import {
                    module,
                    field,
                    name,
                    ty,
                    params,
                    results,
                }));
            }
            let (locals, body) = self.function_body(&params)?;
            let export = named(export, &name);
            return Ok(Item::Func(Func {
                export,
                name,
                ty,
                params,
                results,
                locals,
                body,
            }));
        }
        if import.is_some() {
            return self.err(format!(
                "expected fn, memory, table or global after import, found {}",
                describe(self.peek())
            ));
        }
        if export.is_some() {
            return self.err(format!(
                "expected fn, memory, table or global after export, found {}",
                describe(self.peek())
            ));
        }
        if self.eat_kw("rec") {
            self.expect_punct("{")?;
            let mut tys = Vec::new();
            while !self.eat_punct("}") {
                tys.push(self.type_def()?);
            }
            return Ok(Item::Rec(tys));
        }
        if self.is_kw("type")
            || (self.is_kw("open") && matches!(self.peek_at(1), Tok::Ident(t) if t == "type"))
        {
            return Ok(Item::Type(self.type_def()?));
        }
        if self.eat_kw("module") {
            let n = self.string()?;
            self.expect_punct(";")?;
            return Ok(Item::ModuleName(n));
        }
        if self.eat_kw("custom") {
            let name = self.string()?;
            if name == "name" && self.eat_punct(";") {
                return Ok(Item::NamesHere);
            }
            self.expect_punct("=")?;
            let bytes = self.byte_strings()?;
            self.expect_punct(";")?;
            return Ok(Item::Custom { name, bytes });
        }
        if self.eat_kw("start") {
            let f = self.ident()?;
            self.expect_punct(";")?;
            return Ok(Item::Start(f));
        }
        if self.eat_kw("data") {
            if matches!(self.peek(), Tok::Ident(w) if w == "count")
                && matches!(self.peek_at(1), Tok::Punct(";"))
            {
                self.next();
                self.next();
                return Ok(Item::DataCount);
            }
            let first = self.ident()?;
            let (name, active) = if self.eat_punct("=") {
                (first, None)
            } else {
                let (name, mem) = if matches!(self.peek(), Tok::Ident(_)) {
                    (first, self.ident()?)
                } else {
                    (default_name("d", self.datas), first)
                };
                self.expect_punct("[")?;
                let offset = self.expr()?;
                self.expect_punct("]")?;
                self.expect_punct("=")?;
                (name, Some((mem, offset)))
            };
            self.datas += 1;
            let bytes = self.byte_strings()?;
            self.expect_punct(";")?;
            return Ok(Item::Data(Data {
                name,
                active,
                bytes,
            }));
        }
        if self.eat_kw("elem") {
            let k = self.elems;
            self.elems += 1;
            let (name, mode) = if self.eat_kw("declare") {
                // `elem declare = [...]`, or `elem declare name = [...]` when a
                // table.init or elem.drop names it.
                let name = if self.eat_punct("=") {
                    default_name("e", k)
                } else {
                    let n = self.ident()?;
                    self.expect_punct("=")?;
                    n
                };
                (name, ElemMode::Declared)
            } else {
                // [name] [table] tbl[offset], or name alone for a passive segment.
                let mut name = None;
                if !self.is_kw("table") {
                    let first = self.ident()?;
                    if self.eat_punct("=") {
                        let items = self.elem_items()?;
                        self.expect_punct(";")?;
                        return Ok(Item::Elem(Elem {
                            name: first,
                            mode: ElemMode::Passive,
                            items,
                        }));
                    }
                    if matches!(self.peek(), Tok::Punct("[")) {
                        self.pos -= 1;
                    } else {
                        name = Some(first);
                    }
                }
                let explicit = self.eat_kw("table");
                let table = self.ident()?;
                self.expect_punct("[")?;
                let offset = self.expr()?;
                self.expect_punct("]")?;
                self.expect_punct("=")?;
                (
                    name.unwrap_or_else(|| default_name("e", k)),
                    ElemMode::Active {
                        table,
                        explicit,
                        offset,
                    },
                )
            };
            let items = self.elem_items()?;
            self.expect_punct(";")?;
            return Ok(Item::Elem(Elem { name, mode, items }));
        }
        self.err(format!(
            "expected fn, import, memory, table, global, type, data, elem or start, found {}",
            describe(self.peek())
        ))
    }

    fn elem_items(&mut self) -> R<ElemItems> {
        Ok(if self.eat_punct("[") {
            let mut fs = Vec::new();
            if !self.eat_punct("]") {
                loop {
                    fs.push(self.ident()?);
                    if self.eat_punct("]") {
                        break;
                    }
                    self.expect_punct(",")?;
                }
            }
            ElemItems::Funcs(fs)
        } else {
            let kind = self.ref_kind()?;
            self.expect_punct("[")?;
            let mut es = Vec::new();
            if !self.eat_punct("]") {
                loop {
                    es.push(self.expr()?);
                    if self.eat_punct("]") {
                        break;
                    }
                    self.expect_punct(",")?;
                }
            }
            ElemItems::Exprs(kind, es)
        })
    }

    /// `[open] type Name [: Super] = fn(...) : ... | struct { ... } | array<...>;`
    fn type_def(&mut self) -> R<TypeDef> {
        let open = self.eat_kw("open");
        self.expect_kw("type")?;
        let name = self.ident()?;
        let sup = if self.eat_punct(":") {
            Some(self.ident()?)
        } else {
            None
        };
        self.expect_punct("=")?;
        let comp = if self.eat_kw("struct") {
            self.expect_punct("{")?;
            let mut fields = Vec::new();
            while !self.eat_punct("}") {
                let ty = self.field_ty()?;
                let name = self.ident()?;
                self.expect_punct(";")?;
                fields.push(Field { name, ty });
            }
            Comp::Struct(fields)
        } else if self.eat_kw("array") {
            self.expect_punct("<")?;
            let f = self.field_ty()?;
            self.expect_punct(">")?;
            Comp::Array(f)
        } else {
            self.expect_kw("fn")?;
            self.expect_punct("(")?;
            let mut params = Vec::new();
            if !self.eat_punct(")") {
                loop {
                    params.push(self.ty()?);
                    if self.eat_punct(")") {
                        break;
                    }
                    self.expect_punct(",")?;
                }
            }
            let results = self.results()?;
            Comp::Func { params, results }
        };
        self.expect_punct(";")?;
        Ok(TypeDef {
            name,
            open,
            sup,
            comp,
        })
    }

    /// `: int` or `: (int, int)`; nothing when there is no `:`.
    fn results(&mut self) -> R<Vec<Ty>> {
        let mut results = Vec::new();
        if self.eat_punct(":") {
            if self.eat_punct("(") {
                if !self.eat_punct(")") {
                    loop {
                        results.push(self.ty()?);
                        if self.eat_punct(")") {
                            break;
                        }
                        self.expect_punct(",")?;
                    }
                }
            } else {
                results.push(self.ty()?);
            }
        }
        Ok(results)
    }

    /// `mut byte`, `double`, `ref null Node`: a struct field or array element.
    fn field_ty(&mut self) -> R<FieldTy> {
        let mutable = self.eat_kw("mut");
        let ty = if self.eat_kw("byte") {
            Storage::Byte
        } else if self.eat_kw("short") {
            Storage::Short
        } else {
            Storage::Val(self.ty()?)
        };
        Ok(FieldTy { mutable, ty })
    }

    fn ref_kind(&mut self) -> R<RefTy> {
        match self.peek_ty() {
            Some(Ty::Ref(_)) => match self.ty()? {
                Ty::Ref(r) => Ok(r),
                _ => unreachable!(),
            },
            _ => self.err(format!(
                "expected a reference type such as funcref, found {}",
                describe(self.peek())
            )),
        }
    }

    fn params(&mut self) -> R<Vec<Param>> {
        self.expect_punct("(")?;
        let mut out = Vec::new();
        self.text_params.clear();
        if !self.eat_punct(")") {
            loop {
                // `text s`: the address of the text's first byte and its length, two params: s and s__len (a
                // name written has no `__len` of its own, and `s.len` in the body reads it)
                if self.is_kw("text") && matches!(self.peek_at(1), Tok::Ident(_)) {
                    self.next();
                    let name = self.ident()?;
                    out.push(Param {
                        ty: Ty::User(TEXT),
                        name: name.clone(),
                    });
                    out.push(Param {
                        ty: Ty::Int,
                        name: format!("{name}__len"),
                    });
                    self.text_params.push(name);
                    if self.eat_punct(")") {
                        break;
                    }
                    self.expect_punct(",")?;
                    continue;
                }
                let ty = self.ty()?;
                let name = self.ident()?;
                out.push(Param { ty, name });
                if self.eat_punct(")") {
                    break;
                }
                self.expect_punct(",")?;
            }
        }
        Ok(out)
    }

    /// `(int a = x, int b = y)` at the head of a block, loop or if.
    fn block_params(&mut self) -> R<Vec<BlockParam>> {
        self.expect_punct("(")?;
        let mut params = Vec::new();
        if self.eat_punct(")") {
            return Ok(params);
        }
        loop {
            let ty = self.ty()?;
            let name = self.ident()?;
            self.expect_punct("=")?;
            let init = self.expr()?;
            params.push(BlockParam { ty, name, init });
            if self.eat_punct(")") {
                return Ok(params);
            }
            self.expect_punct(",")?;
        }
    }

    // ---- blocks and statements ----

    fn block(&mut self) -> R<Block> {
        self.expect_punct("{")?;
        self.block_rest()
    }

    /// Parses statements up to and including the closing `}`.
    /// `test "name" { ... }` as a function returning 0, or the number of the first assert that is false.
    fn test(&mut self) -> R<Item> {
        self.next();
        let name = self.string()?;
        self.expect_punct("{")?;
        self.asserts = Some(vec![]);
        let body = self.block_rest();
        let asserts = self.asserts.take().unwrap_or_default();
        let mut body = body?;
        if body.tail.is_some() {
            return self.err(format!(
                "test {name:?} ends with a value: a test is statements, each check written `assert(c);`"
            ));
        }
        body.tail = Some(Box::new(Expr::Lit(LitVal::Int(0), None)));
        let func = format!("{TEST_PREFIX}{}", self.tests.len());
        self.tests.push(TestInfo {
            name,
            func: func.clone(),
            asserts,
        });
        Ok(Item::Func(Func {
            export: None,
            name: func,
            ty: None,
            params: vec![],
            results: vec![Ty::Int],
            locals: vec![],
            body,
        }))
    }

    fn block_rest(&mut self) -> R<Block> {
        let scope = self.ref_bindings.len();
        let result = self.statements();
        self.ref_bindings.truncate(scope);
        result
    }

    fn statements(&mut self) -> R<Block> {
        let mut stmts = Vec::new();
        loop {
            if self.eat_punct("}") {
                return Ok(Block { stmts, tail: None });
            }
            // `assert(c);` in a test: `if c {} else { return k; }`, k its number
            if self.asserts.is_some()
                && self.is_kw("assert")
                && matches!(self.peek_at(1), Tok::Punct("("))
            {
                let line = self.toks[self.pos].line;
                self.next();
                self.next();
                let cond = self.expr()?;
                self.expect_punct(")")?;
                self.expect_punct(";")?;
                let asserts = self.asserts.as_mut().expect("in a test");
                asserts.push((line, crate::print::expr_text(&cond)));
                let k = asserts.len() as i128;
                stmts.push(Stmt::Expr(Expr::If {
                    label: None,
                    params: vec![],
                    cond: Box::new(cond),
                    results: None,
                    ty: None,
                    then: Block {
                        stmts: vec![],
                        tail: None,
                    },
                    els: Some(Block {
                        stmts: vec![Stmt::Return(Some(Expr::Lit(LitVal::Int(k), None)))],
                        tail: None,
                    }),
                }));
                continue;
            }
            if self.peek_ty().is_some() {
                let ty = self.ty()?;
                let name = self.ident()?;
                let init = if self.eat_punct("=") {
                    Some(self.expr()?)
                } else {
                    None
                };
                self.expect_punct(";")?;
                self.bind_ref(&name, ty);
                stmts.push(Stmt::Local(Local { ty, name, init }));
                continue;
            }
            // `br_if 'L v if c` gives a value, so it may end a block; `br_if 'L c;` does not.
            let value_br_if = self.is_kw("br_if") && {
                let save = self.pos;
                self.next();
                self.label()?;
                self.expr()?;
                let v = self.is_kw("if");
                self.pos = save;
                v
            };
            if !value_br_if
                && let Tok::Ident(k) = self.peek()
                && STMT_KEYWORDS.contains(&k.as_str())
            {
                stmts.push(self.keyword_stmt()?);
                continue;
            }
            if let Some((base, record, "init")) = self.direct_field()
                && matches!(self.peek_at(1), Tok::Punct("("))
            {
                self.init_record(base.into(), record.into(), &mut stmts)?;
                continue;
            }
            // Store either through a typed reference or an explicit record address.
            if self.at_record_place()
                || (self.direct_field().is_some() && matches!(self.peek_at(1), Tok::Punct("=")))
            {
                let save = self.pos;
                let (field, at) = self.record_place()?;
                if self.eat_punct("=") {
                    let value = self.expr()?;
                    self.expect_punct(";")?;
                    stmts.push(Self::store_field(&field, at, value));
                    continue;
                }
                self.pos = save;
            }
            if matches!(self.peek(), Tok::Ident(_)) && matches!(self.peek_at(1), Tok::Punct("=")) {
                let name = self.ident()?;
                self.next();
                let e = self.expr()?;
                self.expect_punct(";")?;
                stmts.push(Stmt::Assign(name, e));
                continue;
            }
            let blocklike = self.is_kw("if")
                || self.is_kw("block")
                || self.is_kw("loop")
                || self.is_kw("try_table")
                || self.at_match();
            let e = if blocklike {
                self.primary()?
            } else {
                self.expr()?
            };
            if self.eat_punct(";") {
                stmts.push(Stmt::Expr(e));
            } else if self.eat_punct("}") {
                return Ok(Block {
                    stmts,
                    tail: Some(Box::new(e)),
                });
            } else if blocklike {
                stmts.push(Stmt::Expr(e));
            } else {
                return self.err(format!(
                    "expected ';' or '}}', found {}",
                    describe(self.peek())
                ));
            }
        }
    }

    fn keyword_stmt(&mut self) -> R<Stmt> {
        let Tok::Ident(k) = self.next() else {
            unreachable!()
        };
        let s = match k.as_str() {
            "while" => {
                let label = if let Tok::Label(_) = self.peek() {
                    Some(self.label()?)
                } else {
                    None
                };
                let cond = self.expr()?;
                let body = self.block()?;
                return Ok(Stmt::While { label, cond, body });
            }
            "break" | "continue" => {
                let label = if let Tok::Label(_) = self.peek() {
                    Some(self.label()?)
                } else {
                    None
                };
                if k == "break" {
                    Stmt::Break(label)
                } else {
                    Stmt::Continue(label)
                }
            }
            "return" => {
                if self.is_punct(";") {
                    Stmt::Return(None)
                } else {
                    Stmt::Return(Some(self.expr()?))
                }
            }
            "let" => {
                let mut names = vec![self.ident()?];
                while self.eat_punct(",") {
                    names.push(self.ident()?);
                }
                self.expect_punct("=")?;
                Stmt::Let(names, self.expr()?)
            }
            "br" => {
                let l = self.label()?;
                let v = if self.is_punct(";") {
                    None
                } else {
                    Some(self.expr()?)
                };
                Stmt::Br(l, v)
            }
            "br_if" => {
                let label = self.label()?;
                let first = self.expr()?;
                if self.eat_kw("if") {
                    let cond = self.expr()?;
                    Stmt::Expr(Expr::BrIf {
                        label,
                        value: Box::new(first),
                        cond: Box::new(cond),
                    })
                } else {
                    Stmt::BrIf(label, first)
                }
            }
            "br_table" => {
                self.expect_punct("[")?;
                let mut ls = Vec::new();
                if !self.eat_punct("]") {
                    loop {
                        ls.push(self.label()?);
                        if self.eat_punct("]") {
                            break;
                        }
                        self.expect_punct(",")?;
                    }
                }
                let d = self.label()?;
                let first = self.expr()?;
                if self.eat_punct(",") {
                    Stmt::BrTable(ls, d, Some(first), self.expr()?)
                } else {
                    Stmt::BrTable(ls, d, None, first)
                }
            }
            "unreachable" => Stmt::Unreachable,
            "nop" => Stmt::Nop,
            _ => unreachable!(),
        };
        self.expect_punct(";")?;
        Ok(s)
    }

    // ---- expressions ----

    fn expr(&mut self) -> R<Expr> {
        if matches!(self.peek(), Tok::Ident(_)) && matches!(self.peek_at(1), Tok::Punct(":=")) {
            let name = self.ident()?;
            self.next();
            let e = self.expr()?;
            return Ok(Expr::Tee(name, Box::new(e)));
        }
        self.binary(1)
    }

    fn binop(&self) -> Option<BinOp> {
        let Tok::Punct(p) = self.peek() else {
            return None;
        };
        Some(match *p {
            "+" => BinOp::Add,
            "-" => BinOp::Sub,
            "*" => BinOp::Mul,
            "/" => BinOp::Div,
            "%" => BinOp::Rem,
            "&&" => BinOp::AndAlso,
            "||" => BinOp::OrElse,
            "&" => BinOp::And,
            "|" => BinOp::Or,
            "^" => BinOp::Xor,
            "<<" => BinOp::Shl,
            ">>" => BinOp::Shr,
            "==" => BinOp::Eq,
            "!=" => BinOp::Ne,
            "<" => BinOp::Lt,
            "<=" => BinOp::Le,
            ">" => BinOp::Gt,
            ">=" => BinOp::Ge,
            _ => return None,
        })
    }

    fn binary(&mut self, min: u8) -> R<Expr> {
        let mut lhs = self.cast()?;
        while let Some(op) = self.binop() {
            if op.prec() < min {
                break;
            }
            self.next();
            let rhs = self.binary(op.prec() + 1)?;
            lhs = Expr::Binary(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn cast(&mut self) -> R<Expr> {
        let mut e = self.unary()?;
        while self.eat_kw("as") {
            let t = self.ty()?;
            e = Expr::Cast(Box::new(e), t);
        }
        Ok(e)
    }

    fn unary(&mut self) -> R<Expr> {
        if self.is_punct("-") {
            // A minus sign written directly before a literal makes a negative literal.
            if let Some(lit) = self.literal_at(1, true)? {
                self.next();
                self.next();
                return Ok(lit);
            }
            self.next();
            return Ok(Expr::Unary(UnOp::Neg, Box::new(self.unary()?)));
        }
        if self.eat_punct("!") {
            return Ok(Expr::Unary(UnOp::Not, Box::new(self.unary()?)));
        }
        let mut e = self.primary()?;
        // `(a * b).floor()`: a method of the value's type (usertypes::lower finds the type); `.floor` marks it
        while self.is_punct(".")
            && matches!(self.peek_at(1), Tok::Ident(_))
            && matches!(self.peek_at(2), Tok::Punct("("))
        {
            self.next();
            let name = self.ident()?;
            let mut args = vec![e];
            args.extend(self.args()?);
            e = Expr::Call(format!(".{name}"), args);
        }
        Ok(e)
    }

    /// Reads the literal token `n` places ahead without consuming it.
    fn literal_at(&self, n: usize, neg: bool) -> R<Option<Expr>> {
        match self.peek_at(n) {
            Tok::Num {
                text,
                float,
                suffix,
            } => {
                let ty = match suffix.as_deref() {
                    None => None,
                    Some("u") => Some(Ty::UInt),
                    Some("L") => Some(Ty::Long),
                    Some("uL") => Some(Ty::ULong),
                    Some("f") => Some(Ty::Float),
                    Some("d") => Some(Ty::Double),
                    Some(s) => return self.err(format!("unknown number suffix '{s}'")),
                };
                if *float {
                    if ty.is_some_and(|t| !t.is_float()) {
                        return self.err("a number with a decimal point needs a float type");
                    }
                    let text = if neg {
                        format!("-{text}")
                    } else {
                        text.clone()
                    };
                    Ok(Some(Expr::Lit(LitVal::Float(text), ty)))
                } else {
                    let v = parse_int_text(text).or_else(|e| self.err(e))?;
                    Ok(Some(Expr::Lit(LitVal::Int(if neg { -v } else { v }), ty)))
                }
            }
            Tok::Ident(s) if (s == "true" || s == "false") && !neg => Ok(Some(Expr::Lit(
                LitVal::Int((s == "true") as i128),
                Some(Ty::Bool),
            ))),
            Tok::Ident(s) => {
                let (ty, rest) = if let Some(r) = s.strip_prefix("float.") {
                    (Ty::Float, r)
                } else if let Some(r) = s.strip_prefix("double.") {
                    (Ty::Double, r)
                } else {
                    return Ok(None);
                };
                let kind = if rest == "inf" {
                    Special::Inf
                } else if rest == "nan" {
                    Special::Nan(None)
                } else if let Some(h) = rest.strip_prefix("nan:0x") {
                    let v = u64::from_str_radix(h, 16).or_else(|_| self.err("bad NaN payload"))?;
                    Special::Nan(Some(v))
                } else {
                    return Ok(None);
                };
                Ok(Some(Expr::Lit(LitVal::Special { neg, kind }, Some(ty))))
            }
            _ => Ok(None),
        }
    }

    fn primary(&mut self) -> R<Expr> {
        if let Some(lit) = self.literal_at(0, false)? {
            self.next();
            return Ok(lit);
        }
        if let Tok::Str(s) = self.peek().clone() {
            // `"Jan"`: up to eight bytes as a number, in their order in memory (the first is lowest).
            self.next();
            if !self.user_types.is_empty() {
                // kept as text, for a type's `from(text s)`; usertypes::lower makes any other a number
                return Ok(Expr::Call(format!("{TEXT_PREFIX}{}", hex(&s)), vec![]));
            }
            return match string_number(&s) {
                Some(e) => Ok(e),
                None => self.err(format!(
                    "a string used as a number holds 1 to 8 bytes (an int up to 4, a long up to 8); this one has {}",
                    s.len()
                )),
            };
        }
        if self.eat_punct("(") {
            let e = self.expr()?;
            if self.eat_punct(",") {
                // `(a, b)`: several values.
                let mut es = vec![e, self.expr()?];
                while self.eat_punct(",") {
                    es.push(self.expr()?);
                }
                self.expect_punct(")")?;
                return Ok(Expr::Tuple(es));
            }
            self.expect_punct(")")?;
            return Ok(e);
        }
        if self.eat_kw("if") {
            return self.if_rest();
        }
        if self.at_match() {
            return self.match_rest();
        }
        for (w, kind) in [
            ("br_on_null", 0),
            ("br_on_non_null", 1),
            ("br_on_cast", 2),
            ("br_on_cast_fail", 3),
        ] {
            if !self.eat_kw(w) {
                continue;
            }
            let on = if kind >= 2 {
                self.expect_punct("[")?;
                let from = self.ref_kind()?;
                self.expect_punct(",")?;
                let to = self.ref_kind()?;
                self.expect_punct("]")?;
                if kind == 2 {
                    BrOn::Cast(from, to)
                } else {
                    BrOn::CastFail(from, to)
                }
            } else if kind == 0 {
                BrOn::Null
            } else {
                BrOn::NonNull
            };
            let label = self.label()?;
            let value = self.expr()?;
            return Ok(Expr::BrOn {
                on,
                label,
                value: Box::new(value),
            });
        }
        if self.eat_kw("br_if") {
            let label = self.label()?;
            let value = self.expr()?;
            if !self.eat_kw("if") {
                return self
                    .err("a br_if used as a value is written `br_if 'L value if condition`");
            }
            let cond = self.expr()?;
            return Ok(Expr::BrIf {
                label,
                value: Box::new(value),
                cond: Box::new(cond),
            });
        }
        if self.is_kw("block") || self.is_kw("loop") || self.is_kw("try_table") {
            let is_loop = self.is_kw("loop");
            let is_try = self.is_kw("try_table");
            self.next();
            let label = self.label()?;
            let params = if matches!(self.peek(), Tok::Punct("(")) {
                self.block_params()?
            } else {
                vec![]
            };
            let results = self.results()?;
            let ty = if self.eat_kw("as") {
                Some(self.ident()?)
            } else {
                None
            };
            // `catch oops 'h catch_all 'x`: a try_table's clauses, before its body.
            let mut catches = vec![];
            while let Tok::Ident(w) = self.peek().clone() {
                let (tagged, with_ref) = match w.as_str() {
                    "catch" => (true, false),
                    "catch_ref" => (true, true),
                    "catch_all" => (false, false),
                    "catch_all_ref" => (false, true),
                    _ => break,
                };
                if !is_try {
                    return self.err(format!("`{w}` goes on a try_table, not a block or loop"));
                }
                self.next();
                let tag = if tagged { Some(self.ident()?) } else { None };
                let label = self.label()?;
                catches.push(Catch {
                    tag,
                    with_ref,
                    label,
                });
            }
            let body = self.block()?;
            return Ok(if is_loop {
                Expr::Loop {
                    label,
                    params,
                    results,
                    ty,
                    body,
                }
            } else {
                Expr::Block {
                    label,
                    params,
                    results,
                    ty,
                    catches: is_try.then_some(catches),
                    body,
                }
            });
        }
        if let Tok::Ident(name) = self.peek().clone() {
            if self.arrays.contains(&name) && matches!(self.peek_at(1), Tok::Punct("[" | "(")) {
                return self.err(format!("array {name} requires explicit {name}.checked(index), which traps on an out-of-range index"));
            }
            if let Some((base, member)) = name.split_once('.')
                && self.arrays.contains(base)
            {
                self.next();
                match member {
                    "count" => return Ok(Expr::Var(name)),
                    "checked" => {
                        let args = self.args()?;
                        if args.len() != 1 {
                            return self.err(format!("{base}.checked takes exactly one index"));
                        }
                        let accessor = format!("array:{base}:checked");
                        if self.keep_tests || self.asserts.is_none() {
                            self.checked_accessors.insert(accessor.clone());
                        }
                        return Ok(Expr::Call(accessor, args));
                    }
                    _ => {
                        return self.err(format!(
                            "array {base} has {base}.count and {base}.checked(index)"
                        ));
                    }
                }
            }
        }
        // Leave chains such as p.flags.lane() to the existing member splitter below.
        if self.at_record_place()
            || self
                .direct_field()
                .is_some_and(|(_, _, field)| !field.contains('.'))
        {
            let (field, at) = self.record_place()?;
            let load = Self::field_op(field.load, &field, vec![at]);
            let read = if field.stored != field.ty {
                Expr::Cast(Box::new(load), field.ty)
            } else {
                load
            };
            // (a field of a type defined in source reads as that type: usertypes::lower takes this off)
            return Ok(match field.user {
                Some(u) => Expr::Call(format!("claim:{u}"), vec![read]),
                None => read,
            });
        }
        // `INPUT.size`, `INPUT.end`: a layout region's
        if let Tok::Ident(name) = self.peek().clone()
            && let Some((region, "size" | "end")) = name.split_once('.')
            && self.regions.contains(region)
        {
            self.next();
            return Ok(Expr::Var(name));
        }
        // `Weekday.size`: a record's size in bytes
        if let Tok::Ident(name) = self.peek().clone()
            && let Some((record, "size")) = name.split_once('.')
            && let Some(fields) = self.records.get(record)
        {
            let size: u32 = fields.iter().map(|f| f.size).sum();
            self.next();
            return Ok(Expr::Lit(LitVal::Int(size as i128), None));
        }
        // `s.is("March")`, `s.len`, of a `text s` param
        if let Tok::Ident(name) = self.peek().clone()
            && let Some((left, method)) = name.split_once('.')
            && self.text_params.iter().any(|p| p == left)
        {
            let (p, method) = (left.to_string(), method.to_string());
            self.next();
            if method == "len" {
                return Ok(Expr::Var(format!("{p}__len")));
            }
            if !self.is_punct("(") {
                return self.err(format!("text has no field {method}: it has len"));
            }
            return self.text_method(&p, &method);
        }
        // `Lane.MAX`, `Lane.check(x)`, `x.floor()`: a dotted name that is no instruction names a member of a type
        // defined in source (usertypes::lower works out which)
        if let Tok::Ident(name) = self.peek().clone()
            && let Some((prefix, _)) = name.split_once('.')
            && !WASM_PREFIXES.contains(&prefix)
            && crate::instr::row(&name).is_none()
            && !crate::instr::is_special(&name)
            && !matches!(self.peek_at(1), Tok::Punct("["))
        {
            // `Flags.NONE.set_lane(5)`: one name from the lexer, which is the member (`Flags.NONE`, or `x.lane` on a
            // local) and then methods, which `unary` reads after it
            if name.matches('.').count() > 1 {
                let cut = name.match_indices('.').nth(1).unwrap().0;
                let t = self.toks[self.pos].clone();
                let parts = [
                    Token {
                        tok: Tok::Ident(name[..cut].to_string()),
                        ..t.clone()
                    },
                    Token {
                        tok: Tok::Punct("."),
                        ..t.clone()
                    },
                    Token {
                        tok: Tok::Ident(name[cut + 1..].to_string()),
                        ..t
                    },
                ];
                self.toks.splice(self.pos..self.pos + 1, parts);
                return self.primary();
            }
            self.next();
            return Ok(if self.is_punct("(") {
                Expr::Call(name, self.args()?)
            } else {
                Expr::Var(name)
            });
        }
        match self.peek().clone() {
            Tok::Ident(name)
                if name.contains('.')
                    || name == "select"
                    || name == "throw_ref"
                    || matches!(self.peek_at(1), Tok::Punct("[")) =>
            {
                self.next();
                let (imms, keys) = if self.eat_punct("[") {
                    self.immediates()?
                } else {
                    (vec![], vec![])
                };
                let args = self.args()?;
                Ok(Expr::Op {
                    name,
                    imms,
                    keys,
                    args,
                })
            }
            Tok::Ident(name) if !is_keyword(&name) => {
                self.next();
                if self.is_punct("(") {
                    let args = self.args()?;
                    Ok(Expr::Call(name, args))
                } else {
                    Ok(Expr::Var(name))
                }
            }
            t => self.err(format!("expected an expression, found {}", describe(&t))),
        }
    }

    /// `match d { ... }`, or `match (e) { ... }`: `match` is a word only there, so `match + 1` is a variable and
    /// `match(1)` a call to a function named match.
    fn at_match(&self) -> bool {
        if !self.is_kw("match") {
            return false;
        }
        match self.peek_at(1) {
            Tok::Ident(_) => true,
            Tok::Punct("(") => {
                // the `)` that closes it, then `{`
                let mut depth = 0;
                let mut k = 1;
                loop {
                    match self.peek_at(k) {
                        Tok::Punct("(") => depth += 1,
                        Tok::Punct(")") => {
                            depth -= 1;
                            if depth == 0 {
                                return matches!(self.peek_at(k + 1), Tok::Punct("{"));
                            }
                        }
                        Tok::Eof => return false,
                        _ => {}
                    }
                    k += 1;
                }
            }
            _ => false,
        }
    }

    /// After `match`: `d { Sat, Sun => 0; Fri => { ... } else => 8; }`. Each arm names values of d's type
    /// (written without the type's name) and gives an expression and `;`, or a block.
    fn match_rest(&mut self) -> R<Expr> {
        self.next();
        if self.user_types.is_empty() {
            return self.err("match works on a value of a type defined with `type`, which this module has none of");
        }
        let on = self.expr()?;
        self.expect_punct("{")?;
        let mut args = vec![on];
        let mut seen_else = false;
        while !self.eat_punct("}") {
            if seen_else {
                return self.err("`else` is the last arm of a match");
            }
            let mut arm = vec![];
            if self.eat_kw("else") {
                seen_else = true;
            } else {
                loop {
                    arm.push(Expr::Var(self.ident()?));
                    if !self.eat_punct(",") {
                        break;
                    }
                }
            }
            self.expect_punct("=>")?;
            let body = if matches!(self.peek(), Tok::Punct("{")) {
                self.block()?
            } else {
                let e = self.expr()?;
                self.expect_punct(";")?;
                Block {
                    stmts: vec![],
                    tail: Some(Box::new(e)),
                }
            };
            // (held in an `if` with no condition of its own: usertypes.rs takes the block out)
            arm.push(Expr::If {
                label: None,
                params: vec![],
                cond: Box::new(Expr::Lit(LitVal::Int(1), None)),
                results: None,
                ty: None,
                then: body,
                els: None,
            });
            args.push(Expr::Call(MATCH_ARM.into(), arm));
        }
        if args.len() == 1 {
            return self.err("a match needs at least one arm");
        }
        Ok(Expr::Call(MATCH.into(), args))
    }

    fn if_rest(&mut self) -> R<Expr> {
        let label = if let Tok::Label(_) = self.peek() {
            Some(self.label()?)
        } else {
            None
        };
        // `(int a = x, ...)`: params, told apart from a condition in parentheses.
        let params = if matches!(self.peek(), Tok::Punct("("))
            && let Some((_, n)) = self.peek_ty_len_at(1)
            && matches!(self.peek_at(1 + n), Tok::Ident(_))
            && matches!(self.peek_at(2 + n), Tok::Punct("="))
        {
            self.block_params()?
        } else {
            vec![]
        };
        let cond = self.expr()?;
        let results = if matches!(self.peek(), Tok::Punct(":")) {
            Some(self.results()?)
        } else {
            None
        };
        let ty = if self.eat_kw("as") {
            Some(self.ident()?)
        } else {
            None
        };
        let then = self.block()?;
        let els = if self.eat_kw("else") {
            if self.eat_kw("if") {
                Some(Block {
                    stmts: vec![],
                    tail: Some(Box::new(self.if_rest()?)),
                })
            } else {
                Some(self.block()?)
            }
        } else {
            None
        };
        Ok(Expr::If {
            label,
            params,
            cond: Box::new(cond),
            results,
            ty,
            then,
            els,
        })
    }

    /// The inside of `[...]` after an instruction name: positional immediates
    /// (numbers or words) and named ones such as `offset=16`.
    fn immediates(&mut self) -> R<(Vec<Imm>, Vec<(String, Imm)>)> {
        let mut imms = Vec::new();
        let mut keys: Vec<(String, Imm)> = Vec::new();
        if self.eat_punct("]") {
            return Ok((imms, keys));
        }
        loop {
            let neg = self.eat_punct("-");
            match self.peek().clone() {
                Tok::Ident(key) if matches!(self.peek_at(1), Tok::Punct("=")) && !neg => {
                    self.next();
                    self.next();
                    let v = match self.peek().clone() {
                        Tok::Ident(w) => {
                            self.next();
                            Imm::Word(w)
                        }
                        _ => Imm::Num(self.uint()? as i128),
                    };
                    if !matches!(
                        key.as_str(),
                        "offset"
                            | "align"
                            | "mem"
                            | "dst_mem"
                            | "src_mem"
                            | "table"
                            | "dst_table"
                            | "src_table"
                    ) {
                        return self.err(format!(
                            "unknown option '{key}=' (use offset, align, mem, dst_mem, src_mem, table, dst_table or src_table)"
                        ));
                    }
                    if keys.iter().any(|(k, _)| *k == key) {
                        return self.err(format!("{key}= given twice"));
                    }
                    keys.push((key, v));
                }
                // `select[ref func]`, `ref.cast[ref null Point]`: a type of
                // several words is one immediate.
                Tok::Ident(w)
                    if !neg && w == "ref" && self.peek_ty_len().is_some_and(|x| x.1 > 1) =>
                {
                    let n = self.peek_ty_len().unwrap().1;
                    let mut words = vec![];
                    for _ in 0..n {
                        let Tok::Ident(h) = self.next() else {
                            unreachable!()
                        };
                        words.push(h);
                    }
                    imms.push(Imm::Word(words.join(" ")));
                }
                Tok::Ident(w) if !neg => {
                    self.next();
                    imms.push(Imm::Word(w));
                }
                Tok::Num {
                    text,
                    float: false,
                    suffix: None,
                } => {
                    self.next();
                    let v = parse_int_text(&text).or_else(|e| self.err(e))?;
                    imms.push(Imm::Num(if neg { -v } else { v }));
                }
                t => return self.err(format!("expected an immediate, found {}", describe(&t))),
            }
            if self.eat_punct("]") {
                return Ok((imms, keys));
            }
            self.expect_punct(",")?;
        }
    }

    fn args(&mut self) -> R<Vec<Expr>> {
        self.expect_punct("(")?;
        let mut out = Vec::new();
        if self.eat_punct(")") {
            return Ok(out);
        }
        loop {
            out.push(self.expr()?);
            if self.eat_punct(")") {
                return Ok(out);
            }
            self.expect_punct(",")?;
        }
    }
}

pub fn parse_int_text(text: &str) -> Result<i128, String> {
    let r = if let Some(h) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        u128::from_str_radix(h, 16)
    } else {
        text.parse::<u128>()
    };
    r.ok()
        .and_then(|v| i128::try_from(v).ok())
        .ok_or_else(|| format!("bad or too large number '{text}'"))
}

/// A string of 1 to 4 bytes as an `int`, or 5 to 8 bytes as a `long`, little-endian: the
/// number a load of those bytes from memory gives.
/// How a string is kept as text in the tree once a type is defined in source (for a `from(text s)`;
/// usertypes::lower makes any other a number): this, then its bytes in hex.
pub const TEXT_PREFIX: &str = "text:";

/// The type of a `text s` param's first half, its address (`Ty::User`, made a plain int by usertypes.rs).
pub const TEXT: &str = "text";

/// `s.byte(i)` as `Expr::Call(TEXT_BYTE, [s, s__len, i, 0])`, and `s.last(k)` with k and 1: usertypes.rs makes
/// each a load, with a test that it is inside the text unless that is proved.
pub const TEXT_BYTE: &str = "textbyte:";
/// `match d { Sat, Sun => 0; else => 1; }` as the parser leaves it, for usertypes.rs, which knows d's type:
/// `Expr::Call(MATCH, [d, arm, ...])`, each arm an `Expr::Call(MATCH_ARM, [names as Vars..., body])` (no names
/// for `else`), the body an `Expr::If` whose `then` is the arm's block.
pub const MATCH: &str = "match:";
pub const MATCH_ARM: &str = "matcharm:";

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The bytes of a string kept as text, from its name in the tree.
pub fn text_bytes(name: &str) -> Option<Vec<u8>> {
    let h = name.strip_prefix(TEXT_PREFIX)?;
    (0..h.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(h.get(i..i + 2)?, 16).ok())
        .collect()
}

pub fn string_number(s: &[u8]) -> Option<Expr> {
    // (longer strings are no number; checked first, since their bytes would shift past 64 bits)
    if s.len() > 8 {
        return None;
    }
    let mut v: u64 = 0;
    for (k, b) in s.iter().enumerate() {
        v |= (*b as u64) << (8 * k);
    }
    match s.len() {
        1..=4 => Some(Expr::Lit(LitVal::Int(v as u32 as i32 as i128), None)),
        5..=8 => Some(Expr::Lit(LitVal::Int(v as i64 as i128), Some(Ty::Long))),
        _ => None,
    }
}

pub fn is_keyword(s: &str) -> bool {
    Ty::from_name(s).is_some()
        || s == "ref"
        || STMT_KEYWORDS.contains(&s)
        || matches!(
            s,
            "fn" | "module"
                | "custom"
                | "import"
                | "export"
                | "memory"
                | "table"
                | "type"
                | "data"
                | "elem"
                | "start"
                | "declare"
                | "global"
                | "const"
                | "build"
                | "mut"
                | "if"
                | "else"
                | "block"
                | "loop"
                | "try_table"
                | "as"
                | "select"
                | "br_on_null"
                | "br_on_non_null"
                | "br_on_cast"
                | "br_on_cast_fail"
                | "true"
                | "false"
        )
}

fn describe(t: &Tok) -> String {
    match t {
        Tok::Ident(s) => format!("'{s}'"),
        Tok::Num { text, .. } => format!("number {text}"),
        Tok::Str(s) => format!("string \"{}\"", String::from_utf8_lossy(s)),
        Tok::Label(s) => format!("label '{s}"),
        Tok::Punct(p) => format!("'{p}'"),
        Tok::Eof => "end of file".to_string(),
    }
}

/// Writes out each `for f in words("...") { ... }` in a type's body: the inside once per word, with `f.name`
/// (also inside a longer name: `set_f.name`), `f.index`, `f.width` and `f.at` put in (see `template_words`).
/// `words("...").count` and `words("...").width` become the number of words and their widths added up.
fn expand_fors(toks: &[Token]) -> Result<Vec<Token>, String> {
    let num = |v: u64, like: &Token| Token {
        tok: Tok::Num {
            text: v.to_string(),
            float: false,
            suffix: None,
        },
        ..like.clone()
    };
    let mut out: Vec<Token> = vec![];
    let mut i = 0;
    while i < toks.len() {
        let t = &toks[i];
        let at = |k: usize| toks.get(i + k).map(|t| &t.tok);
        // words("...").count / .width
        if let (
            Tok::Ident(w),
            Some(Tok::Punct("(")),
            Some(Tok::Str(text)),
            Some(Tok::Punct(")")),
            Some(Tok::Punct(".")),
            Some(Tok::Ident(what)),
        ) = (&t.tok, at(1), at(2), at(3), at(4), at(5))
            && w == "words"
            && (what == "count" || what == "width")
        {
            let ws = template_words(text)?;
            let v = if what == "count" {
                ws.len() as u64
            } else {
                ws.iter().map(|w| w.2).sum()
            };
            out.push(num(v, t));
            i += 6;
            continue;
        }
        if let (
            Tok::Ident(kw),
            Some(Tok::Ident(var)),
            Some(Tok::Ident(inw)),
            Some(Tok::Ident(w)),
            Some(Tok::Punct("(")),
            Some(Tok::Str(text)),
            Some(Tok::Punct(")")),
            Some(Tok::Punct("{")),
        ) = (&t.tok, at(1), at(2), at(3), at(4), at(5), at(6), at(7))
            && kw == "for"
            && inw == "in"
            && w == "words"
        {
            // the inside, up to the matching }
            let mut depth = 0;
            let mut j = i + 8;
            let inner_start = j;
            loop {
                match toks.get(j).map(|t| &t.tok) {
                    None => return Err("a `for` here is never closed".into()),
                    Some(Tok::Punct("{")) => depth += 1,
                    Some(Tok::Punct("}")) if depth == 0 => break,
                    Some(Tok::Punct("}")) => depth -= 1,
                    _ => {}
                }
                j += 1;
            }
            let inner = expand_fors(&toks[inner_start..j])?;
            for (name, index, width, start) in template_words(text)? {
                for tok in &inner {
                    match &tok.tok {
                        Tok::Ident(n) if *n == format!("{var}.index") => {
                            out.push(num(index as u64, tok))
                        }
                        Tok::Ident(n) if *n == format!("{var}.width") => out.push(num(width, tok)),
                        Tok::Ident(n) if *n == format!("{var}.at") => out.push(num(start, tok)),
                        Tok::Ident(n) if n.contains(&format!("{var}.name")) => out.push(Token {
                            tok: Tok::Ident(n.replace(&format!("{var}.name"), &name)),
                            ..tok.clone()
                        }),
                        _ => out.push(tok.clone()),
                    }
                }
            }
            i = j + 1;
            continue;
        }
        out.push(t.clone());
        i += 1;
    }
    Ok(out)
}
