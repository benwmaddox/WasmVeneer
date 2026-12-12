//! Structured facts shared by the compact CLI and machine-readable reports.
//! The library's original report functions continue to return the detailed text.
use crate::{Extras, Goal, sizes};
use serde::Serialize;
use serde_json::{Value, json};
use std::cmp::Reverse;
use std::fmt::Write;

const SUGGESTIONS: usize = 3;

#[derive(Default)]
pub(crate) struct Facts {
    pub findings: Vec<Finding>,
    pub loops: Vec<LoopRow>,
    pub proofs: Vec<String>,
    pub never_fail: Vec<String>,
    pub proof_text: String,
    pub counts: std::collections::HashMap<String, u64>,
    pub partial: bool,
    pub comparisons: Vec<Value>,
    pub wasm_opt: Vec<String>,
}

#[derive(Serialize)]
pub(crate) struct LoopRow {
    pub function: String,
    pub number: usize,
    pub expressions: usize,
    pub passes: Option<u64>,
    pub estimated: Option<u128>,
    pub cold: bool,
}

#[derive(Serialize)]
pub(crate) struct Finding {
    kind: &'static str,
    action: String,
    evidence: &'static str,
    function: Option<String>,
    loop_number: Option<usize>,
    raw_delta: Option<i64>,
    gzip_delta: Option<i64>,
    warning: Option<String>,
    metrics: serde_json::Map<String, Value>,
}

impl Finding {
    pub fn new(kind: &'static str, action: impl Into<String>, evidence: &'static str) -> Self {
        Self {
            kind,
            action: action.into(),
            evidence,
            function: None,
            loop_number: None,
            raw_delta: None,
            gzip_delta: None,
            warning: None,
            metrics: Default::default(),
        }
    }
    pub fn at(mut self, function: &str, number: usize) -> Self {
        self.function = Some(function.into());
        self.loop_number = Some(number);
        self
    }
    pub fn delta(mut self, raw: i64, gzip: i64) -> Self {
        self.raw_delta = Some(raw);
        self.gzip_delta = Some(gzip);
        self
    }
    pub fn warn(mut self, warning: impl Into<String>) -> Self {
        self.warning = Some(warning.into());
        self
    }
    pub fn metric(mut self, key: &'static str, value: impl Into<Value>) -> Self {
        self.metrics.insert(key.into(), value.into());
        self
    }
}

/// CLI presentation options. The default is a short, ranked text report.
#[derive(Default)]
pub struct Options {
    pub verbose: bool,
    pub proofs: bool,
    pub json: bool,
    pub compare_goals: bool,
}

/// Render one analysis, keeping the optional experimental binary separate
/// from both the production binary and the output stream.
pub fn generate(
    input: (&[u8], bool),
    earlier: Option<(&[u8], bool)>,
    goal: Goal,
    extras: &Extras,
    options: &Options,
) -> Result<(String, Option<Vec<u8>>), String> {
    let mut facts = Facts::default();
    let mut trial = None;
    let (mut full, wasm) = crate::analyze(input, goal, extras, &mut trial, &mut facts)?;
    let size = sizes::measure(&wasm)?;
    let comparison_start = full.len();
    if let Some(old) = earlier {
        crate::against(&mut full, &wasm, old, goal, &mut facts.comparisons)?;
    } else if options.compare_goals {
        let src = std::str::from_utf8(input.0).map_err(|e| e.to_string())?;
        full.push_str(&crate::goal_comparison(
            src,
            goal,
            wasm,
            &mut facts.comparisons,
        )?);
    }
    facts.loops.sort_by_key(|l| std::cmp::Reverse(l.estimated));
    facts.findings.sort_by_cached_key(|f| f.priority(goal));
    if !options.verbose {
        let mut remaining = SUGGESTIONS;
        let mut global_shown = false;
        let mut loop_actions = std::collections::HashSet::new();
        facts.findings.retain(|f| {
            if f.evidence == "applied" {
                return true;
            }
            if remaining == 0 || !f.actionable(goal) {
                return false;
            }
            // Keep the strongest example of each change in a loop. Similar
            // field addresses can otherwise fill the entire short report.
            if let Some(number) = f.loop_number
                && !loop_actions.insert((f.function.clone(), number, f.kind))
            {
                return false;
            }
            if f.kind == "global" {
                if global_shown {
                    return false;
                }
                global_shown = true;
            }
            remaining -= 1;
            true
        });
    }
    let text = if options.json {
        let mut doc = json!({
            "schema_version": 1,
            "goal": goal.name(),
            "source": input.1,
            "size": size,
            "loops": facts.loops,
            "findings": facts.findings,
            "counts": facts.counts,
            "partial_profile": facts.partial,
            "comparisons": facts.comparisons,
            "trial_available": trial.is_some(),
        });
        if options.proofs || options.verbose {
            doc["proofs"] = json!(facts.proofs);
            doc["proven_conditions"] = json!(facts.never_fail);
        }
        if options.verbose {
            doc["verbose"] = Value::String(full);
        }
        serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())? + "\n"
    } else if options.verbose {
        full
    } else {
        let mut text = facts.summary(goal, &size, input.1);
        if options.proofs {
            if facts.proof_text.is_empty() {
                text.push_str("\nNo range proofs recorded.\n");
            } else {
                text.push_str(&facts.proof_text);
            }
        }
        if extras.wasm_opt {
            text.push_str("\nCompared with wasm-opt\n");
            for l in &facts.wasm_opt {
                writeln!(text, "  {l}").unwrap();
            }
        }
        text.push_str(&full[comparison_start..]);
        if !options.proofs {
            text.push_str("\nDetails  --verbose   --proofs\n");
        }
        text
    };
    Ok((text, trial))
}

