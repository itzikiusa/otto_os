//! Ruby as the shared program model: calls with their blocks as last argument,
//! symbols as strings, `a: 1` as labelled arguments.

use std::collections::HashSet;
use std::rc::Rc;

use super::lex::{flat, lex, Piece, Rt, KEYWORDS, T};
use super::schema::RubyLang;
use crate::langs::tokens::lex::{Dialect, Tok};
use crate::langs::tokens::syn::{
    walk_all, Arg, Arm, Ex, Field, Func, Global, Kind, Prm, Program, Ty, TypeDecl, E, X,
};

/// Functions of Ruby are parsed here and never again, so the shared parser does
/// not know the language.
const D: Dialect = Dialect::Php;

/// A class or module with the statements in its body.
#[derive(Debug)]
pub(super) struct Class {
    /// With the modules around it, joined by dots.
    pub name: String,
    pub parent: Option<String>,
    pub body: Vec<X>,
    pub file: u32,
    pub line: u32,
}

#[derive(Default)]
pub(super) struct Ruby {
    pub p: Program,
    pub classes: Vec<Rc<Class>>,
    /// Words the program teaches Rails, in one and in many.
    words: Vec<(String, String)>,
}

impl Ruby {
    pub fn add_file(&mut self, rel: &str, text: &str) -> u32 {
        let toks = lex(text, 1);
        let file = self.p.add_file(rel, &flat(&toks));
        let mut ps = Ps {
            t: &toks,
            i: 0,
            file,
            out: self,
            owner: Vec::new(),
            known: HashSet::new(),
            command: false,
            shared: false,
            depth: 0,
            copied: 0,
        };
        while ps.i < ps.t.len() {
            let from = ps.i;
            for x in ps.body(&[]) {
                ps.out.p.top.push((file, x));
            }
            // An `end` too many.
            ps.i = ps.i.max(from + 1);
        }
        file
    }

    /// Settle what could not be known before every file was read: which classes
    /// the names behind `<` and `include` stand for, and what the variables of
    /// an instance hold.
    pub fn finish(&mut self) {
        let mut held: Vec<Global> = Vec::new();
        let mut all = Vec::new();
        let mut types: Vec<_> = self.p.types.iter().collect();
        types.sort_by_key(|(name, _)| *name);
        for (name, decls) in types {
            for (i, d) in decls.iter().enumerate() {
                let supers = d.supers.iter().map(|s| match self.class(&s.name, name) {
                    Some(c) if c.name != **name => Ty::new(&c.name, Vec::new()),
                    _ => s.clone(),
                });
                let supers = supers.collect();
                let mut fields: Vec<Field> = Vec::new();
                for f in self.p.methods(name).filter(|f| f.file == d.file) {
                    walk_all(&f.body(), &mut |x| {
                        let E::Assign(to, v) = &x.e else { return };
                        let E::Name(parts, _) = &to.e else { return };
                        let known = fields.iter().any(|f| f.name == parts[0]);
                        if known || !parts[0].starts_with('@') {
                            return;
                        }
                        if let Some(ty) = RubyLang(self).evident(v) {
                            fields.push(Field {
                                ty,
                                ..field_of(&parts[0])
                            });
                        } else if !matches!(v.e, E::Null) {
                            held.push(Global {
                                name: Rc::clone(&parts[0]),
                                owner: Some(Rc::clone(name)),
                                ty: None,
                                value: Some(Rc::clone(v)),
                                file: d.file,
                            });
                        }
                    });
                }
                all.push((Rc::clone(name), i, supers, fields));
            }
        }
        for g in held {
            self.p.add_global(g);
        }
        for (name, i, supers, fields) in all {
            let decl = self.p.types.get_mut(&name).and_then(|d| d.get_mut(i));
            if let Some(d) = decl.and_then(Rc::get_mut) {
                d.supers = supers;
                d.fields.extend(fields);
            }
        }
    }

    /// `inflect.irregular 'goose', 'geese'` and `inflect.uncountable 'tackle'`
    pub fn learn(&mut self) {
        let mut found = Vec::new();
        for (_, x) in &self.p.top {
            crate::langs::tokens::syn::walk(x, &mut |x| {
                let Some((Some(_), name, args)) = ask(x) else {
                    return;
                };
                let all = plain(args).flat_map(|x| match &x.e {
                    E::List(all) => all.clone(),
                    _ => vec![Rc::clone(x)],
                });
                let all = all.filter_map(|x| match &x.e {
                    E::Str(s) => Some(s.to_string()),
                    _ => None,
                });
                match (name, &all.collect::<Vec<_>>()[..]) {
                    ("irregular", [one, many]) => found.push((one.clone(), many.clone())),
                    ("uncountable", all) => {
                        found.extend(all.iter().map(|w| (w.clone(), w.clone())))
                    }
                    _ => {}
                }
            });
        }
        self.words = found;
    }

    pub fn singular(&self, word: &str) -> String {
        let own = self.words.iter().find(|(_, many)| many == word);
        own.map_or_else(|| super::schema::singular(word), |(one, _)| one.clone())
    }

    pub fn plural(&self, word: &str) -> String {
        let own = self.words.iter().find(|(one, _)| one == word);
        own.map_or_else(|| super::schema::plural(word), |(_, many)| many.clone())
    }

    /// A function of a class, also one it got from its parents and modules.
    pub fn method(&self, class: &str, name: &str) -> Option<&Rc<Func>> {
        self.p.method(class, name)
    }

    /// The class a name in a file stands for, the innermost one first.
    pub fn class(&self, name: &str, around: &str) -> Option<&Rc<Class>> {
        let name = name.trim_start_matches('.');
        let mut outer = around;
        loop {
            let full = if outer.is_empty() {
                name.to_owned()
            } else {
                format!("{outer}.{name}")
            };
            if let Some(c) = self.classes.iter().find(|c| c.name == full) {
                return Some(c);
            }
            if outer.is_empty() {
                break;
            }
            outer = outer.rsplit_once('.').map_or("", |(o, _)| o);
        }
        let end = format!(".{name}");
        self.classes.iter().find(|c| c.name.ends_with(&end))
    }

