//! Resolve file imports before parsing so the usual checker, optimizer, reports
//! and glue generator all see one module. In-memory compilation never reads files.
use crate::lexer::{Tok, Token, lex};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, String>;

struct Import {
    end: usize, // token after the semicolon
    file: usize,
}

struct Unit {
    path: PathBuf,
    text: String,
    tokens: Vec<Token>,
    imports: HashMap<usize, Import>,
    aliases: HashMap<String, usize>,
    names: HashMap<String, usize>,
    shared: bool,
}

fn ident(t: Option<&Token>) -> Option<&str> {
    match &t?.tok {
        Tok::Ident(s) => Some(s),
        _ => None,
    }
}

fn location(path: &Path, token: &Token) -> String {
    format!("{}:{}:{}", path.display(), token.line, token.col)
}

#[derive(Default)]
struct Loader {
    files: Vec<Unit>,
    ids: HashMap<PathBuf, usize>,
    stack: Vec<usize>,
}

impl Loader {
    /// Read one file edge. Built-ins stay in the token stream for the normal
    /// parser, which already deduplicates and expands them.
    fn import(&mut self, id: usize, tokens: &[Token], i: usize) -> Result<usize> {
        let Some(Token {
            tok: Tok::Str(bytes),
            ..
        }) = tokens.get(i + 1)
        else {
            return Ok(i + 1);
        };
        let path = &self.files[id].path;
        let at = location(path, &tokens[i]);
        let name =
            std::str::from_utf8(bytes).map_err(|_| format!("{at}: import path must be UTF-8"))?;
        if name.starts_with("std/") || crate::parser::built_in(name) {
            if ident(tokens.get(i + 2)) == Some("as") {
                return Err(format!(
                    "{at}: namespaces require a relative .vn file, '{name}' is a built-in library"
                ));
            }
            return Ok(i + 1);
        }
        if name.is_empty()
            || Path::new(name).components().any(|c| {
                matches!(
                    c,
                    std::path::Component::Prefix(_) | std::path::Component::RootDir
                )
            })
        {
            return Err(format!("{at}: expected a relative import path"));
        }
        let mut end = i + 2;
        let alias = if ident(tokens.get(end)) == Some("as") {
            let Some(n) = ident(tokens.get(end + 1))
                .filter(|n| !n.contains('.') && !crate::parser::is_keyword(n))
            else {
                return Err(format!("{at}: expected a namespace after 'as'"));
            };
            end += 2;
            Some(n)
        } else {
            None
        };
        if !matches!(tokens.get(end).map(|t| &t.tok), Some(Tok::Punct(";"))) {
            return Err(format!("{at}: expected ';' after import"));
        }
        let mut target = path.with_file_name(name);
        if !name.ends_with(".vn") {
            target.as_mut_os_string().push(".vn");
        }
        let file = self
            .load(&target, alias.is_none())
            .map_err(|e| format!("{at}: {e}"))?;
        if let Some(alias) = alias
            && let Some(old) = self.files[id].aliases.insert(alias.to_owned(), file)
            && old != file
        {
            return Err(format!("{at}: duplicate namespace '{alias}'"));
        }
        self.files[id]
            .imports
            .insert(i, Import { end: end + 1, file });
        Ok(end + 1)
    }

