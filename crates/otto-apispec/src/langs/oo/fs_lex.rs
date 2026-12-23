//! Words of F# source, with the columns its layout rules need.

use super::text::{dedent, unescape};

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Kind {
    Id,
    Op,
    /// Text pieces and the source between braces.
    Str(Vec<Part>),
    Int(i64),
    Float,
    /// Brackets, commas and semicolons.
    Mark,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Part {
    Text(String),
    Code(String),
}

#[derive(Debug, Clone)]
pub(crate) struct Tok {
    pub kind: Kind,
    pub text: String,
    pub line: u32,
    /// Counted from 1.
    pub col: u32,
    /// The first word of its line.
    pub first: bool,
    /// Follows the word before it without a space.
    pub glued: bool,
    /// The `///` comment above it.
    pub doc: Option<String>,
}

const OPS: &str = "!%&*+-./<=>?@^|~:$";

struct Lexer {
    chars: Vec<char>,
    i: usize,
    line: u32,
    start: usize,
    first: bool,
    doc: Vec<String>,
    out: Vec<Tok>,
}

pub(crate) fn words(source: &str) -> Vec<Tok> {
    let mut lexer = Lexer {
        chars: source.trim_start_matches('\u{feff}').chars().collect(),
        i: 0,
        line: 1,
        start: 0,
        first: true,
        doc: Vec::new(),
        out: Vec::new(),
    };
    while lexer.i < lexer.chars.len() {
        lexer.one();
    }
    lexer.out
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '\''
}

/// `$"%s{name}"` states the kind of a hole in front of it.
fn without_format(text: &mut String) {
    let Some(at) = text.rfind('%') else { return };
    let format = &text[at + 1..];
    let kind = format.trim_start_matches(|c: char| c.is_ascii_digit() || ".+-".contains(c));
    if kind.len() == 1 && kind.starts_with(|c: char| c.is_ascii_alphabetic()) {
        text.truncate(at);
    }
}

impl Lexer {
    fn at(&self, ahead: usize) -> char {
        self.chars.get(self.i + ahead).copied().unwrap_or('\0')
    }

    fn sees(&self, text: &str) -> bool {
        text.chars().enumerate().all(|(n, c)| self.at(n) == c)
    }

    /// Step over one character, counting lines.
    fn step(&mut self) {
        if self.at(0) == '\n' {
            self.line += 1;
            self.start = self.i + 1;
            self.first = true;
        }
        self.i += 1;
    }

    fn push(&mut self, kind: Kind, text: String, (from, line, start): (usize, u32, usize)) {
        let glued = from > 0 && !self.chars[from - 1].is_whitespace() && !self.first;
        let doc = (!self.doc.is_empty()).then(|| {
            let text = self.doc.join("\n");
            let text = text.replace("<summary>", "").replace("</summary>", "");
            dedent(text.trim())
        });
        self.doc.clear();
        self.out.push(Tok {
            kind,
            text,
            line,
            col: u32::try_from(from - start + 1).unwrap_or(u32::MAX),
            first: self.first,
            glued,
            doc,
        });
        self.first = false;
    }

    fn one(&mut self) {
        let c = self.at(0);
        if c.is_whitespace() {
            self.step();
            return;
        }
        if self.sees("//") {
            let from = self.i;
            while self.i < self.chars.len() && self.at(0) != '\n' {
                self.i += 1;
            }
            let text: String = self.chars[from..self.i].iter().collect();
            if let Some(doc) = text.strip_prefix("///") {
                self.doc.push(doc.trim().to_owned());
            }
            return;
        }
        if self.sees("(*") && !self.sees("(*)") {
            let mut depth = 0;
            while self.i < self.chars.len() {
                if self.sees("(*") {
                    depth += 1;
                    self.i += 2;
                } else if self.sees("*)") {
                    depth -= 1;
                    self.i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    let first = self.first;
                    self.step();
                    self.first |= first;
                }
            }
            return;
        }
        // `#if`, `#nowarn`, `#r`.
        if c == '#' && self.first && self.at(1).is_alphabetic() {
            while self.i < self.chars.len() && self.at(0) != '\n' {
                self.i += 1;
            }
            return;
        }
        let from = (self.i, self.line, self.start);
        if c == '"' || (matches!(c, '$' | '@') && self.string_ahead()) {
            self.string(from);
        } else if c.is_ascii_digit() {
            self.number(from);
        } else if c == '\'' && self.character() {
            self.push(
                Kind::Str(vec![Part::Text(" ".to_owned())]),
                String::new(),
                from,
            );
        } else if self.sees("``") {
            self.i += 2;
            let begin = self.i;
            while self.i < self.chars.len() && !self.sees("``") {
                self.i += 1;
            }
            let text: String = self.chars[begin..self.i].iter().collect();
            self.i += 2;
            self.push(Kind::Id, text, from);
        } else if is_word(c) {
            self.word(from);
        } else {
            self.symbol(from);
        }
    }

    fn word(&mut self, from: (usize, u32, usize)) {
        while is_word(self.at(0)) {
            self.i += 1;
        }
        let mut text: String = self.chars[from.0..self.i].iter().collect();
        let bang = matches!(
            text.as_str(),
            "let" | "use" | "do" | "return" | "yield" | "match" | "and"
        );
        if bang && self.at(0) == '!' && self.at(1) != '=' {
            text.push('!');
            self.i += 1;
        }
        self.push(Kind::Id, text, from);
    }

    fn symbol(&mut self, from: (usize, u32, usize)) {
        const PAIRS: &[&str] = &["[<", ">]", "[|", "|]", "{|", "|}"];
        // `[<` only opens an attribute when a name follows.
        let pair = PAIRS.iter().find(|p| {
            self.sees(p)
                && (**p != "[<" || self.at(2).is_alphabetic() || self.at(2).is_whitespace())
        });
        if let Some(pair) = pair {
            self.i += 2;
            self.push(Kind::Mark, (*pair).to_owned(), from);
            return;
        }
        let c = self.at(0);
        if OPS.contains(c) {
            while OPS.contains(self.at(0)) && self.at(0) != '\0' {
                let closes = ["|]", "|}", ">]"].iter().any(|p| self.sees(p));
                if closes && self.i > from.0 {
                    break;
                }
                self.i += 1;
            }
            let text: String = self.chars[from.0..self.i].iter().collect();
            self.push(Kind::Op, text, from);
            return;
        }
        self.i += 1;
        self.push(Kind::Mark, c.to_string(), from);
    }

    /// Whether a character literal is here; steps over it.
    fn character(&mut self) -> bool {
        if self.at(1) == '\\' {
            let end = (2..12).find(|n| self.at(*n) == '\'' && *n > 2);
            if let Some(end) = end {
                self.i += end + 1;
                return true;
            }
            return false;
        }
        if self.at(2) == '\'' {
            self.i += 3;
            return true;
        }
        false
    }

    fn number(&mut self, from: (usize, u32, usize)) {
        let mut float = false;
        while self.at(0).is_ascii_alphanumeric()
            || self.at(0) == '_'
            || (self.at(0) == '.' && self.at(1).is_ascii_digit())
        {
            float |= self.at(0) == '.';
            self.i += 1;
        }
        let text: String = self.chars[from.0..self.i].iter().collect();
        let plain = text.replace('_', "");
        let digits = plain.trim_end_matches(|c: char| c.is_ascii_alphabetic());
        let kind = match digits.parse::<i64>() {
            Ok(n) if !float && !plain.starts_with("0x") => Kind::Int(n),
            _ => Kind::Float,
        };
        self.push(kind, text, from);
    }

    fn string_ahead(&self) -> bool {
        let mut n = 0;
        while matches!(self.at(n), '$' | '@') {
            n += 1;
        }
        self.at(n) == '"'
    }

    fn string(&mut self, from: (usize, u32, usize)) {
        let mut holes = 0;
        let mut verbatim = false;
        while self.at(0) != '"' {
            holes += usize::from(self.at(0) == '$');
            verbatim |= self.at(0) == '@';
            self.i += 1;
        }
        let triple = self.sees("\"\"\"");
        self.i += if triple { 3 } else { 1 };
        let first = self.first;
        let mut parts: Vec<Part> = Vec::new();
        let mut text = String::new();
        while self.i < self.chars.len() {
            let c = self.at(0);
            if triple && self.sees("\"\"\"") {
                self.i += 3;
                break;
            }
            if !triple && c == '"' {
                if verbatim && self.at(1) == '"' {
                    text.push('"');
                    self.i += 2;
                    continue;
                }
                self.i += 1;
                break;
            }
            if !triple && !verbatim && c == '\\' {
                text.push(c);
                text.push(self.at(1));
                self.i += 1;
                self.step();
                continue;
            }
            if holes > 0 && c == '{' {
                if self.at(1) == '{' && holes == 1 {
                    text.push('{');
                    self.i += 2;
                    continue;
                }
                self.i += holes;
                let code = self.hole(holes);
                without_format(&mut text);
                parts.push(Part::Text(std::mem::take(&mut text)));
                parts.push(Part::Code(code));
                continue;
            }
            if holes == 1 && c == '}' && self.at(1) == '}' {
                text.push('}');
                self.i += 2;
                continue;
            }
            text.push(c);
            self.step();
        }
        parts.push(Part::Text(text));
        if !triple && !verbatim {
            for part in &mut parts {
                if let Part::Text(t) = part {
                    *t = unescape(t);
                }
            }
        }
        self.first = first;
        self.push(Kind::Str(parts), String::new(), from);
    }

    /// The code of a hole, up to its closing brace.
    fn hole(&mut self, braces: usize) -> String {
        let begin = self.i;
        let mut depth = 0;
        while self.i < self.chars.len() {
            match self.at(0) {
                '{' | '(' | '[' => depth += 1,
                '}' if depth == 0 => break,
                '}' | ')' | ']' => depth -= 1,
                _ => {}
            }
            self.step();
        }
        let code: String = self.chars[begin..self.i].iter().collect();
        for _ in 0..braces {
            if self.at(0) == '}' {
                self.i += 1;
            }
        }
        code
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_know_their_place() {
        let toks = words("let app =\n    GET >=> route \"/a\" // x\n");
        let texts: Vec<&str> = toks.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(texts, ["let", "app", "=", "GET", ">=>", "route", ""]);
        assert_eq!((toks[3].line, toks[3].col, toks[3].first), (2, 5, true));
        assert_eq!(toks[6].kind, Kind::Str(vec![Part::Text("/a".to_owned())]));
    }

    #[test]
    fn attributes_characters_and_generics() {
        let texts: Vec<String> = words("[<Route(\"x\")>] f<'T> 'a' x.[0]")
            .into_iter()
            .map(|t| t.text)
            .collect();
        assert_eq!(
            texts,
            ["[<", "Route", "(", "", ")", ">]", "f", "<", "'T", ">", "", "x", ".", "[", "0", "]"]
        );
    }
}
