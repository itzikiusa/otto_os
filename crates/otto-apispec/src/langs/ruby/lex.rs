//! Tokens of Ruby.

use std::rc::Rc;

use crate::langs::tokens::lex::{Tok, K};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum T {
    Id,
    /// `name:` in front of a value.
    Label,
    Sym,
    Str,
    Regex,
    /// `%w[a b]`
    Words,
    Num,
    Op,
    /// The end of a statement.
    Nl,
}

/// A part of a string: text, or code between `#{` and `}`.
#[derive(Clone, Debug)]
pub(super) enum Piece {
    Text(String),
    Code(Vec<Rt>),
}

#[derive(Clone, Debug)]
pub(super) struct Rt {
    pub t: T,
    pub s: String,
    pub parts: Vec<Piece>,
    pub line: u32,
    /// Something separates it from the token before.
    pub sp: bool,
    /// The comment above it.
    pub doc: Option<Rc<str>>,
}

impl Rt {
    pub fn op(&self, text: &str) -> bool {
        self.t == T::Op && self.s == text
    }

    pub fn word(&self, text: &str) -> bool {
        self.t == T::Id && self.s == text
    }
}

pub(super) const KEYWORDS: &[&str] = &[
    "if", "unless", "while", "until", "and", "or", "then", "do", "rescue", "ensure", "end", "in",
    "else", "elsif", "when",
];

const OPS: &[&str] = &[
    "**=", "<=>", "===", "...", "<<=", ">>=", "&&=", "||=", "&.", "**", "==", "!=", ">=", "<=",
    "&&", "||", "=~", "!~", "..", "::", "+=", "-=", "*=", "/=", "%=", "|=", "&=", "^=", "<<", ">>",
    "->", "=>",
];

struct Lx<'a> {
    src: &'a str,
    b: &'a [u8],
    i: usize,
    line: u32,
    sp: bool,
    doc: String,
    /// Where the text goes on behind the here-documents of this line.
    resume: Option<(usize, u32)>,
    out: Vec<Rt>,
    /// Strings around this code.
    level: u32,
}

/// Strings in the code of strings that are read.
const MAX_LEVEL: u32 = 30;

pub(super) fn lex(src: &str, line: u32) -> Vec<Rt> {
    inside(src, line, 0)
}

fn inside(src: &str, line: u32, level: u32) -> Vec<Rt> {
    let mut lx = Lx {
        src,
        b: src.as_bytes(),
        i: 0,
        line,
        sp: false,
        doc: String::new(),
        resume: None,
        out: Vec::new(),
        level,
    };
    while lx.i < lx.b.len() {
        if !lx.one() {
            break;
        }
    }
    lx.out
}

fn wordy(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80
}

