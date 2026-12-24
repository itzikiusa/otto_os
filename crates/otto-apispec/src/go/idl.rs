//! Words of the small description languages next to Go code: go-zero's `.api`
//! files and Protocol Buffers.

use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Tok {
    Word(String),
    /// A quoted text, without its quotes.
    Text(String),
    /// Text between back quotes: a struct tag.
    Tag(String),
    Mark(char),
}

pub(super) struct Lexed {
    pub toks: Vec<(Tok, u32)>,
    /// Comments by the line they end on.
    pub comments: HashMap<u32, String>,
}

/// Split a file into words. With `paths`, `/a/:b` is one word.
pub(super) fn lex(src: &str, paths: bool) -> Lexed {
    let chars: Vec<char> = src.chars().collect();
    let mut toks = Vec::new();
    let mut comments: HashMap<u32, String> = HashMap::new();
    let mut line = 1u32;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if c == '\n' {
            line += 1;
            i += 1;
        } else if c.is_whitespace() {
            i += 1;
        } else if c == '/' && next == Some('/') {
            let start = i + 2;
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            let text: String = chars[start.min(i)..i].iter().collect();
            comments.insert(line, text.trim().to_owned());
        } else if c == '/' && next == Some('*') {
            let start = i + 2;
            i = start;
            while i < chars.len() && !(chars[i] == '*' && chars.get(i + 1) == Some(&'/')) {
                if chars[i] == '\n' {
                    line += 1;
                }
                i += 1;
            }
            let text: String = chars[start.min(i)..i].iter().collect();
            let text = text
                .lines()
                .map(|l| l.trim().trim_start_matches('*').trim())
                .collect::<Vec<_>>()
                .join("\n");
            comments.insert(line, text.trim().to_owned());
            i += 2;
        } else if c == '"' || c == '\'' || c == '`' {
            let at = line;
            let mut text = String::new();
            i += 1;
            while i < chars.len() && chars[i] != c {
                if chars[i] == '\n' {
                    line += 1;
                }
                if chars[i] == '\\' && c != '`' {
                    i += 1;
                }
                if let Some(ch) = chars.get(i) {
                    text.push(*ch);
                }
                i += 1;
            }
            i += 1;
            toks.push((
                if c == '`' {
                    Tok::Tag(text)
                } else {
                    Tok::Text(text)
                },
                at,
            ));
        } else if paths && c == '/' {
            let start = i;
            while i < chars.len() && !chars[i].is_whitespace() && !matches!(chars[i], '(' | ')') {
                i += 1;
            }
            toks.push((Tok::Word(chars[start..i].iter().collect()), line));
        } else if c.is_alphanumeric()
            || c == '_'
            || (c == '.' && next.is_some_and(char::is_alphabetic))
        {
            let start = i;
            while i < chars.len()
                && (chars[i].is_alphanumeric()
                    || matches!(chars[i], '_' | '.')
                    || (paths && chars[i] == '-'))
            {
                i += 1;
            }
            toks.push((Tok::Word(chars[start..i].iter().collect()), line));
        } else {
            toks.push((Tok::Mark(c), line));
            i += 1;
        }
    }
    Lexed { toks, comments }
}

/// Reads words one after the other.
pub(super) struct Cursor {
    lexed: Lexed,
    pub at: usize,
    deep: u32,
}

impl Cursor {
    pub fn new(lexed: Lexed) -> Self {
        Self {
            lexed,
            at: 0,
            deep: 0,
        }
    }

    /// Read something that may hold more of its own kind. What nests deeper
    /// than any type does is not read.
    pub fn inside<T>(&mut self, read: impl FnOnce(&mut Self) -> Option<T>) -> Option<T> {
        if self.deep >= 100 {
            return None;
        }
        self.deep += 1;
        let out = read(self);
        self.deep -= 1;
        out
    }

    pub fn peek(&self) -> Option<&Tok> {
        self.lexed.toks.get(self.at).map(|(t, _)| t)
    }

    pub fn line(&self) -> u32 {
        self.lexed
            .toks
            .get(self.at)
            .or(self.lexed.toks.last())
            .map_or(1, |(_, l)| *l)
    }

    pub fn next(&mut self) -> Option<Tok> {
        let tok = self.lexed.toks.get(self.at).map(|(t, _)| t.clone());
        self.at += 1;
        tok
    }

    pub fn word(&mut self) -> Option<String> {
        match self.peek()? {
            Tok::Word(w) => {
                let word = w.clone();
                self.at += 1;
                Some(word)
            }
            _ => None,
        }
    }

    pub fn is_word(&self, word: &str) -> bool {
        matches!(self.peek(), Some(Tok::Word(w)) if w == word)
    }

    /// Step over a mark when it is next.
    pub fn eat(&mut self, mark: char) -> bool {
        let there = self.peek() == Some(&Tok::Mark(mark));
        if there {
            self.at += 1;
        }
        there
    }

    /// Step over everything up to the mark that closes the one just taken.
    pub fn skip_block(&mut self, open: char, close: char) {
        let mut depth = 1;
        while let Some(tok) = self.next() {
            if tok == Tok::Mark(open) {
                depth += 1;
            } else if tok == Tok::Mark(close) {
                depth -= 1;
                if depth == 0 {
                    return;
                }
            }
        }
    }

    /// The comment beside or above a line.
    pub fn comment(&self, line: u32) -> Option<String> {
        self.lexed
            .comments
            .get(&line)
            .or_else(|| {
                let above = line.checked_sub(1)?;
                // A comment beside the line above belongs to that line.
                let taken = self.lexed.toks.iter().any(|(_, l)| *l == above);
                self.lexed.comments.get(&above).filter(|_| !taken)
            })
            .filter(|c| !c.is_empty())
            .cloned()
    }
}
