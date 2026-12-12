use super::*;

pub(super) struct Review<'a> {
    pub function: &'a str,
    pub profile: &'a Profile,
    pub facts: &'a mut Facts,
    pub ranked: Vec<Candidate<'a>>,
}

pub(super) struct Candidate<'a> {
    pub score: u128,
    pub hint: String,
    pub finding: Finding,
    pub function: &'a str,
    pub block: &'a Block,
    pub j: usize,
    pub in_else: bool,
    pub moved: Vec<usize>,
}

impl Candidate<'_> {
    // This is a benchmark experiment. Changing which paths execute a load,
    // a trapping operation or a cache update requires a semantic review.
    fn build(&self, m: &Module) -> Option<Vec<u8>> {
        let mut trial = m.clone();
        let mut matches = 0;
        for item in &mut trial.items {
            let Item::Func(f) = item else { continue };
            if f.name != self.function {
                continue;
            }
            let mut numbering = Numbering {
                trial: true,
                ..Default::default()
            };
            let mut change = |point: Point, b: &mut Block| {
                if !matches!(point, Point::Block) || b != self.block {
                    return;
                }
                matches += 1;
                let mut moved = Vec::new();
                for &index in self.moved.iter().rev() {
                    moved.push(b.stmts.remove(index));
                }
                let target = match b.stmts.get_mut(self.j - moved.len()) {
                    Some(Stmt::Expr(e)) => e,
                    None => b.tail.as_deref_mut().unwrap(),
                    _ => unreachable!(),
                };
                let Expr::If { then, els, .. } = target else {
                    unreachable!()
                };
                let arm = if self.in_else {
                    els.as_mut().unwrap()
                } else {
                    then
                };
                arm.stmts.splice(0..0, moved.into_iter().rev());
            };
            for local in &mut f.locals {
                if let Some(e) = &mut local.init {
                    count_expr_mut(e, &mut numbering, &mut change);
                }
            }
            count_block_mut(&mut f.body, &mut numbering, &mut change);
        }
        if matches != 1 {
            return None;
        }
        crate::compile::compile_optimized(&trial).ok().map(|v| v.0)
    }
}

impl Review<'_> {
    pub fn finish(mut self, m: &Module, wasm: Option<&[u8]>) -> (String, Option<Vec<u8>>) {
        if self.ranked.is_empty() {
            return (String::new(), None);
        }
        self.ranked.sort_by_key(|c| std::cmp::Reverse(c.score));
        let mut out = String::from(
            "  Branch experiments ranked by skipped entries times static expressions. Nested branches can reduce the estimate. Benchmark to check timing.\n",
        );
        let base = wasm.and_then(|w| crate::sizes::measure(w).ok());
        let mut best = None;
        for (i, mut c) in self.ranked.into_iter().take(5).enumerate() {
            out.push_str(&format!("  #{} {}\n", i + 1, c.hint));
            if let Some(ref base) = base
                && i < 3
            {
                let Some(bytes) = c.build(m) else {
                    out.push_str("    trial unavailable (ambiguous site or compilation failed)\n");
                    self.facts.findings.push(c.finding);
                    continue;
                };
                if let Ok(size) = crate::sizes::measure(&bytes) {
                    let raw = size.shipped as i64 - base.shipped as i64;
                    let gzip = size.gzipped as i64 - base.gzipped as i64;
                    c.finding = c.finding.delta(raw, gzip);
                    out.push_str(&format!(
                        "    isolated trial: {}\n",
                        crate::opt::size_delta(raw, gzip)
                    ));
                    best.get_or_insert(bytes);
                }
            }
            self.facts.findings.push(c.finding);
        }
        out.push_str("  Experimental only. Check skipped traps, memory effects and values carried between passes before adopting a move.\n");
        (out, best)
    }
}