    fn load(&mut self, path: &Path, shared: bool) -> Result<usize> {
        let key = path
            .canonicalize()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if let Some(&id) = self.ids.get(&key) {
            if let Some(pos) = self.stack.iter().position(|&n| n == id) {
                let chain = self.stack[pos..]
                    .iter()
                    .chain([&id])
                    .map(|&n| self.files[n].path.display().to_string())
                    .collect::<Vec<_>>();
                return Err(format!("import cycle: {}", chain.join(" -> ")));
            }
            self.files[id].shared |= shared;
            return Ok(id);
        }
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let tokens = lex(&text).map_err(|e| format!("{}:{e}", path.display()))?;
        let id = self.files.len();
        self.ids.insert(key, id);
        self.files.push(Unit {
            path: path.to_owned(),
            text,
            tokens: vec![],
            imports: HashMap::new(),
            aliases: HashMap::new(),
            names: HashMap::new(),
            shared,
        });
        self.stack.push(id);
        let mut depth = 0usize;
        let mut i = 0;

        while i < tokens.len() {
            let token = &tokens[i];
            match &token.tok {
                Tok::Punct("{") => depth += 1,
                Tok::Punct("}") => depth = depth.saturating_sub(1),
                Tok::Ident(word) if depth == 0 => {
                    if word == "use" {
                        i = self.import(id, &tokens, i)?;
                        continue;
                    }
                    let n = match word.as_str() {
                        "fn" | "type" | "record" | "table" | "tag" => Some(i + 1),
                        "const" => Some(i + 2),
                        "global" => {
                            Some(i + 2 + usize::from(ident(tokens.get(i + 1)) == Some("mut")))
                        }
                        _ => None,
                    };
                    if let Some(n) = n
                        && let Some(name) = ident(tokens.get(n))
                        && !crate::parser::is_keyword(name)
                    {
                        self.files[id].names.insert(name.to_owned(), n);
                    }
                }
                _ => {}
            }
            i += 1;
        }
        self.files[id].tokens = tokens;
        self.stack.pop();
        Ok(id)
    }
}

type Position = (u32, u32);
fn advance(position: &mut Position, ch: char) {
    if ch == '\n' {
        *position = (position.0 + 1, 1);
    } else {
        position.1 += 1;
    }
}

/// A file-backed compilation unit, including its original source locations.
pub struct Project {
    source: String,
    paths: Vec<PathBuf>,
    position: Position,
    origins: Vec<(Position, usize, u32, u32)>,
    symbols: HashMap<String, Vec<String>>,
    prefix: String,
}