    /// Every part of a class: it may be opened again in other files.
    pub fn parts<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Rc<Class>> + 'a {
        self.classes.iter().filter(move |c| c.name == name)
    }

    /// Whether a class comes from one of these, however deep.
    pub fn is_a(&self, c: &Class, wanted: &[&str]) -> bool {
        let mut parent = self.parts(&c.name).find_map(|c| c.parent.clone());
        let mut around = c.name.clone();
        for _ in 0..12 {
            let Some(name) = parent else { return false };
            if wanted.contains(&name.trim_start_matches('.')) {
                return true;
            }
            let Some(next) = self.class(&name, &around) else {
                return false;
            };
            if next.name == around {
                return false;
            }
            around.clone_from(&next.name);
            parent = self.parts(&next.name).find_map(|c| c.parent.clone());
        }
        false
    }
}

fn mk(line: u32, e: E) -> X {
    Rc::new(Ex { e, line })
}

fn pos(v: X) -> Arg {
    Arg { label: None, v }
}

struct Ps<'a> {
    t: &'a [Rt],
    i: usize,
    file: u32,
    out: &'a mut Ruby,
    owner: Vec<String>,
    /// Variables of the function that is read now.
    known: HashSet<String>,
    /// Inside the arguments of a call without brackets: a `do` is not theirs.
    command: bool,
    /// Inside `class << self`.
    shared: bool,
    /// Values inside values around this place.
    depth: u32,
    /// Words given to functions so far.
    copied: usize,
}

/// Words of one file that are given to its functions, all together.
const MAX_WORDS: usize = 1_000_000;

/// Values inside values that are followed.
const MAX_DEPTH: u32 = 250;
/// Steps of one chain: `a.b.c` and `a + b + c`. Each is one level of the tree.
const MAX_CHAIN: u32 = 3_000;

const END: &[&str] = &[
    "end", "else", "elsif", "when", "in", "rescue", "ensure", "then",
];

