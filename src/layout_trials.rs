//! Measure a possible source edit, never relocate memory in the user's build.
use crate::{Goal, ast::*, sizes};

struct Region<'a> {
    name: &'a str,
    start: i128,
    size: i128,
    end: i128,
}

// A capacity getter may compute its result from addresses, e.g. memory
// length minus the end of a buffer. Preserve the other published values.
fn fixed_results<'a>(m: &'a Module, ptr: &str) -> impl Iterator<Item = (&'a str, Expr)> {
    getters(m).filter_map(move |(name, value)| {
        if name == ptr {
            return None;
        }
        let mut folded = value.clone();
        crate::opt::fold_expr(&mut folded);
        matches!(folded, Expr::Lit(..)).then_some((name, folded))
    })
}

fn active_data(m: &Module) -> impl Iterator<Item = &Data> {
    m.items.iter().filter_map(|item| match item {
        Item::Data(d) if d.active.is_some() => Some(d),
        _ => None,
    })
}

// The parser emits these three adjacent constants for each layout region.
fn regions(values: &[(String, Ty, i128)]) -> Vec<Region<'_>> {
    values
        .windows(3)
        .filter_map(|triple| {
            let [(name, _, start), (s, _, size), (e, _, end)] = triple else {
                unreachable!()
            };
            (s.strip_suffix(".size") == Some(name) && e.strip_suffix(".end") == Some(name))
                .then_some(Region {
                    name,
                    start: *start,
                    size: *size,
                    end: *end,
                })
        })
        .collect()
}

fn getters(m: &Module) -> impl Iterator<Item = (&str, &Expr)> {
    m.items.iter().filter_map(|item| {
        let Item::Func(f) = item else { return None };
        if !f.params.is_empty()
            || !f.locals.is_empty()
            || !f.body.stmts.is_empty()
            || f.results != [Ty::Int]
        {
            return None;
        }
        let name = f.export.as_deref().or_else(|| {
            m.items.iter().find_map(|item| match item {
                Item::Export(e) if e.kind == ExportKind::Func && e.target == f.name => {
                    Some(e.name.as_str())
                }
                _ => None,
            })
        })?;
        Some((name, f.body.tail.as_deref()?))
    })
}

// Reject layouts needing growth, changed capacities, overlap (including across
// distinct layout blocks), wrapped addresses, or moving initialized bytes.
fn fits(m: &Module, old: &[Region], new: &[Region]) -> bool {
    let Some(mem) = m.items.iter().find_map(|item| match item {
        Item::Memory(mem) => Some(mem),
        _ => None,
    }) else {
        return false;
    };
    let bytes = i128::from(mem.min) << mem.page_size_log2.unwrap_or(16);
    let mut last = 0;
    old.len() == new.len()
        && old.iter().zip(new).all(|(a, b)| {
            if a.name != b.name
                || a.size != b.size
                || b.size < 0
                || b.start < last
                || b.end != b.start + b.size
                || b.end > bytes
            {
                return false;
            }
            last = b.end;
            a.start == b.start
                || active_data(m).all(|d| {
                    let Some((name, offset)) = &d.active else {
                        return true;
                    };
                    if *name != mem.name || d.bytes.is_empty() {
                        return true;
                    }
                    let Expr::Lit(LitVal::Int(at), _) = offset else {
                        return false;
                    };
                    [a, b]
                        .iter()
                        .all(|r| *at >= r.end || *at + d.bytes.len() as i128 <= r.start)
                })
        })
}

/// None leaves the generic numeric-export hint available. Once we recognize a
/// layout pointer, show only measured alternatives, even if none qualify.
pub(crate) fn suggestions(
    src: &str,
    goal: Goal,
    wasm: &[u8],
    facts: &mut crate::Facts,
) -> Option<Vec<String>> {
    if goal == Goal::Speed || !src.contains("layout") {
        return None;
    }
    let source = crate::parser::parse(src).ok()?;
    let mut original = source.clone();
    crate::usertypes::lower_module(&mut original, false).ok()?;
    let constants = crate::comptime::resolve_keeping(&mut original).ok()?;
    let old = regions(&constants);
    let baseline = sizes::measure(wasm).ok()?;
    let trial = |index: usize, at: i128, ptr: &str| {
        let mut m = source.clone();
        let Item::Const(c) = &mut m.items[index] else {
            return None;
        };
        c.value = Expr::Lit(LitVal::Int(at), None);
        // Follow compile_for, keeping layout constants for the extra checks.
        let (members, lowered) = crate::usertypes::lower_module(&mut m, false).ok()?;
        let values = crate::comptime::resolve_keeping(&mut m).ok()?;
        let new = regions(&values);
        if !fits(&m, &old, &new)
            || !active_data(&m).eq(active_data(&original))
            || !fixed_results(&m, ptr).eq(fixed_results(&original, ptr))
        {
            return None;
        }
        crate::usertypes::inline_members(&mut m, &members).ok()?;
        crate::compile::compile(&m).ok()?;
        crate::opt::optimize_with_ranges(&mut m, goal, &lowered.entry);
        let bytes = crate::compile::compile_with(&m, true).ok()?;
        sizes::measure(&bytes).ok()
    };
    let mut result = None;
    // Bound report time even for modules exporting many buffers.
    const MAX_TRIALS: usize = 8;
    let mut trials = 0;
    for (ptr, expr) in getters(&source) {
        let Expr::Var(name) = expr else { continue };
        let Some(region) = old.iter().find(|r| r.name == name) else {
            continue;
        };
        let hints = result.get_or_insert_with(Vec::new);
        // Leave symbolic and aligned starts alone. Downstream starts (including
        // alignment) will be recomputed by the compiler from the edited layout.
        let Some(index) = source.items.iter().position(|i| {
            matches!(i, Item::Const(c)
            if c.name == *name && matches!(c.value, Expr::Lit(LitVal::Int(_), _)))
        }) else {
            continue;
        };
        let mut tried = vec![];
        for (cap, value) in getters(&source) {
            let at = match value {
                Expr::Var(v) => old
                    .iter()
                    .find(|r| Some(r.name) == v.strip_suffix(".size"))
                    .map(|r| r.size),
                Expr::Lit(LitVal::Int(v), _) if old.iter().any(|r| r.size == *v) => Some(*v),
                _ => None,
            };
            let Some(at) = at else { continue };
            if at == region.start || tried.contains(&at) {
                continue;
            }
            if trials == MAX_TRIALS {
                return result;
            }
            tried.push(at);
            trials += 1;
            if let Some(after) = trial(index, at, ptr)
                && after.shipped < baseline.shipped
            {
                facts.findings.push(
                    crate::Finding::new(
                        "layout",
                        format!("Move {name} to {at} ({ptr} = {cap})"),
                        "measured",
                    )
                    .delta(
                        after.shipped as i64 - baseline.shipped as i64,
                        after.gzipped as i64 - baseline.gzipped as i64,
                    )
                    .metric("region", name.as_str())
                    .metric("address", at as u64)
                    .metric("pointer", ptr)
                    .metric("capacity", cap)
                    .warn("Check host pointers and absolute offsets."),
                );
                hints.push(format!(
                    "suggestion: layout trial `{name} at {at}` makes {ptr} match {cap} with unchanged capacities. \
                     {} -> {} shipped bytes (-{}), {} -> {} gzipped ({:+}). \
                     Review host pointers and hard-coded offsets for this and following regions before moving them.",
                    baseline.shipped, after.shipped, baseline.shipped - after.shipped,
                    baseline.gzipped, after.gzipped, after.gzipped as i64 - baseline.gzipped as i64,
                ));
            }
        }
    }
    result
}
