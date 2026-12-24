//! Token trees: a lexer shared by several languages.
//!
//! Macros, attributes and result builders carry most routes in these languages
//! and no grammar gives them structure. Bracketed groups, literals and names are
//! all a route table needs, and they survive code that would not compile.

use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Dialect {
    Rust,
    Cpp,
    Swift,
    Dart,
    Zig,
    Php,
}

/// Kind of a token.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum K {
    Id,
    Str,
    Num,
    /// Punctuation.
    P,
    /// A bracketed group; its text is the opening bracket.
    G,
}

#[derive(Clone, Debug)]
pub(crate) struct Tok {
    pub k: K,
    pub s: Rc<str>,
    /// Content of a group, or the pieces of an interpolated string.
    pub sub: Option<Rc<[Tok]>>,
    pub line: u32,
    /// First token on its line.
    pub nl: bool,
    /// Something separates it from the token before.
    pub sp: bool,
    /// The documentation comment above it.
    pub doc: Option<Rc<str>>,
}

impl Tok {
    pub fn kids(&self) -> &[Tok] {
        self.sub.as_deref().unwrap_or(&[])
    }

    /// Punctuation or a word with exactly this text.
    pub fn is(&self, text: &str) -> bool {
        matches!(self.k, K::P | K::Id) && &*self.s == text
    }

    pub fn group(&self, open: &str) -> bool {
        self.k == K::G && &*self.s == open
    }

    pub fn id(&self) -> Option<&str> {
        (self.k == K::Id).then_some(&*self.s)
    }

    /// The value of a string literal without interpolation.
    pub fn text(&self) -> Option<&str> {
        (self.k == K::Str && self.sub.is_none()).then_some(&*self.s)
    }
}

/// Source text again, good enough to show and to search in.
pub(crate) fn show(toks: &[Tok]) -> String {
    let mut out = String::new();
    push_text(toks, &mut out);
    out
}

fn push_text(toks: &[Tok], out: &mut String) {
    for t in toks {
        if out.len() > 4000 {
            return;
        }
        if t.sp && !out.is_empty() {
            out.push(' ');
        }
        match t.k {
            K::G => {
                let close = match &*t.s {
                    "(" => ')',
                    "[" => ']',
                    _ => '}',
                };
                out.push_str(&t.s);
                push_text(t.kids(), out);
                out.push(close);
            }
            K::Str => {
                out.push('"');
                out.push_str(&t.s);
                out.push('"');
            }
            _ => out.push_str(&t.s),
        }
    }
}

/// Split at commas (or another mark) that are not inside a group or a generic list.
pub(crate) fn split<'a>(toks: &'a [Tok], mark: &str) -> Vec<&'a [Tok]> {
    let mut out = Vec::new();
    let mut from = 0;
    let mut angle = 0i32;
    for (i, t) in toks.iter().enumerate() {
        if t.k != K::P {
            continue;
        }
        match &*t.s {
            "<" => {
                if closes_angle(&toks[i..]) {
                    angle += 1;
                }
            }
            ">" if angle > 0 => angle -= 1,
            s if s == mark && angle == 0 => {
                if from < i {
                    out.push(&toks[from..i]);
                }
                from = i + 1;
            }
            _ => {}
        }
    }
    if from < toks.len() {
        out.push(&toks[from..]);
    }
    out
}

/// Whether the `<` at the start opens a list of types rather than comparing.
pub(crate) fn closes_angle(toks: &[Tok]) -> bool {
    angle_len(toks).is_some()
}

/// Number of tokens from a `<` to its `>`, both included.
pub(crate) fn angle_len(toks: &[Tok]) -> Option<usize> {
    let mut depth = 0i32;
    for (i, t) in toks.iter().enumerate().take(400) {
        match t.k {
            K::P => match &*t.s {
                "<" => depth += 1,
                ">" => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i + 1);
                    }
                }
                "::" | "," | "*" | "&" | "&&" | "?" | "." | "->" | ":" | "+" | "=" | "'" | "!"
                | "..." | "-" | "|" => {}
                _ => return None,
            },
            K::G if &*t.s == "{" => return None,
            _ => {}
        }
    }
    None
}

pub(crate) struct Lexed {
    pub toks: Vec<Tok>,
    /// `#define NAME value` of C and C++.
    pub defines: Vec<(String, Vec<Tok>)>,
}