impl Ps<'_> {
    /// The class around this place with everything around it.
    fn around(&self) -> Option<Rc<str>> {
        (!self.owner.is_empty()).then(|| Rc::from(self.owner.join(".")))
    }

    fn peek(&self) -> Option<&Rt> {
        self.t.get(self.i)
    }

    fn op(&self, s: &str) -> bool {
        self.peek().is_some_and(|t| t.op(s))
    }

    fn word(&self, s: &str) -> bool {
        self.peek().is_some_and(|t| t.word(s))
    }

    fn eat(&mut self, s: &str) -> bool {
        let is = self.peek().is_some_and(|t| t.op(s) || t.word(s));
        self.i += usize::from(is);
        is
    }

    /// A value inside another one.
    fn deeper(&mut self, read: fn(&mut Self) -> X) -> X {
        if self.depth >= MAX_DEPTH {
            return self.cut();
        }
        self.depth += 1;
        let x = read(self);
        self.depth -= 1;
        x
    }

    /// Leave a value out, with every bracket and block in it.
    fn cut(&mut self) -> X {
        let line = self.line();
        let mut open = 0;
        let mut starts = true;
        while let Some(t) = self.peek() {
            let word = if t.t == T::Id { t.s.as_str() } else { "" };
            let sign = if t.t == T::Op { t.s.as_str() } else { "" };
            let opens = matches!(sign, "(" | "[" | "{")
                || matches!(word, "do" | "def" | "class" | "module" | "begin" | "case")
                || (starts && matches!(word, "if" | "unless" | "while" | "until" | "for"));
            let closes = matches!(sign, ")" | "]" | "}") || word == "end";
            if open == 0 && (closes || t.t == T::Nl) {
                break;
            }
            open += i32::from(opens) - i32::from(closes);
            starts = t.t == T::Nl || t.t == T::Op || matches!(word, "then" | "else" | "do");
            self.i += 1;
        }
        self.missed(line)
    }

    /// Say once per file that something is left out.
    fn missed(&mut self, line: u32) -> X {
        let cuts = &mut self.out.p.cuts;
        if !cuts.iter().any(|(file, _)| *file == self.file) {
            cuts.push((self.file, line));
        }
        mk(line, E::Cut)
    }

    /// One more step of a chain; one that does not end starts anew.
    fn longer(&mut self, steps: &mut u32, x: X) -> X {
        *steps += 1;
        if *steps <= MAX_CHAIN {
            return x;
        }
        *steps = 0;
        self.missed(x.line)
    }

    fn skip_nl(&mut self) {
        while self.peek().is_some_and(|t| t.t == T::Nl) {
            self.i += 1;
        }
    }

    fn line(&self) -> u32 {
        let t = self.peek().or(self.t.last());
        t.map_or(1, |t| t.line)
    }

    /// Statements up to an `end` or a word such as `else`, or one of `also`.
    fn body(&mut self, also: &[&str]) -> Vec<X> {
        let mut out = Vec::new();
        loop {
            self.skip_nl();
            let Some(t) = self.peek() else { break };
            let ends = (t.t == T::Id && END.contains(&t.s.as_str()))
                || (t.t == T::Op && also.contains(&t.s.as_str()));
            if ends {
                break;
            }
            let from = self.i;
            let command = std::mem::replace(&mut self.command, false);
            out.push(self.stmt());
            self.command = command;
            if self.i == from {
                self.i += 1;
            }
        }
        out
    }

    fn stmt(&mut self) -> X {
        let mut x = self.expr();
        let line = x.line;
        if self.op(",") {
            // `a, b = c`
            let mut all = vec![x];
            while self.eat(",") {
                self.eat("*");
                all.push(self.ternary());
            }
            let all = mk(line, E::Tuple(all));
            self.learn(&all);
            x = if self.eat("=") {
                let v = self.values();
                mk(line, E::Assign(all, v))
            } else {
                all
            };
        }
        let mut steps = 0;
        loop {
            x = self.longer(&mut steps, x);
            let Some(t) = self.peek() else { return x };
            if t.t != T::Id {
                return x;
            }
            match t.s.as_str() {
                "if" | "unless" => {
                    let from = self.i;
                    self.i += 1;
                    let head = self.expr();
                    let pat = Rc::from(flat(&self.t[from..self.i]));
                    let arm = Arm {
                        pat,
                        body: Rc::new(vec![x]),
                    };
                    x = mk(line, E::Branch(Some(head), vec![arm]));
                }
                "while" | "until" => {
                    self.i += 1;
                    let head = self.expr();
                    x = mk(line, E::Loop(Vec::new(), Some(head), Rc::new(vec![x])));
                }
                "rescue" => {
                    self.i += 1;
                    let other = self.expr();
                    x = mk(line, E::Bin(Rc::from("or"), x, other));
                }
                _ => return x,
            }
        }
    }

    fn expr(&mut self) -> X {
        let mut left = self.not();
        let mut steps = 0;
        loop {
            left = self.longer(&mut steps, left);
            let op = match self.peek() {
                Some(t) if t.word("and") => "&&",
                Some(t) if t.word("or") => "||",
                _ => return left,
            };
            self.i += 1;
            self.skip_nl();
            let right = self.not();
            left = mk(left.line, E::Bin(Rc::from(op), left, right));
        }
    }

    fn not(&mut self) -> X {
        if self.word("not") {
            let line = self.line();
            self.i += 1;
            let x = self.deeper(Self::not);
            return mk(line, E::Not(x));
        }
        self.assign()
    }

    /// The names a value is given to are variables from here on.
    fn learn(&mut self, x: &X) {
        match &x.e {
            E::Name(parts, _) if parts.len() == 1 => {
                self.known.insert(parts[0].to_string());
            }
            E::Call(f, args) if args.is_empty() => {
                let f = Rc::clone(f);
                self.learn(&f);
            }
            E::Tuple(all) => {
                for x in all {
                    self.learn(x);
                }
            }
            _ => {}
        }
    }

    /// One value, or several that make a list: `a = 1, 2`
    fn values(&mut self) -> X {
        self.eat("*");
        let first = self.deeper(Self::assign);
        if self.command || !self.op(",") {
            return first;
        }
        let line = first.line;
        let mut all = vec![first];
        while self.eat(",") {
            self.eat("*");
            all.push(self.assign());
        }
        mk(line, E::List(all))
    }

    fn assign(&mut self) -> X {
        let left = self.ternary();
        let line = left.line;
        let Some(t) = self.peek().filter(|t| t.t == T::Op) else {
            return left;
        };
        let op = t.s.clone();
        match op.as_str() {
            "=" => {
                self.i += 1;
                self.skip_nl();
                self.learn(&left);
                // A plain name on the left is a variable, not a call.
                let left = match &left.e {
                    E::Call(f, args) if args.is_empty() => Rc::clone(f),
                    _ => left,
                };
                let right = if matches!(left.e, E::Name(..)) {
                    self.values()
                } else {
                    self.deeper(Self::assign)
                };
                self.constant(&left, &right);
                mk(line, E::Assign(left, right))
            }
            "||=" | "&&=" | "+=" | "-=" | "*=" | "<<=" | "|=" | "&=" | "/=" => {
                self.i += 1;
                self.skip_nl();
                self.learn(&left);
                let left = match &left.e {
                    E::Call(f, args) if args.is_empty() => Rc::clone(f),
                    _ => left,
                };
                let right = self.deeper(Self::assign);
                if op == "||=" {
                    return mk(line, E::Assign(left, right));
                }
                let of = Rc::from(op.trim_end_matches('='));
                let sum = mk(line, E::Bin(of, Rc::clone(&left), right));
                mk(line, E::Assign(left, sum))
            }
            _ => left,
        }
    }

    /// `NAME = value` outside of functions, and `Item = Struct.new(:a, :b)`.
    fn constant(&mut self, left: &X, right: &X) {
        let E::Name(parts, _) = &left.e else { return };
        let [name] = &parts[..] else { return };
        if !name.starts_with(|c: char| c.is_ascii_uppercase()) {
            return;
        }
        if let E::Call(f, args) = &right.e {
            if matches!(f.path().as_deref(), Some("Struct.new" | "Data.define")) {
                let mut d = TypeDecl::new(name, Kind::Struct, self.file, left.line);
                for a in args.iter().filter(|a| a.label.is_none()) {
                    if let E::Str(field) = &a.v.e {
                        d.fields.push(field_of(field));
                    }
                }
                self.out.p.add_type(d);
            }
        }
        self.out.p.add_global(Global {
            name: Rc::clone(name),
            owner: self.around(),
            ty: None,
            value: Some(Rc::clone(right)),
            file: self.file,
        });
    }

    fn ternary(&mut self) -> X {
        let head = self.binary(0);
        if !self.op("?") {
            return head;
        }
        self.i += 1;
        self.skip_nl();
        let yes = self.deeper(Self::ternary);
        self.skip_nl();
        // The colon stands alone or is written on the next word.
        if !self.eat(":") {
            return head;
        }
        self.skip_nl();
        let no = self.deeper(Self::ternary);
        let line = head.line;
        let arm = |pat: &str, x: X| Arm {
            pat: Rc::from(flat(&lex(pat, line))),
            body: Rc::new(vec![x]),
        };
        mk(
            line,
            E::Branch(Some(head), vec![arm("yes", yes), arm("", no)]),
        )
    }

    fn binary(&mut self, min: u8) -> X {
        let mut left = self.unary();
        let mut steps = 0;
        loop {
            left = self.longer(&mut steps, left);
            let Some(t) = self.peek().filter(|t| t.t == T::Op) else {
                return left;
            };
            let level = match t.s.as_str() {
                ".." | "..." => 1,
                "||" => 2,
                "&&" => 3,
                "==" | "!=" | "=~" | "!~" | "===" | "<=>" => 4,
                "<" | "<=" | ">" | ">=" => 5,
                "|" | "^" => 6,
                "&" => 7,
                "<<" | ">>" => 8,
                "+" | "-" => 9,
                "*" | "/" | "%" => 10,
                "**" => 11,
                _ => return left,
            };
            if level < min.max(1) {
                return left;
            }
            let op = t.s.clone();
            self.i += 1;
            self.skip_nl();
            let open = level == 1
                && self
                    .peek()
                    .is_none_or(|t| t.t == T::Nl || t.op(")") || t.op("]") || t.word("then"));
            if open {
                let none = mk(left.line, E::Null);
                left = mk(left.line, E::Bin(Rc::from(op.as_str()), left, none));
                continue;
            }
            let right = self.binary(level + 1);
            left = mk(left.line, join(&op, left, right));
        }
    }

    fn unary(&mut self) -> X {
        let line = self.line();
        if self.eat("!") {
            let x = self.deeper(Self::unary);
            return mk(line, E::Not(x));
        }
        if self.op("-") || self.op("+") || self.op("&") || self.op("*") || self.op("**") {
            let minus = self.op("-");
            self.i += 1;
            let x = self.deeper(Self::unary);
            return match &x.e {
                E::Num(n) if minus => mk(line, E::Num(-n)),
                _ => x,
            };
        }
        if self.word("defined?") {
            self.i += 1;
            let x = self.deeper(Self::unary);
            return mk(line, E::Other(vec![x]));
        }
        let x = self.deeper(Self::primary);
        self.after(x)
    }

    /// Members, indexes and blocks behind a value.
    fn after(&mut self, mut x: X) -> X {
        let mut steps = 0;
        loop {
            x = self.longer(&mut steps, x);
            let line = self.line();
            let Some(t) = self.peek() else { return x };
            if t.t == T::Op {
                match t.s.as_str() {
                    "." | "&." => {
                        self.i += 1;
                        self.skip_nl();
                        if self.op("(") {
                            // `f.(x)`
                            let args = self.bracketed();
                            x = mk(line, E::Call(x, args));
                            continue;
                        }
                        let Some(name) = self.peek().map(|t| t.s.clone()) else {
                            return x;
                        };
                        // `x.class: 1` can not be, so a label is a name in front of `? :`.
                        self.i += 1;
                        if name == "freeze" || name == "html_safe" {
                            continue;
                        }
                        let f = mk(line, E::Dot(Some(x), Rc::from(name.as_str()), Vec::new()));
                        x = self.called(f);
                        continue;
                    }
                    "::" => {
                        self.i += 1;
                        let Some(name) = self.peek().map(|t| t.s.clone()) else {
                            return x;
                        };
                        self.i += 1;
                        let upper = name.starts_with(|c: char| c.is_ascii_uppercase());
                        if let (E::Name(parts, _), true) = (&x.e, upper) {
                            let mut parts = parts.clone();
                            parts.push(Rc::from(name.as_str()));
                            let f = mk(x.line, E::Name(parts, Vec::new()));
                            x = if self.op("(") { self.called(f) } else { f };
                        } else {
                            let f = mk(line, E::Dot(Some(x), Rc::from(name.as_str()), Vec::new()));
                            x = self.called(f);
                        }
                        continue;
                    }
                    "[" if !t.sp => {
                        let args = self.bracketed();
                        x = mk(line, E::Index(x, args));
                        continue;
                    }
                    "{" if matches!(x.e, E::Call(..) | E::Dot(..)) => {
                        let f = self.block();
                        x = with_block(x, f);
                        continue;
                    }
                    _ => {}
                }
            }
            if t.word("do")
                && !self.command
                && matches!(x.e, E::Call(..) | E::Dot(..) | E::Name(..))
            {
                let f = self.block();
                x = with_block(x, f);
                continue;
            }
            return x;
        }
    }

    /// Whether what follows a name can only be its first argument.
    fn argument_next(&self) -> bool {
        let Some(t) = self.peek().filter(|t| t.sp) else {
            return false;
        };
        match t.t {
            T::Nl => false,
            T::Id => !KEYWORDS.contains(&t.s.as_str()),
            T::Op => {
                let tight = self
                    .t
                    .get(self.i + 1)
                    .is_some_and(|n| !n.sp && n.t != T::Nl);
                match t.s.as_str() {
                    "[" | "->" | "!" => true,
                    "::" | "*" | "&" | "-" | "**" => tight,
                    _ => false,
                }
            }
            _ => true,
        }
    }

    /// A name or member with the arguments behind it.
    fn called(&mut self, f: X) -> X {
        let line = f.line;
        if self.peek().is_some_and(|t| t.op("(") && !t.sp) {
            let args = self.bracketed();
            return mk(line, E::Call(f, args));
        }
        if self.argument_next() {
            let command = std::mem::replace(&mut self.command, true);
            let args = self.args();
            self.command = command;
            return mk(line, E::Call(f, args));
        }
        f
    }

    /// Arguments between brackets.
    fn bracketed(&mut self) -> Vec<Arg> {
        self.i += 1;
        let command = std::mem::replace(&mut self.command, false);
        self.skip_nl();
        let args = if self.op(")") || self.op("]") {
            Vec::new()
        } else {
            self.args()
        };
        self.skip_nl();
        if !self.eat(")") {
            self.eat("]");
        }
        self.command = command;
        args
    }

    fn args(&mut self) -> Vec<Arg> {
        let mut out: Vec<Arg> = Vec::new();
        let mut pairs: Vec<(X, X)> = Vec::new();
        // Which keys of the pairs are symbols.
        let mut symbols: Vec<bool> = Vec::new();
        loop {
            self.skip_nl();
            let Some(t) = self.peek().cloned() else { break };
            if t.op(")") || t.op("]") || t.op("}") {
                break;
            }
            if t.t == T::Label {
                self.i += 1;
                let short = self
                    .peek()
                    .is_none_or(|n| n.op(",") || n.op(")") || n.t == T::Nl);
                let v = if short && t.parts.is_empty() {
                    mk(t.line, E::Name(vec![Rc::from(t.s.as_str())], Vec::new()))
                } else {
                    self.skip_nl();
                    self.assign()
                };
                out.push(Arg {
                    label: Some(Rc::from(t.s.as_str())),
                    v,
                });
            } else if t.op("&") || t.op("*") || t.op("**") {
                self.i += 1;
                let known = self.peek().is_some_and(|n| !n.op(",") && !n.op(")"));
                if known {
                    let v = self.assign();
                    // `&:name` and `&block` are not values of their own.
                    if !t.op("&") {
                        out.push(pos(mk(t.line, E::Other(vec![v]))));
                    } else if !matches!(v.e, E::Str(_)) {
                        out.push(Arg {
                            label: Some(Rc::from("&")),
                            v,
                        });
                    }
                }
            } else {
                let v = self.not();
                if self.eat("=>") {
                    self.skip_nl();
                    let to = self.assign();
                    pairs.push((v, to));
                    symbols.push(t.t == T::Sym);
                } else {
                    out.push(pos(v));
                }
            }
            if !self.eat(",") {
                break;
            }
        }
        if let Some((k, _)) = pairs.first() {
            // Symbols as keys are the older way to write labels.
            let line = k.line;
            let mut rest = Vec::new();
            let named = pairs.len() > 1;
            for ((k, v), symbol) in pairs.into_iter().zip(symbols) {
                // `get :all => 'pens#all'` names a path, `scope :path => 'x'` an option.
                let option =
                    |s: &str| symbol && (named && !rest.is_empty() || OPTIONS.contains(&s));
                match &k.e {
                    E::Str(s)
                        if symbol && !s.contains(['/', ' ']) && (!out.is_empty() || option(s)) =>
                    {
                        out.push(Arg {
                            label: Some(Rc::clone(s)),
                            v,
                        })
                    }
                    _ => rest.push((k, v)),
                }
            }
            if !rest.is_empty() {
                out.push(pos(mk(line, E::Map(rest))));
            }
        }
        out
    }

    /// `do |a, b| .. end` or `{ |a| .. }`
    fn block(&mut self) -> X {
        let line = self.line();
        let from = self.i;
        let braces = self.op("{");
        self.i += 1;
        self.skip_nl();
        let params = if self.eat("||") {
            Vec::new()
        } else if self.eat("|") {
            self.params("|")
        } else {
            Vec::new()
        };
        // What a block names is gone after it.
        let known = self.known.clone();
        for p in &params {
            self.known.insert(p.name().to_owned());
        }
        let command = std::mem::replace(&mut self.command, false);
        let body = if braces {
            let body = self.body(&["}"]);
            self.eat("}");
            body
        } else {
            let body = self.guarded();
            self.eat("end");
            body
        };
        self.command = command;
        self.known = known;
        self.function("", line, params, body, from)
    }

    /// The words since a place. Blocks in blocks have the same ones again and
    /// again, so there is an end to it.
    fn words(&mut self, from: usize) -> Rc<[Tok]> {
        let toks = &self.t[from.min(self.i)..self.i];
        self.copied += toks.len();
        if self.copied > MAX_WORDS {
            return Rc::from([]);
        }
        Rc::from(flat(toks))
    }

    fn function(
        &mut self,
        name: &str,
        line: u32,
        params: Vec<Prm>,
        body: Vec<X>,
        from: usize,
    ) -> X {
        let mut f = Func::new(D, self.file, line, name);
        f.params = params;
        f.owner = self.around();
        f.src = self.words(from);
        // The last value is the result.
        f.mods.push(Rc::from("last"));
        f.set_body(body);
        mk(line, E::Fun(Rc::new(f)))
    }

    /// Parameters up to a closing sign or the end of the line.
    fn params(&mut self, close: &str) -> Vec<Prm> {
        let mut out = Vec::new();
        while let Some(t) = self.peek().cloned() {
            if t.op(close) || (t.t == T::Nl && close.is_empty()) {
                self.i += 1;
                break;
            }
            self.i += 1;
            let mut prm = Prm {
                required: true,
                ..Prm::default()
            };
            match t.t {
                T::Label => {
                    prm.names.push(Rc::from(t.s.as_str()));
                    prm.label = Some(Rc::from(t.s.as_str()));
                    prm.named = true;
                    let ends = |t: &Rt| t.op(",") || t.op(close) || t.t == T::Nl;
                    if !self.peek().is_none_or(ends) {
                        prm.default = Some(self.binary(7));
                        prm.required = false;
                    }
                    out.push(prm);
                }
                T::Id => {
                    prm.names.push(Rc::from(t.s.as_str()));
                    if self.eat("=") {
                        // A `|` closes the list and is no operator here.
                        prm.default = Some(self.binary(7));
                        prm.required = false;
                    }
                    out.push(prm);
                }
                _ => {}
            }
        }
        out
    }

    /// A body with its `rescue`, `else` and `ensure` parts, up to the `end`.
    fn guarded(&mut self) -> Vec<X> {
        let line = self.line();
        let mut body = self.body(&[]);
        let mut arms = Vec::new();
        while self.word("rescue") || self.word("else") || self.word("ensure") || self.word("then") {
            let rescue = self.word("rescue");
            self.i += 1;
            let mut head = Vec::new();
            if rescue {
                while self.peek().is_some_and(|t| t.t != T::Nl && !t.word("then")) {
                    if let Some(t) = self.peek() {
                        head.push(t.clone());
                    }
                    self.i += 1;
                }
                if let [.., arrow, name] = &head[..] {
                    if arrow.op("=>") {
                        self.known.insert(name.s.clone());
                    }
                }
            }
            let part = self.body(&[]);
            if rescue {
                arms.push(Arm {
                    pat: Rc::from(flat(&head)),
                    body: Rc::new(part),
                });
            } else {
                body.extend(part);
            }
        }
        if !arms.is_empty() {
            // What is rescued stands before the last value of the body.
            let at = body.len().saturating_sub(1);
            body.insert(at, mk(line, E::Branch(None, arms)));
        }
        body
    }

    // ----- values -----

    fn string(&mut self, t: &Rt) -> E {
        if t.parts.is_empty() {
            return E::Str(Rc::from(t.s.as_str()));
        }
        let mut all = Vec::new();
        for part in &t.parts {
            match part {
                Piece::Text(s) if s.is_empty() => {}
                Piece::Text(s) => all.push(mk(t.line, E::Str(Rc::from(s.as_str())))),
                Piece::Code(toks) => {
                    let mut inner = Ps {
                        t: toks,
                        i: 0,
                        file: self.file,
                        out: &mut *self.out,
                        owner: self.owner.clone(),
                        known: self.known.clone(),
                        command: false,
                        shared: false,
                        depth: self.depth + 1,
                        copied: self.copied,
                    };
                    if !toks.is_empty() {
                        all.push(inner.stmt());
                    }
                }
            }
        }
        E::Cat(all)
    }

    fn primary(&mut self) -> X {
        let line = self.line();
        let Some(t) = self.peek().cloned() else {
            return mk(line, E::Null);
        };
        let e = match t.t {
            T::Str | T::Sym => {
                self.i += 1;
                let mut e = self.string(&t);
                // Strings side by side are one.
                while self.peek().is_some_and(|n| n.t == T::Str) && t.t == T::Str {
                    let next = self.deeper(Self::primary);
                    e = join("+", mk(line, e), next);
                }
                e
            }
            T::Regex => {
                self.i += 1;
                let name = mk(line, E::Name(vec![Rc::from("Regexp")], Vec::new()));
                let text = self.string(&t);
                E::Call(name, vec![pos(mk(line, text))])
            }
            T::Words => {
                self.i += 1;
                let words = t.parts.iter().filter_map(|p| match p {
                    Piece::Text(s) => Some(mk(line, E::Str(Rc::from(s.as_str())))),
                    Piece::Code(_) => None,
                });
                E::List(words.collect())
            }
            T::Num => {
                self.i += 1;
                match t.s.parse() {
                    Ok(n) => E::Num(n),
                    Err(_) if t.s.parse::<f64>().is_ok() => E::Real,
                    Err(_) => E::Other(Vec::new()),
                }
            }
            // A label where a value should be belongs to `? :` or to a hash.
            T::Label | T::Nl => {
                self.i += usize::from(t.t == T::Label);
                E::Null
            }
            T::Op => return self.sign(&t),
            T::Id => return self.name(&t),
        };
        mk(line, e)
    }

    fn sign(&mut self, t: &Rt) -> X {
        let line = t.line;
        match t.s.as_str() {
            "(" => {
                self.i += 1;
                let command = std::mem::replace(&mut self.command, false);
                let mut all = self.body(&[")"]);
                self.eat(")");
                self.command = command;
                match all.len() {
                    1 => all.remove(0),
                    _ => mk(line, E::Block(Rc::new(all))),
                }
            }
            "[" => {
                let args = self.bracketed();
                mk(line, E::List(args.into_iter().map(|a| a.v).collect()))
            }
            "{" => {
                self.i += 1;
                let command = std::mem::replace(&mut self.command, false);
                let mut all = Vec::new();
                for a in self.args() {
                    match (a.label, &a.v.e) {
                        (Some(label), _) => all.push((mk(a.v.line, E::Str(label)), a.v)),
                        (None, E::Map(pairs)) => all.extend(pairs.iter().cloned()),
                        _ => {}
                    }
                }
                self.skip_nl();
                self.eat("}");
                self.command = command;
                mk(line, E::Map(all))
            }
            "->" => {
                let from = self.i;
                self.i += 1;
                let params = if self.eat("(") {
                    self.params(")")
                } else {
                    let mut names = Vec::new();
                    while let Some(n) = self.peek().filter(|n| n.t == T::Id && n.s != "do") {
                        names.push(Prm {
                            names: vec![Rc::from(n.s.as_str())],
                            ..Prm::default()
                        });
                        self.i += 1;
                        self.eat(",");
                    }
                    names
                };
                let known = self.known.clone();
                for p in &params {
                    self.known.insert(p.name().to_owned());
                }
                let block = self.block();
                self.known = known;
                let E::Fun(f) = &block.e else { return block };
                let body = f.body().to_vec();
                self.function("", line, params, body, from)
            }
            "::" => {
                self.i += 1;
                self.deeper(Self::primary)
            }
            ".." | "..." => {
                self.i += 1;
                self.deeper(Self::unary)
            }
            _ => {
                self.i += 1;
                mk(line, E::Null)
            }
        }
    }

    fn name(&mut self, t: &Rt) -> X {
        let line = t.line;
        self.i += 1;
        match t.s.as_str() {
            "nil" => mk(line, E::Null),
            "true" => mk(line, E::Bool(true)),
            "false" => mk(line, E::Bool(false)),
            "def" => self.def(t),
            "class" | "module" => self.class(t),
            "if" | "unless" => self.branch(),
            "case" => self.case(),
            "while" | "until" => {
                let command = std::mem::replace(&mut self.command, true);
                let head = self.expr();
                self.command = command;
                self.eat("do");
                let body = self.body(&[]);
                self.eat("end");
                mk(line, E::Loop(Vec::new(), Some(head), Rc::new(body)))
            }
            "for" => {
                let mut names = Vec::new();
                while let Some(n) = self.peek().filter(|n| !n.word("in") && n.t != T::Nl) {
                    if n.t == T::Id {
                        names.push(Rc::from(n.s.as_str()));
                    }
                    self.i += 1;
                }
                self.eat("in");
                let command = std::mem::replace(&mut self.command, true);
                let head = self.expr();
                self.command = command;
                self.eat("do");
                let body = self.body(&[]);
                self.eat("end");
                mk(line, E::Loop(names, Some(head), Rc::new(body)))
            }
            "begin" => {
                let body = self.guarded();
                self.eat("end");
                mk(line, E::Block(Rc::new(body)))
            }
            "return" | "break" | "next" => {
                let ends = self.peek().is_none_or(|n| {
                    n.t == T::Nl || n.op("}") || (n.t == T::Id && KEYWORDS.contains(&n.s.as_str()))
                });
                let v = (!ends).then(|| self.values());
                mk(line, E::Return(v))
            }
            "alias" | "undef" => {
                while self.peek().is_some_and(|n| n.t != T::Nl) {
                    self.i += 1;
                }
                mk(line, E::Other(Vec::new()))
            }
            "self" => mk(line, E::Name(vec![Rc::from("self")], Vec::new())),
            word => {
                let f = mk(line, E::Name(vec![Rc::from(word)], Vec::new()));
                let first = word.chars().next().unwrap_or('a');
                let plain = first == '@' || first == '$' || self.known.contains(word);
                if plain || (first.is_ascii_uppercase() && !self.op("(")) {
                    return f;
                }
                let x = self.called(Rc::clone(&f));
                // A name nobody gave a value is a call.
                if Rc::ptr_eq(&x, &f) {
                    mk(line, E::Call(f, Vec::new()))
                } else {
                    x
                }
            }
        }
    }

    fn branch(&mut self) -> X {
        let line = self.line();
        let mut arms = Vec::new();
        let mut head = None;
        loop {
            let from = self.i;
            let command = std::mem::replace(&mut self.command, false);
            let x = self.stmt();
            self.command = command;
            let pat = Rc::from(flat(&self.t[from..self.i]));
            head.get_or_insert(x);
            self.skip_nl();
            self.eat("then");
            let body = Rc::new(self.body(&[]));
            arms.push(Arm { pat, body });
            if self.eat("elsif") {
                continue;
            }
            if self.eat("else") {
                let body = Rc::new(self.body(&[]));
                arms.push(Arm {
                    pat: Rc::from(Vec::new()),
                    body,
                });
            }
            self.eat("end");
            return mk(line, E::Branch(head, arms));
        }
    }

    fn case(&mut self) -> X {
        let line = self.line();
        let command = std::mem::replace(&mut self.command, false);
        let head = self
            .peek()
            .is_some_and(|t| t.t != T::Nl)
            .then(|| self.stmt());
        self.command = command;
        self.skip_nl();
        let mut arms = Vec::new();
        while self.word("when") || self.word("in") {
            self.i += 1;
            let from = self.i;
            // Commas may go on over lines; the lexer has joined those.
            while self.peek().is_some_and(|t| t.t != T::Nl && !t.word("then")) {
                self.i += 1;
            }
            let pat = Rc::from(flat(&self.t[from..self.i]));
            self.eat("then");
            let body = Rc::new(self.body(&[]));
            arms.push(Arm { pat, body });
        }
        if self.eat("else") {
            let body = Rc::new(self.body(&[]));
            arms.push(Arm {
                pat: Rc::from(Vec::new()),
                body,
            });
        }
        self.eat("end");
        mk(line, E::Branch(head, arms))
    }

    // ----- declarations -----

    fn def(&mut self, t: &Rt) -> X {
        let line = t.line;
        let Some(first) = self.peek().cloned() else {
            return mk(line, E::Null);
        };
        self.i += 1;
        let mut name = first.s;
        let mut own = self.shared;
        if self.eat(".") {
            own = true;
            name = self.peek().map(|t| t.s.clone()).unwrap_or_default();
            self.i += 1;
        }
        // `def name=(v)`
        if self.peek().is_some_and(|n| n.op("=") && !n.sp) {
            self.i += 1;
            name.push('=');
        }
        let known = std::mem::take(&mut self.known);
        let params = if self.eat("(") {
            self.params(")")
        } else if self.peek().is_some_and(|n| n.t == T::Nl || n.op("=")) {
            Vec::new()
        } else {
            self.params("")
        };
        self.known
            .extend(params.iter().map(|p| p.name().to_owned()));
        let from = self.i;
        let body = if self.eat("=") {
            self.skip_nl();
            vec![self.stmt()]
        } else {
            self.guarded()
        };
        let src = self.words(from);
        self.eat("end");
        self.known = known;
        let mut f = Func::new(D, self.file, line, &name);
        f.params = params;
        f.owner = self.around();
        f.src = src;
        f.doc.clone_from(&t.doc);
        f.mods.push(Rc::from("last"));
        if own {
            f.mods.push(Rc::from("static"));
        }
        f.set_body(body);
        self.out.p.add_func(f);
        // `private def x` and `helper_method def x` name the function.
        mk(line, E::Str(Rc::from(name.as_str())))
    }

    fn class(&mut self, t: &Rt) -> X {
        let line = t.line;
        if self.eat("<<") {
            self.expr();
            let shared = std::mem::replace(&mut self.shared, true);
            self.body(&[]);
            self.shared = shared;
            self.eat("end");
            return mk(line, E::Null);
        }
        let mut path = Vec::new();
        self.eat("::");
        while let Some(n) = self.peek().filter(|n| n.t == T::Id) {
            path.push(n.s.clone());
            self.i += 1;
            if !self.eat("::") {
                break;
            }
        }
        let mut parent = None;
        if self.eat("<") {
            let x = self.expr();
            parent = match &x.e {
                // `Struct.new(:a)`, `ActiveRecord::Migration[7.1]`
                E::Index(b, _) | E::Call(b, _) => b.path(),
                _ => x.path(),
            };
            if let E::Call(_, args) = &x.e {
                if parent.as_deref() == Some("Struct.new") {
                    let mut around = self.owner.clone();
                    around.extend(path.iter().cloned());
                    let mut d = TypeDecl::new(&around.join("."), Kind::Struct, self.file, line);
                    for a in args {
                        if let E::Str(name) = &a.v.e {
                            d.fields.push(field_of(name));
                        }
                    }
                    self.out.p.add_type(d);
                }
            }
        }
        let depth = self.owner.len();
        self.owner.extend(path.iter().cloned());
        let known = std::mem::take(&mut self.known);
        let shared = std::mem::replace(&mut self.shared, false);
        let body = self.body(&[]);
        self.eat("end");
        self.known = known;
        self.shared = shared;
        let name = self.owner.join(".");
        self.owner.truncate(depth);
        let kind = if t.s == "module" {
            Kind::Open
        } else {
            Kind::Struct
        };
        let mut d = TypeDecl::new(&name, kind, self.file, line);
        d.doc.clone_from(&t.doc);
        // Written names; what they stand for is known when all files are read.
        let written = |s: &str| Ty::new(s, Vec::new());
        d.supers.extend(parent.as_deref().map(written));
        for x in &body {
            let E::Call(f, args) = &x.e else { continue };
            if f.path()
                .is_some_and(|n| matches!(&*n, "include" | "prepend" | "helpers"))
            {
                d.supers
                    .extend(args.iter().filter_map(|a| a.v.path()).map(|p| written(&p)));
            }
        }
        self.out.p.add_type(d);
        self.out.classes.push(Rc::new(Class {
            name,
            parent,
            body,
            file: self.file,
            line,
        }));
        mk(line, E::Null)
    }
}

