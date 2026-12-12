//! Syntax tree to source text. The output parses back to the same tree
//! (up to unused while labels), which the round-trip tests check.

use crate::ast::*;

pub fn print(m: &Module) -> String {
    let mut p = Printer {
        out: String::new(),
        indent: 0,
        whiles: vec![],
    };
    let mut prev_func = false;
    for (i, item) in m.items.iter().enumerate() {
        let is_func = matches!(item, Item::Func(_));
        if i > 0 && (is_func || prev_func) {
            p.out.push('\n');
        }
        prev_func = is_func;
        p.item(item);
    }
    p.out
}

/// One expression as source text, as it would be printed inside a function (for reports that quote code).
pub fn expr_text(e: &Expr) -> String {
    let mut p = Printer {
        out: String::new(),
        indent: 0,
        whiles: vec![],
    };
    p.expr(e, 0)
}

struct Printer {
    out: String,
    indent: usize,
    /// Labels of the while loops around the current point, innermost last.
    whiles: Vec<Option<String>>,
}

fn export_prefix(export: &Option<String>, default: &str) -> String {
    match export {
        None => String::new(),
        Some(e) if e == default => "export ".into(),
        Some(e) => format!("export {} ", quote(e)),
    }
}

fn import_prefix(from: &ImportFrom) -> String {
    match from {
        None => String::new(),
        Some((m, f)) => format!("import {} {} ", quote(m), quote(f)),
    }
}

fn type_suffix(ty: &Option<String>) -> String {
    ty.as_ref().map_or(String::new(), |t| format!(" as {t}"))
}

/// A name as a string literal: control characters as `\xx` escapes.
pub fn quote(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                o.push_str(&format!("\\{:02x}", c as u32))
            }
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// Bytes as a string literal: printable ASCII as it is, anything else as `\xx`.
pub fn quote_bytes(b: &[u8]) -> String {
    let mut o = String::from("\"");
    for &c in b {
        match c {
            b'"' => o.push_str("\\\""),
            b'\\' => o.push_str("\\\\"),
            b'\n' => o.push_str("\\n"),
            b'\t' => o.push_str("\\t"),
            0x20..=0x7e => o.push(c as char),
            _ => o.push_str(&format!("\\{c:02x}")),
        }
    }
    o.push('"');
    o
}

fn params(ps: &[Param]) -> String {
    ps.iter()
        .map(|p| format!("{} {}", p.ty.name(), p.name))
        .collect::<Vec<_>>()
        .join(", ")
}

/// ` : int`, ` : (int, int)`, or nothing.
fn results(rs: &[Ty]) -> String {
    match rs {
        [] => String::new(),
        [t] => format!(" : {}", t.name()),
        _ => format!(
            " : ({})",
            rs.iter().map(|t| t.name()).collect::<Vec<_>>().join(", ")
        ),
    }
}

fn field_ty(f: &FieldTy) -> String {
    format!("{}{}", if f.mutable { "mut " } else { "" }, f.ty.name())
}

impl Printer {
    fn type_def(&mut self, ty: &TypeDef) {
        let head = format!(
            "{}type {}{} = ",
            if ty.open { "open " } else { "" },
            ty.name,
            ty.sup.as_ref().map_or(String::new(), |s| format!(" : {s}"))
        );
        match &ty.comp {
            Comp::Func { params, results } => {
                let ps: Vec<&str> = params.iter().map(|t| t.name()).collect();
                let rs: Vec<&str> = results.iter().map(|t| t.name()).collect();
                let r = match rs.len() {
                    0 => String::new(),
                    1 => format!(" : {}", rs[0]),
                    _ => format!(" : ({})", rs.join(", ")),
                };
                self.line(&format!("{head}fn({}){r};", ps.join(", ")));
            }
            Comp::Array(f) => self.line(&format!("{head}array<{}>;", field_ty(f))),
            Comp::Struct(fs) if fs.is_empty() => self.line(&format!("{head}struct {{}};")),
            Comp::Struct(fs) => {
                self.line(&format!("{head}struct {{"));
                self.indent += 1;
                for f in fs {
                    self.line(&format!("{} {};", field_ty(&f.ty), f.name));
                }
                self.indent -= 1;
                self.line("};");
            }
        }
    }