pub(crate) fn lex(d: Dialect, src: &str) -> Lexed {
    let mut lx = Lx::new(d, src, 1);
    if d == Dialect::Php {
        lx.skip_html();
    }
    lx.run();
    Lexed {
        toks: lx.finish(),
        defines: lx.defines,
    }
}

/// Tokens of a piece of code, such as an expression inside a string.
pub(crate) fn lex_part(d: Dialect, src: &str, line: u32) -> Vec<Tok> {
    lex_inside(d, src, line, 0)
}

fn lex_inside(d: Dialect, src: &str, line: u32, level: usize) -> Vec<Tok> {
    if level > MAX_NEST {
        return vec![cut(line)];
    }
    let mut lx = Lx::new(d, src, line);
    lx.level = level;
    lx.run();
    lx.finish()
}

/// Groups inside groups that are kept. Everything after this reads tokens by
/// recursion, so what lies deeper is left out here, once for all of them.
const MAX_NEST: usize = 200;

/// Stands for what was left out.
const CUT: &str = "\0cut";

pub(super) fn cut(line: u32) -> Tok {
    Tok {
        k: K::P,
        s: Rc::from(CUT),
        sub: None,
        line,
        nl: false,
        sp: false,
        doc: None,
    }
}

/// Where something was left out for the first time.
pub(super) fn first_cut(toks: &[Tok]) -> Option<u32> {
    toks.iter().find_map(|t| {
        if t.is(CUT) {
            Some(t.line)
        } else {
            first_cut(t.kids())
        }
    })
}

struct Open {
    c: u8,
    line: u32,
    nl: bool,
    sp: bool,
    doc: Option<Rc<str>>,
    toks: Vec<Tok>,
}

struct Lx<'a> {
    d: Dialect,
    src: &'a str,
    b: &'a [u8],
    i: usize,
    line: u32,
    nl: bool,
    sp: bool,
    doc: String,
    /// Open groups; the first is the file itself.
    stack: Vec<Open>,
    /// How many of them are round, square and curly.
    waiting: [usize; 3],
    /// Groups and strings around this piece of code.
    level: usize,
    defines: Vec<(String, Vec<Tok>)>,
}

/// Place of an opening bracket in `Lx::waiting`.
fn kind(c: u8) -> usize {
    match c {
        b'(' => 0,
        b'[' => 1,
        _ => 2,
    }
}

const PUNCT: &[&str] = &[
    "...", "..=", "..<", "?->", "?..", "===", "!==", "<=>", "::", "->", "=>", "==", "!=", "<=",
    ">=", "&&", "||", "??", "?.", ".?", "..", "+=", "-=", "*=", "/=", ".=", "|=", "++", "--",
];

fn word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80
}

fn word_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_' || c >= 0x80
}

impl<'a> Lx<'a> {
    fn new(d: Dialect, src: &'a str, line: u32) -> Self {
        Self {
            d,
            src,
            b: src.as_bytes(),
            i: 0,
            line,
            nl: true,
            sp: true,
            doc: String::new(),
            stack: vec![Open {
                c: 0,
                line,
                nl: true,
                sp: false,
                doc: None,
                toks: Vec::new(),
            }],
            waiting: [0; 3],
            level: 0,
            defines: Vec::new(),
        }
    }

    fn at(&self, off: usize) -> u8 {
        self.b.get(self.i + off).copied().unwrap_or(0)
    }

    fn starts(&self, text: &str) -> bool {
        self.b[self.i.min(self.b.len())..].starts_with(text.as_bytes())
    }

    fn run(&mut self) {
        while self.i < self.b.len() {
            let next = self.b[self.i];
            match next {
                b'\n' => {
                    self.line += 1;
                    self.nl = true;
                    self.sp = true;
                    self.i += 1;
                }
                b' ' | b'\t' | b'\r' | 0x0c => {
                    self.sp = true;
                    self.i += 1;
                }
                _ if self.comment() || self.directive() || self.string() => {}
                c @ (b'(' | b'[' | b'{') => self.open(c),
                c @ (b')' | b']' | b'}') => self.close(c),
                c if word_start(c) || self.special_word(c) => self.ident(),
                c if c.is_ascii_digit() => self.number(),
                _ => self.punct(),
            }
        }
    }

    fn finish(&mut self) -> Vec<Tok> {
        while self.stack.len() > 1 {
            self.pop();
        }
        self.stack.pop().map(|o| o.toks).unwrap_or_default()
    }

