//! Jenkinsfile / Groovy syntax tree — design `jenkins-devops.md` §4 "Layer 1".
//!
//! A tolerant parser for the Groovy a pipeline is written in: method calls with
//! named and positional arguments (with or without parentheses), trailing
//! closures, the six string forms with their interpolation spans, comments,
//! annotations (`@Library('lib') _`), `def` / typed method and class
//! declarations, control blocks. It never fails: what it cannot read becomes
//! [`Expr::Other`] / [`Stmt::Other`] and parsing resumes at the next statement.
//! Only definite mistakes (an unclosed or mismatched bracket, an unterminated
//! string or comment) are [`SyntaxError`]s.
//!
//! Positions are byte offsets into the text ([`Span`]); [`Parsed::line_col`]
//! (1-based, characters — what Jenkins' linter reports) and
//! [`Parsed::lsp_position`] (0-based, UTF-16 — what LSP wants) convert them.
//!
//! On top of the generic tree: [`Parsed::pipeline`] gives the Declarative model
//! (`pipeline` → sections → stages → steps, nested / parallel / matrix stages,
//! `post` conditions); a file without a top-level `pipeline { }` is Scripted
//! ([`Parsed::kind`]). [`outline`] builds the Structure tree for both.
//!
//! ```
//! use otto_jenkins::dsl::{self, Stmt};
//! let p = dsl::parse("pipeline {\n  agent any\n  stages {\n    stage('Build') {\n      steps { sh 'make' }\n    }\n  }\n}\n");
//! let pipeline = p.pipeline().unwrap();
//! assert_eq!(pipeline.stages[0].name, "Build");
//! let Stmt::Call(sh) = &pipeline.stages[0].steps[0] else { panic!() };
//! assert_eq!(sh.name, "sh");
//! assert_eq!(p.line_col(sh.name_span.start), (5, 15));
//! ```

mod declarative;
mod lexer;
mod outline;
mod parser;

pub use declarative::{Nesting, Pipeline, Section, Stage};
pub use outline::{outline, OutlineNode};

/// A half-open byte range `[start, end)` into the parsed text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub fn new(start: usize, end: usize) -> Self {
        Span { start, end }
    }

    /// The text this span covers.
    pub fn of<'t>(&self, text: &'t str) -> &'t str {
        text.get(self.start..self.end).unwrap_or("")
    }

    pub fn contains(&self, offset: usize) -> bool {
        self.start <= offset && offset < self.end
    }

    fn to(self, other: Span) -> Span {
        Span::new(self.start, other.end.max(self.end))
    }
}

/// How a string literal is quoted. Double, triple-double, slashy and
/// dollar-slashy strings interpolate (`"${x}"`, `"$x"`); single-quoted ones never do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quote {
    Single,
    Double,
    TripleSingle,
    TripleDouble,
    Slashy,
    DollarSlashy,
}

/// A string literal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrLit {
    pub quote: Quote,
    /// The whole literal, quotes included.
    pub span: Span,
    /// Between the quotes.
    pub inner: Span,
    /// Each `${…}` or `$name.path` inside an interpolating string, `$` included.
    pub interpolations: Vec<Span>,
}

impl StrLit {
    /// The text between the quotes (escapes left as written).
    pub fn value<'t>(&self, text: &'t str) -> &'t str {
        self.inner.of(text)
    }

    /// The expression of one interpolation: `${a.b}` and `$a.b` → `a.b`.
    pub fn interpolation_expr(span: Span, text: &str) -> &str {
        let s = span.of(text);
        s.strip_prefix("${")
            .and_then(|s| s.strip_suffix('}'))
            .or_else(|| s.strip_prefix('$'))
            .unwrap_or(s)
            .trim()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenKind {
    /// Identifiers and keywords (read the text to tell them apart).
    Ident,
    Number,
    Str(StrLit),
    /// Operators and punctuation, multi-character ones (`?.`, `->`, `==~`) as one token.
    Op,
    /// A line end outside brackets ends a statement.
    Newline,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

/// A definite syntax mistake, placed on the offending bracket, quote or comment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxError {
    pub span: Span,
    pub message: String,
}

/// `@Name` or `@Name(args)` before a statement (`@Library('lib@1.0') _`, `@NonCPS`).
#[derive(Debug, Clone, PartialEq)]
pub struct Annotation {
    pub name: String,
    pub name_span: Span,
    pub args: Vec<Arg>,
    pub span: Span,
}

/// `{ … }` — a closure, a class body, a method or control body.
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    /// From `{` to `}` (to the end of the text when unclosed).
    pub span: Span,
    /// `a, b` of `{ a, b -> … }`.
    pub params: Option<Span>,
    pub body: Vec<Stmt>,
}