/// A handler with what runs before it, as one function.
pub(super) fn composed(before: &[Rc<Func>], f: &Rc<Func>) -> Rc<Func> {
    if before.is_empty() {
        return Rc::clone(f);
    }
    let mut out = Func::new(D, f.file, f.line, &f.name);
    out.params.clone_from(&f.params);
    out.owner.clone_from(&f.owner);
    out.src = Rc::clone(&f.src);
    out.doc.clone_from(&f.doc);
    out.mods.clone_from(&f.mods);
    let mut body = Vec::new();
    for b in before {
        if b.name.is_empty() {
            body.extend(b.body().iter().cloned());
        } else {
            let name = mk(b.line, E::Name(vec![Rc::clone(&b.name)], Vec::new()));
            body.push(mk(b.line, E::Call(name, Vec::new())));
        }
    }
    body.extend(f.body().iter().cloned());
    out.set_body(body);
    Rc::new(out)
}

pub(super) fn field_of(name: &str) -> Field {
    Field {
        name: Rc::from(name),
        ty: Ty::default(),
        attrs: Vec::new(),
        mods: Vec::new(),
        doc: None,
        default: None,
    }
}

/// Two values with an operator; texts become one.
fn join(op: &str, a: X, b: X) -> E {
    let text = |x: &X| matches!(x.e, E::Str(_) | E::Cat(_));
    if op != "+" || !(text(&a) || text(&b)) {
        return E::Bin(Rc::from(op), a, b);
    }
    let mut all = Vec::new();
    for x in [a, b] {
        match &x.e {
            E::Cat(inner) => all.extend(inner.iter().cloned()),
            _ => all.push(x),
        }
    }
    let texts: Option<String> = all
        .iter()
        .map(|x| match &x.e {
            E::Str(s) => Some(&**s),
            _ => None,
        })
        .collect();
    texts.map_or(E::Cat(all), |s| E::Str(Rc::from(s.as_str())))
}