    /// Everything before the first PHP tag is markup.
    fn skip_html(&mut self) {
        let from = self.src.find("<?").unwrap_or(self.src.len());
        self.line += self.src[..from].matches('\n').count() as u32;
        self.i = from;
        if self.starts("<?php") {
            self.i += 5;
        } else if self.starts("<?=") {
            self.i += 3;
        } else {
            self.i = (self.i + 2).min(self.b.len());
        }
    }

    fn take_doc(&mut self) -> Option<Rc<str>> {
        let text = std::mem::take(&mut self.doc);
        let text = text.trim();
        (!text.is_empty()).then(|| Rc::from(text))
    }

    fn push(&mut self, k: K, s: &str, line: u32) {
        self.push_with(k, s, None, line);
    }

    fn push_with(&mut self, k: K, s: &str, sub: Option<Rc<[Tok]>>, line: u32) {
        let tok = Tok {
            k,
            s: Rc::from(s),
            sub,
            line,
            nl: self.nl,
            sp: self.sp,
            doc: self.take_doc(),
        };
        self.nl = false;
        self.sp = false;
        if let Some(top) = self.stack.last_mut() {
            top.toks.push(tok);
        }
    }

    fn open(&mut self, c: u8) {
        let doc = self.take_doc();
        self.waiting[kind(c)] += 1;
        self.stack.push(Open {
            c,
            line: self.line,
            nl: self.nl,
            sp: self.sp,
            doc,
            toks: Vec::new(),
        });
        self.nl = false;
        self.sp = false;
        self.i += 1;
    }

    fn pop(&mut self) {
        if self.stack.len() < 2 {
            return;
        }
        let Some(mut open) = self.stack.pop() else {
            return;
        };
        self.waiting[kind(open.c)] -= 1;
        if self.level + self.stack.len() >= MAX_NEST {
            open.toks = vec![cut(open.line)];
        }
        let s = match open.c {
            b'(' => "(",
            b'[' => "[",
            _ => "{",
        };
        let tok = Tok {
            k: K::G,
            s: Rc::from(s),
            sub: Some(Rc::from(open.toks)),
            line: open.line,
            nl: open.nl,
            sp: open.sp,
            doc: open.doc,
        };
        if let Some(top) = self.stack.last_mut() {
            top.toks.push(tok);
        }
    }

    fn close(&mut self, c: u8) {
        let want = match c {
            b')' => b'(',
            b']' => b'[',
            _ => b'{',
        };
        self.i += 1;
        self.doc.clear();
        // A stray closer is ignored; a missing one is assumed.
        if self.waiting[kind(want)] > 0 {
            while self.stack.last().is_some_and(|o| o.c != want) {
                self.pop();
            }
            self.pop();
        }
        self.nl = false;
        self.sp = false;
    }

    fn comment(&mut self) -> bool {
        let rest = &self.src[self.i..];
        let line_doc = match self.d {
            Dialect::Rust | Dialect::Zig | Dialect::Swift | Dialect::Dart => {
                rest.starts_with("///") && !rest.starts_with("////")
            }
            Dialect::Cpp => {
                (rest.starts_with("///") && !rest.starts_with("////")) || rest.starts_with("//!")
            }
            Dialect::Php => false,
        };
        let hash = self.d == Dialect::Php && rest.starts_with('#') && !rest.starts_with("#[");
        if rest.starts_with("//") || hash {
            let end = rest.find('\n').unwrap_or(rest.len());
            if line_doc {
                let text = rest[3..end].trim_start_matches('<').trim();
                self.doc.push_str(text);
                self.doc.push('\n');
            }
            self.i += end;
            self.sp = true;
            return true;
        }
        if !rest.starts_with("/*") {
            return false;
        }
        let nests = matches!(self.d, Dialect::Rust | Dialect::Swift | Dialect::Dart);
        let mut depth = 0;
        let start = self.i;
        while self.i < self.b.len() {
            if self.starts("/*") && (nests || depth == 0) {
                depth += 1;
                self.i += 2;
            } else if self.starts("*/") {
                depth -= 1;
                self.i += 2;
                if depth == 0 {
                    break;
                }
            } else {
                self.i += 1;
            }
        }
        let text = String::from_utf8_lossy(&self.b[start..self.i.min(self.b.len())]).into_owned();
        self.line += text.matches('\n').count() as u32;
        if (text.starts_with("/**") || text.starts_with("/*!")) && text.len() > 5 {
            let inner = text[3..].trim_end_matches("*/");
            for line in inner.lines() {
                self.doc
                    .push_str(line.trim().trim_start_matches('*').trim());
                self.doc.push('\n');
            }
        }
        self.sp = true;
        true
    }