impl Lx<'_> {
    fn at(&self, n: usize) -> u8 {
        self.b.get(self.i + n).copied().unwrap_or(0)
    }

    fn push(&mut self, t: T, s: &str, line: u32) {
        let doc = Some(std::mem::take(&mut self.doc)).filter(|d| !d.is_empty() && t != T::Nl);
        self.out.push(Rt {
            t,
            s: s.to_owned(),
            parts: Vec::new(),
            line,
            sp: self.sp,
            doc: doc.map(|d| Rc::from(d.trim())),
        });
        self.sp = false;
    }

    /// Whether the last token ends a value, so that `/` divides it.
    fn after_value(&self) -> bool {
        self.out.last().is_some_and(|t| match t.t {
            T::Id => !KEYWORDS.contains(&t.s.as_str()) && !matches!(t.s.as_str(), "return" | "not"),
            T::Op => matches!(t.s.as_str(), ")" | "]" | "}"),
            T::Nl | T::Label => false,
            _ => true,
        })
    }

    /// Whether a sign that can also be an operator starts a value here.
    fn starts_value(&self, next: u8) -> bool {
        if !self.after_value() {
            return true;
        }
        let named = self.out.last().is_some_and(|t| t.t == T::Id);
        named && self.sp && !next.is_ascii_whitespace() && next != b'='
    }

    fn newline(&mut self) {
        self.i += 1;
        self.line += 1;
        if let Some((to, line)) = self.resume.take() {
            self.i = to;
            self.line = line;
        }
        let open = self.out.last().is_none_or(|t| match t.t {
            T::Nl => true,
            T::Op => !matches!(t.s.as_str(), ")" | "]" | "}" | "?" | "!" | "|"),
            _ => false,
        });
        if open {
            return;
        }
        // A chain goes on with `.name` on the next line.
        let mut rest = self.src.get(self.i..).unwrap_or("").trim_start();
        while rest.starts_with('#') {
            rest = rest.split_once('\n').map_or("", |(_, r)| r).trim_start();
        }
        let chained = rest.starts_with("&.") || (rest.starts_with('.') && !rest.starts_with(".."));
        if !chained {
            self.push(T::Nl, "\n", self.line - 1);
        }
    }

    /// Gives whether there is more to read.
    fn one(&mut self) -> bool {
        let c = self.at(0);
        let line = self.line;
        let first = self.i == 0 || self.b[self.i - 1] == b'\n';
        if first {
            if self.src[self.i..].starts_with("=begin") {
                let end = self.src[self.i..]
                    .find("\n=end")
                    .map_or(self.b.len(), |e| self.i + e + 5);
                self.line += self.src[self.i..end].matches('\n').count() as u32;
                self.i = end;
                return true;
            }
            if self.src[self.i..].starts_with("__END__") {
                return false;
            }
        }
        match c {
            b'\n' => {
                self.newline();
                self.sp = true;
            }
            b' ' | b'\t' | b'\r' => {
                self.i += 1;
                self.sp = true;
            }
            b'\\' if self.at(1) == b'\n' => {
                self.i += 2;
                self.line += 1;
                self.sp = true;
            }
            b'#' => {
                let end = self.src[self.i..]
                    .find('\n')
                    .map_or(self.b.len(), |e| self.i + e);
                let text = self.src[self.i..end].trim_start_matches('#').trim();
                let alone = self
                    .out
                    .last()
                    .is_none_or(|t| t.line != line || t.t == T::Nl);
                if alone && !text.starts_with("frozen_string") && !text.starts_with("rubocop") {
                    self.doc.push_str(text);
                    self.doc.push('\n');
                }
                self.i = end;
            }
            b'"' | b'`' => {
                self.i += 1;
                self.quoted(c, c, true, T::Str);
                self.maybe_label();
            }
            b'\'' => {
                self.i += 1;
                self.quoted(c, c, false, T::Str);
                self.maybe_label();
            }
            b':' if self.at(1) == b'"' || self.at(1) == b'\'' => {
                let q = self.at(1);
                self.i += 2;
                self.quoted(q, q, q == b'"', T::Sym);
            }
            b':' if wordy(self.at(1)) && !self.at(1).is_ascii_digit() => {
                self.i += 1;
                let word = self.name();
                self.push(T::Sym, &word, line);
            }
            b'/' if self.starts_value(self.at(1)) => {
                self.i += 1;
                self.quoted(b'/', b'/', true, T::Regex);
                self.flags();
            }
            b'%' if self.percent() => {}
            b'<' if self.heredoc() => {}
            b'0'..=b'9' => {
                let start = self.i;
                while wordy(self.at(0)) || (self.at(0) == b'.' && self.at(1).is_ascii_digit()) {
                    self.i += 1;
                }
                let text = self.src[start..self.i].replace('_', "");
                self.push(T::Num, &text, line);
            }
            b'@' | b'$' => {
                let start = self.i;
                self.i += 1;
                while wordy(self.at(0)) || self.at(0) == b'@' {
                    self.i += 1;
                }
                if self.i == start + 1 {
                    self.i += 1;
                }
                let end = self.i.min(self.b.len());
                let text = self.src.get(start..end).unwrap_or("$").to_owned();
                self.push(T::Id, &text, line);
            }
            _ if wordy(c) => {
                let word = self.name();
                let label = self.at(0) == b':' && self.at(1) != b':' && !word.is_empty();
                let choice = self.out.last().is_some_and(|t| t.op("?"));
                if label && !choice {
                    self.i += 1;
                    self.push(T::Label, &word, line);
                    self.sp = true;
                } else {
                    self.push(T::Id, &word, line);
                }
            }
            _ => {
                let rest = &self.src[self.i..];
                let op = OPS.iter().find(|op| rest.starts_with(**op));
                let len = op.map_or_else(
                    || rest.chars().next().map_or(1, char::len_utf8),
                    |op| op.len(),
                );
                let text = if c == b';' { "\n" } else { &rest[..len] }.to_owned();
                self.i += len;
                self.push(if c == b';' { T::Nl } else { T::Op }, &text, line);
            }
        }
        true
    }

    fn name(&mut self) -> String {
        let start = self.i;
        while wordy(self.at(0)) {
            self.i += 1;
        }
        let mark = matches!(self.at(0), b'?' | b'!');
        if mark
            && (self.at(1) != b'=' || self.at(2) == b'=')
            && !(self.at(0) == b'?' && self.at(1) == b':')
        {
            self.i += 1;
        }
        self.src[start..self.i].to_owned()
    }

    /// `"name": value`
    fn maybe_label(&mut self) {
        let ends = self.at(0) == b':' && self.at(1) != b':';
        let choice = self.out.iter().rev().nth(1).is_some_and(|t| t.op("?"));
        if let (true, false, Some(last)) = (ends, choice, self.out.last_mut()) {
            last.t = T::Label;
            self.i += 1;
            self.sp = true;
        }
    }

    /// The letters after a pattern. With `x`, spaces and comments in the
    /// pattern say nothing.
    fn flags(&mut self) {
        let mut spaced = false;
        while self.at(0).is_ascii_lowercase() {
            spaced |= self.at(0) == b'x';
            self.i += 1;
        }
        let Some(last) = self.out.last_mut().filter(|t| spaced && t.parts.is_empty()) else {
            return;
        };
        let mut out = String::new();
        for line in last.s.lines() {
            let (mut quoted, mut set) = (false, false);
            for c in line.chars() {
                match c {
                    _ if quoted => {}
                    '#' if !set => break,
                    '[' => set = true,
                    ']' => set = false,
                    c if c.is_whitespace() && !set => continue,
                    _ => {}
                }
                quoted = c == '\\' && !quoted;
                out.push(c);
            }
        }
        last.s = out;
    }

    /// The rest of a string up to its closing sign.
    fn quoted(&mut self, open: u8, close: u8, interp: bool, t: T) {
        let line = self.line;
        let mut parts = Vec::new();
        let mut text: Vec<u8> = Vec::new();
        let mut depth = 0;
        while self.i < self.b.len() {
            let c = self.at(0);
            if c == b'\\' {
                let next = self.at(1);
                if t == T::Regex {
                    if next != b'/' {
                        text.push(c);
                    }
                    text.push(next);
                } else {
                    text.push(match next {
                        b'n' if interp => b'\n',
                        b't' if interp => b'\t',
                        _ => next,
                    });
                }
                self.line += u32::from(next == b'\n');
                self.i += 2;
                continue;
            }
            if interp && c == b'#' && self.at(1) == b'{' {
                parts.push(Piece::Text(String::from_utf8_lossy(&text).into_owned()));
                text.clear();
                parts.push(self.code());
                continue;
            }
            if c == close && depth == 0 {
                self.i += 1;
                break;
            }
            if open != close {
                depth += i32::from(c == open) - i32::from(c == close);
            }
            self.line += u32::from(c == b'\n');
            text.push(c);
            self.i += 1;
        }
        let whole = String::from_utf8_lossy(&text).into_owned();
        if !parts.is_empty() {
            parts.push(Piece::Text(whole.clone()));
        }
        self.push(t, &whole, line);
        if let Some(last) = self.out.last_mut() {
            last.parts = parts;
        }
    }

    /// `#{..}` inside a string.
    fn code(&mut self) -> Piece {
        self.i += 2;
        let start = self.i;
        let line = self.line;
        let mut depth = 1;
        while self.i < self.b.len() {
            match self.at(0) {
                b'{' => depth += 1,
                b'}' => depth -= 1,
                b'\n' => self.line += 1,
                _ => {}
            }
            self.i += 1;
            if depth == 0 {
                break;
            }
        }
        let end = self.i.saturating_sub(1).max(start);
        let code = self.src.get(start..end).filter(|_| self.level < MAX_LEVEL);
        Piece::Code(inside(code.unwrap_or(""), line, self.level + 1))
    }

    /// `%w[..]`, `%i[..]`, `%r{..}`, `%q(..)`, `%(..)`
    fn percent(&mut self) -> bool {
        let kind = self.at(1);
        let at = if kind.is_ascii_alphabetic() { 2 } else { 1 };
        let open = self.at(at);
        let close = match open {
            b'(' => b')',
            b'[' => b']',
            b'{' => b'}',
            b'<' => b'>',
            b'|' | b'!' | b'/' if at == 2 => open,
            _ => return false,
        };
        if (at == 2 && !b"wWiIqQrsx".contains(&kind)) || !self.starts_value(kind) {
            return false;
        }
        self.i += at + 1;
        match kind {
            b'w' | b'W' | b'i' | b'I' => {
                self.quoted(open, close, false, T::Words);
                if let Some(last) = self.out.last_mut() {
                    let words = last.s.split_whitespace().map(|w| Piece::Text(w.to_owned()));
                    last.parts = words.collect();
                }
            }
            b'r' => {
                self.quoted(open, close, true, T::Regex);
                self.flags();
            }
            _ => self.quoted(open, close, !matches!(kind, b'q' | b's'), T::Str),
        }
        true
    }

    /// `<<~NAME`: the text starts on the next line.
    fn heredoc(&mut self) -> bool {
        let rest = &self.src[self.i..];
        let Some(rest) = rest.strip_prefix("<<") else {
            return false;
        };
        let (dash, rest) = match rest.strip_prefix(['~', '-']) {
            Some(r) => (true, r),
            None => (false, rest),
        };
        let quote = rest.chars().next().filter(|c| matches!(c, '\'' | '"'));
        let inner = quote.map_or(rest, |q| rest.trim_start_matches(q));
        let len = inner.bytes().take_while(|c| wordy(*c)).count();
        let name = &inner[..len];
        let upper = name.starts_with(|c: char| c.is_ascii_uppercase());
        if name.is_empty() || !(upper && (dash || !self.after_value())) {
            return false;
        }
        let line = self.line;
        let used = 2 + usize::from(dash) + len + 2 * usize::from(quote.is_some());
        let (from, from_line) = self.resume.unwrap_or_else(|| {
            let end = self.src[self.i..]
                .find('\n')
                .map_or(self.b.len(), |e| self.i + e + 1);
            (end, self.line + 1)
        });
        let mut at = from;
        let mut count = from_line;
        let mut text = String::new();
        for l in self.src.get(from..).unwrap_or("").split_inclusive('\n') {
            at += l.len();
            count += 1;
            if l.trim() == name {
                break;
            }
            text.push_str(l.trim_start());
        }
        self.resume = Some((at, count));
        self.i += used;
        self.push(T::Str, &text, line);
        true
    }
}