fn with_block(x: X, f: X) -> X {
    let line = x.line;
    match &x.e {
        E::Call(to, args) => {
            let mut args = args.clone();
            args.push(Arg {
                label: Some(Rc::from("do")),
                v: f,
            });
            mk(line, E::Call(Rc::clone(to), args))
        }
        _ => {
            let block = Arg {
                label: Some(Rc::from("do")),
                v: f,
            };
            mk(line, E::Call(x, vec![block]))
        }
    }
}

/// A call or a member taken apart: what it is on, its name and its arguments.
pub(super) fn ask(x: &X) -> Option<(Option<&X>, &str, &[Arg])> {
    let (f, args) = match &x.e {
        E::Call(f, args) => (f, &args[..]),
        E::Dot(..) => (x, &[][..]),
        _ => return None,
    };
    match &f.e {
        E::Dot(base, name, _) => Some((base.as_ref(), name, args)),
        E::Name(parts, _) if parts.len() == 1 => Some((None, &parts[0], args)),
        _ => None,
    }
}

/// `config.api_only` as text, also where a part could be a call.
pub(super) fn dotted(x: &X) -> Option<String> {
    match ask(x) {
        Some((Some(on), name, [])) => Some(format!("{}.{name}", dotted(on)?)),
        Some((None, name, [])) => Some(name.to_owned()),
        Some(_) => None,
        None => x.path(),
    }
}