    /// Preprocessor lines. Only plain definitions are kept.
    fn directive(&mut self) -> bool {
        if self.b[self.i] != b'#' || !self.nl {
            return false;
        }
        let rest = &self.src[self.i..];
        if self.d == Dialect::Swift {
            let known = ["#if", "#else", "#endif", "#elseif"];
            if !known.iter().any(|k| rest.starts_with(k)) {
                return false;
            }
            self.i += rest.find('\n').unwrap_or(rest.len());
            return true;
        }
        if self.d != Dialect::Cpp {
            return false;
        }
        let mut text = String::new();
        let line = self.line;
        for part in rest.split_inclusive('\n') {
            self.i += part.len();
            self.line += u32::from(part.ends_with('\n'));
            let body = part.trim_end();
            match body.strip_suffix('\\') {
                Some(more) => {
                    text.push_str(more);
                    text.push('\n');
                }
                None => {
                    text.push_str(body);
                    break;
                }
            }
        }
        self.nl = true;
        self.sp = true;
        let body = text.trim_start_matches('#').trim_start();
        if body.starts_with("if 0") {
            self.skip_disabled();
        } else if let Some(def) = body.strip_prefix("define") {
            let def = def.trim_start();
            let end = def
                .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                .unwrap_or(def.len());
            if end > 0 && !def[end..].starts_with('(') {
                let value = lex_part(Dialect::Cpp, &def[end..], line);
                self.defines.push((def[..end].to_owned(), value));
            }
        }
        true
    }

    fn skip_disabled(&mut self) {
        let mut depth = 1;
        while self.i < self.b.len() {
            let rest = &self.src[self.i..];
            let end = rest.find('\n').map_or(rest.len(), |n| n + 1);
            let line = rest[..end].trim_start();
            self.i += end;
            self.line += 1;
            if let Some(word) = line.strip_prefix('#').map(str::trim_start) {
                if word.starts_with("if") {
                    depth += 1;
                } else if word.starts_with("endif") {
                    depth -= 1;
                } else if word.starts_with("else") && depth == 1 {
                    depth = 0;
                }
            }
            if depth == 0 {
                break;
            }
        }
    }

    fn special_word(&self, c: u8) -> bool {
        match self.d {
            Dialect::Php => c == b'$' || (c == b'\\' && word_start(self.at(1))),
            Dialect::Dart | Dialect::Swift => c == b'$' || (c == b'`' && self.d == Dialect::Swift),
            Dialect::Zig => c == b'@' && (word_start(self.at(1)) || self.at(1) == b'"'),
            _ => false,
        }
    }

    fn ident(&mut self) {
        let start = self.i;
        let line = self.line;
        let c = self.b[self.i];
        if self.d == Dialect::Zig && c == b'@' && self.at(1) == b'"' {
            self.i += 2;
            let (_, text) = self.quoted("\"", true, false);
            self.push(K::Id, &text, line);
            return;
        }
        if c == b'`' {
            let rest = &self.src[self.i + 1..];
            let end = rest.find('`').unwrap_or(rest.len());
            self.i = (self.i + end + 2).min(self.b.len());
            self.push(K::Id, &rest[..end], line);
            return;
        }
        if self.d == Dialect::Rust && self.starts("r#") && word_start(self.at(2)) {
            self.i += 2;
            let from = self.i;
            while word(self.at(0)) {
                self.i += 1;
            }
            let text = self.src[from..self.i].to_owned();
            self.push(K::Id, &text, line);
            return;
        }
        self.i += 1;
        while self.i < self.b.len() {
            let c = self.b[self.i];
            let more = word(c)
                || (c == b'$' && self.d == Dialect::Dart)
                || (c == b'\\' && self.d == Dialect::Php && self.b[start] != b'$');
            if !more {
                break;
            }
            self.i += 1;
        }
        let text = self.src[start..self.i].to_owned();
        self.push(K::Id, &text, line);
    }

    fn number(&mut self) {
        let start = self.i;
        while self.i < self.b.len() {
            let c = self.b[self.i];
            let dot = c == b'.' && self.at(1).is_ascii_digit();
            let tick = c == b'\'' && self.d == Dialect::Cpp && self.at(1).is_ascii_alphanumeric();
            if !(c.is_ascii_alphanumeric() || c == b'_' || dot || tick) {
                break;
            }
            self.i += 1;
        }
        let text = self.src[start..self.i].to_owned();
        self.push(K::Num, &text, self.line);
    }

