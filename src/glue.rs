//! `wasmveneer glue file.vn`: a TypeScript file that loads the module and gives each export a typed wrapper.
//!
//! Wasm itself only knows numbers, so a host calling a module by hand passes `(4096, 5)` for a text and `3` for a
//! weekday, and nothing stops a mistake. The source knows more: which params are text, which are a `Weekday` and
//! what its names are, which numbers have a range. The glue carries that over to the host's side, written out
//! plainly so it can be read and checked:
//!
//! - a type with named values (an `Enum`) becomes a const object and a union type: `Weekday.Thu`;
//! - a `text` param takes a string: the wrapper writes its UTF-8 bytes into a layout region the caller names
//!   (`--text-at INPUT`), and throws when they do not fit, so where the bytes go is never a guess;
//! - a text an import is given arrives as a string, read from memory;
//! - `long` is a `bigint`, `bool` a `boolean`, `uint` an unsigned number;
//! - each wrapper's doc comment says what the source says about its params: a type's check, a number's range.

use crate::ast::*;
use crate::parser::TEXT;
use std::collections::HashMap;
use std::fmt::Write;

/// A param as the host sees it: a text is one param, not its address and length.
struct HostParam {
    name: String,
    ty: Ty,
}

fn host_params(params: &[Param]) -> Vec<HostParam> {
    params
        .iter()
        .filter(|p| {
            !(p.name.ends_with("__len")
                && params
                    .iter()
                    .any(|t| t.ty == Ty::User(TEXT) && format!("{}__len", t.name) == p.name))
        })
        .map(|p| HostParam {
            name: p.name.clone(),
            ty: p.ty,
        })
        .collect()
}

/// What the glue knows of the source's types: each user type's stored type, its check as text, and its named
/// values (the consts of its own type), in the order they were declared.
struct Types {
    stored: HashMap<String, Ty>,
    check: HashMap<String, String>,
    names: HashMap<String, Vec<(String, i128)>>,
    /// The types whose names cover every value the check allows: on the host's side, a union of them.
    closed: std::collections::HashSet<String>,
}

impl Types {
    /// The TypeScript type a value of `ty` is on the host's side.
    fn ts(&self, ty: Ty) -> String {
        match ty {
            Ty::Bool => "boolean".into(),
            Ty::Int | Ty::UInt | Ty::Float | Ty::Double => "number".into(),
            Ty::Long | Ty::ULong => "bigint".into(),
            Ty::User(t) if t == TEXT => "string".into(),
            Ty::User(t) if self.names.contains_key(t) || self.stored.contains_key(t) => {
                t.to_string()
            }
            Ty::User(t) => match self.stored.get(t) {
                Some(s) => self.ts(*s),
                None => "number".into(), // `int(0 to 6)`
            },
            Ty::V128 | Ty::Ref(_) => "unknown".into(),
        }
    }

    /// The wasm value type under `ty`, for conversions.
    fn base(&self, ty: Ty) -> Ty {
        match ty {
            Ty::User(t) => match self.stored.get(t) {
                Some(s) => self.base(*s),
                None => Ty::Int,
            },
            t => t,
        }
    }

    /// What the source says a value of `ty` may be, for a doc comment.
    fn says(&self, ty: Ty) -> Option<String> {
        let Ty::User(t) = ty else { return None };
        if t == TEXT {
            return None;
        }
        if t.starts_with("int(") || t.starts_with("long(") {
            return Some(
                t.trim_start_matches("int")
                    .trim_start_matches("long")
                    .trim_matches(['(', ')'])
                    .into(),
            );
        }
        Some(match self.check.get(t) {
            Some(c) => format!("a {t} ({c})"),
            None => format!("a {t}"),
        })
    }
}

