//! Groovy tokens, as much of the language as a Jenkinsfile needs: identifiers,
//! numbers, the six string forms with their interpolation spans, operators,
//! newlines (statement ends) and comments (kept apart from the tokens).

use super::{Quote, Span, StrLit, SyntaxError, Token, TokenKind};

/// Identifiers after which a `/` starts a slashy string, not a division.
const SLASHY_AFTER: &[&str] = &["return", "in", "case", "assert", "throw", "else"];

pub(super) struct Lexed {
    pub tokens: Vec<Token>,
    pub comments: Vec<Span>,
    pub errors: Vec<SyntaxError>,
}

pub(super) fn lex(text: &str) -> Lexed {
    let mut lx = Lexer {
        s: text.as_bytes(),
        text,
        i: 0,
        out: Lexed {
            tokens: Vec::with_capacity(text.len() / 6),
            comments: Vec::new(),
            errors: Vec::new(),
        },
    };
    lx.run();
    lx.out
}

struct Lexer<'a> {
    s: &'a [u8],
    text: &'a str,
    i: usize,
    out: Lexed,
}

fn ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'$' || b >= 0x80
}

fn ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

impl Lexer<'_> {
    fn at(&self, k: usize) -> u8 {
        self.s.get(self.i + k).copied().unwrap_or(0)
    }

    fn starts(&self, p: &str) -> bool {
        self.s[self.i..].starts_with(p.as_bytes())
    }

    fn push(&mut self, kind: TokenKind, start: usize) {
        self.out.tokens.push(Token {
            kind,
            span: Span::new(start, self.i),
        });
    }

    fn error(&mut self, span: Span, message: impl Into<String>) {
        self.out.errors.push(SyntaxError {
            span,
            message: message.into(),
        });
    }

    /// A `/` here begins a slashy string: the previous token cannot end an operand.
    fn slashy_allowed(&self) -> bool {
        let Some(prev) = self.out.tokens.last() else {
            return true;
        };
        match &prev.kind {
            TokenKind::Ident => SLASHY_AFTER.contains(&prev.span.of(self.text)),
            TokenKind::Number | TokenKind::Str(_) => false,
            TokenKind::Op => !matches!(prev.span.of(self.text), ")" | "]" | "}"),
            TokenKind::Newline => true,
        }
    }

    fn run(&mut self) {
        if self.starts("#!") {
            let start = self.i;
            self.skip_line();
            self.out.comments.push(Span::new(start, self.i));
        }
        while self.i < self.s.len() {
            let b = self.at(0);
            let start = self.i;
            match b {
                b'\n' => {
                    self.i += 1;
                    self.push(TokenKind::Newline, start);
                }
                b' ' | b'\t' | b'\r' | 0x0c => self.i += 1,
                b'/' if self.at(1) == b'/' => {
                    self.skip_line();
                    self.out.comments.push(Span::new(start, self.i));
                }
                b'/' if self.at(1) == b'*' => {
                    match self.text[self.i + 2..].find("*/") {
                        Some(end) => self.i += 2 + end + 2,
                        None => {
                            self.i = self.s.len();
                            self.error(
                                Span::new(start, start + 2),
                                "This comment is never closed (missing `*/`).",
                            );
                        }
                    }
                    self.out.comments.push(Span::new(start, self.i));
                }
                b'\'' | b'"' => self.string(start),
                b'/' if self.slashy_allowed() && self.slashy(start) => {}
                b'$' if self.at(1) == b'/' => self.dollar_slashy(start),
                b'0'..=b'9' => {
                    self.number();
                    self.push(TokenKind::Number, start);
                }
                b if ident_start(b) => {
                    while self.i < self.s.len() && ident_char(self.at(0)) {
                        self.i += 1;
                    }
                    // Never split a UTF-8 sequence.
                    while !self.text.is_char_boundary(self.i) {
                        self.i += 1;
                    }
                    self.push(TokenKind::Ident, start);
                }
                b => {
                    let b1 = self.at(1);
                    let len = match b {
                        b'=' => {
                            if b1 == b'=' && self.at(2) == b'~' {
                                3
                            } else if matches!(b1, b'=' | b'~') {
                                2
                            } else {
                                1
                            }
                        }
                        b'<' => {
                            if b1 == b'=' && self.at(2) == b'>' {
                                3
                            } else if matches!(b1, b'=' | b'<') {
                                2
                            } else {
                                1
                            }
                        }
                        b'.' => {
                            if b1 == b'.' && self.at(2) == b'<' {
                                3
                            } else if matches!(b1, b'.' | b'@' | b'&') {
                                2
                            } else {
                                1
                            }
                        }
                        b'?' if matches!(b1, b'.' | b':') => 2,
                        b'*' if matches!(b1, b'.' | b'=' | b'*') => 2,
                        b'-' if matches!(b1, b'>' | b'-' | b'=') => 2,
                        b'!' if b1 == b'=' => 2,
                        b'>' if b1 == b'=' => 2,
                        b'&' if b1 == b'&' => 2,
                        b'|' if b1 == b'|' => 2,
                        b'+' if matches!(b1, b'+' | b'=') => 2,
                        b'/' if b1 == b'=' => 2,
                        b'%' if b1 == b'=' => 2,
                        b':' if b1 == b':' => 2,
                        0x00..=0x7f => 1,
                        _ => self.text[self.i..].chars().next().map_or(1, char::len_utf8),
                    };
                    self.i += len;
                    self.push(TokenKind::Op, start);
                }
            }
        }
    }

    fn skip_line(&mut self) {
        while self.i < self.s.len() && self.at(0) != b'\n' {
            self.i += 1;
        }
    }

    fn number(&mut self) {
        if self.at(0) == b'0' && matches!(self.at(1), b'x' | b'X' | b'b' | b'B') {
            self.i += 2;
        }
        let mut seen_dot = false;
        loop {
            let b = self.at(0);
            if b.is_ascii_alphanumeric() || b == b'_' {
                // An exponent sign: 1e-3.
                if matches!(b, b'e' | b'E')
                    && matches!(self.at(1), b'+' | b'-')
                    && self.at(2).is_ascii_digit()
                {
                    self.i += 2;
                }
                self.i += 1;
            } else if b == b'.' && !seen_dot && self.at(1).is_ascii_digit() {
                seen_dot = true;
                self.i += 1;
            } else {
                break;
            }
        }
    }

    /// `'…'`, `"…"`, `'''…'''`, `"""…"""`.
    fn string(&mut self, start: usize) {
        let q = self.at(0);
        let triple = self.at(1) == q && self.at(2) == q;
        let (quote, open) = match (q, triple) {
            (b'\'', false) => (Quote::Single, 1),
            (b'\'', true) => (Quote::TripleSingle, 3),
            (_, false) => (Quote::Double, 1),
            (_, true) => (Quote::TripleDouble, 3),
        };
        self.i += open;
        let inner_start = self.i;
        let mut interpolations = Vec::new();
        let interpolating = q == b'"';
        loop {
            if self.i >= self.s.len() {
                self.error(
                    Span::new(start, start + open),
                    "This string is never closed.",
                );
                let lit = StrLit {
                    quote,
                    span: Span::new(start, self.i),
                    inner: Span::new(inner_start, self.i),
                    interpolations,
                };
                self.push(TokenKind::Str(lit), start);
                return;
            }
            let b = self.at(0);
            if b == b'\\' {
                self.i += 2;
                continue;
            }
            if b == b'\n' && !triple {
                self.error(
                    Span::new(start, self.i),
                    "This string is never closed on its line.",
                );
                let lit = StrLit {
                    quote,
                    span: Span::new(start, self.i),
                    inner: Span::new(inner_start, self.i),
                    interpolations,
                };
                self.push(TokenKind::Str(lit), start);
                return;
            }
            if b == q && (!triple || (self.at(1) == q && self.at(2) == q)) {
                let inner = Span::new(inner_start, self.i);
                self.i += open;
                let span = Span::new(start, self.i);
                self.push(
                    TokenKind::Str(StrLit {
                        quote,
                        span,
                        inner,
                        interpolations,
                    }),
                    start,
                );
                return;
            }
            if interpolating && b == b'$' {
                if let Some(span) = self.interpolation() {
                    interpolations.push(span);
                    continue;
                }
            }
            self.i += 1;
        }
    }

    /// At a `$` inside an interpolating string: `${expr}` (balanced, nested strings
    /// skipped) or `$name.path`. Returns the whole span and leaves `i` after it.
    fn interpolation(&mut self) -> Option<Span> {
        let start = self.i;
        if self.at(1) == b'{' {
            let mut depth = 0usize;
            let mut j = self.i + 1;
            while j < self.s.len() {
                match self.s[j] {
                    b'{' => depth += 1,
                    b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            self.i = j + 1;
                            return Some(Span::new(start, self.i));
                        }
                    }
                    q @ (b'\'' | b'"') => {
                        j += 1;
                        while j < self.s.len() && self.s[j] != q && self.s[j] != b'\n' {
                            if self.s[j] == b'\\' {
                                j += 1;
                            }
                            j += 1;
                        }
                    }
                    b'\n' if depth == 0 => return None,
                    _ => {}
                }
                j += 1;
            }
            return None;
        }
        if !ident_start(self.at(1)) || self.at(1) == b'$' {
            return None;
        }
        let mut j = self.i + 1;
        loop {
            while j < self.s.len() && ident_char(self.s[j]) && self.s[j] != b'$' {
                j += 1;
            }
            // `$env.FOO`: a dot followed by an identifier continues the path.
            if j + 1 < self.s.len()
                && self.s[j] == b'.'
                && ident_start(self.s[j + 1])
                && self.s[j + 1] != b'$'
            {
                j += 1;
                continue;
            }
            break;
        }
        while !self.text.is_char_boundary(j) {
            j += 1;
        }
        self.i = j;
        Some(Span::new(start, j))
    }

    /// `/…/`: only when a closing `/` exists; otherwise the `/` is an operator.
    fn slashy(&mut self, start: usize) -> bool {
        let mut j = self.i + 1;
        let mut interpolations = Vec::new();
        if matches!(self.at(1), b' ' | b'=' | b'\n') {
            return false;
        }
        while j < self.s.len() {
            match self.s[j] {
                b'\\' => j += 2,
                b'/' => {
                    let inner = Span::new(self.i + 1, j);
                    self.i = j + 1;
                    let span = Span::new(start, self.i);
                    self.push(
                        TokenKind::Str(StrLit {
                            quote: Quote::Slashy,
                            span,
                            inner,
                            interpolations,
                        }),
                        start,
                    );
                    return true;
                }
                b'$' => {
                    let save = self.i;
                    self.i = j;
                    match self.interpolation() {
                        Some(span) => {
                            interpolations.push(span);
                            j = self.i;
                        }
                        None => j += 1,
                    }
                    self.i = save;
                }
                _ => j += 1,
            }
        }
        false
    }

    /// `$/…/$` (`$$` and `$/` escape).
    fn dollar_slashy(&mut self, start: usize) {
        self.i += 2;
        let inner_start = self.i;
        let mut interpolations = Vec::new();
        while self.i < self.s.len() {
            if self.starts("/$") {
                let inner = Span::new(inner_start, self.i);
                self.i += 2;
                let span = Span::new(start, self.i);
                self.push(
                    TokenKind::Str(StrLit {
                        quote: Quote::DollarSlashy,
                        span,
                        inner,
                        interpolations,
                    }),
                    start,
                );
                return;
            }
            if self.starts("$$") || self.starts("$/") {
                self.i += 2;
                continue;
            }
            if self.at(0) == b'$' {
                if let Some(span) = self.interpolation() {
                    interpolations.push(span);
                    continue;
                }
            }
            self.i += 1;
        }
        self.error(
            Span::new(start, start + 2),
            "This dollar-slashy string is never closed (missing `/$`).",
        );
        let lit = StrLit {
            quote: Quote::DollarSlashy,
            span: Span::new(start, self.i),
            inner: Span::new(inner_start, self.i),
            interpolations,
        };
        self.push(TokenKind::Str(lit), start);
    }
}