    fn punct(&mut self) {
        let line = self.line;
        for p in PUNCT {
            if !self.starts(p) {
                continue;
            }
            let fits = match *p {
                ".?" => self.d == Dialect::Zig,
                "?." | "??" | "?.." | "?->" => !matches!(self.d, Dialect::Zig | Dialect::Rust),
                // `a.b` in PHP is written with an arrow, so its dots only join.
                ".." | "..=" | "..<" => self.d != Dialect::Php,
                ".=" => self.d == Dialect::Php,
                "===" | "!==" | "<=>" => self.d != Dialect::Rust,
                _ => true,
            };
            if fits {
                self.i += p.len();
                self.push(K::P, p, line);
                return;
            }
        }
        let len = self.src[self.i..].chars().next().map_or(1, char::len_utf8);
        let text = self.src[self.i..self.i + len].to_owned();
        self.i += len;
        self.push(K::P, &text, line);
    }

    /// A string or character literal at the current position.
    fn string(&mut self) -> bool {
        match self.d {
            Dialect::Rust => self.rust_string(),
            Dialect::Cpp => self.cpp_string(),
            Dialect::Swift => self.swift_string(),
            Dialect::Dart => self.dart_string(),
            Dialect::Zig => self.zig_string(),
            Dialect::Php => self.php_string(),
        }
    }

    /// Skip the opener, read to `close` and add the literal.
    fn literal(&mut self, skip: usize, close: &str, esc: bool, interp: bool) -> bool {
        let line = self.line;
        self.i += skip;
        let (parts, text) = self.quoted(close, esc, interp);
        self.push_with(K::Str, &text, parts, line);
        true
    }

    fn rust_string(&mut self) -> bool {
        let c = self.b[self.i];
        let prefix = usize::from(matches!(c, b'b' | b'c'));
        let next = self.at(prefix);
        if next == b'"' {
            return self.literal(prefix + 1, "\"", true, false);
        }
        if next == b'r' {
            let mut hashes = 0;
            while self.at(prefix + 1 + hashes) == b'#' {
                hashes += 1;
            }
            if self.at(prefix + 1 + hashes) == b'"' {
                let close = format!("\"{}", "#".repeat(hashes));
                return self.literal(prefix + 2 + hashes, &close, false, false);
            }
            return false;
        }
        if next != b'\'' || (prefix == 1 && c != b'b') {
            return false;
        }
        if self.at(prefix + 1) == b'\\' {
            return self.literal(prefix + 1, "'", true, false);
        }
        let rest = &self.src[self.i + prefix + 1..];
        let len = rest.chars().next().map_or(0, char::len_utf8);
        if len > 0 && rest.as_bytes().get(len) == Some(&b'\'') {
            return self.literal(prefix + 1, "'", false, false);
        }
        // A lifetime or a label.
        let start = self.i;
        self.i += prefix + 1;
        while word(self.at(0)) {
            self.i += 1;
        }
        let text = self.src[start..self.i].to_owned();
        self.push(K::Id, &text, self.line);
        true
    }

    fn cpp_string(&mut self) -> bool {
        let mut n = 0;
        while matches!(self.at(n), b'L' | b'u' | b'U' | b'8') && n < 2 {
            n += 1;
        }
        let raw = self.at(n) == b'R' && self.at(n + 1) == b'"';
        if raw {
            let rest = &self.src[self.i + n + 2..];
            let mark = rest.find('(').unwrap_or(0);
            let close = format!("){}\"", &rest[..mark]);
            self.literal(n + 3 + mark, &close, false, false);
        } else if self.at(n) == b'"' {
            self.literal(n + 1, "\"", true, false);
        } else if self.at(n) == b'\'' {
            self.literal(n + 1, "'", true, false);
        } else {
            return false;
        }
        // The suffix of a literal such as `"GET"_method` or `"x"s`.
        while word(self.at(0)) {
            self.i += 1;
        }
        true
    }

    fn swift_string(&mut self) -> bool {
        let mut hashes = 0;
        while self.at(hashes) == b'#' {
            hashes += 1;
        }
        if self.at(hashes) != b'"' {
            return false;
        }
        let long = self.at(hashes + 1) == b'"' && self.at(hashes + 2) == b'"';
        let quote = if long { "\"\"\"" } else { "\"" };
        let close = format!("{quote}{}", "#".repeat(hashes));
        self.literal(hashes + quote.len(), &close, hashes == 0, hashes == 0)
    }