impl Finding {
    fn tradeoff(&self) -> bool {
        matches!((self.raw_delta,self.gzip_delta), (Some(r),Some(g)) if r.signum()*g.signum()<0)
            || self.kind == "global"
            || (self.kind == "loop_inline" && self.raw_delta.is_some_and(|v| v > 0))
    }

    fn actionable(&self, goal: Goal) -> bool {
        // A global adds a read. Balanced needs a compression benefit as well.
        if goal == Goal::Balanced && self.kind == "global" {
            return self.gzip_delta.is_some_and(|d| d < 0);
        }
        !matches!(self.kind, "inline" | "global")
            || self.raw_delta.is_some_and(|v| v < 0)
            || self.gzip_delta.is_some_and(|v| v < 0)
    }

    // Rank like units together. A measured skip count is stronger evidence
    // than the static size of a branch. A layout byte is not a shipped byte.
    fn priority(&self, goal: Goal) -> (u8, Reverse<u128>, Reverse<u128>) {
        let metric = |key: &str| {
            self.metrics
                .get(key)
                .and_then(Value::as_number)
                .and_then(serde_json::Number::as_u128)
                .unwrap_or(0)
        };
        let saving = |delta: Option<i64>| delta.unwrap_or_default().min(0).unsigned_abs() as u128;
        let raw = saving(self.raw_delta)
            .max(metric("data_bytes_saved"))
            .max(metric("estimated_bytes_saved"));
        let gzip = saving(self.gzip_delta);
        let skipped = metric("estimated_expressions").max(metric("idle_passes"));
        let work = match self.kind {
            "bulk_copy" if metric("passes") == 0 => {
                metric("copy_bytes").max(metric("bytes_per_pass"))
            }
            "bulk_copy" => metric("bytes_per_pass"),
            "normalization" if metric("passes") == 0 => metric("bound"),
            "branch_move" => metric("expressions_per_visit"),
            "invariant" => metric("expressions") * metric("uses"),
            "load_chain" => metric("loads"),
            "repeated_load" => metric("reads").saturating_sub(1),
            "offset" => metric("sites"),
            _ => 1,
        };
        let (tier, impact, tie) = if self.evidence == "applied" {
            (8, raw, gzip)
        } else if skipped > 0 {
            (0, skipped, 0)
        } else if goal == Goal::Speed {
            let passes = metric("passes");
            if passes > 0 {
                (1, passes * work, work)
            } else {
                (2, work, raw)
            }
        } else if goal == Goal::Balanced && self.tradeoff() {
            (5, gzip, raw)
        } else if raw > 0 || gzip > 0 {
            (1, raw, gzip)
        } else if self.loop_number.is_some() {
            let passes = metric("passes");
            (if passes > 0 { 2 } else { 3 }, passes.max(1) * work, work)
        } else {
            (
                4,
                metric("layout_bytes_saved").max(metric("bytes_per_record_saved")),
                0,
            )
        };
        (tier, Reverse(impact), Reverse(tie))
    }