/// One argument; `name` is set for a named one (`credentialsId: 'x'`).
#[derive(Debug, Clone, PartialEq)]
pub struct Arg {
    pub name: Option<String>,
    pub name_span: Option<Span>,
    pub value: Expr,
    pub span: Span,
}

/// A method call: `sh 'make'`, `stage('Build') { … }`, `steps { … }`,
/// `docker.image('node:20').inside { … }`, `timeout(time: 1, unit: 'HOURS')`.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    /// The method name (`inside` for `docker.image('x').inside {}`).
    pub name: String,
    pub name_span: Span,
    /// What it is called on (`docker.image('x')`), if anything.
    pub receiver: Option<Box<Expr>>,
    /// Arguments inside `( )`, or of a command call without parentheses.
    pub args: Vec<Arg>,
    /// Written with `( )`.
    pub parens: bool,
    /// The trailing closure (`{ … }` after the arguments).
    pub closure: Option<Block>,
    pub span: Span,
}

impl Call {
    /// The first positional argument when it is a string literal.
    pub fn first_string(&self) -> Option<&StrLit> {
        self.args
            .iter()
            .find(|a| a.name.is_none())
            .and_then(|a| match &a.value {
                Expr::Str(s) => Some(s),
                _ => None,
            })
    }

    /// A named argument's value (`credentialsId` of `string(credentialsId: 'x')`).
    pub fn named(&self, name: &str) -> Option<&Expr> {
        self.args
            .iter()
            .find(|a| a.name.as_deref() == Some(name))
            .map(|a| &a.value)
    }

