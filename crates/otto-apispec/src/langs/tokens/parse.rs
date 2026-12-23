//! Expressions and statements out of token trees.
//!
//! The parser accepts more than the languages do and never fails: what it does
//! not know is skipped one token at a time, so that one odd line cannot hide the
//! routes around it.

use std::rc::Rc;

use super::lex::{angle_len, split, Dialect, Tok, K};
use super::syn::{Arg, Arm, Attr, Ex, Func, Prm, Toks, Ty, E, X};
use super::types::{name_and_type, ty, ty_len};

/// Statements of a block.
pub(crate) fn block(d: Dialect, file: u32, toks: &[Tok]) -> Vec<X> {
    let mut p = Ps::new(d, file, toks);
    let mut out = Vec::new();
    while p.i < p.t.len() {
        let from = p.i;
        if p.t[p.i].is(";") || p.t[p.i].is(",") {
            p.i += 1;
            continue;
        }
        out.push(p.stmt());
        if p.i == from {
            p.i += 1;
        }
    }
    out
}

/// One expression, ignoring what follows it.
pub(crate) fn expr(d: Dialect, file: u32, toks: &[Tok]) -> X {
    Ps::new(d, file, toks).expr()
}

/// Arguments between parentheses.
pub(crate) fn args(d: Dialect, file: u32, toks: &[Tok]) -> Vec<Arg> {
    Ps::new(d, file, toks).args()
}

fn copy(toks: &[Tok]) -> Toks {
    Rc::from(toks.to_vec())
}

fn mk(line: u32, e: E) -> X {
    Rc::new(Ex { e, line })
}

pub(crate) struct Ps<'a> {
    t: &'a [Tok],
    i: usize,
    d: Dialect,
    file: u32,
    /// Inside the condition of a statement, where a brace opens its body.
    head: bool,
    depth: u32,
    /// Arms of the `else if` chain that is read now.
    arms: u32,
}

/// Stands behind the names of a loop that all come out of the item.
pub(crate) const PARTS: &str = "[]";

const WRAPPERS: &[&str] = &[
    "await",
    "try",
    "co_await",
    "new",
    "comptime",
    "async",
    "unsafe",
    "throw",
    "co_yield",
    "inline",
    "nosuspend",
    "clone",
    "consume",
    "discard",
    "typename",
    "template",
    "move",
    "box",
];

/// Expressions inside expressions that are followed.
const MAX_DEPTH: u32 = 250;
/// Steps of one chain: `a.b().c()`, `a + b + c` and `else if`. Each is one
/// level of the tree.
const MAX_CHAIN: u32 = 3_000;

/// Types of the C++ library that are made of a list of values.
pub(super) const CONTAINERS: &[&str] = &[
    "vector",
    "array",
    "list",
    "deque",
    "set",
    "unordered_set",
    "map",
    "unordered_map",
    "multimap",
    "initializer_list",
    "pair",
    "tuple",
];

impl<'a> Ps<'a> {
    fn new(d: Dialect, file: u32, t: &'a [Tok]) -> Self {
        Self {
            t,
            i: 0,
            d,
            file,
            head: false,
            depth: 0,
            arms: 0,
        }
    }

    fn sub(&self, t: &'a [Tok]) -> Ps<'a> {
        Ps {
            depth: self.depth + 1,
            ..Ps::new(self.d, self.file, t)
        }
    }

    fn peek(&self) -> Option<&'a Tok> {
        self.t.get(self.i)
    }