    fn dart_string(&mut self) -> bool {
        let raw = usize::from(self.b[self.i] == b'r');
        let q = self.at(raw);
        if q != b'"' && q != b'\'' {
            return false;
        }
        let long = self.at(raw + 1) == q && self.at(raw + 2) == q;
        let one = if q == b'"' { "\"" } else { "'" };
        let close = one.repeat(if long { 3 } else { 1 });
        self.literal(raw + close.len(), &close, raw == 0, raw == 0)
    }

    fn zig_string(&mut self) -> bool {
        match self.b[self.i] {
            b'"' => self.literal(1, "\"", true, false),
            b'\'' => self.literal(1, "'", true, false),
            b'\\' if self.at(1) == b'\\' => {
                let line = self.line;
                let mut text = String::new();
                while self.starts("\\\\") {
                    let rest = &self.src[self.i + 2..];
                    let end = rest.find('\n').unwrap_or(rest.len());
                    text.push_str(&rest[..end]);
                    text.push('\n');
                    self.i += 2 + end;
                    // Go on when the next line continues the string.
                    let tail = &self.src[self.i..];
                    let skipped = tail.len() - tail.trim_start().len();
                    if !tail.trim_start().starts_with("\\\\") {
                        break;
                    }
                    self.line += tail[..skipped].matches('\n').count() as u32;
                    self.i += skipped;
                }
                self.push(K::Str, text.trim_end_matches('\n'), line);
                true
            }
            _ => false,
        }
    }

    fn php_string(&mut self) -> bool {
        match self.b[self.i] {
            b'\'' => self.literal(1, "'", true, false),
            b'"' => self.literal(1, "\"", true, true),
            b'<' if self.starts("<<<") => {
                let rest = &self.src[self.i + 3..];
                let head = rest.lines().next().unwrap_or("");
                let mark = head.trim().trim_matches(['\'', '"']).to_owned();
                if mark.is_empty() || !mark.bytes().all(word) {
                    return false;
                }
                let line = self.line;
                let body_at = head.len() + 1;
                let mut end = rest.len();
                let mut off = body_at.min(rest.len());
                for l in rest[off..].split_inclusive('\n') {
                    if l.trim_start().starts_with(mark.as_str()) {
                        end = off + l.len() - l.trim_start().len();
                        break;
                    }
                    off += l.len();
                }
                let text = rest[body_at.min(end)..end].to_owned();
                self.line += rest[..end].matches('\n').count() as u32;
                self.i = (self.i + 3 + end + mark.len()).min(self.b.len());
                while self.i < self.b.len() && !self.src.is_char_boundary(self.i) {
                    self.i += 1;
                }
                self.push(K::Str, &text, line);
                true
            }
            _ => false,
        }
    }

    /// Read to `close`. The pieces are given when something is interpolated.
    fn quoted(&mut self, close: &str, esc: bool, interp: bool) -> (Option<Rc<[Tok]>>, String) {
        let mut parts: Vec<Tok> = Vec::new();
        let mut whole: Vec<u8> = Vec::new();
        let mut from = 0;
        while self.i < self.b.len() && !self.starts(close) {
            let c = self.b[self.i];
            if esc && c == b'\\' {
                if interp && self.d == Dialect::Swift && self.at(1) == b'(' {
                    self.i += 2;
                    let inner = self.nested(b'(', b')');
                    self.hole(&mut parts, &mut whole, &mut from, inner);
                } else {
                    self.escape(&mut whole);
                }
                continue;
            }
            if interp && c == b'$' && matches!(self.d, Dialect::Dart | Dialect::Php) {
                if self.at(1) == b'{' {
                    self.i += 2;
                    let inner = self.nested(b'{', b'}');
                    self.hole(&mut parts, &mut whole, &mut from, inner);
                    continue;
                }
                if word_start(self.at(1)) {
                    let start = self.i + usize::from(self.d == Dialect::Dart);
                    self.i += 1;
                    while word(self.at(0)) {
                        self.i += 1;
                    }
                    let inner = lex_part(self.d, &self.src[start..self.i], self.line);
                    self.hole(&mut parts, &mut whole, &mut from, inner);
                    continue;
                }
            }
            if interp && c == b'{' && self.at(1) == b'$' && self.d == Dialect::Php {
                self.i += 1;
                let inner = self.nested(b'{', b'}');
                self.hole(&mut parts, &mut whole, &mut from, inner);
                continue;
            }
            self.line += u32::from(c == b'\n');
            whole.push(c);
            self.i += 1;
        }
        self.i = (self.i + close.len()).min(self.b.len());
        let text = String::from_utf8_lossy(&whole).into_owned();
        if parts.is_empty() {
            return (None, text);
        }
        parts.push(self.piece(K::Str, &String::from_utf8_lossy(&whole[from..]), None));
        (Some(Rc::from(parts)), text)
    }