    /// The statements of the trailing closure (empty without one).
    pub fn body(&self) -> &[Stmt] {
        self.closure.as_ref().map_or(&[], |b| &b.body)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Str(StrLit),
    Number(Span),
    /// A bare name: `any`, `env`, `true`, `null`, `it`.
    Ident {
        name: String,
        span: Span,
    },
    /// `receiver.name` without a call (`env.BRANCH_NAME`, `Jenkins.instance`).
    Property {
        receiver: Box<Expr>,
        name: String,
        name_span: Span,
        span: Span,
    },
    Call(Box<Call>),
    /// `new Type(args)`.
    New {
        type_name: String,
        args: Vec<Arg>,
        span: Span,
    },
    Closure(Block),
    List {
        items: Vec<Expr>,
        span: Span,
    },
    /// `[a: 1, 'b': 2]` and `[:]`.
    Map {
        entries: Vec<Arg>,
        span: Span,
    },
    /// Operators, ternaries, casts, indexes…: the operands that could be read, in order.
    Other {
        span: Span,
        parts: Vec<Expr>,
    },
}

impl Expr {
    pub fn span(&self) -> Span {
        match self {
            Expr::Str(s) => s.span,
            Expr::Number(span)
            | Expr::Ident { span, .. }
            | Expr::Property { span, .. }
            | Expr::New { span, .. }
            | Expr::List { span, .. }
            | Expr::Map { span, .. }
            | Expr::Other { span, .. } => *span,
            Expr::Call(c) => c.span,
            Expr::Closure(b) => b.span,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Stmt {
    Call(Call),
    /// `FOO = 'x'` (an `environment` entry), `env.X = …`, `def x = …`, `String s = …`.
    Assign {
        target: Expr,
        declared: bool,
        value: Expr,
        span: Span,
    },
    /// `def call(Map args) { … }`, `void helper() { … }`, `@NonCPS def parse(…) { … }`.
    Def {
        name: String,
        name_span: Span,
        params: Span,
        annotations: Vec<Annotation>,
        body: Option<Block>,
        span: Span,
    },
    Class {
        name: String,
        name_span: Span,
        body: Block,
        span: Span,
    },
    /// `import a.b.C` / `package a.b` — `path` is `a.b.C`.
    Import {
        path: String,
        span: Span,
    },
    /// `if` / `else` / `for` / `while` / `switch` / `try` / `catch` / `finally` /
    /// `synchronized` (a chain like `if … else if … else` is one statement).
    Control {
        keyword: String,
        blocks: Vec<Block>,
        span: Span,
    },
    /// `@Library('demo-lib') _` and other annotated statements.
    Annotated {
        annotations: Vec<Annotation>,
        stmt: Box<Stmt>,
        span: Span,
    },
    Expr(Expr),
    /// Anything else (`return x`, `case 'a':`, a stray token).
    Other(Span),
}

impl Stmt {
    pub fn span(&self) -> Span {
        match self {
            Stmt::Call(c) => c.span,
            Stmt::Expr(e) => e.span(),
            Stmt::Assign { span, .. }
            | Stmt::Def { span, .. }
            | Stmt::Class { span, .. }
            | Stmt::Import { span, .. }
            | Stmt::Control { span, .. }
            | Stmt::Annotated { span, .. }
            | Stmt::Other(span) => *span,
        }
    }
}

/// Declarative (a top-level `pipeline { }`) or Scripted (anything else).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipelineKind {
    Declarative,
    Scripted,
}

/// A parsed file: its tokens, statements, comments and syntax errors.
#[derive(Debug, Clone)]
pub struct Parsed {
    text: String,
    line_starts: Vec<usize>,
    pub tokens: Vec<Token>,
    pub comments: Vec<Span>,
    pub body: Vec<Stmt>,
    pub errors: Vec<SyntaxError>,
}

/// Parse a Jenkinsfile or Groovy file. Never fails; see [`Parsed::errors`].
pub fn parse(text: &str) -> Parsed {
    let lexed = lexer::lex(text);
    let mut errors = lexed.errors;
    errors.extend(parser::bracket_errors(text, &lexed.tokens));
    let body = parser::parse(text, &lexed.tokens);
    let mut line_starts = vec![0];
    line_starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
    errors.sort_by_key(|e| e.span.start);
    Parsed {
        text: text.to_string(),
        line_starts,
        tokens: lexed.tokens,
        comments: lexed.comments,
        body,
        errors,
    }
}

impl Parsed {
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The text of a span.
    pub fn slice(&self, span: Span) -> &str {
        span.of(&self.text)
    }

    /// 1-based line and 1-based column in characters (Jenkins' `@ line N, column M`).
    pub fn line_col(&self, offset: usize) -> (u32, u32) {
        let line = self.line_of(offset);
        let start = self.line_starts[line];
        let col = self
            .text
            .get(start..offset.min(self.text.len()))
            .map_or(0, |s| s.chars().count());
        (line as u32 + 1, col as u32 + 1)
    }

    /// 0-based line and UTF-16 character (LSP `Position`).
    pub fn lsp_position(&self, offset: usize) -> (u32, u32) {
        let line = self.line_of(offset);
        let start = self.line_starts[line];
        let col = self
            .text
            .get(start..offset.min(self.text.len()))
            .map_or(0, |s| s.encode_utf16().count());
        (line as u32, col as u32)
    }

    /// The byte offset of a 0-based line / UTF-16 character (clamped to the text).
    pub fn offset_of_lsp(&self, line: u32, character: u32) -> usize {
        let Some(&start) = self.line_starts.get(line as usize) else {
            return self.text.len();
        };
        let mut units = 0u32;
        for (i, ch) in self.text[start..].char_indices() {
            if units >= character || ch == '\n' {
                return start + i;
            }
            units += ch.len_utf16() as u32;
        }
        self.text.len()
    }

    /// The byte offset of a 1-based line and 1-based character column (clamped).
    pub fn offset_of_line_col(&self, line: u32, column: u32) -> usize {
        let Some(&start) = self.line_starts.get(line.saturating_sub(1) as usize) else {
            return self.text.len();
        };
        self.text[start..]
            .char_indices()
            .take_while(|(_, c)| *c != '\n')
            .nth(column.saturating_sub(1) as usize)
            .map_or_else(
                || {
                    start
                        + self.text[start..]
                            .find('\n')
                            .unwrap_or_else(|| self.text.len().saturating_sub(start))
                },
                |(i, _)| start + i,
            )
    }

    fn line_of(&self, offset: usize) -> usize {
        match self.line_starts.binary_search(&offset) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        }
    }

    /// Declarative or Scripted.
    pub fn kind(&self) -> PipelineKind {
        if self.pipeline().is_some() {
            PipelineKind::Declarative
        } else {
            PipelineKind::Scripted
        }
    }

    /// The Declarative model, when the file has a top-level `pipeline { }`.
    pub fn pipeline(&self) -> Option<Pipeline<'_>> {
        declarative::pipeline(self)
    }