    fn rest(&self) -> &'a [Tok] {
        self.t.get(self.i..).unwrap_or(&[])
    }

    fn look(&self, n: usize) -> Option<&'a Tok> {
        self.t.get(self.i + n)
    }

    fn is(&self, text: &str) -> bool {
        self.peek().is_some_and(|t| t.is(text))
    }

    fn eat(&mut self, text: &str) -> bool {
        let yes = self.is(text);
        self.i += usize::from(yes);
        yes
    }

    fn group(&self, open: &str) -> Option<&'a Tok> {
        self.peek().filter(|t| t.group(open))
    }

    fn line(&self) -> u32 {
        self.peek().or_else(|| self.t.last()).map_or(0, |t| t.line)
    }

    fn body(&self, toks: &[Tok]) -> Rc<Vec<X>> {
        Rc::new(block(self.d, self.file, toks))
    }

    /// Leave the rest out.
    fn cut(&mut self) -> X {
        let line = self.line();
        self.i = self.t.len();
        mk(line, E::Cut)
    }

    // ----- statements -----

    fn stmt(&mut self) -> X {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return self.cut();
        }
        let x = self.statement();
        self.depth -= 1;
        x
    }

    fn statement(&mut self) -> X {
        let line = self.line();
        self.skip_attributes();
        let Some(t) = self.peek() else {
            return mk(line, E::Other(Vec::new()));
        };
        if let Some(word) = t.id() {
            if let Some(x) = self.word_stmt(word, line) {
                return x;
            }
            if matches!(self.d, Dialect::Cpp | Dialect::Dart) {
                if let Some(x) = self.typed_decl(line) {
                    return x;
                }
            }
        }
        if t.group("{") && self.d != Dialect::Swift {
            self.i += 1;
            return mk(line, E::Block(self.body(t.kids())));
        }
        self.expr()
    }

    fn skip_attributes(&mut self) {
        loop {
            let hash = self.is("#") && self.look(1).is_some_and(|t| t.group("["));
            let hash_bang = self.is("#")
                && self.look(1).is_some_and(|t| t.is("!"))
                && self.look(2).is_some_and(|t| t.group("["));
            if hash_bang {
                self.i += 3;
            } else if hash {
                self.i += 2;
            } else {
                return;
            }
        }
    }

    fn word_stmt(&mut self, word: &str, line: u32) -> Option<X> {
        match word {
            "return" | "co_return" => {
                self.i += 1;
                let end = self
                    .peek()
                    .is_none_or(|t| t.is(";") || t.is(",") || (self.d == Dialect::Swift && t.nl));
                let v = (!end).then(|| self.expr());
                Some(mk(line, E::Return(v)))
            }
            "let" | "var" | "const" | "static" | "final" | "late" | "lazy" | "threadlocal"
            | "constexpr" => self.let_stmt(line),
            "fn" | "func" => self.item_fn(line),
            "pub" | "async" | "export" if self.look(1).is_some_and(|t| t.is("fn")) => {
                self.i += 1;
                self.item_fn(line)
            }
            "function" if self.look(1).is_some_and(|t| t.id().is_some()) => self.item_fn(line),
            "use" | "using" | "import" | "typedef" | "global" | "break" | "continue"
            | "typealias" => {
                self.skip_stmt();
                Some(mk(line, E::Other(Vec::new())))
            }
            "defer" | "errdefer" | "echo" | "print" | "do" | "assert" => {
                let block = word == "do" || self.look(1).is_some_and(|t| t.group("{"));
                if !block && word == "print" {
                    return None;
                }
                self.i += 1;
                let body = self.stmt_body();
                // The condition of `do {} while (..)` says nothing here.
                if word == "do" && self.eat("while") && self.group("(").is_some() {
                    self.i += 1;
                }
                let mut x = mk(line, E::Block(body));
                while self.is("catch") && self.d != Dialect::Zig {
                    x = self.catch(x, line);
                }
                Some(x)
            }
            "try" if self.look(1).is_some_and(|t| t.group("{")) => {
                self.i += 1;
                let mut x = mk(line, E::Block(self.stmt_body()));
                while self.is("catch") || self.is("on") || self.is("finally") {
                    x = self.catch(x, line);
                }
                Some(x)
            }
            _ => None,
        }
    }

    fn catch(&mut self, x: X, line: u32) -> X {
        while let Some(t) = self.peek() {
            if t.group("{") {
                break;
            }
            self.i += 1;
        }
        let rest = self.stmt_body();
        mk(line, E::Other(vec![x, mk(line, E::Block(rest))]))
    }

    fn skip_stmt(&mut self) {
        while let Some(t) = self.peek() {
            self.i += 1;
            if t.is(";") || (self.d == Dialect::Swift && self.peek().is_some_and(|n| n.nl)) {
                break;
            }
        }
    }

    /// A block in braces, or the single statement in its place.
    fn stmt_body(&mut self) -> Rc<Vec<X>> {
        if let Some(t) = self.group("{") {
            self.i += 1;
            return self.body(t.kids());
        }
        if self.peek().is_none() || self.is(";") {
            return Rc::new(Vec::new());
        }
        let x = self.stmt();
        Rc::new(vec![x])
    }

    fn let_stmt(&mut self, line: u32) -> Option<X> {
        let from = self.i;
        while [
            "static",
            "const",
            "final",
            "late",
            "lazy",
            "threadlocal",
            "constexpr",
            "inline",
        ]
        .iter()
        .any(|w| self.is(w))
        {
            self.i += 1;
        }
        if self.d == Dialect::Php {
            // `static fn` and `static::create()`.
            if self.is("fn") || self.is("function") || self.is("::") {
                self.i = from;
                return None;
            }
        }
        if self.d == Dialect::Cpp {
            return self.typed_decl(line).or_else(|| {
                self.i = from;
                None
            });
        }
        if self.d == Dialect::Dart && !self.is("var") {
            // A constructor call: `const Foo()`.
            if let Some(x) = self.typed_decl(line) {
                return Some(x);
            }
        }
        if !self.eat("let") {
            self.eat("var");
        }
        if self.is("fn") {
            return self.item_fn(line);
        }
        let start = self.i;
        while let Some(t) = self.peek() {
            let ends = t.is("=") || t.is(";") || t.is(":") || t.is(",") || t.is("in");
            if ends || (self.d == Dialect::Swift && t.nl && self.i > start) {
                break;
            }
            self.i += 1;
        }
        let names = pattern_names(&self.t[start..self.i]);
        if names.is_empty() && self.i == start {
            self.i = from;
            return None;
        }
        let mut declared = None;
        // `let User { name } = ..` names the type as well.
        if self.d == Dialect::Rust && self.i > start + 1 && self.t[self.i - 1].group("{") {
            declared = Some(ty(self.d, &self.t[start..self.i - 1]));
        }
        if self.eat(":") {
            let len = ty_len(self.d, self.rest());
            declared = Some(ty(self.d, &self.t[self.i..self.i + len]));
            self.i += len;
            while self.d == Dialect::Zig && self.peek().is_some_and(|t| !t.is("=") && !t.is(";")) {
                self.i += 1;
            }
        }
        let mut value = None;
        if self.eat("=") {
            value = Some(self.expr());
            // `let Some(x) = y else { .. }`
            if self.d != Dialect::Zig && self.eat("else") {
                let other = self.stmt_body();
                let kept = value.take();
                value = kept.map(|v| {
                    if other.is_empty() {
                        v
                    } else {
                        mk(line, E::Other(vec![mk(line, E::Block(other)), v]))
                    }
                });
            }
        } else if self.d == Dialect::Swift && declared.is_some() {
            // A computed property.
            if let Some(t) = self.group("{") {
                self.i += 1;
                value = Some(mk(line, E::Block(self.body(t.kids()))));
            }
        }
        Some(mk(line, E::Let(names, declared, value)))
    }

    /// `Type name = value`, `Type name(args)` and `Type name{args}`.
    fn typed_decl(&mut self, line: u32) -> Option<X> {
        let rest = self.rest();
        let len = ty_len(self.d, rest);
        if len == 0 || len >= rest.len() {
            return None;
        }
        let words = [
            "operator", "in", "is", "as", "and", "or", "not", "async", "else",
        ];
        let at = &rest[len];
        let mut names = Vec::new();
        let mut used = len + 1;
        if at.group("[") && rest[0].is("auto") {
            // A structured binding.
            names.extend(pattern_names(at.kids()));
        } else {
            let name = at.id().filter(|n| !words.contains(n))?;
            names.push(Rc::from(name));
        }
        let first = rest[0].id().unwrap_or("");
        if [
            "return",
            "throw",
            "delete",
            "new",
            "goto",
            "case",
            "await",
            "yield",
            "if",
            "else",
            "co_await",
            "co_return",
            "co_yield",
        ]
        .contains(&first)
        {
            return None;
        }
        while rest.get(used).is_some_and(|t| t.group("[")) {
            used += 1;
        }
        let declared = ty(self.d, &rest[..len]);
        let next = rest.get(used);
        let value = match next {
            Some(t) if t.is("=") => {
                self.i += used + 1;
                Some(self.expr())
            }
            Some(t) if self.d == Dialect::Dart && t.group("(") => {
                return self.local_function(line, names, declared, used);
            }
            Some(t) if t.group("(") || t.group("{") => {
                self.i += used + 1;
                let args = self.sub(t.kids()).args();
                let filled = t.group("{") && !args.is_empty();
                if filled && self.d == Dialect::Cpp && declared.is(CONTAINERS) {
                    let one = |(i, a): (usize, Arg)| (Rc::from(i.to_string().as_str()), a.v);
                    let fields = args.into_iter().enumerate().map(one).collect();
                    let value = mk(line, E::Make(Some(declared.clone()), fields));
                    return Some(mk(line, E::Let(names, Some(declared), Some(value))));
                }
                let name = declared.path.split('.').map(Rc::from).collect();
                let callee = mk(line, E::Name(name, declared.args.clone()));
                Some(mk(line, E::Call(callee, args)))
            }
            None => {
                self.i += used;
                None
            }
            Some(t) if t.is(";") || t.is(",") || t.is(":") => {
                self.i += used;
                None
            }
            _ => return None,
        };
        Some(mk(line, E::Let(names, Some(declared), value)))
    }

    fn local_function(
        &mut self,
        line: u32,
        names: Vec<Rc<str>>,
        ret: Ty,
        used: usize,
    ) -> Option<X> {
        let start = self.i;
        self.i += used;
        let params = self.group("(")?;
        self.i += 1;
        let mut f = Func::new(self.d, self.file, line, "");
        f.params = params_of(self.d, self.file, params.kids());
        f.ret = Some(ret);
        if !self.dart_body(&mut f) {
            self.i = start;
            return None;
        }
        Some(mk(
            line,
            E::Let(names, None, Some(mk(line, E::Fun(Rc::new(f))))),
        ))
    }

    /// A function inside a function.
    fn item_fn(&mut self, line: u32) -> Option<X> {
        self.i += 1;
        let name = self.peek()?.id()?.to_owned();
        self.i += 1;
        let mut f = Func::new(self.d, self.file, line, &name);
        if self.is("<") {
            self.i += angle_len(self.rest()).unwrap_or(1);
        }
        if let Some(t) = self.group("(") {
            self.i += 1;
            f.params = params_of(self.d, self.file, t.kids());
        }
        self.returns(&mut f);
        if let Some(t) = self.group("{") {
            self.i += 1;
            f.src = copy(t.kids());
        }
        let f = mk(line, E::Fun(Rc::new(f)));
        Some(mk(
            line,
            E::Let(vec![Rc::from(name.as_str())], None, Some(f)),
        ))
    }

    /// The part between the parameters and the body.
    fn returns(&mut self, f: &mut Func) {
        let start = self.i;
        while let Some(t) = self.peek() {
            let ends = t.group("{") || t.is(";") || t.is("=>") || t.is("where");
            if ends {
                break;
            }
            self.i += 1;
        }
        let part = &self.t[start..self.i];
        while self
            .peek()
            .is_some_and(|t| !t.group("{") && !t.is(";") && !t.is("=>"))
        {
            self.i += 1;
        }
        let arrow = part.iter().position(|t| t.is("->") || t.is(":"));
        let from = match arrow {
            Some(at) => at + 1,
            None if self.d == Dialect::Zig => 0,
            None => return,
        };
        if from < part.len() {
            f.ret = Some(ty(self.d, &part[from..]));
        }
    }

    // ----- control flow -----

    fn flow(&mut self, word: &str) -> Option<X> {
        let line = self.line();
        match word {
            "if" => {
                self.arms = 0;
                Some(self.branch(line))
            }
            "guard" if self.d == Dialect::Swift => {
                self.arms = 0;
                Some(self.branch(line))
            }
            "switch" => Some(self.switch(line)),
            "match" if matches!(self.d, Dialect::Rust | Dialect::Php) => Some(self.switch(line)),
            "for" | "while" => Some(self.repeat(line)),
            "loop" if self.d == Dialect::Rust => Some(self.repeat(line)),
            "foreach" if self.d == Dialect::Php => Some(self.repeat(line)),
            _ => None,
        }
    }

    /// Tokens of a condition: in parentheses, or up to the opening brace.
    fn condition(&mut self) -> &'a [Tok] {
        if matches!(
            self.d,
            Dialect::Cpp | Dialect::Dart | Dialect::Zig | Dialect::Php
        ) {
            self.eat("constexpr");
            if let Some(t) = self.group("(") {
                self.i += 1;
                return t.kids();
            }
        }
        let start = self.i;
        while let Some(t) = self.peek() {
            if t.group("{") || (t.is("else") && self.d == Dialect::Swift) {
                break;
            }
            self.i += 1;
        }
        &self.t[start..self.i]
    }

    /// The names between bars after a Zig condition.
    fn captures(&mut self) -> Vec<Rc<str>> {
        let mut names = Vec::new();
        if self.d == Dialect::Zig && self.eat("|") {
            while let Some(t) = self.peek() {
                self.i += 1;
                if t.is("|") {
                    break;
                }
                if t.id().is_some() {
                    names.push(Rc::clone(&t.s));
                }
            }
        }
        names
    }

    fn head_expr(&self, toks: &'a [Tok]) -> X {
        let toks = match toks.iter().position(|t| t.is("=")) {
            // `if let Some(x) = value`
            Some(at) if toks[0].is("let") || toks[0].is("var") || toks[0].is("case") => {
                &toks[at + 1..]
            }
            _ => toks,
        };
        let mut p = self.sub(toks);
        p.head = true;
        p.expr()
    }

    fn branch(&mut self, line: u32) -> X {
        let guard = self.is("guard");
        self.arms += 1;
        if self.arms > MAX_CHAIN {
            return self.cut();
        }
        self.i += 1;
        let cond = self.condition();
        // `if (auto x = f(); x.ok())`
        let steps = if self.d == Dialect::Cpp {
            split(cond, ";")
        } else {
            vec![cond]
        };
        let cond = steps.last().copied().unwrap_or(cond);
        let first = match &steps[..] {
            [first, _] => self.body(first).to_vec(),
            _ => Vec::new(),
        };
        // `if (const auto x = f())`
        let named = (self.d == Dialect::Cpp && cond.iter().any(|t| t.is("=")))
            .then(|| self.sub(cond).let_stmt(line))
            .flatten();
        let names = self.captures();
        let mut body = if self.is("else") {
            Rc::new(Vec::new())
        } else {
            self.stmt_body()
        };
        let head = match named.as_ref().map(|x| &x.e) {
            Some(E::Let(_, _, Some(v))) => Rc::clone(v),
            _ => self.head_expr(cond),
        };
        if let Some(x) = named.filter(|x| matches!(&x.e, E::Let(_, _, Some(_)))) {
            let mut with = vec![x];
            with.extend(body.iter().cloned());
            body = Rc::new(with);
        }
        let bound = if names.is_empty() {
            condition_names(cond)
        } else {
            names
        };
        // Every name with its own value, in the order of the conditions.
        let mut binds: Vec<X> = Vec::new();
        if !bound.is_empty() {
            binds.push(mk(line, E::Let(bound, None, Some(Rc::clone(&head)))));
        }
        if self.d == Dialect::Swift {
            binds.extend(self.later_conditions(cond, line));
        }
        // What a `guard` binds stays in scope after it.
        let kept = if guard { binds.clone() } else { Vec::new() };
        if !binds.is_empty() {
            binds.extend(body.iter().cloned());
            body = Rc::new(binds);
        }
        let mut arms = vec![Arm {
            pat: copy(cond),
            body,
        }];
        // An `else` after a statement that ends with a semicolon.
        if self.is(";") && self.look(1).is_some_and(|t| t.is("else")) {
            self.i += 1;
        }
        if self.is("elseif") || self.eat("else") {
            self.captures();
            let body = if self.is("if") || self.is("elseif") {
                let line = self.line();
                Rc::new(vec![self.branch(line)])
            } else {
                self.stmt_body()
            };
            arms.push(Arm {
                pat: copy(&[]),
                body,
            });
        }
        let all = mk(line, E::Branch(Some(head), arms));
        let mut whole = first;
        whole.extend(kept);
        if whole.is_empty() {
            return all;
        }
        whole.push(all);
        mk(line, E::Other(whole))
    }

    /// What follows the first of several Swift conditions:
    /// `guard let form = body.form, let name = form["name"], !name.isEmpty`.
    fn later_conditions(&self, cond: &'a [Tok], line: u32) -> Vec<X> {
        let clauses = split(cond, ",").into_iter().skip(1);
        clauses
            .filter(|c| !c.is_empty())
            .filter_map(|clause| {
                let binds = clause[0].is("let") || clause[0].is("var");
                if binds {
                    // `let name` alone only unwraps the variable.
                    let given = clause.iter().any(|t| t.is("="));
                    return given.then(|| self.sub(clause).let_stmt(line)).flatten();
                }
                Some(mk(line, E::Other(vec![self.head_expr(clause)])))
            })
            .collect()
    }

    fn switch(&mut self, line: u32) -> X {
        self.i += 1;
        let cond = self.condition();
        let head = self.head_expr(cond);
        let mut arms = Vec::new();
        if let Some(t) = self.group("{") {
            self.i += 1;
            arms = self.sub(t.kids()).arms();
        }
        mk(line, E::Branch(Some(head), arms))
    }

    fn arms(&mut self) -> Vec<Arm> {
        let mut out = Vec::new();
        while self.i < self.t.len() {
            let start = self.i;
            let labelled = self.is("case") || self.is("default");
            while let Some(t) = self.peek() {
                if t.is("=>") || (labelled && t.is(":")) {
                    break;
                }
                self.i += 1;
            }
            let from = start + usize::from(self.t[start].is("case"));
            let pat = copy(&self.t[from.min(self.i)..self.i]);
            let arrow = self.is("=>");
            self.i = (self.i + 1).min(self.t.len());
            if arrow {
                self.captures();
                let body = self.stmt_body();
                self.eat(",");
                out.push(Arm { pat, body });
                continue;
            }
            let start = self.i;
            while let Some(t) = self.peek() {
                if t.is("case") || t.is("default") {
                    break;
                }
                self.i += 1;
            }
            let body = self.body(&self.t[start..self.i]);
            out.push(Arm { pat, body });
        }
        out
    }

    fn repeat(&mut self, line: u32) -> X {
        self.i += 1;
        if self.is("try") || self.is("await") {
            self.i += 1;
        }
        let cond = self.condition();
        // What a Zig loop does after each round.
        if self.d == Dialect::Zig && self.is(":") {
            self.i = (self.i + 2).min(self.t.len());
        }
        let mut names = self.captures();
        let mut over = None;
        // `for (int i = 0; i < n; ++i)`, and `for (init; x : all)`
        let steps = split(cond, ";");
        let mut before = Vec::new();
        let mut cond = cond;
        if let [first, .., last] = &steps[..] {
            before = self.body(first).to_vec();
            let ranged = last.iter().any(|t| t.is(":")) && !last.iter().any(|t| t.is("?"));
            cond = if ranged { last } else { steps[1] };
        }
        let php = self.d == Dialect::Php;
        let keyed = |t: &Tok| t.is("as") || (!php && (t.is("in") || t.is(":")));
        if let Some(at) = cond.iter().position(keyed) {
            let (left, right) = (&cond[..at], &cond[at + 1..]);
            if self.d == Dialect::Php {
                over = Some(self.head_expr(left));
                names = pattern_names(right);
                // `as [$a, $b]` without a key in front of it.
                if names.len() > 1 && !right.iter().any(|t| t.is("=>")) {
                    names.push(Rc::from(PARTS));
                }
            } else {
                over = Some(self.head_expr(right));
                names = pattern_names(left);
                if self.d == Dialect::Cpp || self.d == Dialect::Dart {
                    let last = names.pop();
                    names = last.into_iter().collect();
                    if let Some(t) = left.last().filter(|t| t.group("[")) {
                        names = pattern_names(t.kids());
                    }
                }
            }
        } else if !cond.is_empty() {
            over = Some(self.head_expr(cond));
        }
        let body = self.stmt_body();
        if self.d == Dialect::Zig && self.eat("else") {
            self.stmt_body();
        }
        let all = mk(line, E::Loop(names, over, body));
        if before.is_empty() {
            return all;
        }
        before.push(all);
        mk(line, E::Other(before))
    }

    // ----- expressions -----

    fn expr(&mut self) -> X {
        let line = self.line();
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return self.cut();
        }
        let mut chain = 0;
        let mut left = self.unary();
        // What is still waiting for its right side, with how tight it binds.
        let mut open: Vec<(X, Rc<str>, u8)> = Vec::new();
        while let Some(t) = self.peek() {
            if t.nl && self.d == Dialect::Swift && !continues(t) {
                break;
            }
            let from = self.i;
            let op = self.operator(t);
            if matches!(op, Op::End | Op::Assign | Op::Ternary | Op::Cascade) {
                left = close(&mut open, left, 0, self.d);
            }
            match op {
                Op::End => break,
                Op::Assign => {
                    self.i += 1;
                    let right = self.expr();
                    left = mk(line, E::Assign(left, right));
                }
                Op::Ternary => {
                    self.i += 1;
                    let yes = self.expr();
                    self.eat(":");
                    let no = self.expr();
                    let arm = |x: X, pat: Toks| Arm {
                        pat,
                        body: Rc::new(vec![x]),
                    };
                    let cond = copy(&self.t[from.saturating_sub(1)..from]);
                    let arms = vec![arm(yes, cond), arm(no, copy(&[]))];
                    left = mk(line, E::Branch(Some(left), arms));
                }
                Op::Cast => {
                    self.i += 1;
                    if !self.eat("?") {
                        self.eat("!");
                    }
                    let len = ty_len(self.d, self.rest());
                    if self.d == Dialect::Dart && len > 0 {
                        left = mk(line, E::As(left, ty(self.d, self.rest())));
                    }
                    self.i += len;
                }
                Op::Cascade => {
                    let mut calls = Vec::new();
                    while self.is("..") || self.is("?..") {
                        self.i += 1;
                        let it = mk(self.line(), E::It);
                        let mut x = self.member(it);
                        x = self.postfix(x);
                        if self.eat("=") {
                            let right = self.unary();
                            x = mk(line, E::Assign(x, right));
                        }
                        calls.push(x);
                    }
                    left = mk(line, E::Cascade(left, calls));
                }
                Op::Bin(name, len) => {
                    chain += 1;
                    if chain > MAX_CHAIN {
                        left = mk(line, E::Cascade(left, vec![self.cut()]));
                        break;
                    }
                    self.i += len;
                    if &*name == "catch" {
                        self.captures();
                    }
                    if self.ends() {
                        break;
                    }
                    let tight = binds(&name, self.d);
                    left = close(&mut open, left, tight, self.d);
                    open.push((left, name, tight));
                    left = self.unary();
                }
            }
            if self.i == from {
                break;
            }
        }
        self.depth -= 1;
        close(&mut open, left, 0, self.d)
    }

    fn ends(&self) -> bool {
        self.peek()
            .is_none_or(|t| t.is(",") || t.is(";") || t.is("=>"))
    }

    fn operator(&self, t: &Tok) -> Op {
        let s = &*t.s;
        if t.k == K::Id {
            return match s {
                "orelse" | "catch" if self.d == Dialect::Zig => Op::Bin(Rc::clone(&t.s), 1),
                "and" | "or" | "xor" | "instanceof" | "is" => Op::Bin(Rc::clone(&t.s), 1),
                "as" if self.d != Dialect::Php => Op::Cast,
                _ => Op::End,
            };
        }
        if t.k != K::P {
            return Op::End;
        }
        match s {
            "=" | "+=" | "-=" | "*=" | "/=" | "|=" | ".=" => Op::Assign,
            "?" if !matches!(self.d, Dialect::Rust | Dialect::Zig) => Op::Ternary,
            ".." | "?.." if self.d == Dialect::Dart => Op::Cascade,
            "." if self.d == Dialect::Php => Op::Bin(Rc::clone(&t.s), 1),
            "++" if self.d == Dialect::Zig => Op::Bin(Rc::from("+"), 1),
            "<" | ">" => {
                let twice = self
                    .look(1)
                    .is_some_and(|n| n.k == K::P && n.s == t.s && !n.sp);
                let name: Rc<str> = if twice {
                    Rc::from(s.repeat(2).as_str())
                } else {
                    Rc::clone(&t.s)
                };
                Op::Bin(name, 1 + usize::from(twice))
            }
            "+" | "-" | "*" | "/" | "%" | "==" | "!=" | "<=" | ">=" | "&&" | "||" | "??" | "|"
            | "&" | "^" | ".." | "..=" | "..<" | "..." | "<=>" | "===" | "!==" => {
                Op::Bin(Rc::clone(&t.s), 1)
            }
            _ => Op::End,
        }
    }

    fn unary(&mut self) -> X {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return self.cut();
        }
        let x = self.operand();
        self.depth -= 1;
        x
    }

    fn operand(&mut self) -> X {
        let line = self.line();
        let Some(t) = self.peek() else {
            return mk(line, E::Other(Vec::new()));
        };
        if t.k == K::P {
            match &*t.s {
                "!" => {
                    self.i += 1;
                    let x = self.unary();
                    return mk(line, E::Not(x));
                }
                "-" => {
                    self.i += 1;
                    let x = self.unary();
                    return match &x.e {
                        E::Num(n) => mk(line, E::Num(-n)),
                        _ => x,
                    };
                }
                "&" | "&&" | "*" | "~" | "++" | "--" | "..." | "@" | "+" => {
                    self.i += 1;
                    self.eat("mut");
                    return self.unary();
                }
                // `||` is a closure without parameters in Rust.
                "|" | "||" if self.d == Dialect::Rust => return self.rust_closure(line),
                ".." | "..=" => {
                    self.i += 1;
                    return if self.ends() {
                        mk(line, E::Other(Vec::new()))
                    } else {
                        self.unary()
                    };
                }
                _ => {}
            }
        }
        if let Some(word) = t.id() {
            let next = self.look(1);
            if word == "return" {
                if let Some(x) = self.word_stmt(word, line) {
                    return x;
                }
            }
            let rust_closure =
                self.d == Dialect::Rust && (word == "move" || word == "async" || word == "static");
            if rust_closure {
                self.i += 1;
                self.eat("move");
                return self.unary();
            }
            let called = next.is_some_and(|n| n.group("(") && !n.sp);
            let member = next.is_some_and(|n| n.is(".") || n.is("::") || n.is("="));
            let operand = next.is_some_and(|n| {
                let starts = ["&", "*", "-", "!", "?", "|", "||", "@"];
                n.k != K::P || starts.iter().any(|s| n.is(s))
            });
            if WRAPPERS.contains(&word) && operand && !called && !member {
                self.i += 1;
                if self.d == Dialect::Swift && word == "try" && !self.eat("?") {
                    self.eat("!");
                }
                let x = self.unary();
                // `new Shop` without arguments.
                if word == "new" && self.d == Dialect::Php && matches!(x.e, E::Name(..)) {
                    return mk(line, E::Call(x, Vec::new()));
                }
                return x;
            }
            if word == "const" && self.d == Dialect::Dart {
                self.i += 1;
                return self.unary();
            }
        }
        let base = self.primary();
        self.postfix(base)
    }

    fn rust_closure(&mut self, line: u32) -> X {
        let mut f = Func::new(self.d, self.file, line, "");
        if !self.eat("||") {
            self.i += 1;
            let start = self.i;
            while self.peek().is_some_and(|t| !t.is("|")) {
                self.i += 1;
            }
            f.params = params_of(self.d, self.file, &self.t[start..self.i]);
            self.i = (self.i + 1).min(self.t.len());
        }
        if self.eat("->") {
            let len = ty_len(self.d, self.rest());
            f.ret = Some(ty(self.d, &self.t[self.i..self.i + len]));
            self.i += len;
        }
        // `async move { .. }` as the body.
        while self.is("async") || self.is("move") {
            self.i += 1;
        }
        if let Some(t) = self.group("{") {
            self.i += 1;
            f.src = copy(t.kids());
        } else {
            let start = self.i;
            let x = self.expr();
            f.src = copy(&self.t[start..self.i]);
            f.set_body(vec![x]);
        }
        let x = mk(line, E::Fun(Rc::new(f)));
        self.postfix(x)
    }

    fn primary(&mut self) -> X {
        let line = self.line();
        let Some(t) = self.peek() else {
            return mk(line, E::Other(Vec::new()));
        };
        match t.k {
            K::Str => {
                self.i += 1;
                let mut parts = vec![self.string(t)];
                // Neighbouring literals are one string.
                self.neighbours(&mut parts);
                if parts.len() == 1 {
                    parts.remove(0)
                } else {
                    mk(line, E::Cat(parts))
                }
            }
            // `API_ROOT "/pens"`
            K::Id if self.is_macro(t) && self.look(1).is_some_and(|n| n.k == K::Str) => {
                self.i += 1;
                let mut parts = vec![mk(line, E::Name(vec![Rc::clone(&t.s)], Vec::new()))];
                self.neighbours(&mut parts);
                mk(line, E::Cat(parts))
            }
            K::Num => {
                self.i += 1;
                mk(line, number(&t.s))
            }
            K::Id => self.name(t),
            K::P => self.mark(t),
            K::G => {
                self.i += 1;
                match &*t.s {
                    "(" => self.paren(t),
                    "[" => self.bracket(t),
                    _ => self.brace(t),
                }
            }
        }
    }

    /// Whether this is written like the name of a macro.
    fn is_macro(&self, t: &Tok) -> bool {
        let shape = |b: u8| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_';
        self.d == Dialect::Cpp && t.k == K::Id && t.s.len() > 1 && t.s.bytes().all(shape)
    }

    /// The literals that follow, which are one string with the first.
    fn neighbours(&mut self, parts: &mut Vec<X>) {
        while matches!(self.d, Dialect::Cpp | Dialect::Dart) {
            let Some(more) = self.peek() else { break };
            if more.k == K::Str {
                parts.push(self.string(more));
            } else if self.is_macro(more) && !self.look(1).is_some_and(|n| n.group("(")) {
                parts.push(mk(more.line, E::Name(vec![Rc::clone(&more.s)], Vec::new())));
            } else {
                break;
            }
            self.i += 1;
        }
    }

    fn string(&self, t: &Tok) -> X {
        let Some(sub) = &t.sub else {
            return mk(t.line, E::Str(Rc::clone(&t.s)));
        };
        let parts = sub
            .iter()
            .filter(|p| p.k == K::G || !p.s.is_empty())
            .map(|p| {
                if p.k == K::G {
                    expr(self.d, self.file, p.kids())
                } else {
                    mk(t.line, E::Str(Rc::clone(&p.s)))
                }
            })
            .collect();
        mk(t.line, E::Cat(parts))
    }

    /// An expression that starts with punctuation.
    fn mark(&mut self, t: &'a Tok) -> X {
        let line = t.line;
        self.i += 1;
        match &*t.s {
            "." => {
                if let Some(g) = self.group("{") {
                    self.i += 1;
                    return self.make(None, g);
                }
                match self.peek().and_then(Tok::id) {
                    Some(name) => {
                        self.i += 1;
                        mk(line, E::Dot(None, Rc::from(name), Vec::new()))
                    }
                    None => mk(line, E::Other(Vec::new())),
                }
            }
            "::" => match self.peek().filter(|t| t.k == K::Id) {
                Some(t) => self.name(t),
                None => mk(line, E::Other(Vec::new())),
            },
            "," | ";" => {
                self.i -= 1;
                mk(line, E::Other(Vec::new()))
            }
            "<" if self.d == Dialect::Rust => {
                // `<T as Trait>::f`
                self.i -= 1;
                let len = angle_len(self.rest()).unwrap_or(1);
                let inner = &self.t[self.i + 1..self.i + len.max(2) - 1];
                self.i += len;
                let name = ty(self.d, inner).name;
                mk(line, E::Name(vec![Rc::from(name.as_str())], Vec::new()))
            }
            // The type of a list or map literal in Dart.
            "<" if self.d == Dialect::Dart => {
                self.i -= 1;
                self.i += angle_len(self.rest()).unwrap_or(1);
                self.unary()
            }
            "?" => self.unary(),
            _ => mk(line, E::Other(Vec::new())),
        }
    }

    fn name(&mut self, t: &'a Tok) -> X {
        let line = t.line;
        let word: &str = &t.s;
        if let Some(x) = self.flow(word) {
            return x;
        }
        self.i += 1;
        match word {
            "true" | "YES" => return mk(line, E::Bool(true)),
            "false" => return mk(line, E::Bool(false)),
            "null" | "nil" | "nullptr" | "undefined" | "NULL" => return mk(line, E::Null),
            "function" | "fn" if self.d == Dialect::Php => return self.php_closure(line, word),
            "static" if self.d == Dialect::Php && (self.is("function") || self.is("fn")) => {
                let word = if self.is("fn") { "fn" } else { "function" };
                self.i += 1;
                return self.php_closure(line, word);
            }
            "struct" | "enum" | "union" if self.d == Dialect::Zig => {
                if self.group("(").is_some() {
                    self.i += 1;
                }
                if self.group("{").is_some() {
                    self.i += 1;
                    return mk(line, E::Other(Vec::new()));
                }
            }
            _ => {}
        }
        // A labelled block: `blk: { .. }`.
        if self.d == Dialect::Zig && self.is(":") && self.look(1).is_some_and(|n| n.group("{")) {
            self.i += 1;
            let body = self.stmt_body();
            return mk(line, E::Block(body));
        }
        if self.d == Dialect::Php {
            if let Some(x) = self.php_word(line, word) {
                return x;
            }
        }
        // A PHP name carries its namespace.
        let mut parts: Vec<Rc<str>> = if self.d == Dialect::Php && word.contains('\\') {
            word.split('\\')
                .filter(|p| !p.is_empty())
                .map(Rc::from)
                .collect()
        } else {
            vec![Rc::clone(&t.s)]
        };
        let mut gens = Vec::new();
        while self.is("::") {
            match self.look(1) {
                Some(n) if n.k == K::Id => {
                    self.i += 2;
                    // `a::template b<T>`
                    if n.is("template") {
                        continue;
                    }
                    parts.push(Rc::clone(&n.s));
                    gens.clear();
                    gens.extend(self.generics());
                }
                Some(n) if n.is("<") => {
                    self.i += 1;
                    match self.angle() {
                        Some(list) => gens = list,
                        None => break,
                    }
                }
                _ => break,
            }
        }
        if gens.is_empty() {
            gens = self.generics();
            if !gens.is_empty() && self.is("::") {
                // `Foo<T>::bar`
                if let Some(n) = self.look(1).filter(|n| n.k == K::Id) {
                    self.i += 2;
                    parts.push(Rc::clone(&n.s));
                }
            }
        }
        if self.d == Dialect::Rust && parts.len() > 1 {
            parts = from_crate(parts);
        }
        mk(line, E::Name(parts, gens))
    }

    /// Types between angle brackets, when they can only be that.
    fn generics(&mut self) -> Vec<Ty> {
        if !self.is("<") || matches!(self.d, Dialect::Zig | Dialect::Php | Dialect::Rust) {
            return Vec::new();
        }
        let Some(len) = angle_len(self.rest()) else {
            return Vec::new();
        };
        let after = self.look(len);
        let fits = after.is_some_and(|n| {
            (n.k == K::G && !n.nl) || n.is("::") || n.is(".") || n.is(",") || n.is(";") || n.is(">")
        }) || after.is_none();
        if !fits {
            return Vec::new();
        }
        self.angle().unwrap_or_default()
    }

    fn angle(&mut self) -> Option<Vec<Ty>> {
        let len = angle_len(self.rest())?;
        let inner = &self.t[self.i + 1..self.i + len - 1];
        self.i += len;
        Some(split(inner, ",").iter().map(|t| ty(self.d, t)).collect())
    }

    /// Words of PHP that are followed by a value.
    fn php_word(&mut self, line: u32, word: &str) -> Option<X> {
        match word {
            // `array('a' => 1)`
            "array" => {
                let t = self.group("(")?;
                self.i += 1;
                Some(self.items(t))
            }
            "require" | "require_once" | "include" | "include_once" => {
                let v = self.expr();
                let name = mk(line, E::Name(vec![Rc::from("require")], Vec::new()));
                Some(mk(line, E::Call(name, vec![Arg { label: None, v }])))
            }
            _ => None,
        }
    }

    fn php_closure(&mut self, line: u32, word: &str) -> X {
        self.eat("&");
        let mut f = Func::new(self.d, self.file, line, "");
        if let Some(t) = self.group("(") {
            self.i += 1;
            f.params = params_of(self.d, self.file, t.kids());
        }
        if self.eat("use") && self.group("(").is_some() {
            self.i += 1;
        }
        self.returns(&mut f);
        if word == "fn" && self.eat("=>") {
            let start = self.i;
            let x = self.expr();
            f.src = copy(&self.t[start..self.i]);
            f.set_body(vec![x]);
        } else if let Some(t) = self.group("{") {
            self.i += 1;
            f.src = copy(t.kids());
        }
        mk(line, E::Fun(Rc::new(f)))
    }

    /// Reads `=> x` or `{ .. }` after the parameters of a Dart function.
    fn dart_body(&mut self, f: &mut Func) -> bool {
        if self.is("async") || self.is("sync") {
            self.i += 1;
            self.eat("*");
        }
        if self.eat("=>") {
            let start = self.i;
            let x = self.expr();
            f.src = copy(&self.t[start..self.i]);
            f.set_body(vec![x]);
            return true;
        }
        if let Some(t) = self.group("{") {
            self.i += 1;
            f.src = copy(t.kids());
            return true;
        }
        false
    }

    fn paren(&mut self, t: &'a Tok) -> X {
        let line = t.line;
        if self.d == Dialect::Dart && !self.head {
            let start = self.i;
            let mut f = Func::new(self.d, self.file, line, "");
            f.params = params_of(self.d, self.file, t.kids());
            if self.dart_body(&mut f) {
                return mk(line, E::Fun(Rc::new(f)));
            }
            self.i = start;
        }
        // `(int) $x`
        if let (Dialect::Php, [word]) = (self.d, t.kids()) {
            let casts = [
                "int", "integer", "float", "double", "string", "bool", "boolean", "array", "object",
            ];
            if casts.iter().any(|c| word.is(c)) {
                let x = self.unary();
                return mk(line, E::As(x, ty(self.d, t.kids())));
            }
        }
        let mut items: Vec<X> = self.sub(t.kids()).args().into_iter().map(|a| a.v).collect();
        if items.len() == 1 {
            return items.remove(0);
        }
        mk(line, E::Tuple(items))
    }

    fn bracket(&mut self, t: &'a Tok) -> X {
        let line = t.line;
        if self.d == Dialect::Cpp {
            let lambda = self
                .peek()
                .is_some_and(|n| n.group("(") || n.group("{") || n.is("<"));
            if lambda {
                return self.cpp_lambda(line);
            }
        }
        if self.d == Dialect::Zig {
            // `[_]T{ .. }`, `[]const T{ .. }`
            let len = ty_len(self.d, self.rest());
            let of = ty(self.d, &self.t[self.i..self.i + len]);
            self.i += len;
            if let Some(g) = self.group("{") {
                self.i += 1;
                let items = self.sub(g.kids()).args();
                return mk(line, E::List(items.into_iter().map(|a| a.v).collect()));
            }
            return mk(line, E::Name(vec![Rc::from("[]")], vec![of]));
        }
        self.items(t)
    }

    /// A list or a map.
    fn items(&self, t: &'a Tok) -> X {
        let mut p = self.sub(t.kids());
        let mut list = Vec::new();
        let mut map = Vec::new();
        while p.i < p.t.len() {
            let from = p.i;
            if p.eat(",") || p.eat(";") {
                continue;
            }
            // `for (x in y) item` and `if (c) item` inside a list are read as such.
            let x = p.expr();
            if p.eat(":") || p.eat("=>") {
                let v = p.expr();
                map.push((x, v));
            } else {
                list.push(x);
            }
            if p.i == from {
                p.i += 1;
            }
        }
        if map.is_empty() {
            return mk(t.line, E::List(list));
        }
        for (i, x) in list.into_iter().enumerate() {
            map.push((mk(t.line, E::Num(i as i64)), x));
        }
        mk(t.line, E::Map(map))
    }

    fn cpp_lambda(&mut self, line: u32) -> X {
        let mut f = Func::new(self.d, self.file, line, "");
        if self.is("<") {
            self.i += angle_len(self.rest()).unwrap_or(1);
        }
        if let Some(t) = self.group("(") {
            self.i += 1;
            f.params = params_of(self.d, self.file, t.kids());
        }
        self.returns(&mut f);
        if let Some(t) = self.group("{") {
            self.i += 1;
            f.src = copy(t.kids());
        }
        mk(line, E::Fun(Rc::new(f)))
    }

    fn brace(&mut self, t: &'a Tok) -> X {
        match self.d {
            Dialect::Swift => mk(t.line, E::Fun(Rc::new(self.swift_closure(t)))),
            Dialect::Cpp => {
                let designated = t.kids().first().is_some_and(|k| k.is("."))
                    && t.kids().get(2).is_some_and(|k| k.is("="));
                if designated {
                    self.make(None, t)
                } else {
                    let items = self.sub(t.kids()).args();
                    mk(t.line, E::List(items.into_iter().map(|a| a.v).collect()))
                }
            }
            Dialect::Dart => self.items(t),
            _ => mk(t.line, E::Block(self.body(t.kids()))),
        }
    }

    fn swift_closure(&self, t: &Tok) -> Func {
        let kids = t.kids();
        let mut f = Func::new(self.d, self.file, t.line, "");
        let at = kids.iter().take(60).position(|k| k.is("in"));
        let signature = at.filter(|at| {
            kids[..*at].iter().all(|k| match k.k {
                K::Id => !k.is("for") && !k.is("let") && !k.is("var"),
                K::G => !k.group("{"),
                K::P => [",", "->", ":", "?", ".", "<", ">", "@", "&", "!"].contains(&&*k.s),
                _ => false,
            })
        });
        let Some(at) = signature else {
            f.src = copy(kids);
            return f;
        };
        f.src = copy(&kids[at + 1..]);
        let mut head = &kids[..at];
        // `@Sendable [weak self] (a, b) async throws -> T`
        while let Some(first) = head.first() {
            if first.is("@") {
                head = head.get(2..).unwrap_or(&[]);
            } else if first.group("[") {
                head = &head[1..];
            } else {
                break;
            }
        }
        let arrow = head.iter().position(|k| k.is("->"));
        if let Some(arrow) = arrow {
            f.ret = Some(ty(self.d, &head[arrow + 1..]));
            head = &head[..arrow];
        }
        let head: Vec<Tok> = head
            .iter()
            .filter(|k| !k.is("async") && !k.is("throws"))
            .cloned()
            .collect();
        f.params = match head.first() {
            Some(g) if g.group("(") => params_of(self.d, self.file, g.kids()),
            _ => params_of(self.d, self.file, &head),
        };
        f
    }

    /// A value given field by field.
    fn make(&self, of: Option<Ty>, t: &'a Tok) -> X {
        let kids = t.kids();
        let zig = matches!(self.d, Dialect::Zig | Dialect::Cpp);
        let named = if zig {
            kids.first().is_some_and(|k| k.is(".")) && kids.get(2).is_some_and(|k| k.is("="))
        } else {
            true
        };
        if !named {
            let mut items: Vec<X> = self.sub(kids).args().into_iter().map(|a| a.v).collect();
            let of_std = |names: &[&str]| {
                self.d == Dialect::Cpp && of.as_ref().is_some_and(|ty| ty.is(names))
            };
            // `std::string base{"/v1"}`
            if items.len() == 1 && of_std(&["string", "string_view", "auto", "char"]) {
                return items.remove(0);
            }
            if of.is_none() {
                return mk(t.line, E::List(items));
            }
            let fields = items
                .into_iter()
                .enumerate()
                .map(|(i, x)| (Rc::from(i.to_string().as_str()), x))
                .collect();
            return mk(t.line, E::Make(of, fields));
        }
        let mut fields: Vec<(Rc<str>, X)> = Vec::new();
        let mut p = self.sub(kids);
        while p.i < p.t.len() {
            let from = p.i;
            p.skip_attributes();
            if zig {
                p.eat(".");
            }
            if let Some(name) = p.peek().filter(|k| k.k == K::Id || k.k == K::Num) {
                p.i += 1;
                let value = if p.eat("=") || p.eat(":") {
                    p.expr()
                } else {
                    mk(name.line, E::Name(vec![Rc::clone(&name.s)], Vec::new()))
                };
                fields.push((Rc::clone(&name.s), value));
            } else if p.eat("..") {
                // The rest comes from another value.
                p.expr();
            }
            p.eat(",");
            if p.i == from {
                p.i += 1;
            }
        }
        mk(t.line, E::Make(of, fields))
    }

    fn args(&mut self) -> Vec<Arg> {
        let mut out = Vec::new();
        while self.i < self.t.len() {
            let from = self.i;
            if self.eat(",") || self.eat(";") {
                continue;
            }
            let mut label = None;
            let named = self.peek().is_some_and(|t| t.k == K::Id)
                && self.look(1).is_some_and(|t| t.is(":"))
                && matches!(self.d, Dialect::Swift | Dialect::Dart | Dialect::Php);
            if named {
                label = self.peek().map(|t| Rc::clone(&t.s));
                self.i += 2;
            }
            let v = self.expr();
            if self.i == from {
                self.i += 1;
                continue;
            }
            out.push(Arg { label, v });
        }
        out
    }

    fn member(&mut self, base: X) -> X {
        let line = self.line();
        match self.peek() {
            Some(t) if t.k == K::Id => {
                self.i += 1;
                if t.is("await") && self.d == Dialect::Rust {
                    return base;
                }
                let gens = if self.d == Dialect::Rust
                    && self.is("::")
                    && self.look(1).is_some_and(|n| n.is("<"))
                {
                    self.i += 1;
                    self.angle().unwrap_or_default()
                } else {
                    self.generics()
                };
                mk(line, E::Dot(Some(base), Rc::clone(&t.s), gens))
            }
            Some(t) if t.k == K::Num => {
                self.i += 1;
                mk(line, E::Dot(Some(base), Rc::clone(&t.s), Vec::new()))
            }
            Some(t) if t.group("{") => {
                // `x->{$name}`, `x->{'name'}`
                self.i += 1;
                match t.kids() {
                    [one] if one.k == K::Id || one.text().is_some() => {
                        mk(line, E::Dot(Some(base), Rc::clone(&one.s), Vec::new()))
                    }
                    _ => base,
                }
            }
            Some(t) if t.is("*") || t.is("?") => {
                self.i += 1;
                base
            }
            _ => base,
        }
    }

    fn postfix(&mut self, mut x: X) -> X {
        let mut chain = 0;
        while let Some(t) = self.peek() {
            chain += 1;
            if chain > MAX_CHAIN {
                x = mk(t.line, E::Cascade(x, vec![self.cut()]));
                break;
            }
            let line = t.line;
            let fresh = t.nl && matches!(self.d, Dialect::Swift);
            if t.k == K::P {
                match &*t.s {
                    "." if self.d != Dialect::Php => {
                        if self.look(1).is_some_and(|n| n.group("{")) {
                            break;
                        }
                        self.i += 1;
                        x = self.member(x);
                    }
                    "?." | "?->" => {
                        self.i += 1;
                        x = self.member(x);
                    }
                    "->" if matches!(self.d, Dialect::Cpp | Dialect::Php) => {
                        self.i += 1;
                        x = self.member(x);
                    }
                    "::" if self.d != Dialect::Rust => {
                        self.i += 1;
                        x = self.member(x);
                    }
                    "?" if self.d == Dialect::Rust => self.i += 1,
                    ".?" => self.i += 1,
                    "!" if self.d == Dialect::Rust && self.macro_at() => {
                        self.i += 1;
                        let name = x.path().unwrap_or_default();
                        let body = self.peek().map_or_else(|| copy(&[]), |g| copy(g.kids()));
                        self.i += 1;
                        x = mk(line, E::Macro(Rc::from(name.as_str()), body));
                    }
                    "!" if !t.sp && matches!(self.d, Dialect::Swift | Dialect::Dart) => self.i += 1,
                    "?" if !t.sp
                        && self.d == Dialect::Swift
                        && self.look(1).is_some_and(|n| n.is(".") && !n.sp) =>
                    {
                        self.i += 1;
                    }
                    "++" | "--" if self.d != Dialect::Zig => self.i += 1,
                    _ => break,
                }
                continue;
            }
            if t.k != K::G || fresh {
                break;
            }
            match &*t.s {
                "(" => {
                    self.i += 1;
                    let args = self.sub(t.kids()).args();
                    x = mk(x.line, E::Call(x, args));
                }
                "[" => {
                    self.i += 1;
                    let args = self.sub(t.kids()).args();
                    x = mk(x.line, E::Index(x, args));
                }
                _ => match self.trailing(&x, t) {
                    Some(next) => x = next,
                    None => break,
                },
            }
        }
        x
    }

    fn macro_at(&self) -> bool {
        self.look(1).is_some_and(|n| n.k == K::G)
    }

    /// A brace after an expression: the fields of a value or a last closure.
    fn trailing(&mut self, x: &X, t: &'a Tok) -> Option<X> {
        if self.head {
            return None;
        }
        match self.d {
            Dialect::Rust | Dialect::Zig | Dialect::Cpp => {
                let E::Name(parts, gens) = &x.e else {
                    // `a.B{ .. }`
                    if self.d != Dialect::Zig {
                        return None;
                    }
                    let path = x.path()?;
                    self.i += 1;
                    let mut of = Ty::new(path.rsplit('.').next().unwrap_or(&path), Vec::new());
                    of.path = path;
                    return Some(self.make(Some(of), t));
                };
                let last = parts.last()?;
                if self.d == Dialect::Rust && !last.starts_with(char::is_uppercase) {
                    return None;
                }
                self.i += 1;
                let mut of = Ty::new(last, gens.clone());
                of.path = parts.join(".");
                Some(self.make(Some(of), t))
            }
            Dialect::Swift => {
                if !matches!(x.e, E::Call(..) | E::Dot(..) | E::Name(..)) {
                    return None;
                }
                self.i += 1;
                let line = x.line;
                let (callee, mut args) = match &x.e {
                    E::Call(f, args) => (Rc::clone(f), args.clone()),
                    _ => (Rc::clone(x), Vec::new()),
                };
                let mut add = |label: Option<Rc<str>>, g: &Tok| {
                    args.push(Arg {
                        label,
                        v: mk(g.line, E::Fun(Rc::new(self.swift_closure(g)))),
                    });
                };
                add(None, t);
                let mut at = self.i;
                while let (Some(name), Some(colon), Some(g)) =
                    (self.t.get(at), self.t.get(at + 1), self.t.get(at + 2))
                {
                    if name.k != K::Id || !colon.is(":") || !g.group("{") {
                        break;
                    }
                    add(Some(Rc::clone(&name.s)), g);
                    at += 3;
                }
                self.i = at;
                Some(mk(line, E::Call(callee, args)))
            }
            _ => None,
        }
    }
}

