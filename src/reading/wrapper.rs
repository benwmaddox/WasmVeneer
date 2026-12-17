//! Read a narrow subset of JS glue without loading it. Match arguments at
//! the actual Wasm call, since JS and Wasm argument order can differ.
use std::collections::HashMap;

pub(super) fn names(js: &str) -> HashMap<String, Vec<Option<String>>> {
    let Some(tokens) = tokens(js) else {
        return HashMap::new();
    };
    let mut found = HashMap::new();
    let mut depth = 0usize;
    for (i, token) in tokens.iter().enumerate() {
        match *token {
            "{" => depth += 1,
            "}" => depth = depth.saturating_sub(1),
            "function" if depth == 0 => {
                if let Some((name, args)) = wrapper(&tokens[i + 1..]) {
                    let seen = found
                        .entry(name.to_owned())
                        .or_insert_with(|| Some(args.clone()));
                    if seen.as_ref() != Some(&args) {
                        *seen = None;
                    }
                }
            }
            _ => {}
        }
    }
    found
        .into_iter()
        .filter_map(|(k, v)| Some((k, v?)))
        .collect()
}

fn identifier(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_' || c == '$')
}

// Only simple comma-separated identifiers. Never infer names from expressions.
fn arguments<'a, 'b>(mut input: &'b [&'a str]) -> Option<(Vec<&'a str>, &'b [&'a str])> {
    let mut args = Vec::new();
    loop {
        match input {
            [")", rest @ ..] => return Some((args, rest)),
            [name, ",", rest @ ..] if identifier(name) => {
                args.push(*name);
                input = rest;
            }
            [name, ")", rest @ ..] if identifier(name) => {
                args.push(*name);
                return Some((args, rest));
            }
            _ => return None,
        }
    }
}

fn wrapper<'a>(input: &[&'a str]) -> Option<(&'a str, Vec<Option<String>>)> {
    let [function, "(", rest @ ..] = input else {
        return None;
    };
    let (params, rest) = arguments(rest)?;
    if !identifier(function) || params.contains(&"wasm") {
        return None;
    }
    let mut bindings = HashMap::new();
    for &p in &params {
        if bindings.insert(p, p.to_owned()).is_some() {
            return None;
        }
    }
    let ["{", rest @ ..] = rest else { return None };
    let mut body = rest.strip_prefix(&["try", "{"]).unwrap_or(rest);
    if let [
        "const",
        "retptr",
        "=",
        "wasm",
        ".",
        "__wbindgen_add_to_stack_pointer",
        "(",
        "-",
        size,
        ")",
        ";",
        tail @ ..,
    ] = body
    {
        size.parse::<u32>().ok()?;
        bindings.insert("retptr", "result_ptr".to_owned());
        body = tail;
    }
    // WASM_VECTOR_LEN belongs only to the immediately preceding conversion.
    while let [
        "const",
        ptr,
        "=",
        pass,
        "(",
        arg,
        ",",
        "wasm",
        ".",
        "__wbindgen_malloc",
        ")",
        ";",
        "const",
        len,
        "=",
        "WASM_VECTOR_LEN",
        ";",
        tail @ ..,
    ] = body
    {
        let (kind, index) = pass.split_once("ToWasm")?;
        if !(kind == "passString" || kind.starts_with("passArray"))
            || index.parse::<u32>().is_err()
            || !ptr.starts_with("ptr")
            || !len.starts_with("len")
            || ptr[3..].parse::<u32>().is_err()
            || ptr[3..] != len[3..]
            || !params.contains(arg)
        {
            return None;
        }
        bindings.insert(*ptr, format!("{arg}_ptr"));
        bindings.insert(*len, format!("{arg}_len"));
        body = tail;
    }
    let body = match body {
        ["return", rest @ ..] | ["const" | "let" | "var", _, "=", rest @ ..] => rest,
        _ => body,
    };
    let ["wasm", ".", export, "(", rest @ ..] = body else {
        return None;
    };
    let (args, _) = arguments(rest)?;
    if !identifier(export)
        || export.starts_with("__wbindgen_")
        || !args.iter().any(|a| bindings.contains_key(a))
    {
        return None;
    }
    Some((
        export,
        args.into_iter().map(|a| bindings.get(a).cloned()).collect(),
    ))
}

// Keep literals opaque. Decline template interpolation and ambiguous slashes
// instead of interpreting JS syntax inside strings or regular expressions.
fn tokens(mut s: &str) -> Option<Vec<&str>> {
    let mut out = Vec::new();
    while !s.is_empty() {
        if s.starts_with("//") {
            s = s.split_once('\n').map_or("", |(_, tail)| tail);
            continue;
        }
        if let Some(comment) = s.strip_prefix("/*") {
            s = comment.split_once("*/")?.1;
            continue;
        }
        let c = s.chars().next()?;
        if c == '/'
            && !s[1..]
                .trim_start()
                .starts_with(|c: char| c.is_ascii_digit())
        {
            return None;
        }
        if matches!(c, '\'' | '"' | '`') {
            s = &s[1..];
            loop {
                if c == '`' && s.starts_with("${") {
                    return None;
                }
                let next = s.chars().next()?;
                s = &s[next.len_utf8()..];
                if next == c {
                    break;
                }
                if next == '\\' {
                    s = &s[s.chars().next()?.len_utf8()..];
                }
            }
            out.push("<literal>");
            continue;
        }
        let n = s
            .find(|x: char| !x.is_ascii_alphanumeric() && x != '_' && x != '$')
            .unwrap_or(s.len())
            .max(c.len_utf8());
        if !c.is_whitespace() {
            out.push(&s[..n]);
        }
        s = &s[n..];
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bindgen_wrapper() {
        let js = r#"export function resize(input_image, width, height) {
            try {
                const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
                const ptr0 = passArray8ToWasm0(input_image, wasm.__wbindgen_malloc);
                const len0 = WASM_VECTOR_LEN;
                wasm.resize(retptr, ptr0, len0, height, width);
            } finally { wasm.__wbindgen_add_to_stack_pointer(16); }
        }"#;
        assert_eq!(
            names(js)["resize"],
            [
                "result_ptr",
                "input_image_ptr",
                "input_image_len",
                "height",
                "width"
            ]
            .map(|s| Some(s.to_owned()))
        );
        assert!(names(&js.replace("const len0", "other(); const len0")).is_empty());
    }
    #[test]
    fn direct_and_conflicting_calls() {
        let js = r#"// function fake(x) { wasm.fake(x) }
            const text = "function fake(x) { wasm.fake(x) }";
            export function scale(width, height) { return wasm.s(height, width); }
            function other(x) { return wasm.f(x + 1); }
            function a(x) { wasm.foo(x); }
            function b(y) { wasm.foo(y); }"#;
        let map = names(js);
        assert_eq!(map.len(), 1);
        assert_eq!(map["s"], [Some("height".into()), Some("width".into())]);
    }
}
