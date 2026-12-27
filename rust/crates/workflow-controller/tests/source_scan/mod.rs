//! Reads this crate's own source as tokens, for the rules in `tests/source_rules.rs`.
//!
//! It is a lexer with matched brackets and function bodies, not a parser: comments are dropped,
//! texts are decoded, and a rule sees list literals, calls and names. Every file under `src/` is
//! found by walking the folder. Only code behind `#[cfg(test)]` is left out, also when it is a
//! file of its own.

use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Name(String),
    Text(String),
    Mark(char),
    /// A number, a character or a lifetime.
    Other,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub kind: Kind,
}

impl Token {
    pub fn is(&self, mark: char) -> bool {
        self.kind == Kind::Mark(mark)
    }

    pub fn name(&self) -> Option<&str> {
        match &self.kind {
            Kind::Name(name) => Some(name),
            _ => None,
        }
    }

    pub fn text(&self) -> Option<&str> {
        match &self.kind {
            Kind::Text(text) => Some(text),
            _ => None,
        }
    }
}

/// One source file.
pub struct Source {
    /// Its path below `src/`.
    pub file: String,
    pub tokens: Vec<Token>,
    /// For an opening bracket the index of its closing one, else the index itself.
    close: Vec<usize>,
    /// The function, or else the constant, that each token stands in.
    place: Vec<String>,
}

/// Words that stand together: a list literal, or one word that is bound or passed on alone.
/// A part that is not one plain text is `None`.
#[derive(Clone, Debug)]
pub struct Words {
    pub place: String,
    pub words: Vec<Option<String>>,
}

impl Words {
    /// `fetch --no-tags -- *`
    pub fn shape(&self) -> String {
        let shown = |word: &Option<String>| word.clone().unwrap_or_else(|| "*".to_owned());
        self.words.iter().map(shown).collect::<Vec<_>>().join(" ")
    }
}

// ----------------------------------------------------------------------- tokens