enum Op {
    End,
    Assign,
    Ternary,
    Cast,
    Cascade,
    Bin(Rc<str>, usize),
}

/// Whether a Swift line goes on from the one before.
fn continues(t: &Tok) -> bool {
    ["+", "??", "&&", "||", "?", ":", "=", "==", "!="]
        .iter()
        .any(|s| t.is(s))
}

/// How tight an operator binds.
fn binds(op: &str, d: Dialect) -> u8 {
    match op {
        "*" | "/" | "%" => 12,
        "+" | "-" | "." => 11,
        "<<" | ">>" => 10,
        "&" | "^" | "|" if matches!(d, Dialect::Cpp | Dialect::Php) => 4,
        "&" | "^" | "|" => 9,
        "orelse" | "catch" => 8,
        "??" | "..." | "..<" if d == Dialect::Swift => 8,
        "<" | ">" | "<=" | ">=" | "is" | "instanceof" => 6,
        "==" | "!=" | "===" | "!==" | "<=>" => 5,
        "&&" | "and" => 3,
        "||" | "or" | "xor" => 2,
        _ => 1,
    }
}

/// Join what waits for a right side and binds at least this tight.
fn close(open: &mut Vec<(X, Rc<str>, u8)>, right: X, tight: u8, d: Dialect) -> X {
    let mut right = right;
    while open.last().is_some_and(|(.., t)| *t >= tight) {
        let Some((left, name, _)) = open.pop() else {
            break;
        };
        right = join(left.line, name, left, right, d);
    }
    right
}

