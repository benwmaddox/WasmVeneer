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

fn quote(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\t' => o.push_str("\\t"),
            c => o.push(c),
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

fn result(r: Option<Ty>) -> String {
    r.map_or(String::new(), |t| format!(" : {}", t.name()))
}

impl Printer {
    fn line(&mut self, s: &str) {
        for _ in 0..self.indent {
            self.out.push_str("  ");
        }
        self.out.push_str(s);
        self.out.push('\n');
    }

    fn item(&mut self, item: &Item) {
        match item {
            Item::Memory(m) => {
                let max = m.max.map_or(String::new(), |x| format!(", {x}"));
                let shared = if m.shared { " shared" } else { "" };
                self.line(&format!(
                    "{}memory {}{max}{shared};",
                    export_prefix(&m.export, "memory"),
                    m.min
                ));
            }
            Item::Global(g) => {
                let mt = if g.mutable { "mut " } else { "" };
                let init = self.expr(&g.init, 0);
                self.line(&format!(
                    "{}global {mt}{} {} = {init};",
                    export_prefix(&g.export, &g.name),
                    g.ty.name(),
                    g.name
                ));
            }
            Item::Import(i) => {
                self.line(&format!(
                    "import {} {} fn {}({}){};",
                    quote(&i.module),
                    quote(&i.field),
                    i.name,
                    params(&i.params),
                    result(i.result)
                ));
            }
            Item::Func(f) => {
                self.line(&format!(
                    "{}fn {}({}){} {{",
                    export_prefix(&f.export, &f.name),
                    f.name,
                    params(&f.params),
                    result(f.result)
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
        }
    }

    fn block_body(&mut self, b: &Block) {
        for s in &b.stmts {
            self.stmt(s);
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

    fn stmt(&mut self, s: &Stmt) {
        let text = match s {
            Stmt::Expr(e) => {
                let t = self.expr(e, 0);
                if e.is_blocklike() { t } else { format!("{t};") }
            }
            Stmt::Assign(n, e) => format!("{n} = {};", self.expr(e, 0)),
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
            Stmt::BrTable(ls, d, e) => {
                let ls = ls
                    .iter()
                    .map(|l| format!("'{l}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("br_table [{ls}] '{d} {};", self.expr(e, 0))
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
                    let mut parts: Vec<String> = imms
                        .iter()
                        .map(|i| match i {
                            Imm::Num(n) => n.to_string(),
                            Imm::Word(w) => w.clone(),
                        })
                        .collect();
                    parts.extend(keys.iter().map(|(k, v)| format!("{k}={v}")));
                    format!("[{}]", parts.join(", "))
                };
                (format!("{name}{m}({})", self.args(args)), 12)
            }
            Expr::If { cond, then, els } => {
                let mut s = format!("if {} {}", self.expr(cond, 0), self.block_text(then));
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
            Expr::Block { label, ty, body } | Expr::Loop { label, ty, body } => {
                let kw = if matches!(e, Expr::Loop { .. }) {
                    "loop"
                } else {
                    "block"
                };
                let t = ty.map_or(String::new(), |t| format!(" : {}", t.name()));
                (format!("{kw} '{label}{t} {}", self.block_text(body)), 0)
            }
        };
        if prec < min {
            format!("({text})")
        } else {
            text
        }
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
            Stmt::Expr(e) | Stmt::Assign(_, e) | Stmt::BrIf(_, e) | Stmt::BrTable(_, _, e) => {
                in_expr(e, label, deep)
            }
            Stmt::Return(Some(e)) | Stmt::Br(_, Some(e)) => in_expr(e, label, deep),
            _ => false,
        }
    }
    fn in_expr(e: &Expr, label: &str, deep: bool) -> bool {
        match e {
            Expr::Lit(..) | Expr::Var(_) => false,
            Expr::Unary(_, x) | Expr::Cast(x, _) | Expr::Tee(_, x) => in_expr(x, label, deep),
            Expr::Binary(_, a, b) => in_expr(a, label, deep) || in_expr(b, label, deep),
            Expr::Call(_, a) | Expr::Op { args: a, .. } => {
                a.iter().any(|x| in_expr(x, label, deep))
            }
            Expr::If { cond, then, els } => {
                in_expr(cond, label, deep)
                    || in_block(then, label, deep)
                    || els.as_ref().is_some_and(|b| in_block(b, label, deep))
            }
            Expr::Block { body, .. } | Expr::Loop { body, .. } => in_block(body, label, deep),
        }
    }
    in_block(b, label, false)
}