fn is_word(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

/// The text between the quotes at `at`, and the index after it.
fn quoted(chars: &[char], mut at: usize) -> (String, usize) {
    let mut out = String::new();
    while chars[at] != '"' {
        if chars[at] != '\\' {
            out.push(chars[at]);
            at += 1;
            continue;
        }
        at += 2;
        match chars[at - 1] {
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'r' => out.push('\r'),
            '0' => out.push('\0'),
            'x' => {
                let code: String = chars[at..at + 2].iter().collect();
                out.push(u8::from_str_radix(&code, 16).unwrap().into());
                at += 2;
            }
            'u' => {
                let end = at + chars[at..].iter().position(|c| *c == '}').unwrap();
                let code: String = chars[at + 1..end].iter().filter(|c| **c != '_').collect();
                out.push(char::from_u32(u32::from_str_radix(&code, 16).unwrap()).unwrap());
                at = end + 1;
            }
            '\n' => {
                while chars[at].is_whitespace() {
                    at += 1;
                }
            }
            other => out.push(other),
        }
    }
    (out, at + 1)
}

/// `r"..."` or `r#"..."#` whose `r` is at `at - 1`.
fn raw(chars: &[char], at: usize) -> Option<(String, usize)> {
    let hashes = chars[at..].iter().take_while(|c| **c == '#').count();
    let start = at + hashes + 1;
    if chars.get(start - 1) != Some(&'"') {
        return None;
    }
    let ends = |i: usize| chars[i] == '"' && chars[i + 1..].iter().take(hashes).all(|c| *c == '#');
    let end = (start..chars.len()).find(|i| ends(*i)).unwrap();
    Some((chars[start..end].iter().collect(), end + 1 + hashes))
}

fn tokens(text: &str) -> Vec<Token> {
    let chars: Vec<char> = text.chars().collect();
    let next = |at: usize| chars.get(at).copied().unwrap_or(' ');
    let (mut out, mut at) = (Vec::new(), 0);
    while at < chars.len() {
        let (from, c) = (at, chars[at]);
        let mut kind = None;
        if c.is_whitespace() {
            at += 1;
        } else if c == '/' && next(at + 1) == '/' {
            at += chars[at..].iter().take_while(|c| **c != '\n').count();
        } else if c == '/' && next(at + 1) == '*' {
            let mut depth = 0;
            loop {
                match (next(at), next(at + 1)) {
                    ('/', '*') => (depth, at) = (depth + 1, at + 2),
                    ('*', '/') => (depth, at) = (depth - 1, at + 2),
                    _ => at += 1,
                }
                if depth == 0 {
                    break;
                }
            }
        } else if c == '"' {
            let (text, end) = quoted(&chars, at + 1);
            (kind, at) = (Some(Kind::Text(text)), end);
        } else if is_word(c) {
            at += chars[at..].iter().take_while(|c| is_word(**c)).count();
            let word: String = chars[from..at].iter().collect();
            let literal = match word.as_str() {
                "b" | "c" if next(at) == '"' => Some(quoted(&chars, at + 1)),
                "r" | "br" | "cr" => raw(&chars, at),
                _ => None,
            };
            kind = Some(match literal {
                Some((text, end)) => {
                    at = end;
                    Kind::Text(text)
                }
                None if c.is_ascii_digit() => Kind::Other,
                None => Kind::Name(word),
            });
        } else if c == '\'' {
            // A character ends in a quote; a lifetime does not.
            if next(at + 1) == '\\' {
                at += 3;
                at += chars[at..].iter().take_while(|c| **c != '\'').count() + 1;
            } else if next(at + 2) == '\'' {
                at += 3;
            } else {
                at += 1;
                at += chars[at..].iter().take_while(|c| is_word(**c)).count();
            }
            kind = Some(Kind::Other);
        } else {
            at += 1;
            kind = Some(Kind::Mark(c));
        }
        out.extend(kind.map(|kind| Token { kind }));
    }
    out
}

fn brackets(tokens: &[Token]) -> Vec<usize> {
    let (mut close, mut open) = ((0..tokens.len()).collect::<Vec<_>>(), Vec::new());
    for (at, token) in tokens.iter().enumerate() {
        match token.kind {
            Kind::Mark('(' | '[' | '{') => open.push(at),
            Kind::Mark(')' | ']' | '}') => close[open.pop().unwrap()] = at,
            _ => {}
        }
    }
    assert!(open.is_empty(), "the brackets do not match");
    close
}

// ------------------------------------------------------------------------ files

/// The first `{` or `;` of an item that is not in brackets of its own.
fn body(tokens: &[Token], close: &[usize], mut at: usize) -> usize {
    while !tokens[at].is('{') && !tokens[at].is(';') {
        at = close[at] + 1;
    }
    at
}

/// Without the items behind `#[cfg(test)]`; and the names of the modules among them that are
/// files of their own.
fn without_tests(tokens: Vec<Token>) -> (Vec<Token>, Vec<String>) {
    let close = brackets(&tokens);
    let is_test = |at: usize| {
        let part = |i: usize, name: &str| tokens.get(at + i).and_then(Token::name) == Some(name);
        tokens[at].is('#') && part(2, "cfg") && part(4, "test") && close[at + 3] == at + 5
    };
    let (mut kept, mut files, mut at) = (Vec::new(), Vec::new(), 0);
    while at < tokens.len() {
        if !is_test(at) {
            kept.push(tokens[at].clone());
            at += 1;
            continue;
        }
        let end = body(&tokens, &close, close[at + 1] + 1);
        if tokens[end].is(';') && tokens[end - 2].name() == Some("mod") {
            files.extend(tokens[end - 1].name().map(str::to_owned));
        }
        at = close[end] + 1;
    }
    (kept, files)
}

/// The function or constant that each token stands in, the innermost function first.
fn places(tokens: &[Token], close: &[usize]) -> Vec<String> {
    let mut out = vec![String::new(); tokens.len()];
    let mut spans = Vec::new();
    for (at, pair) in tokens.windows(2).enumerate() {
        let [Some(word), Some(name)] = [&pair[0], &pair[1]].map(Token::name) else {
            continue;
        };
        let end = match word {
            "fn" => close[body(tokens, close, at)],
            "const" | "static" if name != "fn" => {
                let mut end = at;
                while !tokens[end].is(';') && !tokens[end].is(',') && !tokens[end].is('>') {
                    end = close[end] + 1;
                }
                end
            }
            _ => continue,
        };
        spans.push((at, end, word == "fn", name.to_owned()));
    }
    // Constants first, so that a function of a constant's own block, and every inner function, wins.
    spans.sort_by_key(|(at, _, function, _)| (*function, *at));
    for (at, end, function, name) in spans {
        for place in &mut out[at..=end] {
            if function || place.is_empty() {
                place.clone_from(&name);
            }
        }
    }
    out
}

impl Source {
    pub fn new(file: &str, text: &str) -> Source {
        Source::with_test_files(file, text).0
    }

    fn with_test_files(file: &str, text: &str) -> (Source, Vec<String>) {
        let (tokens, files) = without_tests(tokens(text));
        let close = brackets(&tokens);
        let place = places(&tokens, &close);
        let file = file.to_owned();
        let source = Source {
            file,
            tokens,
            close,
            place,
        };
        (source, files)
    }

    pub fn place(&self, at: usize) -> &str {
        &self.place[at]
    }

    /// The parts of the bracket that opens at `at`, as token ranges.
    pub fn parts(&self, at: usize) -> Vec<std::ops::Range<usize>> {
        let (end, mut from, mut i) = (self.close[at], at + 1, at + 1);
        let mut out = Vec::new();
        while i < end {
            if self.tokens[i].is(',') {
                out.push(from..i);
                from = i + 1;
            }
            i = self.close[i] + 1;
        }
        if from < end {
            out.push(from..end);
        }
        out
    }

    /// The tokens of a statement or of a list's part, from `at` to its end.
    pub fn rest(&self, at: usize) -> &[Token] {
        let mut end = at;
        while end < self.tokens.len()
            && !matches!(
                self.tokens[end].kind,
                Kind::Mark(';' | ',' | ')' | ']' | '}')
            )
        {
            end = self.close[end] + 1;
        }
        &self.tokens[at..end]
    }

    /// The one text of a part: `"x"`, `"x".into()`, `OsStr::new("x")`. Anything else in the part,
    /// such as a second value or a macro, makes it no plain text.
    fn word(&self, part: std::ops::Range<usize>) -> Option<String> {
        let tokens = &self.tokens[part];
        let (mut found, mut called) = (None, true);
        for (at, token) in tokens.iter().enumerate() {
            let next = |mark: char| tokens.get(at + 1).is_some_and(|next| next.is(mark));
            match &token.kind {
                Kind::Text(_) if found.is_some() => return None,
                Kind::Text(text) => found = Some(text.clone()),
                Kind::Name(_) => called &= next('(') || next(':'),
                Kind::Mark('(') => called &= at > 0,
                Kind::Mark('&' | ':' | '.' | ')' | '?') => {}
                _ => return None,
            }
        }
        found.filter(|_| called)
    }

    /// Every list literal with a text in it, and every word that is bound to a name, chosen by a
    /// `match` or an `if`, or added to a command alone.
    pub fn words(&self) -> Vec<Words> {
        let mut out = Vec::new();
        let mut add = |at: usize, words: Vec<Option<String>>| {
            if words.iter().any(Option::is_some) {
                let place = self.place[at].clone();
                out.push(Words { place, words });
            }
        };
        for (at, token) in self.tokens.iter().enumerate() {
            let before = |back: usize| at.checked_sub(back).map(|i| &self.tokens[i]);
            let after = |mark: char| self.tokens.get(at + 1).is_some_and(|t| t.is(mark));
            match &token.kind {
                Kind::Mark('[')
                    if !before(1).is_some_and(|t| {
                        t.is('#') || t.is('!') && before(2).is_some_and(|t| t.is('#'))
                    }) =>
                {
                    let parts = self.parts(at).into_iter();
                    add(at, parts.map(|part| self.word(part)).collect());
                }
                Kind::Text(text) => {
                    let bound = before(1).is_some_and(|t| t.is('=')) && (after(';') || after('.'));
                    let chosen = (before(1).is_some_and(|t| t.is('>'))
                        || before(1).is_some_and(|t| t.is('{')))
                        && (after(',') || after('}'));
                    let added = before(1).is_some_and(|t| t.is('('))
                        && matches!(
                            before(2).and_then(Token::name),
                            Some("arg" | "push" | "once")
                        );
                    if bound || chosen || added {
                        add(at, vec![Some(text.clone())]);
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// Every text that is built of constant parts only, with `concat!`, `format!`, `+`, `concat()`
    /// or `join()`: the place and the text.
    pub fn built(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for (at, token) in self.tokens.iter().enumerate() {
            let follows =
                |i: usize, name: &str| self.tokens.get(i).and_then(Token::name) == Some(name);
            let marked = |i: usize, mark: char| self.tokens.get(i).is_some_and(|t| t.is(mark));
            let all = |open: usize| -> Option<Vec<String>> {
                self.parts(open)
                    .into_iter()
                    .map(|part| self.word(part))
                    .collect()
            };
            let built = match &token.kind {
                Kind::Name(name) if name == "concat" && marked(at + 1, '!') => {
                    all(at + 2).map(|parts| parts.concat())
                }
                Kind::Name(name) if name == "format" && marked(at + 1, '!') => {
                    all(at + 2).filter(|parts| parts.len() > 1).map(|parts| {
                        let holes = parts[0]
                            .split("{}")
                            .zip(parts[1..].iter().map(String::as_str).chain([""]));
                        holes
                            .map(|(text, value)| format!("{text}{value}"))
                            .collect()
                    })
                }
                Kind::Mark('[') if marked(self.close[at] + 1, '.') => {
                    let call = self.close[at] + 2;
                    let between = match () {
                        () if follows(call, "concat") => Some(String::new()),
                        () if follows(call, "join") => all(call + 1).map(|parts| parts.concat()),
                        () => None,
                    };
                    between.and_then(|between| Some(all(at)?.join(&between)))
                }
                Kind::Text(text) => {
                    // `"a".to_owned() + "b" + "c"`, from its first text on.
                    let mut end = at + 1;
                    while marked(end, '.') && marked(end + 2, '(') {
                        end = self.close[end + 2] + 1;
                    }
                    let mut whole = text.clone();
                    while marked(end, '+') {
                        let next = if marked(end + 1, '&') {
                            end + 2
                        } else {
                            end + 1
                        };
                        let Some(text) = self.tokens.get(next).and_then(Token::text) else {
                            break;
                        };
                        whole.push_str(text);
                        end = next + 1;
                    }
                    (whole != *text).then_some(whole)
                }
                _ => None,
            };
            out.extend(built.map(|text| (self.place[at].clone(), text)));
        }
        out
    }

    /// The names that `use` statements take from a module of this name.
    pub fn imports(&self, module: &str) -> Vec<&str> {
        let mut out = Vec::new();
        for at in (0..self.tokens.len()).filter(|at| self.tokens[*at].name() == Some("use")) {
            let end = (at..self.tokens.len()).find(|i| self.tokens[*i].is(';'));
            for i in at..end.unwrap() {
                let path = self.tokens[i].name() == Some(module) && self.tokens[i + 1].is(':');
                if path && self.tokens[i + 3].is('{') {
                    let part = &self.tokens[i + 3..self.close[i + 3]];
                    out.extend(part.iter().filter_map(Token::name));
                } else if path {
                    out.extend(self.tokens[i + 3].name());
                }
            }
        }
        out
    }

    /// The name before `::` when the name at `at` is the end of a path.
    pub fn path_before(&self, at: usize) -> Option<&str> {
        let is_path = at > 2 && self.tokens[at - 1].is(':') && self.tokens[at - 2].is(':');
        self.tokens[at - if is_path { 3 } else { 0 }]
            .name()
            .filter(|_| is_path)
    }

    /// The tokens between the brackets that open at `at`.
    pub fn inside(&self, at: usize) -> &[Token] {
        &self.tokens[at + 1..self.close[at]]
    }

    /// The indexes at which one of these functions, methods or macros is called.
    pub fn calls<'a>(&'a self, names: &'a [&'a str]) -> impl Iterator<Item = usize> + 'a {
        (0..self.tokens.len()).filter(move |at| {
            let called = self.tokens.get(at + 1).is_some_and(|next| next.is('('));
            let defined = *at > 0 && self.tokens[at - 1].name() == Some("fn");
            called
                && !defined
                && self.tokens[*at]
                    .name()
                    .is_some_and(|name| names.contains(&name))
        })
    }
}

fn walk(folder: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            walk(&path, out);
        } else {
            out.push(path);
        }
    }
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

fn below(path: &Path) -> String {
    path.strip_prefix(root())
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned()
}

/// Every file under `src/`, by its path below it.
pub fn files() -> Vec<String> {
    let mut found = Vec::new();
    walk(&root(), &mut found);
    found.sort();
    found.iter().map(|path| below(path)).collect()
}

/// Every Rust file under `src/` but those that only the tests compile.
pub fn sources() -> Vec<Source> {
    let (mut out, mut tests) = (Vec::new(), Vec::new());
    for file in files().iter().filter(|file| file.ends_with(".rs")) {
        let text = fs::read_to_string(root().join(file)).unwrap();
        let (source, names) = Source::with_test_files(file, &text);
        let own = match file.strip_suffix("/mod.rs") {
            Some(folder) => format!("{folder}/"),
            None if ["lib.rs", "main.rs"].contains(&file.as_str()) => String::new(),
            None => format!("{}/", file.strip_suffix(".rs").unwrap()),
        };
        tests.extend(names.iter().map(|name| format!("{own}{name}")));
        out.push(source);
    }
    out.retain(|source| {
        !tests.iter().any(|test| {
            source.file == format!("{test}.rs") || source.file.starts_with(&format!("{test}/"))
        })
    });
    out
}