    fn piece(&self, k: K, s: &str, sub: Option<Rc<[Tok]>>) -> Tok {
        Tok {
            k,
            s: Rc::from(s),
            sub,
            line: self.line,
            nl: false,
            sp: false,
            doc: None,
        }
    }

    fn hole(&self, parts: &mut Vec<Tok>, whole: &mut Vec<u8>, from: &mut usize, inner: Vec<Tok>) {
        let before = String::from_utf8_lossy(&whole[*from..]).into_owned();
        parts.push(self.piece(K::Str, &before, None));
        whole.extend_from_slice(b"{}");
        *from = whole.len();
        parts.push(self.piece(K::G, "(", Some(Rc::from(inner))));
    }

    /// Tokens up to the bracket that closes an interpolation.
    fn nested(&mut self, open: u8, close: u8) -> Vec<Tok> {
        let start = self.i;
        let mut depth = 1;
        let mut quote = 0u8;
        while self.i < self.b.len() {
            let c = self.b[self.i];
            if quote != 0 {
                if c == b'\\' {
                    self.i += 1;
                } else if c == quote {
                    quote = 0;
                }
            } else if c == b'"' || c == b'\'' {
                quote = c;
            } else if c == open {
                depth += 1;
            } else if c == close {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            self.i += 1;
        }
        let end = self.i.min(self.b.len());
        self.i = (end + 1).min(self.b.len());
        let part = self.src.get(start..end).unwrap_or("");
        lex_inside(self.d, part, self.line, self.level + self.stack.len())
    }

    fn escape(&mut self, out: &mut Vec<u8>) {
        let c = self.at(1);
        self.i += 2;
        match c {
            b'n' => out.push(b'\n'),
            b't' => out.push(b'\t'),
            b'r' => out.push(b'\r'),
            b'0' => out.push(0),
            b'x' | b'u' if self.d != Dialect::Php => {
                let braces = self.at(0) == b'{';
                self.i += usize::from(braces);
                let most = if braces {
                    8
                } else if c == b'x' {
                    2
                } else {
                    4
                };
                let start = self.i;
                while self.i - start < most && self.at(0).is_ascii_hexdigit() {
                    self.i += 1;
                }
                let code = u32::from_str_radix(&self.src[start..self.i], 16).ok();
                if let Some(ch) = code.and_then(char::from_u32) {
                    out.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
                }
                self.i += usize::from(braces && self.at(0) == b'}');
            }
            b'\n' => {
                self.line += 1;
                while matches!(self.at(0), b' ' | b'\t' | b'\n' | b'\r') {
                    self.line += u32::from(self.at(0) == b'\n');
                    self.i += 1;
                }
            }
            b'\\' | b'"' | b'\'' | b'/' | b'$' => out.push(c),
            0 => {}
            _ => {
                // PHP keeps an escape it does not know, which patterns rely on.
                if self.d == Dialect::Php {
                    out.push(b'\\');
                }
                out.push(c);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(d: Dialect, src: &str) -> String {
        show(&lex(d, src).toks)
    }

    #[test]
    fn rust_lifetimes_chars_and_raw_strings() {
        let toks = lex(
            Dialect::Rust,
            "fn f<'a>(x: &'a str) { let c = 'x'; r#\"/a\"b\"# }",
        )
        .toks;
        let body = toks.last().map(|t| t.kids().to_vec()).unwrap_or_default();
        assert_eq!(body.last().and_then(Tok::text), Some("/a\"b"));
        assert!(toks.iter().any(|t| t.is("'a")));
        assert_eq!(
            flat(Dialect::Rust, "b'\\n' '\\'' 'é'"),
            "\"\n\" \"'\" \"é\""
        );
    }

    #[test]
    fn a_hundred_thousand_brackets_are_read_and_the_deepest_left_out() {
        const DEEP: usize = 100_000;
        fn depth(toks: &[Tok]) -> usize {
            toks.iter()
                .map(|t| usize::from(t.k == K::G) + depth(t.kids()))
                .max()
                .unwrap_or(0)
        }
        for d in [
            Dialect::Rust,
            Dialect::Swift,
            Dialect::Dart,
            Dialect::Cpp,
            Dialect::Zig,
            Dialect::Php,
        ] {
            for (open, close) in [("(", ")"), ("[", "]"), ("{", "}"), ("({[", "]})")] {
                let src = format!("a {}1{} z", open.repeat(DEEP), close.repeat(DEEP));
                let toks = lex_part(d, &src, 1);
                // What stands behind the brackets is still in its place.
                assert_eq!(toks.len(), 3, "{d:?} {open}");
                assert!(toks[2].is("z"), "{d:?} {open}");
                assert_eq!(depth(&toks), MAX_NEST, "{d:?} {open}");
            }
            // Never closed, closed by another bracket, and closed too often.
            assert_eq!(depth(&lex_part(d, &"(".repeat(DEEP), 1)), MAX_NEST);
            let wrong = format!("{}{}", "[".repeat(DEEP), ")".repeat(DEEP));
            assert_eq!(depth(&lex_part(d, &wrong, 1)), MAX_NEST);
            assert!(lex_part(d, &format!("{} z", ")".repeat(DEEP)), 1)[0].is("z"));
        }
        let holes = format!("{}a", "\"\\(".repeat(DEEP));
        assert!(depth(&lex_part(Dialect::Swift, &holes, 1)) <= MAX_NEST + 1);
        let holes = format!("{}a", "\"${".repeat(DEEP));
        assert!(depth(&lex_part(Dialect::Dart, &holes, 1)) <= MAX_NEST + 1);
    }

    #[test]
    fn documentation_is_kept_with_the_next_token() {
        let toks = lex(
            Dialect::Rust,
            "/// Lists.\n/// All.\n#[get(\"/\")]\nfn a() {}",
        )
        .toks;
        assert_eq!(toks[0].doc.as_deref(), Some("Lists.\nAll."));
    }

    #[test]
    fn interpolation_is_split_into_pieces() {
        for (d, src) in [
            (Dialect::Swift, "\"/a/\\(b)/c\""),
            (Dialect::Dart, "'/a/${b}/c'"),
            (Dialect::Dart, "'/a/$b/c'"),
            (Dialect::Php, "\"/a/{$b}/c\""),
        ] {
            let toks = lex_part(d, src, 1);
            assert_eq!(toks.len(), 1, "{src}");
            let kids = toks[0].kids();
            assert_eq!(kids.len(), 3, "{src}");
            assert_eq!(&*kids[0].s, "/a/", "{src}");
            assert_eq!(&*kids[2].s, "/c", "{src}");
        }
    }

    #[test]
    fn cpp_raw_strings_suffixes_and_definitions() {
        let lexed = lex(
            Dialect::Cpp,
            "#define BASE \"/v1\"\n#if 0\nx\n#endif\nf(R\"(/n/(\\d+))\", \"GET\"_method);",
        );
        assert_eq!(lexed.defines[0].0, "BASE");
        assert_eq!(lexed.defines[0].1[0].text(), Some("/v1"));
        let args = lexed.toks[1].kids();
        assert_eq!(args[0].text(), Some("/n/(\\d+)"));
        assert_eq!(args[2].text(), Some("GET"));
        assert_eq!(lexed.toks[0].line, 5);
    }

    #[test]
    fn unbalanced_brackets_do_not_lose_the_rest() {
        assert_eq!(flat(Dialect::Cpp, "a ) b ( c [ d ) e"), "a b ( c [ d]) e");
    }

    #[test]
    fn zig_names_and_long_strings() {
        let toks = lex(Dialect::Zig, "pub fn @\"GET /\"() \\\\one\n  \\\\two\n;").toks;
        assert_eq!(toks[2].id(), Some("GET /"));
        assert_eq!(toks[4].text(), Some("one\ntwo"));
    }

    #[test]
    fn php_starts_at_its_tag() {
        let toks = lex(Dialect::Php, "<html>\n<?php # note\nuse App\\Http\\A;").toks;
        assert_eq!(toks[0].line, 3);
        assert_eq!(toks[1].id(), Some("App\\Http\\A"));
    }
}