impl Project {
    pub fn load(entry: impl AsRef<Path>) -> Result<Self> {
        let mut loader = Loader::default();
        loader.load(entry.as_ref(), true)?;
        let mut project = Self {
            source: String::new(),
            paths: loader.files.iter().map(|f| f.path.clone()).collect(),
            position: (1, 1),
            origins: vec![],
            symbols: HashMap::new(),
            prefix: String::new(),
        };
        let mut prefix = "__vn_".to_owned();
        while loader.files.iter().any(|f| f.text.contains(&prefix)) {
            prefix.push('_');
        }
        project.emit(0, &loader.files, &prefix, &mut HashSet::new())?;
        project.prefix = prefix;
        Ok(project)
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    /// Canonical deduplication happens during loading. Paths retain their first spelling.
    pub fn files(&self) -> &[PathBuf] {
        &self.paths
    }

    fn emit(
        &mut self,
        id: usize,
        files: &[Unit],
        prefix: &str,
        seen: &mut HashSet<usize>,
    ) -> Result<()> {
        if !seen.insert(id) {
            return Ok(());
        }
        let unit = &files[id];
        let name = |file: usize, n: &str| {
            if files[file].shared {
                n.to_owned()
            } else {
                format!("{prefix}{file}_{n}")
            }
        };
        for (n, &i) in &unit.names {
            self.symbols
                .entry(name(id, n))
                .or_default()
                .push(location(&unit.path, &unit.tokens[i]));
        }
        // Only identifiers at token boundaries are changed. Copy the intervening
        // text verbatim so escapes, labels, comments and literals survive.
        let tokens = &unit.tokens;
        let mut chars = unit.text.char_indices().peekable();
        let mut original = (1, 1);
        let mut offset = |t: &Token| {
            while original < (t.line, t.col) {
                let Some((_, ch)) = chars.next() else { break };
                advance(&mut original, ch);
            }
            chars.peek().map_or(unit.text.len(), |p| p.0)
        };
        let mut i = 0;
        let mut depth = 0usize;
        let mut from = 0;
        while i < tokens.len() {
            let token = &tokens[i];
            let start = offset(token);
            self.push(&unit.text[from..start]);
            self.origins
                .push((self.position, id, token.line, token.col));
            if let Some(edge) = unit.imports.get(&i) {
                // A newline prevents a trailing // comment swallowing the importer.
                self.push("\n");
                self.emit(edge.file, files, prefix, seen)?;
                self.push("\n");
                i = edge.end;
                from = offset(&tokens[i - 1]) + 1;
                continue;
            }
            from = start;
            match &token.tok {
                Tok::Punct("{") => depth += 1,
                Tok::Punct("}") => depth = depth.saturating_sub(1),
                Tok::Ident(word) if !unit.shared && depth == 0 && word == "export" => {
                    // An alias does not add WebAssembly exports. Handle both
                    // inline names and standalone `export "name" fn local;` items.
                    i += 1;
                    if matches!(tokens[i].tok, Tok::Str(_)) {
                        i += 1;
                        if tokens.get(i + 2).is_some_and(|t| t.tok == Tok::Punct(";")) {
                            i += 3;
                        }
                    }
                    from = offset(&tokens[i]);
                    continue;
                }
                Tok::Ident(word) => {
                    let (base, suffix) = word.split_once('.').unwrap_or((word, ""));
                    let new = if !suffix.is_empty()
                        && let Some(&file) = unit.aliases.get(base)
                    {
                        let member = suffix.split('.').next().unwrap();
                        if !files[file].names.contains_key(member) {
                            return Err(format!(
                                "{}: namespace '{base}' has no member '{member}'",
                                location(&unit.path, token)
                            ));
                        }
                        Some(name(file, suffix))
                    } else if !unit.shared && unit.names.contains_key(base) {
                        Some(name(id, word))
                    } else {
                        None
                    };
                    if let Some(new) = new {
                        self.push(&new);
                        from += word.len();
                    }
                }
                _ => {}
            }
            i += 1;
        }
        Ok(())
    }

    fn push(&mut self, text: &str) {
        self.source.push_str(text);
        for ch in text.chars() {
            advance(&mut self.position, ch);
        }
    }

    /// Translate frontend locations and function diagnostics back to their
    /// declaring file. The backend emits function names rather than spans.
    pub fn diagnostic(&self, error: &str) -> String {
        if let Some((line, rest)) = error.strip_prefix("line ").unwrap_or(error).split_once(':')
            && let Ok(n) = line.parse::<u32>()
        {
            let column = rest
                .split_once(':')
                .and_then(|(s, msg)| s.parse::<u32>().ok().map(|c| (c, msg)));
            let query = (n, column.map_or(u32::MAX, |p| p.0));
            let end = self.origins.partition_point(|row| row.0 <= query);
            if let Some(&(_, file, row, col)) = self.origins[..end].last() {
                let path = self.paths[file].display();
                return match column {
                    Some((_, msg)) => format!("{path}:{row}:{col}:{msg}"),
                    None => format!("{path}:{row}:{rest}"),
                };
            }
        }

        let mut message = error.to_owned();
        for id in 1..self.paths.len() {
            message = message.replace(&format!("{}{id}_", self.prefix), "");
        }
        if let Some(name) = error
            .strip_prefix("in fn ")
            .and_then(|e| e.split_once(':'))
            .map(|p| p.0)
            && let Some(locations) = self.symbols.get(name)
        {
            return format!("{}: {message}", locations.join(", "));
        }
        if error.contains("defined twice")
            && let Some(n) = error.split('\'').nth(1)
            && let Some(locations) = self.symbols.get(n)
        {
            return format!("{}: {message}", locations.join(", "));
        }
        format!("{}: {message}", self.paths[0].display())
    }

    pub fn compile(&self, mode: crate::Mode) -> Result<Vec<u8>> {
        crate::compile_source(self.source(), mode).map_err(|e| self.diagnostic(&e))
    }
}
