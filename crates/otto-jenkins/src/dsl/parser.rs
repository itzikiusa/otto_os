//! Statements and expressions over the token stream (module docs: `dsl/mod.rs`).
//! Every loop consumes at least one token or stops at a closing bracket its
//! caller owns, so any input terminates; nesting past [`MAX_DEPTH`] is skipped.

use super::{Annotation, Arg, Block, Call, Expr, Span, Stmt, SyntaxError, Token, TokenKind};

const MAX_DEPTH: usize = 160;

const BINARY: &[&str] = &[
    "+", "-", "*", "/", "%", "**", "==", "!=", "<", ">", "<=", ">=", "<=>", "&&", "||", "?", ":",
    "?:", "=~", "==~", "..", "..<", "<<", "&", "|", "^",
];
const BINARY_WORDS: &[&str] = &["instanceof", "in", "as"];
const ASSIGN: &[&str] = &["=", "+=", "-=", "*=", "/=", "%="];
const MODIFIERS: &[&str] = &[
    "public",
    "private",
    "protected",
    "static",
    "final",
    "abstract",
    "transient",
    "volatile",
];
const CONTROL: &[&str] = &[
    "if",
    "for",
    "while",
    "switch",
    "synchronized",
    "try",
    "do",
    "else",
    "catch",
    "finally",
];
const PRIMITIVES: &[&str] = &[
    "void", "int", "long", "short", "byte", "char", "boolean", "float", "double",
];
const CHAIN: &[&str] = &[".", "?.", "*.", ".&", ".@"];

pub(super) fn parse(text: &str, toks: &[Token]) -> Vec<Stmt> {
    P {
        text,
        toks,
        i: 0,
        depth: 0,
    }
    .stmts(false)
}

/// Unclosed, unexpected and mismatched brackets.
pub(super) fn bracket_errors(text: &str, toks: &[Token]) -> Vec<SyntaxError> {
    let mut errors = Vec::new();
    let mut stack: Vec<(&str, Span)> = Vec::new();
    for t in toks.iter().filter(|t| t.kind == TokenKind::Op) {
        let s = t.span.of(text);
        let open = match s {
            "(" | "[" | "{" => {
                stack.push((s, t.span));
                continue;
            }
            ")" => "(",
            "]" => "[",
            "}" => "{",
            _ => continue,
        };
        match stack.iter().rposition(|(o, _)| *o == open) {
            Some(at) => {
                for (o, span) in stack.drain(at..).skip(1) {
                    errors.push(SyntaxError {
                        span,
                        message: format!(
                            "This `{o}` is never closed (expected `{}` before `{s}`).",
                            closer(o)
                        ),
                    });
                }
            }
            None => errors.push(SyntaxError {
                span: t.span,
                message: format!("Unexpected `{s}`: nothing open here is closed by it."),
            }),
        }
    }
    for (o, span) in stack {
        errors.push(SyntaxError {
            span,
            message: format!("This `{o}` is never closed (missing `{}`).", closer(o)),
        });
    }
    errors
}

fn closer(open: &str) -> &'static str {
    match open {
        "(" => ")",
        "[" => "]",
        _ => "}",
    }
}

struct P<'a> {
    text: &'a str,
    toks: &'a [Token],
    i: usize,
    depth: usize,
}