/// The words and texts of some tokens, for the search for logins. What Ruby
/// frameworks call a scheme is written the way others write it.
pub(super) fn flat(toks: &[Rt]) -> Vec<Tok> {
    let mut out = Vec::new();
    for t in toks {
        let known = match t.s.as_str() {
            "authenticate_or_request_with_http_token"
            | "authenticate_with_http_token"
            | "doorkeeper_authorize!" => Some("Bearer".to_owned()),
            "authenticate_or_request_with_http_basic"
            | "authenticate_with_http_basic"
            | "http_basic_authenticate_with"
            | "Rack::Auth::Basic" => Some("Basic".to_owned()),
            s => s.strip_prefix("HTTP_").map(header),
        };
        let k = match (&known, t.t) {
            (Some(_), _) | (_, T::Str | T::Sym | T::Label | T::Regex) => K::Str,
            (_, T::Id) => K::Id,
            (_, T::Op) => K::P,
            _ => continue,
        };
        let one = |k: K, s: &str| Tok {
            k,
            s: Rc::from(s),
            sub: None,
            line: t.line,
            nl: false,
            sp: t.sp,
            doc: None,
        };
        out.push(one(k, known.as_deref().unwrap_or(&t.s)));
        if k == K::Id {
            // Calls need no brackets in Ruby.
            let mut group = one(K::G, "(");
            group.sub = Some(Rc::from(Vec::new()));
            out.push(group);
        }
        for part in &t.parts {
            if let Piece::Code(inner) = part {
                out.extend(flat(inner));
            }
        }
    }
    out
}