    /// Every top-level annotation (`@Library`…), in order.
    pub fn annotations(&self) -> impl Iterator<Item = &Annotation> {
        self.body.iter().flat_map(|s| match s {
            Stmt::Annotated { annotations, .. } => annotations.as_slice(),
            Stmt::Def { annotations, .. } => annotations.as_slice(),
            _ => &[],
        })
    }

    /// Visit every call anywhere in the file (statements, arguments, receivers,
    /// closures), outer before inner, in source order.
    pub fn for_each_call<'a>(&'a self, f: &mut dyn FnMut(&'a Call)) {
        for s in &self.body {
            visit_stmt(s, f);
        }
    }
}

/// [`Parsed::for_each_call`] over any statements (a stage's steps, a closure).
pub fn for_each_call_in<'a>(stmts: &'a [Stmt], f: &mut dyn FnMut(&'a Call)) {
    for s in stmts {
        visit_stmt(s, f);
    }
}

fn visit_stmt<'a>(s: &'a Stmt, f: &mut dyn FnMut(&'a Call)) {
    match s {
        Stmt::Call(c) => visit_call(c, f),
        Stmt::Assign { target, value, .. } => {
            visit_expr(target, f);
            visit_expr(value, f);
        }
        Stmt::Def { body, .. } => body.iter().for_each(|b| for_each_call_in(&b.body, f)),
        Stmt::Class { body, .. } => for_each_call_in(&body.body, f),
        Stmt::Control { blocks, .. } => blocks.iter().for_each(|b| for_each_call_in(&b.body, f)),
        Stmt::Annotated {
            annotations, stmt, ..
        } => {
            for a in annotations {
                a.args.iter().for_each(|arg| visit_expr(&arg.value, f));
            }
            visit_stmt(stmt, f);
        }
        Stmt::Expr(e) => visit_expr(e, f),
        Stmt::Import { .. } | Stmt::Other(_) => {}
    }
}

fn visit_call<'a>(c: &'a Call, f: &mut dyn FnMut(&'a Call)) {
    f(c);
    if let Some(r) = &c.receiver {
        visit_expr(r, f);
    }
    c.args.iter().for_each(|a| visit_expr(&a.value, f));
    if let Some(b) = &c.closure {
        for_each_call_in(&b.body, f);
    }
}

fn visit_expr<'a>(e: &'a Expr, f: &mut dyn FnMut(&'a Call)) {
    match e {
        Expr::Call(c) => visit_call(c, f),
        Expr::Property { receiver, .. } => visit_expr(receiver, f),
        Expr::New { args, .. } => args.iter().for_each(|a| visit_expr(&a.value, f)),
        Expr::Closure(b) => for_each_call_in(&b.body, f),
        Expr::List { items, .. } => items.iter().for_each(|i| visit_expr(i, f)),
        Expr::Map { entries, .. } => entries.iter().for_each(|a| visit_expr(&a.value, f)),
        Expr::Other { parts, .. } => parts.iter().for_each(|p| visit_expr(p, f)),
        Expr::Str(_) | Expr::Number(_) | Expr::Ident { .. } => {}
    }
}

#[cfg(test)]
mod tests;
