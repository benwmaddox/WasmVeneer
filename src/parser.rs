//! Recursive-descent parser: tokens to syntax tree.

use crate::ast::*;
use crate::lexer::{Tok, Token, lex};

pub fn parse(src: &str) -> Result<Module, String> {
    let toks = lex(src)?;
    let mut p = Parser { toks, pos: 0 };
    p.module()
}

struct Parser {
    toks: Vec<Token>,
    pos: usize,
}

const STMT_KEYWORDS: &[&str] = &[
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
        match self.peek().clone() {
            Tok::Str(s) => {
                self.next();
                Ok(s)
            }
            t => self.err(format!("expected a string, found {}", describe(&t))),
        }
    }

    fn peek_ty(&self) -> Option<Ty> {
        match self.peek() {
            Tok::Ident(s) => Ty::from_name(s),
            _ => None,
        }
    }

    fn ty(&mut self) -> R<Ty> {
        match self.peek_ty() {
            Some(t) => {
                self.next();
                Ok(t)
            }
            None => self.err(format!("expected a type, found {}", describe(self.peek()))),
        }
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
            items.push(self.item()?);
        }
        Ok(Module { items })
    }

    fn item(&mut self) -> R<Item> {
        let mut export: Option<Option<String>> = None;
        if self.eat_kw("export") {
            export = Some(if let Tok::Str(_) = self.peek() {
                Some(self.string()?)
            } else {
                None
            });
        }
        if self.eat_kw("memory") {
            let min = self.uint()?;
            let max = if self.eat_punct(",") {
                Some(self.uint()?)
            } else {
                None
            };
            let shared = matches!(self.peek(), Tok::Ident(w) if w == "shared");
            if shared {
                self.next();
                if max.is_none() {
                    return self.err("a shared memory needs a maximum: memory 1, 4 shared;");
                }
            }
            self.expect_punct(";")?;
            let export = export.map(|e| e.unwrap_or_else(|| "memory".to_string()));
            return Ok(Item::Memory(Memory {
                export,
                min,
                max,
                shared,
            }));
        }
        if self.eat_kw("global") {
            let mutable = self.eat_kw("mut");
            let ty = self.ty()?;
            let name = self.ident()?;
            self.expect_punct("=")?;
            let init = self.expr()?;
            self.expect_punct(";")?;
            let export = export.map(|e| e.unwrap_or_else(|| name.clone()));
            return Ok(Item::Global(Global {
                export,
                mutable,
                ty,
                name,
                init,
            }));
        }
        if self.is_kw("import") {
            if export.is_some() {
                return self.err("an import cannot be exported");
            }
            self.next();
            let module = self.string()?;
            let field = self.string()?;
            self.expect_kw("fn")?;
            let name = self.ident()?;
            let params = self.params()?;
            let result = if self.eat_punct(":") {
                Some(self.ty()?)
            } else {
                None
            };
            self.expect_punct(";")?;
            return Ok(Item::Import(Import {
                module,
                field,
                name,
                params,
                result,
            }));
        }
        if self.eat_kw("fn") {
            let name = self.ident()?;
            let params = self.params()?;
            let result = if self.eat_punct(":") {
                Some(self.ty()?)
            } else {
                None
            };
            self.expect_punct("{")?;
            let mut locals = Vec::new();
            while let Some(ty) = self.peek_ty() {
                self.next();
                let name = self.ident()?;
                let init = if self.eat_punct("=") {
                    Some(self.expr()?)
                } else {
                    None
                };
                self.expect_punct(";")?;
                locals.push(Local { ty, name, init });
            }
            let body = self.block_rest()?;
            let export = export.map(|e| e.unwrap_or_else(|| name.clone()));
            return Ok(Item::Func(Func {
                export,
                name,
                params,
                result,
                locals,
                body,
            }));
        }
        self.err(format!(
            "expected fn, import, memory or global, found {}",
            describe(self.peek())
        ))
    }

    fn params(&mut self) -> R<Vec<Param>> {
        self.expect_punct("(")?;
        let mut out = Vec::new();
        if !self.eat_punct(")") {
            loop {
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

    // ---- blocks and statements ----

    fn block(&mut self) -> R<Block> {
        self.expect_punct("{")?;
        self.block_rest()
    }

    /// Parses statements up to and including the closing `}`.
    fn block_rest(&mut self) -> R<Block> {
        let mut stmts = Vec::new();
        loop {
            if self.eat_punct("}") {
                return Ok(Block { stmts, tail: None });
            }
            if self.peek_ty().is_some() {
                return self.err("locals must be declared at the top of the function");
            }
            if let Tok::Ident(k) = self.peek()
                && STMT_KEYWORDS.contains(&k.as_str())
            {
                stmts.push(self.keyword_stmt()?);
                continue;
            }
            if matches!(self.peek(), Tok::Ident(_)) && matches!(self.peek_at(1), Tok::Punct("=")) {
                let name = self.ident()?;
                self.next();
                let e = self.expr()?;
                self.expect_punct(";")?;
                stmts.push(Stmt::Assign(name, e));
                continue;
            }
            let blocklike = self.is_kw("if") || self.is_kw("block") || self.is_kw("loop");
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
                let l = self.label()?;
                Stmt::BrIf(l, self.expr()?)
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
                Stmt::BrTable(ls, d, self.expr()?)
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
        self.primary()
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
        if self.eat_punct("(") {
            let e = self.expr()?;
            self.expect_punct(")")?;
            return Ok(e);
        }
        if self.eat_kw("if") {
            return self.if_rest();
        }
        if self.is_kw("block") || self.is_kw("loop") {
            let is_loop = self.is_kw("loop");
            self.next();
            let label = self.label()?;
            let ty = if self.eat_punct(":") {
                Some(self.ty()?)
            } else {
                None
            };
            let body = self.block()?;
            return Ok(if is_loop {
                Expr::Loop { label, ty, body }
            } else {
                Expr::Block { label, ty, body }
            });
        }
        match self.peek().clone() {
            Tok::Ident(name) if name.contains('.') || name == "select" => {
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

    fn if_rest(&mut self) -> R<Expr> {
        let cond = self.expr()?;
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
            cond: Box::new(cond),
            then,
            els,
        })
    }

    /// The inside of `[...]` after an instruction name: positional immediates
    /// (numbers or words) and named ones such as `offset=16`.
    fn immediates(&mut self) -> R<(Vec<Imm>, Vec<(String, u64)>)> {
        let mut imms = Vec::new();
        let mut keys: Vec<(String, u64)> = Vec::new();
        if self.eat_punct("]") {
            return Ok((imms, keys));
        }
        loop {
            let neg = self.eat_punct("-");
            match self.peek().clone() {
                Tok::Ident(key) if matches!(self.peek_at(1), Tok::Punct("=")) && !neg => {
                    self.next();
                    self.next();
                    let v = self.uint()?;
                    if !matches!(
                        key.as_str(),
                        "offset" | "align" | "mem" | "dst_mem" | "src_mem"
                    ) {
                        return self.err(format!(
                            "unknown option '{key}=' (use offset, align, mem, dst_mem or src_mem)"
                        ));
                    }
                    if keys.iter().any(|(k, _)| *k == key) {
                        return self.err(format!("{key}= given twice"));
                    }
                    keys.push((key, v));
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

pub fn is_keyword(s: &str) -> bool {
    Ty::from_name(s).is_some()
        || STMT_KEYWORDS.contains(&s)
        || matches!(
            s,
            "fn" | "import"
                | "export"
                | "memory"
                | "global"
                | "mut"
                | "if"
                | "else"
                | "block"
                | "loop"
                | "as"
                | "select"
                | "true"
                | "false"
        )
}

fn describe(t: &Tok) -> String {
    match t {
        Tok::Ident(s) => format!("'{s}'"),
        Tok::Num { text, .. } => format!("number {text}"),
        Tok::Str(s) => format!("string \"{s}\""),
        Tok::Label(s) => format!("label '{s}"),
        Tok::Punct(p) => format!("'{p}'"),
        Tok::Eof => "end of file".to_string(),
    }
}