fn join(line: u32, name: Rc<str>, left: X, right: X, d: Dialect) -> X {
    let texts = [&left, &right]
        .iter()
        .any(|x| matches!(x.e, E::Str(_) | E::Cat(_)));
    let one = match &*name {
        "." => d == Dialect::Php,
        "+" => texts && d != Dialect::Php,
        _ => false,
    };
    if !one {
        return mk(line, E::Bin(name, left, right));
    }
    let mut parts = match &left.e {
        E::Cat(parts) => parts.clone(),
        _ => vec![left],
    };
    parts.push(right);
    mk(line, E::Cat(parts))
}

fn number(text: &str) -> E {
    let clean: String = text.chars().filter(|c| *c != '_' && *c != '\'').collect();
    if let Some(hex) = clean.strip_prefix("0x") {
        return i64::from_str_radix(hex, 16).map_or(E::Other(Vec::new()), E::Num);
    }
    let digits: String = clean.chars().take_while(char::is_ascii_digit).collect();
    if clean.contains('.') {
        return E::Real;
    }
    digits.parse().map_or(E::Other(Vec::new()), E::Num)
}

/// The variables a pattern binds: lower-case names that are not keywords.
pub(crate) fn pattern_names(toks: &[Tok]) -> Vec<Rc<str>> {
    let mut out = Vec::new();
    names_in(toks, &mut out);
    out
}