/// `X_API_KEY` as `X-Api-Key`.
pub(super) fn header(name: &str) -> String {
    let words = name.split('_').map(|w| {
        let (first, rest) = w.split_at(w.len().min(1));
        format!("{first}{}", rest.to_ascii_lowercase())
    });
    words.collect::<Vec<_>>().join("-")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(src: &str) -> Vec<String> {
        lex(src, 1)
            .iter()
            .map(|t| format!("{:?} {}", t.t, t.s.trim()))
            .collect()
    }

    #[test]
    fn strings_labels_and_patterns() {
        assert_eq!(
            show("get '/a', to: :b, id: /\\d+/ # x\nx = a / b"),
            [
                "Id get",
                "Str /a",
                "Op ,",
                "Label to",
                "Sym b",
                "Op ,",
                "Label id",
                "Regex \\d+",
                "Nl ",
                "Id x",
                "Op =",
                "Id a",
                "Op /",
                "Id b",
            ]
        );
        assert_eq!(show("%w[a b]\n  .each"), ["Words a b", "Op .", "Id each"]);
    }

    #[test]
    fn here_documents_and_code_in_strings() {
        let all = lex("x(<<~SQL, 1)\n  a\nSQL\n\"a#{b[1]}c\"", 1);
        assert_eq!(all[2].s, "a\n");
        assert_eq!(all[4].s, "1");
        let last = &all[all.len() - 1];
        assert_eq!((last.line, last.parts.len()), (4, 3));
    }
}