    fn line(&mut self, s: &str) {
        for _ in 0..self.indent {
            self.out.push_str("  ");
        }
        self.out.push_str(s);
        self.out.push('\n');
    }

    fn item(&mut self, item: &Item) {
        match item {
            // Never printed: decompiled modules have none, and source keeps its own text.
            Item::Const(_) | Item::Build(_) | Item::UserType(_) => {}
            Item::Type(ty) => self.type_def(ty),
            Item::Rec(tys) if tys.is_empty() => self.line("rec {}"),
            Item::Rec(tys) => {
                self.line("rec {");
                self.indent += 1;
                for t in tys {
                    self.type_def(t);
                }
                self.indent -= 1;
                self.line("}");
            }
            Item::Memory(m) => {
                let l = if m.long { "L" } else { "" };
                let max = m.max.map_or(String::new(), |x| format!(", {x}{l}"));
                let shared = if m.shared { " shared" } else { "" };
                let page = m
                    .page_size_log2
                    .map_or(String::new(), |p| format!(" page {}", 1u64 << p));
                let name = if m.name == "mem" {
                    String::new()
                } else {
                    format!("{} ", m.name)
                };
                self.line(&format!(
                    "{}{}memory {name}{}{l}{max}{shared}{page};",
                    import_prefix(&m.import),
                    export_prefix(&m.export, "memory"),
                    m.min
                ));
            }
            Item::Table(tb) => {
                let l = if tb.long { "L" } else { "" };
                let max = tb.max.map_or(String::new(), |x| format!(", {x}{l}"));
                let init = match &tb.init {
                    Some(e) => format!(" = {}", self.expr(e, 0)),
                    None => String::new(),
                };
                self.line(&format!(
                    "{}{}table {} : {}[{}{l}{max}]{init};",
                    import_prefix(&tb.import),
                    export_prefix(&tb.export, &tb.name),
                    tb.name,
                    tb.elem.name(),
                    tb.min
                ));
            }
            Item::Global(g) => {
                let mt = if g.mutable { "mut " } else { "" };
                let init = match &g.init {
                    Some(e) => format!(" = {}", self.expr(e, 0)),
                    None => String::new(),
                };
                self.line(&format!(
                    "{}{}global {mt}{} {}{init};",
                    import_prefix(&g.import),
                    export_prefix(&g.export, &g.name),
                    g.ty.name(),
                    g.name
                ));
            }
            Item::Tag(t) => {
                let ps: Vec<&str> = t.params.iter().map(|p| p.name()).collect();
                self.line(&format!(
                    "{}{}tag {}({}){};",
                    import_prefix(&t.import),
                    export_prefix(&t.export, &t.name),
                    t.name,
                    ps.join(", "),
                    type_suffix(&t.ty)
                ));
            }
            Item::Import(i) => {
                self.line(&format!(
                    "import {} {} fn {}({}){}{};",
                    quote(&i.module),
                    quote(&i.field),
                    i.name,
                    params(&i.params),
                    results(&i.results),
                    type_suffix(&i.ty)
                ));
            }
            Item::Func(f) => {
                self.line(&format!(
                    "{}fn {}({}){}{} {{",
                    export_prefix(&f.export, &f.name),
                    f.name,
                    params(&f.params),
                    results(&f.results),
                    type_suffix(&f.ty)
                ));
                self.indent += 1;
                for l in &f.locals {
                    let init = l
                        .init
                        .as_ref()
                        .map_or(String::new(), |e| format!(" = {}", self.expr(e, 0)));
                    self.line(&format!("{} {}{init};", l.ty.name(), l.name));
                }
                self.block_body(&f.body);
                self.indent -= 1;
                self.line("}");
            }
            Item::Data(d) => {
                let head = match &d.active {
                    None => format!("data {} =", d.name),
                    Some((mem, offset)) => {
                        let off = self.expr(offset, 0);
                        if d.name.starts_with('d') && d.name[1..].parse::<u32>().is_ok() {
                            format!("data {mem}[{off}] =")
                        } else {
                            format!("data {} {mem}[{off}] =", d.name)
                        }
                    }
                };
                self.byte_lines(&head, &d.bytes);
            }
            Item::ModuleName(n) => self.line(&format!("module {};", quote(n))),
            Item::NamesHere => self.line("custom \"name\";"),
            Item::Custom { name, bytes } => {
                self.byte_lines(&format!("custom {} =", quote(name)), bytes);
            }
            Item::Elem(e) => {
                let default = e.name.starts_with('e') && e.name[1..].parse::<u32>().is_ok();
                let head = match &e.mode {
                    ElemMode::Passive => format!("elem {} =", e.name),
                    ElemMode::Declared if default => "elem declare =".to_string(),
                    ElemMode::Declared => format!("elem declare {} =", e.name),
                    ElemMode::Active {
                        table,
                        explicit,
                        offset,
                    } => {
                        let off = self.expr(offset, 0);
                        let name = if default {
                            String::new()
                        } else {
                            format!("{} ", e.name)
                        };
                        let marker = if *explicit { "table " } else { "" };
                        format!("elem {name}{marker}{table}[{off}] =")
                    }
                };
                let body = match &e.items {
                    ElemItems::Funcs(fs) => format!("[{}]", fs.join(", ")),
                    ElemItems::Exprs(kind, es) => {
                        let xs: Vec<String> = es.iter().map(|x| self.expr(x, 0)).collect();
                        format!("{} [{}]", kind.name(), xs.join(", "))
                    }
                };
                self.line(&format!("{head} {body};"));
            }
            Item::Start(f) => self.line(&format!("start {f};")),
            Item::Export(e) => self.line(&format!(
                "export {} {} {};",
                quote(&e.name),
                e.kind.word(),
                e.target
            )),
            Item::DataCount => self.line("data count;"),
        }
    }