fn names_in(toks: &[Tok], out: &mut Vec<Rc<str>>) {
    for (i, t) in toks.iter().enumerate() {
        if t.k == K::G {
            names_in(t.kids(), out);
            continue;
        }
        let Some(word) = t.id() else { continue };
        let skip = [
            "mut", "ref", "let", "var", "const", "auto", "final", "_", "case",
        ];
        // The name of a variant or a path is not a variable.
        let called = toks
            .get(i + 1)
            .is_some_and(|n| n.group("(") || n.is("::") || n.group("{"));
        if !called && !skip.contains(&word) && !word.starts_with('\'') {
            out.push(Rc::clone(&t.s));
        }
    }
}

/// Names bound by `if let` and `if let Some(x)`.
fn condition_names(cond: &[Tok]) -> Vec<Rc<str>> {
    let first = cond.first().is_some_and(|t| t.is("let") || t.is("var"));
    if !first {
        return Vec::new();
    }
    let end = cond
        .iter()
        .position(|t| t.is("=") || t.is(",") || t.is(":"))
        .unwrap_or(cond.len());
    pattern_names(&cond[..end])
}

/// A Rust path whose start says where in the crate to look: only that it is
/// the crate matters here.
pub(crate) fn from_crate(parts: Vec<Rc<str>>) -> Vec<Rc<str>> {
    let own = parts
        .iter()
        .take_while(|p| matches!(&***p, "crate" | "super" | "self"))
        .count()
        .min(parts.len().saturating_sub(1));
    if own == 0 {
        return parts;
    }
    let mut out = vec![Rc::from("crate")];
    out.extend(parts.into_iter().skip(own));
    out
}