impl<'a> P<'a> {
    fn peek(&self) -> Option<&'a Token> {
        self.toks.get(self.i)
    }

    fn tok_text(&self, t: &Token) -> &'a str {
        t.span.of(self.text)
    }

    fn op_at(&self, j: usize, s: &str) -> bool {
        self.toks
            .get(j)
            .is_some_and(|t| t.kind == TokenKind::Op && self.tok_text(t) == s)
    }

    fn is_op(&self, s: &str) -> bool {
        self.op_at(self.i, s)
    }

    fn word_at(&self, j: usize) -> Option<&'a str> {
        self.toks
            .get(j)
            .filter(|t| t.kind == TokenKind::Ident)
            .map(|t| self.tok_text(t))
    }

    fn newline_at(&self, j: usize) -> bool {
        self.toks
            .get(j)
            .is_some_and(|t| t.kind == TokenKind::Newline)
    }

    fn skip_newlines(&mut self) {
        while self.newline_at(self.i) {
            self.i += 1;
        }
    }

    /// The index of the first token at or after `j` that is not a newline.
    fn past_newlines(&self, mut j: usize) -> usize {
        while self.newline_at(j) {
            j += 1;
        }
        j
    }

    fn bump(&mut self) -> &'a Token {
        let t = &self.toks[self.i];
        self.i += 1;
        t
    }

    /// The end of the last consumed token.
    fn last_end(&self) -> usize {
        self.i.checked_sub(1).map_or(0, |j| self.toks[j].span.end)
    }

    fn here(&self) -> usize {
        self.peek().map_or(self.text.len(), |t| t.span.start)
    }

    fn closing(&self) -> bool {
        self.is_op(")") || self.is_op("]") || self.is_op("}")
    }

    /// A statement ends here: a newline, `;`, a closing bracket or the end.
    fn at_stmt_end(&self) -> bool {
        self.peek().is_none() || self.newline_at(self.i) || self.is_op(";") || self.closing()
    }

    fn stmts(&mut self, in_block: bool) -> Vec<Stmt> {
        let mut out = Vec::new();
        loop {
            while self.newline_at(self.i) || self.is_op(";") {
                self.i += 1;
            }
            if self.peek().is_none() {
                break;
            }
            if self.is_op("}") {
                if in_block {
                    break;
                }
                self.i += 1;
                continue;
            }
            if self.is_op(")") || self.is_op("]") {
                self.i += 1;
                continue;
            }
            let before = self.i;
            let s = self.stmt();
            if self.i == before {
                self.i += 1;
                continue;
            }
            out.push(s);
        }
        out
    }

    fn stmt(&mut self) -> Stmt {
        let start = self.here();
        if self.is_op("@") && self.word_at(self.i + 1).is_some_and(|w| w != "interface") {
            let annotations = self.annotations();
            self.skip_newlines();
            let inner = if self.at_stmt_end() {
                Stmt::Other(Span::new(self.last_end(), self.last_end()))
            } else {
                self.stmt()
            };
            let span = Span::new(start, self.last_end());
            return match inner {
                Stmt::Def {
                    name,
                    name_span,
                    params,
                    annotations: mut own,
                    body,
                    ..
                } => {
                    let mut all = annotations;
                    all.append(&mut own);
                    Stmt::Def {
                        name,
                        name_span,
                        params,
                        annotations: all,
                        body,
                        span,
                    }
                }
                other => Stmt::Annotated {
                    annotations,
                    stmt: Box::new(other),
                    span,
                },
            };
        }
        while self.word_at(self.i).is_some_and(|w| MODIFIERS.contains(&w))
            && self.word_at(self.i + 1).is_some()
        {
            self.i += 1;
        }
        let Some(word) = self.word_at(self.i) else {
            return self.expr_stmt(start);
        };
        match word {
            "import" | "package" => {
                self.i += 1;
                let mut path = String::new();
                while !self.at_stmt_end() && self.word_at(self.i) != Some("as") {
                    let t = self.bump();
                    let s = self.tok_text(t);
                    if s != "static" {
                        path.push_str(s);
                    }
                }
                while !self.at_stmt_end() {
                    self.i += 1;
                }
                Stmt::Import {
                    path,
                    span: Span::new(start, self.last_end()),
                }
            }
            "class" | "interface" | "enum" | "trait" if self.word_at(self.i + 1).is_some() => {
                self.class(start)
            }
            w if CONTROL.contains(&w) => self.control(start),
            "case" | "default" => {
                while !self.at_stmt_end() && !self.is_op(":") {
                    self.i += 1;
                }
                if self.is_op(":") {
                    self.i += 1;
                }
                Stmt::Other(Span::new(start, self.last_end()))
            }
            "return" | "throw" | "assert" | "break" | "continue" => {
                self.i += 1;
                let parts = if self.at_stmt_end() {
                    Vec::new()
                } else {
                    vec![self.expr()]
                };
                Stmt::Expr(Expr::Other {
                    span: Span::new(start, self.last_end()),
                    parts,
                })
            }
            "def" | "var" => {
                self.i += 1;
                self.decl(start)
            }
            _ if self.typed_decl() => {
                self.skip_type();
                self.decl(start)
            }
            _ => self.expr_stmt(start),
        }
    }

    /// `@Name` / `@a.b.Name(args)` (one or more, newlines between).
    fn annotations(&mut self) -> Vec<Annotation> {
        let mut out = Vec::new();
        loop {
            let j = self.past_newlines(self.i);
            if !(self.op_at(j, "@") && self.word_at(j + 1).is_some_and(|w| w != "interface")) {
                break;
            }
            self.i = j;
            let start = self.bump().span.start;
            let mut name_span = self.bump().span;
            while self.is_op(".") && self.word_at(self.i + 1).is_some() {
                self.i += 1;
                name_span = name_span.to(self.bump().span);
            }
            let name = name_span.of(self.text).to_string();
            let args = if self.is_op("(") {
                self.i += 1;
                self.paren_args()
            } else {
                Vec::new()
            };
            out.push(Annotation {
                name,
                name_span,
                args,
                span: Span::new(start, self.last_end()),
            });
        }
        out
    }

    /// `Type name` begins a declaration: an upper-case or primitive type (`echo msg`
    /// stays a command call), optionally qualified, generic or an array.
    fn typed_decl(&self) -> bool {
        let Some(ty) = self.word_at(self.i) else {
            return false;
        };
        if !(ty.starts_with(|c: char| c.is_ascii_uppercase()) || PRIMITIVES.contains(&ty)) {
            return false;
        }
        let mut j = self.i + 1;
        while self.op_at(j, ".") && self.word_at(j + 1).is_some() {
            j += 2;
        }
        if self.op_at(j, "<") {
            let mut depth = 0i32;
            while let Some(t) = self.toks.get(j) {
                if t.kind == TokenKind::Newline {
                    return false;
                }
                match self.tok_text(t) {
                    "<" => depth += 1,
                    ">" => depth -= 1,
                    "(" | ")" | "{" | "}" | "=" => return false,
                    _ => {}
                }
                j += 1;
                if depth == 0 {
                    break;
                }
            }
        }
        while self.op_at(j, "[") && self.op_at(j + 1, "]") {
            j += 2;
        }
        if self.word_at(j).is_none_or(|w| BINARY_WORDS.contains(&w)) {
            return false;
        }
        self.op_at(j + 1, "(")
            || self.op_at(j + 1, "=")
            || self
                .toks
                .get(j + 1)
                .is_none_or(|t| t.kind == TokenKind::Newline)
            || self.op_at(j + 1, ";")
    }

    fn skip_type(&mut self) {
        self.i += 1;
        while self.is_op(".") && self.word_at(self.i + 1).is_some() {
            self.i += 2;
        }
        if self.is_op("<") {
            let mut depth = 0i32;
            while let Some(t) = self.peek() {
                match self.tok_text(t) {
                    "<" => depth += 1,
                    ">" => depth -= 1,
                    _ => {}
                }
                self.i += 1;
                if depth == 0 {
                    break;
                }
            }
        }
        while self.is_op("[") && self.op_at(self.i + 1, "]") {
            self.i += 2;
        }
    }

    /// After `def` / a type: a method (`name(params) { … }`) or a variable.
    fn decl(&mut self, start: usize) -> Stmt {
        let Some(name) = self.word_at(self.i) else {
            return self.expr_stmt(start);
        };
        let name_span = self.bump().span;
        if self.is_op("(") {
            let params = self.skip_balanced();
            if self.word_at(self.i) == Some("throws") {
                while !self.at_stmt_end() && !self.is_op("{") {
                    self.i += 1;
                }
            }
            let j = self.past_newlines(self.i);
            let body = if self.op_at(j, "{") {
                self.i = j;
                Some(self.block())
            } else {
                None
            };
            return Stmt::Def {
                name: name.to_string(),
                name_span,
                params,
                annotations: Vec::new(),
                body,
                span: Span::new(start, self.last_end()),
            };
        }
        let target = Expr::Ident {
            name: name.to_string(),
            span: name_span,
        };
        if self.is_op("=") {
            self.i += 1;
            self.skip_newlines();
            let value = self.expr();
            return Stmt::Assign {
                target,
                declared: true,
                value,
                span: Span::new(start, self.last_end()),
            };
        }
        Stmt::Other(Span::new(start, self.last_end()))
    }

    fn class(&mut self, start: usize) -> Stmt {
        self.i += 1;
        let name_tok = self.bump();
        while self.peek().is_some() && !self.is_op("{") && !self.is_op("}") {
            self.i += 1;
        }
        let body = if self.is_op("{") {
            self.block()
        } else {
            Block {
                span: Span::new(self.here(), self.here()),
                params: None,
                body: Vec::new(),
            }
        };
        Stmt::Class {
            name: self.tok_text(name_tok).to_string(),
            name_span: name_tok.span,
            body,
            span: Span::new(start, self.last_end()),
        }
    }

    /// `if (…) {…} else if (…) {…} else {…}`, `try {…} catch (…) {…} finally {…}`, loops.
    fn control(&mut self, start: usize) -> Stmt {
        let kw_tok = self.bump();
        let keyword = self.tok_text(kw_tok).to_string();
        let mut blocks = Vec::new();
        let mut kw = keyword.as_str();
        loop {
            match kw {
                "else" if self.word_at(self.i) == Some("if") => {
                    self.i += 1;
                    kw = "if";
                    continue;
                }
                "if" | "for" | "while" | "switch" | "synchronized" | "catch" => {
                    if self.is_op("(") {
                        self.skip_balanced();
                    }
                    blocks.push(self.body_or_stmt());
                }
                _ => blocks.push(self.body_or_stmt()),
            }
            let j = self.past_newlines(self.i);
            let next = self.word_at(j);
            let follows = match kw {
                "if" => next == Some("else"),
                "try" | "catch" => matches!(next, Some("catch" | "finally")),
                "do" => next == Some("while"),
                _ => false,
            };
            if !follows {
                break;
            }
            self.i = j + 1;
            kw = match next {
                Some("else") => "else",
                Some("catch") => "catch",
                Some("finally") => "finally",
                _ => {
                    // `do {…} while (…)`
                    if self.is_op("(") {
                        self.skip_balanced();
                    }
                    break;
                }
            };
        }
        Stmt::Control {
            keyword,
            blocks,
            span: Span::new(start, self.last_end()),
        }
    }

    fn body_or_stmt(&mut self) -> Block {
        let j = self.past_newlines(self.i);
        if self.op_at(j, "{") {
            self.i = j;
            return self.block();
        }
        if self.at_stmt_end() {
            let at = self.last_end();
            return Block {
                span: Span::new(at, at),
                params: None,
                body: Vec::new(),
            };
        }
        let s = self.stmt();
        Block {
            span: s.span(),
            params: None,
            body: vec![s],
        }
    }

    /// At `{`: the block up to its `}` (or the end of the text).
    fn block(&mut self) -> Block {
        let start = self.bump().span.start;
        if self.depth >= MAX_DEPTH {
            self.i -= 1;
            let span = self.skip_balanced();
            return Block {
                span,
                params: None,
                body: Vec::new(),
            };
        }
        let params = self.closure_params();
        self.depth += 1;
        let body = self.stmts(true);
        self.depth -= 1;
        let end = if self.is_op("}") {
            self.bump().span.end
        } else {
            self.text.len()
        };
        Block {
            span: Span::new(start, end),
            params,
            body,
        }
    }

    /// `a, b ->` at the start of a closure (`->` alone: no parameters).
    fn closure_params(&mut self) -> Option<Span> {
        let mut j = self.past_newlines(self.i);
        let first = j;
        while let Some(t) = self.toks.get(j) {
            let s = self.tok_text(t);
            if t.kind == TokenKind::Op && s == "->" {
                let span = if j == first {
                    Span::new(t.span.start, t.span.start)
                } else {
                    Span::new(self.toks[first].span.start, self.toks[j - 1].span.end)
                };
                self.i = j + 1;
                return Some(span);
            }
            let param_like =
                t.kind == TokenKind::Ident || matches!(s, "," | "<" | ">" | "." | "[" | "]");
            if !param_like {
                return None;
            }
            j += 1;
        }
        None
    }

    /// At an opening bracket: skip to past its partner; the span covers both.
    fn skip_balanced(&mut self) -> Span {
        let start = self.here();
        let mut depth = 0usize;
        while let Some(t) = self.peek() {
            self.i += 1;
            if t.kind != TokenKind::Op {
                continue;
            }
            match self.tok_text(t) {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
        }
        Span::new(start, self.last_end())
    }

    fn expr_stmt(&mut self, start: usize) -> Stmt {
        if let Some(c) = self.command_call(start) {
            return Stmt::Call(c);
        }
        let target = self.expr();
        if self
            .peek()
            .is_some_and(|t| t.kind == TokenKind::Op && ASSIGN.contains(&self.tok_text(t)))
        {
            self.i += 1;
            self.skip_newlines();
            let value = self.expr();
            return Stmt::Assign {
                target,
                declared: false,
                value,
                span: Span::new(start, self.last_end()),
            };
        }
        match target {
            Expr::Call(c) => Stmt::Call(*c),
            e => Stmt::Expr(e),
        }
    }

    /// `sh 'make'`, `agent any`, `label 'linux'`, `sh script: 'x', returnStdout: true`,
    /// `parallel a: { … }, b: { … }`: a name (or `a.b` path) and arguments without
    /// parentheses, on one line (continued after a trailing comma).
    fn command_call(&mut self, start: usize) -> Option<Call> {
        let first = self.word_at(self.i)?;
        if matches!(first, "new" | "true" | "false" | "null" | "this" | "super") {
            return None;
        }
        let mut j = self.i + 1;
        while CHAIN.iter().any(|op| self.op_at(j, op)) && self.word_at(j + 1).is_some() {
            j += 2;
        }
        let next = self.toks.get(j)?;
        let starts_arg = match &next.kind {
            TokenKind::Str(_) | TokenKind::Number => true,
            TokenKind::Ident => !BINARY_WORDS.contains(&self.tok_text(next)),
            TokenKind::Op => {
                self.tok_text(next) == "[" && next.span.start > self.toks[j - 1].span.end
            }
            TokenKind::Newline => false,
        };
        if !starts_arg {
            return None;
        }
        // The receiver path (`a.b` of `a.b.c 'x'`) and the method name.
        let words: Vec<usize> = (self.i..j).step_by(2).collect();
        let (&name_at, path) = words.split_last()?;
        let mut receiver: Option<Expr> = None;
        for &k in path {
            let t = &self.toks[k];
            let name = self.tok_text(t).to_string();
            receiver = Some(match receiver {
                None => Expr::Ident { name, span: t.span },
                Some(r) => {
                    let span = r.span().to(t.span);
                    Expr::Property {
                        receiver: Box::new(r),
                        name,
                        name_span: t.span,
                        span,
                    }
                }
            });
        }
        let name_tok = &self.toks[name_at];
        self.i = j;
        let args = self.command_args();
        Some(Call {
            name: self.tok_text(name_tok).to_string(),
            name_span: name_tok.span,
            receiver: receiver.map(Box::new),
            args,
            parens: false,
            closure: None,
            span: Span::new(start, self.last_end()),
        })
    }

    fn command_args(&mut self) -> Vec<Arg> {
        let mut args = Vec::new();
        while !self.at_stmt_end() {
            let before = self.i;
            args.push(self.arg());
            if self.is_op(",") {
                self.i += 1;
                self.skip_newlines();
                continue;
            }
            if self.i == before {
                self.i += 1;
            }
            break;
        }
        args
    }

    /// After `(`: arguments up to and including `)`.
    fn paren_args(&mut self) -> Vec<Arg> {
        let mut args = Vec::new();
        loop {
            self.skip_newlines();
            if self.is_op(")") {
                self.i += 1;
                break;
            }
            if self.peek().is_none() || self.is_op("}") || self.is_op("]") {
                break;
            }
            let before = self.i;
            args.push(self.arg());
            self.skip_newlines();
            if self.is_op(",") {
                self.i += 1;
                continue;
            }
            if self.is_op(")") {
                self.i += 1;
                break;
            }
            if self.i == before && !self.closing() {
                self.i += 1;
            }
            if self.is_op("}") || self.is_op("]") {
                break;
            }
        }
        args
    }

    /// `value` or `name: value` (`'quoted name': value` too).
    fn arg(&mut self) -> Arg {
        let start = self.here();
        let named = self.op_at(self.i + 1, ":")
            && self.peek().is_some_and(|t| {
                matches!(
                    t.kind,
                    TokenKind::Ident | TokenKind::Str(_) | TokenKind::Number
                )
            });
        let (name, name_span) = if named {
            let t = self.bump();
            self.i += 1;
            self.skip_newlines();
            let name = match &t.kind {
                TokenKind::Str(s) => s.value(self.text).to_string(),
                _ => self.tok_text(t).to_string(),
            };
            (Some(name), Some(t.span))
        } else {
            (None, None)
        };
        let value = self.expr();
        Arg {
            name,
            name_span,
            value,
            span: Span::new(start, self.last_end()),
        }
    }

    fn expr(&mut self) -> Expr {
        let start = self.here();
        if self.depth >= MAX_DEPTH {
            while !self.at_stmt_end() && !self.is_op(",") {
                if self.is_op("(") || self.is_op("[") || self.is_op("{") {
                    self.skip_balanced();
                } else {
                    self.i += 1;
                }
            }
            return Expr::Other {
                span: Span::new(start, self.last_end()),
                parts: Vec::new(),
            };
        }
        self.depth += 1;
        let mut parts = vec![self.unary()];
        while let Some(t) = self.peek() {
            let s = self.tok_text(t);
            let binary = match t.kind {
                TokenKind::Op => BINARY.contains(&s),
                TokenKind::Ident => BINARY_WORDS.contains(&s),
                _ => false,
            };
            if !binary {
                break;
            }
            self.i += 1;
            self.skip_newlines();
            parts.push(self.unary());
        }
        self.depth -= 1;
        if parts.len() == 1 {
            parts.pop().unwrap_or(Expr::Other {
                span: Span::new(start, start),
                parts: Vec::new(),
            })
        } else {
            Expr::Other {
                span: Span::new(start, self.last_end()),
                parts,
            }
        }
    }

    fn unary(&mut self) -> Expr {
        let start = self.here();
        if self.peek().is_some_and(|t| {
            t.kind == TokenKind::Op
                && matches!(self.tok_text(t), "-" | "+" | "!" | "~" | "++" | "--" | "*")
        }) {
            self.i += 1;
            let inner = self.unary();
            return Expr::Other {
                span: Span::new(start, self.last_end()),
                parts: vec![inner],
            };
        }
        let e = self.primary();
        self.postfix(e)
    }

    fn primary(&mut self) -> Expr {
        let start = self.here();
        let Some(t) = self.peek() else {
            return Expr::Other {
                span: Span::new(start, start),
                parts: Vec::new(),
            };
        };
        match &t.kind {
            TokenKind::Str(s) => {
                self.i += 1;
                Expr::Str(s.clone())
            }
            TokenKind::Number => {
                self.i += 1;
                Expr::Number(t.span)
            }
            TokenKind::Ident if self.tok_text(t) == "new" => {
                self.i += 1;
                let mut type_name = String::new();
                if self.word_at(self.i).is_some() {
                    self.skip_type_into(&mut type_name);
                }
                let args = if self.is_op("(") {
                    self.i += 1;
                    self.paren_args()
                } else {
                    Vec::new()
                };
                if self.is_op("{") {
                    self.block();
                }
                Expr::New {
                    type_name,
                    args,
                    span: Span::new(start, self.last_end()),
                }
            }
            TokenKind::Ident => {
                self.i += 1;
                Expr::Ident {
                    name: self.tok_text(t).to_string(),
                    span: t.span,
                }
            }
            TokenKind::Newline => Expr::Other {
                span: Span::new(start, start),
                parts: Vec::new(),
            },
            TokenKind::Op => match self.tok_text(t) {
                "(" => {
                    self.i += 1;
                    let mut parts = Vec::new();
                    loop {
                        self.skip_newlines();
                        if self.is_op(")") {
                            self.i += 1;
                            break;
                        }
                        if self.peek().is_none() || self.is_op("}") || self.is_op("]") {
                            break;
                        }
                        let before = self.i;
                        parts.push(self.expr());
                        self.skip_newlines();
                        if self.is_op(",") {
                            self.i += 1;
                        } else if self.i == before && !self.closing() {
                            self.i += 1;
                        }
                    }
                    Expr::Other {
                        span: Span::new(start, self.last_end()),
                        parts,
                    }
                }
                "[" => self.list_or_map(),
                "{" => Expr::Closure(self.block()),
                ")" | "]" | "}" | "," | ";" => Expr::Other {
                    span: Span::new(start, start),
                    parts: Vec::new(),
                },
                _ => {
                    self.i += 1;
                    Expr::Other {
                        span: t.span,
                        parts: Vec::new(),
                    }
                }
            },
        }
    }

    fn skip_type_into(&mut self, out: &mut String) {
        let from = self.i;
        self.skip_type();
        for t in &self.toks[from..self.i] {
            out.push_str(self.tok_text(t));
        }
    }

    /// After `[`: a list, or a map when an entry has a `key:` (`[:]` is the empty map).
    fn list_or_map(&mut self) -> Expr {
        let start = self.bump().span.start;
        if self.is_op(":") && self.op_at(self.i + 1, "]") {
            self.i += 2;
            return Expr::Map {
                entries: Vec::new(),
                span: Span::new(start, self.last_end()),
            };
        }
        let mut items = Vec::new();
        let mut entries = Vec::new();
        loop {
            self.skip_newlines();
            if self.is_op("]") {
                self.i += 1;
                break;
            }
            if self.peek().is_none() || self.is_op("}") || self.is_op(")") {
                break;
            }
            let before = self.i;
            let a = self.arg();
            if a.name.is_some() {
                entries.push(a);
            } else {
                items.push(a.value);
            }
            self.skip_newlines();
            if self.is_op(",") {
                self.i += 1;
            } else if self.i == before && !self.closing() {
                self.i += 1;
            }
        }
        let span = Span::new(start, self.last_end());
        if entries.is_empty() {
            Expr::List { items, span }
        } else {
            entries.extend(items.into_iter().map(|value| Arg {
                name: None,
                name_span: None,
                span: value.span(),
                value,
            }));
            Expr::Map { entries, span }
        }
    }

    /// Member access, calls, trailing closures, indexes and `x++` after a primary.
    fn postfix(&mut self, mut e: Expr) -> Expr {
        loop {
            let j = self.past_newlines(self.i);
            let Some(t) = self.toks.get(j) else {
                break;
            };
            let s = self.tok_text(t);
            if t.kind == TokenKind::Op && CHAIN.contains(&s) {
                let m = self.past_newlines(j + 1);
                let Some(member) = self
                    .toks
                    .get(m)
                    .filter(|t| matches!(t.kind, TokenKind::Ident | TokenKind::Str(_)))
                else {
                    break;
                };
                self.i = m + 1;
                let name = match &member.kind {
                    TokenKind::Str(lit) => lit.value(self.text).to_string(),
                    _ => self.tok_text(member).to_string(),
                };
                let start = e.span().start;
                if self.is_op("(") {
                    self.i += 1;
                    let args = self.paren_args();
                    let closure = self.trailing_closure();
                    e = Expr::Call(Box::new(Call {
                        name,
                        name_span: member.span,
                        receiver: Some(Box::new(e)),
                        args,
                        parens: true,
                        closure,
                        span: Span::new(start, self.last_end()),
                    }));
                } else if self.is_op("{") {
                    let closure = Some(self.block());
                    e = Expr::Call(Box::new(Call {
                        name,
                        name_span: member.span,
                        receiver: Some(Box::new(e)),
                        args: Vec::new(),
                        parens: false,
                        closure,
                        span: Span::new(start, self.last_end()),
                    }));
                } else {
                    e = Expr::Property {
                        receiver: Box::new(e),
                        name,
                        name_span: member.span,
                        span: Span::new(start, self.last_end()),
                    };
                }
                continue;
            }
            if t.kind == TokenKind::Op && s == "{" {
                // `steps {`, `stage('x') {`, `node('linux')\n{`.
                match e {
                    Expr::Ident { name, span } => {
                        self.i = j;
                        let closure = Some(self.block());
                        e = Expr::Call(Box::new(Call {
                            name,
                            name_span: span,
                            receiver: None,
                            args: Vec::new(),
                            parens: false,
                            closure,
                            span: Span::new(span.start, self.last_end()),
                        }));
                        continue;
                    }
                    Expr::Call(ref mut c) if c.closure.is_none() => {
                        self.i = j;
                        c.closure = Some(self.block());
                        c.span = Span::new(c.span.start, self.last_end());
                        continue;
                    }
                    _ => break,
                }
            }
            if j != self.i {
                break;
            }
            if t.kind != TokenKind::Op {
                break;
            }
            match s {
                "(" => {
                    self.i += 1;
                    let args = self.paren_args();
                    let start = e.span().start;
                    e = match e {
                        Expr::Ident { name, span } => {
                            let closure = self.trailing_closure();
                            Expr::Call(Box::new(Call {
                                name,
                                name_span: span,
                                receiver: None,
                                args,
                                parens: true,
                                closure,
                                span: Span::new(start, self.last_end()),
                            }))
                        }
                        other => Expr::Other {
                            span: Span::new(start, self.last_end()),
                            parts: std::iter::once(other)
                                .chain(args.into_iter().map(|a| a.value))
                                .collect(),
                        },
                    };
                }
                "[" if t.span.start == self.toks[self.i - 1].span.end => {
                    let start = e.span().start;
                    self.i += 1;
                    let mut parts = vec![e];
                    while !self.is_op("]")
                        && self.peek().is_some()
                        && !self.is_op("}")
                        && !self.is_op(")")
                    {
                        let before = self.i;
                        parts.push(self.expr());
                        if self.is_op(",")
                            || self.is_op(":")
                            || (self.i == before && !self.closing())
                        {
                            self.i += 1;
                        }
                        self.skip_newlines();
                    }
                    if self.is_op("]") {
                        self.i += 1;
                    }
                    e = Expr::Other {
                        span: Span::new(start, self.last_end()),
                        parts,
                    };
                }
                "++" | "--" => {
                    let start = e.span().start;
                    self.i += 1;
                    e = Expr::Other {
                        span: Span::new(start, self.last_end()),
                        parts: vec![e],
                    };
                }
                _ => break,
            }
        }
        e
    }

    /// A `{` right after a call's `)` (on its line or the next) is its closure.
    fn trailing_closure(&mut self) -> Option<Block> {
        let j = self.past_newlines(self.i);
        if self.op_at(j, "{") {
            self.i = j;
            Some(self.block())
        } else {
            None
        }
    }
}