    fn block_body(&mut self, b: &Block) {
        // Before '}', a block-like expression without a semicolon becomes
        // the tail value. Keep a discarded result from changing the type
        // inferred for an enclosing if, even across trailing comments.
        let last = b.stmts.iter().rposition(|s| !matches!(s, Stmt::Comment(_)));
        for (i, s) in b.stmts.iter().enumerate() {
            self.stmt(s, b.tail.is_none() && last == Some(i));
        }
        if let Some(t) = &b.tail {
            let s = self.expr(t, 0);
            self.lines(&s);
        }
    }

    /// Writes possibly multi-line text at the current indent.
    fn lines(&mut self, s: &str) {
        for l in s.lines() {
            self.line(l);
        }
    }

    /// A block as text: `{ ... }` across lines, starting mid-line.
    fn block_text(&mut self, b: &Block) -> String {
        if b.stmts.is_empty() && b.tail.is_none() {
            return "{}".into();
        }
        let mut inner = Printer {
            out: String::new(),
            indent: 1,
            whiles: self.whiles.clone(),
        };
        inner.block_body(b);
        format!("{{\n{}}}", inner.out)
    }

    fn jump_label(&self, label: &Option<String>) -> String {
        match label {
            Some(l) if self.whiles.last() != Some(&Some(l.clone())) => format!(" '{l}"),
            _ => String::new(),
        }
    }

    /// `head "bytes";`, split into 48-byte strings joined with `+`, each on its own line, when long.
    fn byte_lines(&mut self, head: &str, bytes: &[u8]) {
        let chunks: Vec<String> = if bytes.is_empty() {
            vec![quote_bytes(&[])]
        } else {
            bytes.chunks(48).map(quote_bytes).collect()
        };
        if chunks.len() == 1 {
            self.line(&format!("{head} {};", chunks[0]));
        } else {
            self.line(head);
            self.indent += 1;
            let last = chunks.len() - 1;
            for (k, c) in chunks.iter().enumerate() {
                self.line(&format!("{c}{}", if k == last { ";" } else { " +" }));
            }
            self.indent -= 1;
        }
    }