/// Options that a call of the routes may start with.
const OPTIONS: &[&str] = &[
    "path",
    "module",
    "to",
    "via",
    "only",
    "except",
    "constraints",
    "subdomain",
    "defaults",
    "format",
    "shallow",
    "controller",
    "at",
    "as",
];

pub(super) fn labelled<'a>(args: &'a [Arg], name: &str) -> Option<&'a X> {
    args.iter()
        .find(|a| a.label.as_deref() == Some(name))
        .map(|a| &a.v)
}

/// The block of a call.
pub(super) fn block_of(args: &[Arg]) -> Option<&Rc<Func>> {
    match &labelled(args, "do")?.e {
        E::Fun(f) => Some(f),
        _ => None,
    }
}

pub(super) fn plain(args: &[Arg]) -> impl Iterator<Item = &X> {
    args.iter().filter(|a| a.label.is_none()).map(|a| &a.v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calls(src: &str) -> Vec<String> {
        let mut r = Ruby::default();
        r.add_file("a.rb", src);
        let mut out = Vec::new();
        for (_, x) in &r.p.top {
            crate::langs::tokens::syn::walk(x, &mut |x| {
                if let Some((_, name, args)) = ask(x) {
                    let labels: Vec<&str> =
                        args.iter().filter_map(|a| a.label.as_deref()).collect();
                    out.push(format!("{name}/{}{labels:?}", args.len()));
                }
            });
        }
        out
    }

    #[test]
    fn blocks_go_to_the_command() {
        assert_eq!(
            calls("scope path: 'a', on: b do\n  get :x, to: 'y#z'\nend\nf(1) { g }"),
            [
                "scope/3[\"path\", \"on\", \"do\"]",
                "b/0[]",
                "get/2[\"to\"]",
                "f/2[\"do\"]",
                "g/0[]"
            ]
        );
    }

    #[test]
    fn classes_functions_and_modifiers() {
        let mut r = Ruby::default();
        r.add_file(
            "a.rb",
            "module A\n  # Hello.\n  class B < C::D\n    include E\n    def x(a, b = 1, c:)\n      return a if b\n      y = a ? 1 : 2\n      { 'k' => y, z: [1] }\n    end\n  end\nend\n",
        );
        let b = r.class("B", "A").expect("class");
        assert_eq!((b.name.as_str(), b.parent.as_deref()), ("A.B", Some("C.D")));
        let f = r.p.method("A.B", "x").expect("method");
        assert_eq!(f.params.len(), 3);
        assert_eq!(f.body().len(), 3);
        assert!(matches!(&f.body()[2].e, E::Map(all) if all.len() == 2));
    }
}