    fn show(&self, out: &mut String, rank: usize) {
        let location = match (&self.function, self.loop_number) {
            (Some(f), Some(n)) => format!("{f} #{n}  "),
            _ => String::new(),
        };
        let label = if self.tradeoff() { "[tradeoff] " } else { "" };
        writeln!(out, "  {rank}. {label}{location}{}", self.action).unwrap();
        let m = &self.metrics;
        if let (Some(skip), Some(total), Some(estimate)) = (
            m.get("skipped"),
            m.get("visits"),
            m.get("estimated_expressions"),
        ) {
            writeln!(
                out,
                "    Measured {skip}/{total} skipped. Estimated up to {estimate} fewer expressions."
            )
            .unwrap();
        }
        if let (Some(raw), Some(gzip)) = (self.raw_delta, self.gzip_delta) {
            writeln!(
                out,
                "    Measured trial  {raw:+} B shipped, {gzip:+} B gzip"
            )
            .unwrap();
        } else if self.evidence == "estimated" {
            for (key, unit) in [
                ("data_bytes_saved", "data"),
                ("layout_bytes_saved", "layout"),
                ("bytes_per_record_saved", "per record"),
                ("estimated_bytes_saved", "shipped"),
            ] {
                if let Some(n) = m.get(key) {
                    writeln!(out, "    Estimated  -{n} B {unit}").unwrap();
                }
            }
        }
        if let Some(w) = &self.warning {
            writeln!(out, "    {w}").unwrap();
        }
    }
}

impl Facts {
    fn summary(&self, goal: Goal, size: &sizes::Measures, source: bool) -> String {
        let mut out = format!(
            "goal: {}{}\n",
            goal.name(),
            if source { "" } else { " (built module)" }
        );
        if goal != Goal::Speed {
            writeln!(
                out,
                "{} B shipped   {} B gzip   {} B code   {} B data",
                size.shipped, size.gzipped, size.code, size.data
            )
            .unwrap();
            if let Some((name, n)) = size.funcs.iter().max_by_key(|f| f.1)
                && size.code > 0
            {
                writeln!(
                    out,
                    "Largest function  {name}  {n} B ({:.0}% of code)",
                    100.0 * *n as f64 / size.code as f64
                )
                .unwrap();
            }
        }
        let total: u128 = self.loops.iter().filter_map(|l| l.estimated).sum();
        let cold = self.loops.iter().filter(|l| l.cold).count();
        if total > 0 {
            out.push_str("\nHot loops by estimated work\n");
            for l in self
                .loops
                .iter()
                .filter(|l| !l.cold && l.estimated.is_some())
                .take(4)
            {
                let share = 100.0 * l.estimated.unwrap() as f64 / total as f64;
                writeln!(
                    out,
                    "  {} #{}  {share:.0}%   {} passes",
                    l.function,
                    l.number,
                    l.passes.unwrap_or_default()
                )
                .unwrap();
            }
        } else if cold < self.loops.len() && self.counts.is_empty() {
            writeln!(
                out,
                "{} loop{}. Use --counts to rank by measured entries.",
                self.loops.len(),
                if self.loops.len() == 1 { "" } else { "s" }
            )
            .unwrap();
        }
        if cold > 0 {
            writeln!(out, "  Cold loops omitted  {cold}").unwrap();
        }
        if self.partial {
            out.push_str("Partial profile. Work estimates use available loop and branch counts.\n");
        }
        if !self.counts.is_empty() && total == 0 {
            writeln!(
                out,
                "{} counters supplied. No measured loop work.",
                self.counts.len()
            )
            .unwrap();
        }
        let mut suggestions = self
            .findings
            .iter()
            .filter(|f| f.evidence != "applied")
            .peekable();
        if suggestions.peek().is_some() {
            out.push_str("\nSuggestions\n");
            for (index, f) in suggestions.enumerate() {
                f.show(&mut out, index + 1);
            }
        } else {
            out.push_str("\nNo ranked opportunities found.\n");
        }
        let mut applied = self.findings.iter().filter(|f| {
            f.evidence == "applied"
                && (f.raw_delta != Some(0) || f.gzip_delta != Some(0))
                && (goal != Goal::Speed || f.kind != "locals")
        });
        if let Some(f) = applied.next() {
            let more = applied.count();
            let action = if f.kind == "range" {
                "Range simplification"
            } else {
                &f.action
            };
            write!(out, "\nApplied  {action}").unwrap();
            if let (Some(r), Some(g)) = (f.raw_delta, f.gzip_delta) {
                write!(out, " ({r:+} B shipped, {g:+} B gzip)").unwrap();
            }
            if let Some(n) = f.metrics.get("body_bytes_saved") {
                write!(out, " (-{n} B in function bodies)").unwrap();
            }
            if more > 0 {
                write!(out, " +{more} more").unwrap();
            }
            out.push('\n');
        }

        out
    }
}
