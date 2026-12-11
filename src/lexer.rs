//! Turns source text into tokens.

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    /// A name or keyword. Instruction names keep their dots: `i32.div_u`.
    Ident(String),
    /// A number. `float` is true when it has a `.` or an exponent.
    Num {
        text: String,
        float: bool,
        suffix: Option<String>,
    },
    /// The bytes of a string literal; `\ff` escapes give any byte.
    Str(Vec<u8>),
    /// A block label such as `'outer` (stored without the quote).
    Label(String),
    Punct(&'static str),
    Eof,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub tok: Tok,
    pub line: u32,
    pub col: u32,
}

const PUNCTS: &[&str] = &[
    ":=", "&&", "||", "==", "=>", "!=", "<=", ">=", "<<", ">>", "+", "-", "*", "/", "%", "&", "|",
    "^", "<", ">", "=", "!", "(", ")", "{", "}", "[", "]", ",", ";", ":",
    // a record field: `Weekday[p].rest` (a dot inside a name, as in `i32.load`, stays part of the name)
    ".",
];

pub fn lex(src: &str) -> Result<Vec<Token>, String> {
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut line = 1u32;
    let mut col = 1u32;
    let mut out = Vec::new();

    macro_rules! bump {
        () => {{
            if chars[i] == '\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
            i += 1;
        }};
    }

    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            bump!();
            continue;
        }
        if c == '/' && chars.get(i + 1) == Some(&'/') {
            while i < chars.len() && chars[i] != '\n' {
                bump!();
            }
            continue;
        }
        if c == '/' && chars.get(i + 1) == Some(&'*') {
            let (l, cl) = (line, col);
            bump!();
            bump!();
            loop {
                if i >= chars.len() {
                    return Err(format!("{l}:{cl}: unterminated comment"));
                }
                if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                    bump!();
                    bump!();
                    break;
                }
                bump!();
            }
            continue;
        }

        let (tl, tc) = (line, col);
        let start = i;
        let tok = if c.is_ascii_alphabetic() || c == '_' {
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric() || chars[i] == '_' || chars[i] == '.')
            {
                bump!();
            }
            let mut s: String = chars[start..i].iter().collect();
            // `float.nan:0x400001` carries a NaN payload.
            if (s == "float.nan" || s == "double.nan")
                && chars.get(i) == Some(&':')
                && chars.get(i + 1) == Some(&'0')
                && chars.get(i + 2) == Some(&'x')
            {
                bump!();
                bump!();
                bump!();
                let hs = i;
                while i < chars.len() && chars[i].is_ascii_hexdigit() {
                    bump!();
                }
                if hs == i {
                    return Err(format!("{tl}:{tc}: NaN payload needs hex digits"));
                }
                s = format!("{s}:0x{}", chars[hs..i].iter().collect::<String>());
            }
            Tok::Ident(s)
        } else if c.is_ascii_digit() {
            let mut float = false;
            if c == '0' && matches!(chars.get(i + 1), Some('x') | Some('X')) {
                bump!();
                bump!();
                while i < chars.len() && (chars[i].is_ascii_hexdigit() || chars[i] == '_') {
                    bump!();
                }
            } else {
                while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '_') {
                    bump!();
                }
                if chars.get(i) == Some(&'.')
                    && chars.get(i + 1).is_some_and(|c| c.is_ascii_digit())
                {
                    float = true;
                    bump!();
                    while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '_') {
                        bump!();
                    }
                }
                if matches!(chars.get(i), Some('e') | Some('E')) {
                    let mut j = i + 1;
                    if matches!(chars.get(j), Some('+') | Some('-')) {
                        j += 1;
                    }
                    if chars.get(j).is_some_and(|c| c.is_ascii_digit()) {
                        float = true;
                        while i < j {
                            bump!();
                        }
                        while i < chars.len() && chars[i].is_ascii_digit() {
                            bump!();
                        }
                    }
                }
            }
            let text: String = chars[start..i].iter().filter(|c| **c != '_').collect();
            let ss = i;
            while i < chars.len() && chars[i].is_ascii_alphanumeric() {
                bump!();
            }
            let suffix: String = chars[ss..i].iter().collect();
            Tok::Num {
                text,
                float,
                suffix: if suffix.is_empty() {
                    None
                } else {
                    Some(suffix)
                },
            }
        } else if c == '"' {
            bump!();
            let mut s: Vec<u8> = Vec::new();
            loop {
                match chars.get(i) {
                    None | Some('\n') => return Err(format!("{tl}:{tc}: unterminated string")),
                    Some('"') => {
                        bump!();
                        break;
                    }
                    Some('\\') => {
                        bump!();
                        let e = chars.get(i).copied().unwrap_or('\\');
                        let hex = |c: Option<&char>| c.and_then(|c| c.to_digit(16));
                        match e {
                            'n' => s.push(b'\n'),
                            't' => s.push(b'\t'),
                            'r' => s.push(b'\r'),
                            '"' | '\'' | '\\' => s.push(e as u8),
                            _ => match (hex(chars.get(i)), hex(chars.get(i + 1))) {
                                (Some(h), Some(l)) => {
                                    s.push((h * 16 + l) as u8);
                                    bump!();
                                }
                                _ => {
                                    return Err(format!(
                                        "{tl}:{tc}: unknown escape '\\{e}' in a string"
                                    ));
                                }
                            },
                        }
                        bump!();
                    }
                    Some(&ch) => {
                        let mut buf = [0u8; 4];
                        s.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                        bump!();
                    }
                }
            }
            Tok::Str(s)
        } else if c == '\''
            && let Some((value, width)) = char_literal(&chars[i + 1..])
        {
            // `'0'` is 48: one byte, written as its character (a label has no quote after its name)
            for _ in 0..width + 2 {
                bump!();
            }
            Tok::Num {
                text: value.to_string(),
                float: false,
                suffix: None,
            }
        } else if c == '\'' {
            bump!();
            let ls = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                bump!();
            }
            if ls == i {
                return Err(format!("{tl}:{tc}: expected a label name after '"));
            }
            Tok::Label(chars[ls..i].iter().collect())
        } else {
            let rest: String = chars[i..(i + 2).min(chars.len())].iter().collect();
            let Some(p) = PUNCTS.iter().find(|p| rest.starts_with(**p)) else {
                return Err(format!("{tl}:{tc}: unexpected character '{c}'"));
            };
            for _ in 0..p.len() {
                bump!();
            }
            Tok::Punct(p)
        };
        out.push(Token {
            tok,
            line: tl,
            col: tc,
        });
    }
    out.push(Token {
        tok: Tok::Eof,
        line,
        col,
    });
    Ok(out)
}

/// After a `'`: a character literal's byte and how many characters it takes before its closing `'` (`a'` is
/// one, `\n'` two), when this is one: an ASCII character, or an escape `\n`, `\t`, `\r`, `\0`, `\\`, `\'`, or
/// `\x41`.
fn char_literal(rest: &[char]) -> Option<(u8, usize)> {
    match rest {
        ['\\', 'x', h, l, '\'', ..] => Some(((h.to_digit(16)? * 16 + l.to_digit(16)?) as u8, 4)),
        ['\\', e, '\'', ..] => Some((
            match e {
                'n' => b'\n',
                't' => b'\t',
                'r' => b'\r',
                '0' => 0,
                '\\' | '\'' | '"' => *e as u8,
                _ => return None,
            },
            2,
        )),
        [c, '\'', ..] if c.is_ascii() && *c != '\'' && *c != '\\' => Some((*c as u8, 1)),
        _ => None,
    }
}