    fn stmt(&mut self, s: &Stmt, last: bool) {
        let text = match s {
            Stmt::Expr(e) => {
                let t = self.expr(e, 0);
                if e.is_blocklike() && !last {
                    t
                } else {
                    format!("{t};")
                }
            }
            Stmt::Assign(n, e) => format!("{n} = {};", self.expr(e, 0)),
            Stmt::Local(l) => {
                let init = l
                    .init
                    .as_ref()
                    .map_or(String::new(), |e| format!(" = {}", self.expr(e, 0)));
                format!("{} {}{init};", l.ty.name(), l.name)
            }
            Stmt::Let(n, e) => format!("let {} = {};", n.join(", "), self.expr(e, 0)),
            Stmt::While { label, cond, body } => {
                let shown = label.as_ref().filter(|l| nested_jump(body, l));
                let lt = shown.map_or(String::new(), |l| format!("'{l} "));
                let c = self.expr(cond, 0);
                self.whiles.push(label.clone());
                let b = self.block_text(body);
                self.whiles.pop();
                format!("while {lt}{c} {b}")
            }
            Stmt::Break(l) => format!("break{};", self.jump_label(l)),
            Stmt::Continue(l) => format!("continue{};", self.jump_label(l)),
            Stmt::Return(None) => "return;".into(),
            Stmt::Return(Some(e)) => format!("return {};", self.expr(e, 0)),
            Stmt::Br(l, None) => format!("br '{l};"),
            Stmt::Br(l, Some(e)) => format!("br '{l} {};", self.expr(e, 0)),
            Stmt::BrIf(l, e) => format!("br_if '{l} {};", self.expr(e, 0)),
            Stmt::BrTable(ls, d, v, e) => {
                let ls = ls
                    .iter()
                    .map(|l| format!("'{l}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let v = v
                    .as_ref()
                    .map_or(String::new(), |v| format!("{}, ", self.expr(v, 1)));
                format!("br_table [{ls}] '{d} {v}{};", self.expr(e, 1))
            }
            Stmt::Unreachable => "unreachable;".into(),
            Stmt::Nop => "nop;".into(),
            Stmt::Comment(c) => c
                .lines()
                .map(|l| format!("// {l}"))
                .collect::<Vec<_>>()
                .join("\n"),
        };
        self.lines(&text);
    }

    /// An expression as text. `min` is the weakest binding allowed without parentheses.
    fn expr(&mut self, e: &Expr, min: u8) -> String {
        let (text, prec) = match e {
            Expr::Lit(v, t) => (lit(v, *t), 12),
            Expr::Var(n) => (n.clone(), 12),
            Expr::Tee(n, x) => (format!("({n} := {})", self.expr(x, 0)), 12),
            Expr::Tuple(es) => (
                format!(
                    "({})",
                    es.iter()
                        .map(|x| self.expr(x, 0))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                12,
            ),
            Expr::Unary(op, x) => {
                let s = if matches!(**x, Expr::Lit(..)) {
                    format!("({})", self.expr(x, 0))
                } else {
                    self.expr(x, 11)
                };
                (
                    format!("{}{s}", if *op == UnOp::Neg { "-" } else { "!" }),
                    11,
                )
            }
            Expr::Cast(x, t) => (format!("{} as {}", self.expr(x, 10), t.name()), 10),
            Expr::Binary(op, a, b) => {
                let p = op.prec();
                let left_min = if op.is_compare() { p + 1 } else { p };
                (
                    format!(
                        "{} {} {}",
                        self.expr(a, left_min),
                        op.symbol(),
                        self.expr(b, p + 1)
                    ),
                    p,
                )
            }
            Expr::Call(n, args) => (format!("{n}({})", self.args(args)), 12),
            Expr::Op {
                name,
                imms,
                keys,
                args,
            } => {
                let m = if imms.is_empty() && keys.is_empty() {
                    String::new()
                } else {
                    let imm = |i: &Imm| match i {
                        Imm::Num(n) => n.to_string(),
                        Imm::Word(w) => w.clone(),
                    };
                    let mut parts: Vec<String> = imms.iter().map(imm).collect();
                    parts.extend(keys.iter().map(|(k, v)| format!("{k}={}", imm(v))));
                    format!("[{}]", parts.join(", "))
                };
                (format!("{name}{m}({})", self.args(args)), 12)
            }
            Expr::BrIf { label, value, cond } => (
                format!(
                    "br_if '{label} {} if {}",
                    self.expr(value, 1),
                    self.expr(cond, 1)
                ),
                0,
            ),
            Expr::BrOn { on, label, value } => {
                let types = match on {
                    BrOn::Cast(f, t) | BrOn::CastFail(f, t) => {
                        format!("[{}, {}]", f.name(), t.name())
                    }
                    _ => String::new(),
                };
                (
                    format!("{}{types} '{label} {}", on.word(), self.expr(value, 1)),
                    0,
                )
            }
            Expr::If {
                label,
                params,
                cond,
                results: rs,
                ty,
                then,
                els,
            } => {
                let l = label.as_ref().map_or(String::new(), |l| format!("'{l} "));
                let ps = self.block_params(params);
                // `: ()` keeps `as T` from reading as a cast of the condition.
                let rs = match rs {
                    None => String::new(),
                    Some(rs) if rs.is_empty() => " : ()".to_string(),
                    Some(rs) => results(rs),
                };
                let mut s = format!(
                    "if {l}{}{}{rs}{} {}",
                    ps.trim_start(),
                    if ps.is_empty() {
                        self.expr(cond, 0)
                    } else {
                        format!(" {}", self.expr(cond, 0))
                    },
                    type_suffix(ty),
                    self.block_text(then)
                );
                if let Some(els) = els {
                    if els.stmts.is_empty() && matches!(els.tail.as_deref(), Some(Expr::If { .. }))
                    {
                        s += &format!(" else {}", self.expr(els.tail.as_ref().unwrap(), 0));
                    } else {
                        s += &format!(" else {}", self.block_text(els));
                    }
                }
                (s, 0)
            }
            Expr::Block {
                label,
                params,
                results: rs,
                ty,
                body,
                ..
            }
            | Expr::Loop {
                label,
                params,
                results: rs,
                ty,
                body,
            } => {
                let (kw, catches) = match e {
                    Expr::Loop { .. } => ("loop", String::new()),
                    Expr::Block {
                        catches: Some(cs), ..
                    } => (
                        "try_table",
                        cs.iter()
                            .map(|c| match &c.tag {
                                Some(t) => format!(" {} {t} '{}", c.word(), c.label),
                                None => format!(" {} '{}", c.word(), c.label),
                            })
                            .collect(),
                    ),
                    _ => ("block", String::new()),
                };
                let ps = self.block_params(params);
                (
                    format!(
                        "{kw} '{label}{ps}{}{}{catches} {}",
                        results(rs),
                        type_suffix(ty),
                        self.block_text(body)
                    ),
                    0,
                )
            }
        };
        if prec < min {
            format!("({text})")
        } else {
            text
        }
    }

    /// ` (int a = x, int b = y)`, or nothing.
    fn block_params(&mut self, params: &[BlockParam]) -> String {
        if params.is_empty() {
            return String::new();
        }
        let ps: Vec<String> = params
            .iter()
            .map(|p| format!("{} {} = {}", p.ty.name(), p.name, self.expr(&p.init, 0)))
            .collect();
        format!(" ({})", ps.join(", "))
    }

    fn args(&mut self, args: &[Expr]) -> String {
        args.iter()
            .map(|a| self.expr(a, 0))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn lit(v: &LitVal, t: Option<Ty>) -> String {
    match v {
        LitVal::Int(n) if t == Some(Ty::Bool) => {
            (if *n == 0 { "false" } else { "true" }).to_string()
        }
        LitVal::Int(n) => {
            let suffix = match t {
                Some(Ty::UInt) => "u",
                Some(Ty::Long) => "L",
                Some(Ty::ULong) => "uL",
                Some(Ty::Float) => "f",
                Some(Ty::Double) => "d",
                _ => "",
            };
            format!("{n}{suffix}")
        }
        LitVal::Float(s) => match t {
            Some(Ty::Float) => format!("{s}f"),
            Some(Ty::Double) => format!("{s}d"),
            _ => s.clone(),
        },
        LitVal::Special { neg, kind } => {
            let ty = if t == Some(Ty::Float) {
                "float"
            } else {
                "double"
            };
            let sign = if *neg { "-" } else { "" };
            match kind {
                Special::Inf => format!("{sign}{ty}.inf"),
                Special::Nan(None) => format!("{sign}{ty}.nan"),
                Special::Nan(Some(p)) => format!("{sign}{ty}.nan:0x{p:x}"),
            }
        }
    }
}

/// True when a while inside `b` breaks or continues to `label`, so the label
/// must be written out.
fn nested_jump(b: &Block, label: &str) -> bool {
    fn in_block(b: &Block, label: &str, deep: bool) -> bool {
        b.stmts.iter().any(|s| in_stmt(s, label, deep))
            || b.tail.as_ref().is_some_and(|t| in_expr(t, label, deep))
    }
    fn in_stmt(s: &Stmt, label: &str, deep: bool) -> bool {
        match s {
            Stmt::Break(Some(l)) | Stmt::Continue(Some(l)) => deep && l == label,
            Stmt::While { cond, body, .. } => {
                in_expr(cond, label, deep) || in_block(body, label, true)
            }
            Stmt::Expr(e)
            | Stmt::Assign(_, e)
            | Stmt::Local(Local { init: Some(e), .. })
            | Stmt::Let(_, e)
            | Stmt::BrIf(_, e)
            | Stmt::BrTable(_, _, None, e) => in_expr(e, label, deep),
            Stmt::Return(Some(e)) | Stmt::Br(_, Some(e)) => in_expr(e, label, deep),
            Stmt::BrTable(_, _, Some(v), e) => in_expr(v, label, deep) || in_expr(e, label, deep),
            _ => false,
        }
    }
    fn in_expr(e: &Expr, label: &str, deep: bool) -> bool {
        match e {
            Expr::Lit(..) | Expr::Var(_) => false,
            Expr::Unary(_, x) | Expr::Cast(x, _) | Expr::Tee(_, x) => in_expr(x, label, deep),
            Expr::Binary(_, a, b) => in_expr(a, label, deep) || in_expr(b, label, deep),
            Expr::Call(_, a) | Expr::Op { args: a, .. } | Expr::Tuple(a) => {
                a.iter().any(|x| in_expr(x, label, deep))
            }
            Expr::BrIf { value, cond, .. } => {
                in_expr(value, label, deep) || in_expr(cond, label, deep)
            }
            Expr::BrOn {
                label: l, value, ..
            } => l == label || in_expr(value, label, deep),
            Expr::If {
                params,
                cond,
                then,
                els,
                ..
            } => {
                params.iter().any(|p| in_expr(&p.init, label, deep))
                    || in_expr(cond, label, deep)
                    || in_block(then, label, deep)
                    || els.as_ref().is_some_and(|b| in_block(b, label, deep))
            }
            Expr::Block { params, body, .. } | Expr::Loop { params, body, .. } => {
                params.iter().any(|p| in_expr(&p.init, label, deep)) || in_block(body, label, deep)
            }
        }
    }
    in_block(b, label, false)
}