/// Attributes at the start of a list of tokens, and how many tokens they take.
pub(crate) fn attributes(d: Dialect, toks: &[Tok]) -> (Vec<Attr>, usize) {
    let mut out = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        let line = toks[i].line;
        if matches!(d, Dialect::Rust | Dialect::Php) && toks[i].is("#") {
            let Some(g) = toks.get(i + 1).filter(|g| g.group("[")) else {
                break;
            };
            // PHP allows several in one pair of brackets.
            for part in split(g.kids(), ",") {
                if let Some(a) = attribute(part, line) {
                    out.push(a);
                }
            }
            i += 2;
        } else if matches!(d, Dialect::Swift | Dialect::Dart) && toks[i].is("@") {
            let start = i + 1;
            i = start + 1;
            while toks.get(i).is_some_and(|t| t.is(".")) {
                i += 2;
            }
            if toks.get(i).is_some_and(|t| t.is("<")) {
                i += angle_len(&toks[i..]).unwrap_or(0);
            }
            if toks.get(i).is_some_and(|t| t.group("(") && !t.nl) {
                i += 1;
            }
            i = i.min(toks.len());
            if start < i {
                if let Some(a) = attribute(&toks[start..i], line) {
                    out.push(a);
                }
            }
        } else if d == Dialect::Cpp
            && toks[i].group("[")
            && toks[i].kids().first().is_some_and(|k| k.group("["))
        {
            i += 1;
        } else {
            break;
        }
    }
    (out, i)
}