/// The glue for `src`. `text_at` names the layout region text params are written into; it is needed only when an
/// export takes a text.
pub fn glue(src: &str, source_name: &str, text_at: Option<&str>) -> Result<String, String> {
    let m = crate::parser::parse(src)?;
    // the consts' values, as a build works them out (the type's named values among them)
    let mut lowered = m.clone();
    crate::usertypes::lower(&mut lowered)?;
    let kept = crate::comptime::resolve_keeping(&mut lowered)?;
    let value = |n: &str| kept.iter().find(|k| k.0 == n).map(|k| k.2);

    let mut types = Types {
        stored: HashMap::new(),
        check: HashMap::new(),
        names: HashMap::new(),
        closed: Default::default(),
    };
    let mut ranges: HashMap<String, (i128, i128)> = HashMap::new();
    let mut order = vec![];
    for item in &m.items {
        if let Item::UserType(u) = item {
            types.stored.insert(u.name.clone(), u.stored);
            order.push(u.name.clone());
            for member in &u.members {
                match member {
                    Member::Check(f) => {
                        if let (Some(r), true) = crate::usertypes::check_range(f) {
                            ranges.insert(u.name.clone(), r);
                        }
                        if let Some(t) = &f.body.tail
                            && f.body.stmts.is_empty()
                        {
                            types
                                .check
                                .insert(u.name.clone(), crate::print::expr_text(t));
                        }
                    }
                    Member::Const(c) if matches!(c.ty, Ty::User(n) if n == u.name) => {
                        // (named `Weekday.Mon` by the parser)
                        if let Some(v) = value(&c.name) {
                            let short = c.name.rsplit('.').next().unwrap_or(&c.name).to_string();
                            types
                                .names
                                .entry(u.name.clone())
                                .or_default()
                                .push((short, v));
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    // names that are different and as many as the range holds cover it (as a `match` with no else needs)
    for (t, names) in &types.names {
        let mut values: Vec<i128> = names.iter().map(|n| n.1).collect();
        values.sort();
        values.dedup();
        if let Some(&(lo, hi)) = ranges.get(t)
            && values.len() == names.len()
            && values.first() == Some(&lo)
            && values.last() == Some(&hi)
            && values.len() as i128 == hi - lo + 1
        {
            types.closed.insert(t.clone());
        }
    }

    // the exports: functions exported where they are declared, or apart with `export "name" fn f;`
    let funcs: HashMap<&str, &Func> = m
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Func(f) => Some((f.name.as_str(), f)),
            _ => None,
        })
        .collect();
    let mut exports: Vec<(String, &Func)> = vec![];
    for item in &m.items {
        match item {
            Item::Func(f) => {
                if let Some(e) = &f.export {
                    exports.push((e.clone(), f));
                }
            }
            Item::Export(e) if e.kind == ExportKind::Func => {
                if let Some(f) = funcs.get(e.target.as_str()) {
                    exports.push((e.name.clone(), f));
                }
            }
            _ => {}
        }
    }
    let imports: Vec<&Import> = m
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Import(i) => Some(i),
            _ => None,
        })
        .collect();
    let memory = m.items.iter().find_map(|i| match i {
        Item::Memory(mem) => mem.export.clone(),
        _ => None,
    });
    let any_text = |ps: &[Param]| ps.iter().any(|p| p.ty == Ty::User(TEXT));
    let text_exports: Vec<&str> = exports
        .iter()
        .filter(|(_, f)| any_text(&f.params))
        .map(|(n, _)| n.as_str())
        .collect();
    let text_imports = imports.iter().any(|i| any_text(&i.params));
    if (!text_exports.is_empty() || text_imports) && memory.is_none() {
        return Err("a text is passed through memory, so the module must export its memory: `export memory 1;`".into());
    }
    let region = match (text_exports.first(), text_at) {
        (Some(f), None) => {
            return Err(format!(
                "{f} takes a text, which the glue writes into memory: name a layout region for it with \
                 --text-at NAME (and give it one in the source, as `layout {{ INPUT at 4096: 256; }}`)"
            ));
        }
        (_, Some(r)) => match (value(r), value(&format!("{r}.end"))) {
            (Some(at), Some(end)) => Some((r, at, end)),
            _ => {
                return Err(format!(
                    "--text-at {r}: the source has no layout region {r}"
                ));
            }
        },
        (None, None) => None,
    };

    let mut out = String::new();
    let w = &mut out;
    let _ = writeln!(
        w,
        "// Generated by `wasmveneer glue {source_name}`: typed wrappers for the module's exports."
    );
    let _ = writeln!(
        w,
        "// Written again when the source changes; edit the source, not this file."
    );
    let _ = writeln!(w);
    for t in &order {
        let stored = types.stored[t].name();
        let check = types
            .check
            .get(t)
            .map(|c| format!(" Its check: {c}."))
            .unwrap_or_default();
        let _ = writeln!(w, "/** {t}: stored as {stored} in wasm.{check} */");
        if let Some(names) = types.names.get(t) {
            let _ = writeln!(w, "export const {t} = {{");
            for (n, v) in names {
                let _ = writeln!(w, "  {n}: {v},");
            }
            let _ = writeln!(w, "}} as const;");
        }
        if types.closed.contains(t) {
            // (every value has a name, so the type is exactly those)
            let _ = writeln!(w, "export type {t} = (typeof {t})[keyof typeof {t}];");
        } else {
            let _ = writeln!(w, "export type {t} = {};", types.ts(types.stored[t]));
        }
        let _ = writeln!(w);
    }

    // the host's side of each import
    let mut by_module: Vec<(&str, Vec<&Import>)> = vec![];
    for i in &imports {
        match by_module.iter_mut().find(|(m, _)| *m == i.module) {
            Some((_, v)) => v.push(i),
            None => by_module.push((&i.module, vec![i])),
        }
    }
    let sig = |params: &[HostParam], results: &[Ty]| {
        let ps: Vec<String> = params
            .iter()
            .map(|p| format!("{}: {}", p.name, types.ts(p.ty)))
            .collect();
        let r = match results {
            [] => "void".to_string(),
            [t] => types.ts(*t),
            ts => format!(
                "[{}]",
                ts.iter()
                    .map(|t| types.ts(*t))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        };
        format!("({}): {r}", ps.join(", "))
    };
    let _ = writeln!(
        w,
        "/** What the module imports: the functions the host gives it. */"
    );
    let _ = writeln!(w, "export interface Imports {{");
    for (module, list) in &by_module {
        let _ = writeln!(w, "  {}: {{", js_key(module));
        for i in list {
            let _ = writeln!(
                w,
                "    {}{};",
                js_key(&i.field),
                sig(&host_params(&i.params), &i.results)
            );
        }
        let _ = writeln!(w, "  }};");
    }
    let _ = writeln!(w, "}}");
    let _ = writeln!(w);

    let _ = writeln!(w, "/** The module's exports, typed. */");
    let _ = writeln!(w, "export interface Exports {{");
    for (name, f) in &exports {
        let params = host_params(&f.params);
        let mut doc: Vec<String> = vec![];
        for p in &params {
            if let Some(s) = types.says(p.ty) {
                // (an export's typed params are checked on entry: see usertypes::guard)
                doc.push(format!(
                    "@param {} {s}; the module traps on any other value",
                    p.name
                ));
            } else if p.ty == Ty::User(TEXT)
                && let Some((r, at, end)) = region
            {
                doc.push(format!("@param {} written as UTF-8 into {r} ({at} to {end}); throws when it does not fit", p.name));
            }
        }
        if let [t] = f.results[..]
            && let Some(s) = types.says(t)
        {
            doc.push(format!("@returns {s}"));
        }
        if !doc.is_empty() {
            let _ = writeln!(w, "  /**");
            for d in doc {
                let _ = writeln!(w, "   * {d}");
            }
            let _ = writeln!(w, "   */");
        }
        let _ = writeln!(w, "  {}{};", js_key(name), sig(&params, &f.results));
    }
    let _ = writeln!(w, "}}");
    let _ = writeln!(w);

    // load(): instantiate, then wrap
    let _ = writeln!(
        w,
        "/** Instantiates the module from its bytes (or a fetch of them) and gives the typed exports. */"
    );
    let imports_param = if imports.is_empty() {
        "imports: Imports = {}"
    } else {
        "imports: Imports"
    };
    let _ = writeln!(
        w,
        "export async function load(source: BufferSource | Response | Promise<Response>, {imports_param}): Promise<Exports> {{"
    );
    if region.is_some() || text_imports {
        let _ = writeln!(w, "  let memory: WebAssembly.Memory | undefined;");
        let _ = writeln!(w, "  const bytes = () => new Uint8Array(memory!.buffer);");
    }
    if text_imports {
        let _ = writeln!(w, "  const decoder = new TextDecoder();");
    }
    // the imports as wasm calls them: a text arrives as address and length
    let _ = writeln!(w, "  const wasmImports: WebAssembly.Imports = {{");
    for (module, list) in &by_module {
        let _ = writeln!(w, "    {}: {{", js_key(module));
        for i in list {
            let params = host_params(&i.params);
            let mut wasm_ps = vec![];
            let mut host_args = vec![];
            for p in &params {
                if p.ty == Ty::User(TEXT) {
                    wasm_ps.push(format!("{}: number", p.name));
                    wasm_ps.push(format!("{}__len: number", p.name));
                    host_args.push(format!(
                        "decoder.decode(bytes().subarray({0}, {0} + {0}__len))",
                        p.name
                    ));
                } else {
                    let base = types.base(p.ty);
                    wasm_ps.push(format!(
                        "{}: {}",
                        p.name,
                        if matches!(base, Ty::Long | Ty::ULong) {
                            "bigint"
                        } else {
                            "number"
                        }
                    ));
                    host_args.push(from_wasm(&p.name, base, p.ty, &types));
                }
            }
            let call = format!(
                "{}({})",
                member(&member("imports", module), &i.field),
                host_args.join(", ")
            );
            let body = match i.results[..] {
                [] => format!("{{ {call}; }}"),
                [t] => to_wasm(&call, types.base(t)),
                _ => call,
            };
            let _ = writeln!(
                w,
                "      {}: ({}) => {body},",
                js_key(&i.field),
                wasm_ps.join(", ")
            );
        }
        let _ = writeln!(w, "    }},");
    }
    let _ = writeln!(w, "  }};");
    let _ = writeln!(w, "  const response = await source;");
    let _ = writeln!(w, "  const {{ instance }} = response instanceof Response");
    let _ = writeln!(
        w,
        "    ? await WebAssembly.instantiateStreaming(response, wasmImports)"
    );
    let _ = writeln!(
        w,
        "    : await WebAssembly.instantiate(response, wasmImports);"
    );
    let _ = writeln!(w, "  const e = instance.exports as any;");
    if let Some(mem) = &memory
        && (region.is_some() || text_imports)
    {
        let _ = writeln!(w, "  memory = {} as WebAssembly.Memory;", member("e", mem));
    }
    if let Some((r, at, end)) = region {
        let _ = writeln!(w, "  const encoder = new TextEncoder();");
        let _ = writeln!(
            w,
            "  // texts are written one after another into {r}, {at} to {end}"
        );
        let _ = writeln!(w, "  let next = {at};");
        let _ = writeln!(w, "  const text = (s: string): [number, number] => {{");
        let _ = writeln!(w, "    const b = encoder.encode(s);");
        let _ = writeln!(
            w,
            "    if (next + b.length > {end}) throw new RangeError(`text does not fit in {r} ({} bytes): ${{JSON.stringify(s)}}`);",
            end - at
        );
        let _ = writeln!(w, "    bytes().set(b, next);");
        let _ = writeln!(w, "    next += b.length;");
        let _ = writeln!(w, "    return [next - b.length, b.length];");
        let _ = writeln!(w, "  }};");
    }
    let _ = writeln!(w, "  return {{");
    for (name, f) in &exports {
        let params = host_params(&f.params);
        let ps: Vec<String> = params
            .iter()
            .map(|p| format!("{}: {}", p.name, types.ts(p.ty)))
            .collect();
        let mut pre = vec![];
        let mut args = vec![];
        for p in &params {
            if p.ty == Ty::User(TEXT) {
                pre.push(format!("const [{0}_at, {0}_len] = text({0});", p.name));
                args.push(format!("{0}_at, {0}_len", p.name));
            } else {
                args.push(to_wasm(&p.name, types.base(p.ty)));
            }
        }
        let call = format!("{}({})", member("e", name), args.join(", "));
        let result = match f.results[..] {
            [] => format!("{call};"),
            [t] => format!("return {};", from_wasm(&call, types.base(t), t, &types)),
            _ => format!("return {call};"),
        };
        let ret = match f.results[..] {
            [] => "void".to_string(),
            [t] => types.ts(t),
            _ => format!(
                "[{}]",
                f.results
                    .iter()
                    .map(|t| types.ts(*t))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        };
        let _ = writeln!(w, "    {}({}): {ret} {{", js_key(name), ps.join(", "));
        if !pre.is_empty() {
            let _ = writeln!(w, "      next = {};", region.map(|r| r.1).unwrap_or(0));
            for p in pre {
                let _ = writeln!(w, "      {p}");
            }
        }
        let _ = writeln!(w, "      {result}");
        let _ = writeln!(w, "    }},");
    }
    let _ = writeln!(w, "  }};");
    let _ = writeln!(w, "}}");
    Ok(out)
}

/// A host value as wasm takes it.
fn to_wasm(v: &str, base: Ty) -> String {
    match base {
        Ty::Bool => format!("({v} ? 1 : 0)"),
        _ => v.to_string(),
    }
}

/// A value wasm gave, as the host's type.
fn from_wasm(v: &str, base: Ty, ty: Ty, types: &Types) -> String {
    let plain = match base {
        Ty::Bool => format!("({v} !== 0)"),
        Ty::UInt => format!("({v} >>> 0)"),
        Ty::ULong => format!("BigInt.asUintN(64, {v})"),
        _ => v.to_string(),
    };
    match ty {
        Ty::User(t) if types.closed.contains(t) => format!("{plain} as {t}"),
        _ => plain,
    }
}

/// A name as an object key: plain when it is an identifier, quoted otherwise.
fn js_key(n: &str) -> String {
    if is_ident(n) {
        n.to_string()
    } else {
        format!("{n:?}")
    }
}

/// A field of an object: `obj.name`, or `obj["a-b"]` when the name is not an identifier.
fn member(obj: &str, n: &str) -> String {
    if is_ident(n) {
        format!("{obj}.{n}")
    } else {
        format!("{obj}[{n:?}]")
    }
}

fn is_ident(n: &str) -> bool {
    let mut c = n.chars();
    c.next()
        .is_some_and(|f| f.is_ascii_alphabetic() || f == '_' || f == '$')
        && n.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}