fn attribute(toks: &[Tok], line: u32) -> Option<Attr> {
    let mut name = String::new();
    let mut i = 0;
    while let Some(t) = toks.get(i) {
        if let Some(id) = t.id() {
            name.push_str(&id.trim_start_matches('\\').replace('\\', "."));
        } else if t.is("::") || t.is(".") {
            name.push('.');
        } else {
            break;
        }
        i += 1;
    }
    if name.is_empty() {
        return None;
    }
    let args = match toks.get(i) {
        Some(g) if g.k == K::G => copy(g.kids()),
        // `#[path = "x"]`
        Some(t) if t.is("=") => copy(&toks[i + 1..]),
        _ => copy(&[]),
    };
    Some(Attr { name, args, line })
}

/// Parameters of a function or closure.
pub(crate) fn params_of(d: Dialect, file: u32, toks: &[Tok]) -> Vec<Prm> {
    let mut out = Vec::new();
    for part in split(toks, ",") {
        // Dart keeps optional parameters in a group of their own.
        if d == Dialect::Dart && part.len() == 1 && part[0].k == K::G {
            let named = part[0].group("{");
            for mut p in params_of(d, file, part[0].kids()) {
                p.named = named;
                p.required = p.required && named;
                out.push(p);
            }
            continue;
        }
        if let Some(p) = param(d, file, part) {
            out.push(p);
        }
    }
    out
}

fn param(d: Dialect, file: u32, toks: &[Tok]) -> Option<Prm> {
    let (attrs, used) = attributes(d, toks);
    let mut toks = &toks[used..];
    if toks.is_empty() {
        return None;
    }
    let mut p = Prm {
        attrs,
        required: d != Dialect::Dart,
        ..Prm::default()
    };
    if d == Dialect::Dart {
        while toks
            .first()
            .is_some_and(|t| ["required", "covariant", "final"].iter().any(|w| t.is(w)))
        {
            p.required |= toks[0].is("required");
            toks = &toks[1..];
        }
        // Attributes may also follow the keyword.
        let (more, used) = attributes(d, toks);
        p.attrs.extend(more);
        toks = &toks[used..];
    }
    let equals = toks.iter().position(|t| t.is("="));
    // `a: T = x`; in old Dart also `T a: x`.
    let colon = if d == Dialect::Dart {
        toks.iter().position(|t| t.is(":"))
    } else {
        None
    };
    if let Some(at) = equals.or(colon) {
        if at + 1 < toks.len() {
            p.default = Some(expr(d, file, &toks[at + 1..]));
        }
        toks = &toks[..at];
    }
    let (names, label, of) = name_and_type(d, toks);
    p.names = names;
    p.label = label;
    p.ty = of;
    Some(p)
}

#[cfg(test)]
mod tests {
    use super::super::lex::lex_part;
    use super::*;

    fn one(d: Dialect, src: &str) -> X {
        block(d, 0, &lex_part(d, src, 1)).remove(0)
    }

    fn call(x: &X) -> (String, Vec<Arg>) {
        match &x.e {
            E::Call(f, args) => (f.path().unwrap_or_default(), args.clone()),
            other => panic!("not a call: {other:?}"),
        }
    }

    #[test]
    fn rust_chains_closures_and_macros() {
        let x = one(
            Dialect::Rust,
            "Router::new().route(\"/a\", get(|| async { \"x\" }).post(f))",
        );
        let E::Call(f, args) = &x.e else { panic!() };
        assert!(matches!(&f.e, E::Dot(Some(_), name, _) if &**name == "route"));
        assert_eq!(args.len(), 2);
        assert!(matches!(&args[1].v.e, E::Call(..)));
        let x = one(Dialect::Rust, "rocket::routes![a, b::c]");
        assert!(matches!(&x.e, E::Macro(name, _) if &**name == "rocket.routes"));
    }

    #[test]
    fn swift_trailing_closures_end_at_the_line() {
        let toks = lex_part(
            Dialect::Swift,
            "app.group(\"a\") { a in\n a.get { req in 1 }\n}\napp.post(\"b\", use: f)",
            1,
        );
        let body = block(Dialect::Swift, 0, &toks);
        assert_eq!(body.len(), 2);
        let (name, args) = call(&body[0]);
        assert_eq!(name, "app.group");
        assert!(matches!(&args[1].v.e, E::Fun(f) if f.params[0].name() == "a"));
        let (_, args) = call(&body[1]);
        assert_eq!(args[1].label.as_deref(), Some("use"));
    }

    #[test]
    fn dart_cascades_and_closures() {
        let x = one(
            Dialect::Dart,
            "final r = Router()..get('/a', (Request q) => ok())..mount('/b', c);",
        );
        let E::Let(names, _, Some(v)) = &x.e else {
            panic!()
        };
        assert_eq!(&*names[0], "r");
        let E::Cascade(_, calls) = &v.e else { panic!() };
        assert_eq!(calls.len(), 2);
    }

    #[test]
    fn cpp_declarations_lambdas_and_generics() {
        let toks = lex_part(
            Dialect::Cpp,
            "crow::Blueprint bp(\"v1\"); auto r = std::make_unique<router_t<int>>(); \
             svr.Get(\"/x\", [&](const Request& req, Response& res) { res.set(1); });",
            1,
        );
        let body = block(Dialect::Cpp, 0, &toks);
        assert_eq!(body.len(), 3, "{body:?}");
        assert!(
            matches!(&body[0].e, E::Let(n, Some(t), Some(_)) if &*n[0] == "bp" && t.is(&["Blueprint"]))
        );
        let E::Let(_, _, Some(v)) = &body[1].e else {
            panic!()
        };
        let E::Call(f, _) = &v.e else { panic!("{v:?}") };
        assert!(matches!(&f.e, E::Name(_, g) if g[0].is(&["router_t"])));
        let (_, args) = call(&body[2]);
        assert!(matches!(&args[1].v.e, E::Fun(f) if f.params.len() == 2));
    }

    #[test]
    fn zig_values_without_a_type() {
        let x = one(
            Dialect::Zig,
            "const r = &.{ .get(\"/\", a), .group(\"/b\", &.{ .{ .path = \"/c\" } }) };",
        );
        let E::Let(_, _, Some(v)) = &x.e else {
            panic!()
        };
        let E::List(items) = &v.e else {
            panic!("{v:?}")
        };
        assert_eq!(items.len(), 2);
        assert_eq!(call(&items[1]).0, "group");
    }

    #[test]
    fn php_arrays_and_static_calls() {
        let x = one(
            Dialect::Php,
            "Route::prefix('v1')->group(function () { Route::get('/a', [A::class, 'b']); });",
        );
        let E::Call(f, args) = &x.e else { panic!() };
        assert!(matches!(&f.e, E::Dot(Some(_), n, _) if &**n == "group"));
        let E::Fun(f) = &args[0].v.e else { panic!() };
        let (name, args) = call(&f.body()[0]);
        assert_eq!(name, "Route.get");
        assert!(matches!(&args[1].v.e, E::List(v) if v.len() == 2));
    }

    #[test]
    fn branches_keep_every_arm() {
        let x = one(
            Dialect::Dart,
            "switch (context.request.method) { case HttpMethod.get: return a(); case HttpMethod.post: return b(); default: return c(); }",
        );
        let E::Branch(_, arms) = &x.e else { panic!() };
        assert_eq!(arms.len(), 3);
        let x = one(Dialect::Rust, "if a { b() } else if c { d() } else { e() }");
        assert!(matches!(&x.e, E::Branch(_, arms) if arms.len() == 2));
    }
}
