//! Reads the body of a handler: what it takes from the request and what it
//! answers.
//!
//! The body is followed in the order it runs. What was put into the response so
//! far is kept per way through the code, so a status set in one branch does not
//! reach the reply of another. A framework says through [`Body`] what its own
//! calls mean.

use std::rc::Rc;

use serde_json::{json, Value};

use super::lex::Dialect;
use super::out::{
    add_body, add_param, add_reply, empty, merge, nest, param, reply, scheme_text, status_code,
    text_of, unread, Basic, Locals, Login, Sink, Step, JSON, TEXT, TOO_DEEP,
};
use super::syn::{walk_all, Arg, Arm, Ex, Func, Toks, Ty, E, X};
use super::value::V;
use crate::model::{self, Param, Place, Reply, Request};

/// Everything a handler says about its operation.
#[derive(Default)]
pub(crate) struct Taken {
    pub params: Vec<Param>,
    pub request: Request,
    pub replies: Vec<Reply>,
    pub logins: Vec<Login>,
}

/// The response as far as it is known on one way through the code.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct Draft {
    pub status: Option<i64>,
    pub mime: Option<String>,
    pub schema: Option<Value>,
    pub sent: bool,
}

impl Draft {
    fn blank(&self) -> bool {
        self.status.is_none() && self.mime.is_none() && self.schema.is_none()
    }
}

/// What the calls of a framework mean inside a handler.
pub(crate) trait Body {
    /// An expression of the body; what is inside it was seen before it.
    fn see(&self, s: &mut Scan<'_, '_>, x: &X);
    /// The value the handler gives back.
    fn give(&self, s: &mut Scan<'_, '_>, x: &X);
    /// Whether a function of the program is part of the handler's work: it takes
    /// the request or the response, or makes a response.
    fn passes(&self, f: &Func) -> bool;
    /// The kind of body when an expression is that of the request, read whole.
    fn body_of(&self, _: &Scan<'_, '_>, _: &X) -> Option<&'static str> {
        None
    }
    /// The schema of a value.
    fn value(&self, s: &mut Scan<'_, '_>, x: &X) -> Value {
        s.schema(x)
    }
    /// The schema of what the framework gives here: a header, a part of the path,
    /// a value of the request's body.
    fn leaf(&self, _: &mut Scan<'_, '_>, _: &X) -> Option<Value> {
        None
    }
    /// The request methods an arm of a branch is for.
    fn arm_methods(&self, _: &Scan<'_, '_>, _: Option<&X>, _: &Toks) -> Vec<String> {
        Vec::new()
    }
}

/// Calls whose function argument gives the value of the whole call.
const PASSED_ON: &[&str] = &[
    "map",
    "flatMap",
    "then",
    "flatMapThrowing",
    "map_err",
    "catchError",
    "transform",
    "always",
    "or_else",
    "tap",
    "whenComplete",
    "flatMapError",
    "flatMapErrorThrowing",
    "mapError",
    "recover",
];

pub(crate) struct Scan<'s, 'p> {
    pub sink: &'s mut Sink<'p>,
    body: &'s dyn Body,
    pub fw: &'s str,
    /// The methods of the operation; empty for any.
    pub methods: &'s [String],
    pub l: Locals,
    pub owner: Option<Rc<str>>,
    pub out: Taken,
    pub drafts: Vec<Draft>,
    /// Body of the function that is read now.
    now: Rc<Vec<X>>,
    src: Toks,
    /// Drafts at the places where the current function returns.
    exits: Vec<Draft>,
    /// Whether what the current function returns is the answer.
    given: bool,
    ended: bool,
    active: Vec<*const Func>,
    /// Variables whose keys are being collected.
    filling: Vec<(Option<*const Func>, Rc<str>)>,
    depth: u32,
}

/// A body of any media type.
const ANY: &str = "*/*";

/// The name the body of the request has inside a helper it is handed to.
pub(crate) const BODY: &str = "\0body";

impl<'s, 'p> Scan<'s, 'p> {
    pub fn new(
        sink: &'s mut Sink<'p>,
        body: &'s dyn Body,
        fw: &'s str,
        methods: &'s [String],
        f: &Rc<Func>,
    ) -> Self {
        let mut s = Self {
            l: Locals::of(f),
            sink,
            body,
            fw,
            methods,
            owner: f.owner.clone(),
            out: Taken::default(),
            drafts: vec![Draft::default()],
            now: f.body(),
            src: Rc::clone(&f.src),
            exits: Vec::new(),
            given: true,
            ended: false,
            active: vec![Rc::as_ptr(f)],
            filling: Vec::new(),
            depth: 0,
        };
        s.captured();
        s.fields();
        s.note();
        s
    }

    /// Variables of the code around a closure that hold a plain value.
    fn captured(&mut self) {
        let Some(env) = self.sink.around.clone() else {
            return;
        };
        let now = Rc::clone(&self.now);
        let vars = &mut self.l.vars;
        walk_all(&now, &mut |x| {
            let E::Name(parts, _) = &x.e else { return };
            let [name] = &parts[..] else { return };
            if vars.contains_key(name) {
                return;
            }
            let e = match env.get(name) {
                Some(V::Str(s)) => E::Str(s),
                Some(V::Num(n)) => E::Num(n),
                Some(V::Bool(b)) => E::Bool(b),
                _ => return,
            };
            let v = Rc::new(Ex { e, line: x.line });
            vars.insert(Rc::clone(name), (None, Some(v)));
        });
    }

    /// The code of the function that is read now.
    pub fn code(&self) -> Rc<Vec<X>> {
        Rc::clone(&self.now)
    }

    /// Ask the framework about every expression of the current function.
    pub fn note(&mut self) {
        let mut all: Vec<X> = Vec::new();
        let mut keep = |x: &X| {
            if matches!(x.e, E::Index(..) | E::Dot(..) | E::Call(..) | E::Name(..)) {
                all.push(Rc::clone(x));
            }
        };
        let now = Rc::clone(&self.now);
        walk_all(&now, &mut keep);
        let mut vars: Vec<_> = self.l.vars.iter().collect();
        vars.sort_by_key(|(name, (_, v))| (v.as_ref().map(|v| v.line), *name));
        for (_, (_, v)) in vars {
            walk_all(v.as_slice(), &mut keep);
        }
        // And in the functions whose values are read from what they return.
        let mut seen: Vec<Rc<Func>> = Vec::new();
        let mut at = 0;
        while self.sink.lang.unsaid() && at < all.len() && seen.len() < 20 {
            if let Some(f) = self.sink.own_function(&all[at], &self.l) {
                if !seen.iter().any(|s| Rc::ptr_eq(s, &f)) {
                    walk_all(&f.body(), &mut |x| {
                        if matches!(x.e, E::Index(..) | E::Dot(..) | E::Call(..) | E::Name(..)) {
                            all.push(Rc::clone(x));
                        }
                    });
                    seen.push(f);
                }
            }
            at += 1;
        }
        let body = self.body;
        for x in all {
            if let Some(schema) = body.leaf(self, &x) {
                self.l.known.insert(Rc::as_ptr(&x), schema);
            }
        }
    }

    /// Read a whole handler.
    pub fn run(&mut self, f: &Rc<Func>) {
        let body = f.body();
        self.stmts(&body, implicit(f));
        if !self.ended {
            self.flush();
        }
    }

    /// Read another function that also is part of the handler.
    pub fn also(&mut self, f: &Rc<Func>) {
        self.drafts = vec![Draft::default()];
        self.ended = false;
        self.follow(f, &[], true);
    }

    /// The fields of the class around the function are in scope too.
    fn fields(&mut self) {
        let p = self.sink.p;
        let Some(owner) = self.owner.clone() else {
            return;
        };
        let Some(d) = p.decl(&owner, self.l.file) else {
            return;
        };
        for f in &d.fields {
            self.l
                .vars
                .entry(Rc::clone(&f.name))
                .or_insert_with(|| (Some(f.ty.clone()).filter(|t| !t.name.is_empty()), None));
        }
    }

    // ----- the way through the code -----

    fn stmts(&mut self, body: &[X], given: bool) {
        for (i, x) in body.iter().enumerate() {
            if self.ended {
                break;
            }
            self.expr(x, given && i + 1 == body.len());
        }
    }

    fn expr(&mut self, x: &X, given: bool) {
        if self.depth > 300 || matches!(x.e, E::Cut) {
            let file = self.l.file;
            self.sink.look(file, x.line, "..", TOO_DEEP);
            return;
        }
        self.depth += 1;
        self.expr_at(x, given);
        self.depth -= 1;
    }

    fn expr_at(&mut self, x: &X, given: bool) {
        let body = self.body;
        match &x.e {
            E::Branch(head, arms) => self.branch(head.as_ref(), arms, given),
            E::Block(all) => self.stmts(all, given),
            E::Other(all) => {
                for (i, x) in all.iter().enumerate() {
                    let last = i + 1 == all.len();
                    let kept = self.drafts.clone();
                    self.expr(x, given && last);
                    // `let Some(x) = y else { return .. }`
                    if self.ended && !last {
                        self.ended = false;
                        self.drafts = kept;
                    }
                }
            }
            // A sum of hundreds of parts is not nested.
            E::Bin(op, a, _) if &**op == "+" && matches!(&a.e, E::Bin(op, ..) if &**op == "+") => {
                let mut parts = Vec::new();
                let mut first = x;
                while let E::Bin(op, a, b) = &first.e {
                    if &**op != "+" {
                        break;
                    }
                    parts.push(b);
                    first = a;
                }
                self.expr(first, false);
                for part in parts.into_iter().rev() {
                    self.expr(part, false);
                }
                body.see(self, x);
                if given {
                    body.give(self, x);
                }
            }
            // What stands behind may not run at all.
            E::Bin(op, a, b)
                if matches!(
                    &**op,
                    "orelse" | "catch" | "??" | "&&" | "||" | "and" | "or"
                ) =>
            {
                self.expr(a, false);
                let kept = self.drafts.clone();
                self.expr(b, false);
                if self.ended {
                    self.ended = false;
                    self.drafts = kept;
                } else {
                    self.join(kept);
                }
                body.see(self, x);
                if given {
                    body.give(self, x);
                }
            }
            E::Return(v) => {
                if let Some(v) = v {
                    self.expr(v, self.given);
                }
                self.leave();
            }
            E::Loop(_, head, all) => {
                if let Some(head) = head {
                    self.expr(head, false);
                }
                let before = self.drafts.clone();
                self.stmts(all, false);
                self.ended = false;
                self.join(before);
            }
            E::Fun(f) => self.closure(f, false),
            _ => {
                let passed = match &x.e {
                    E::Call(f, _) if given => match &f.e {
                        E::Dot(Some(_), name, _) => PASSED_ON.contains(&&**name),
                        _ => false,
                    },
                    _ => false,
                };
                self.passed_body(x);
                for part in x.parts() {
                    match &part.e {
                        E::Fun(f) if passed => self.closure(f, true),
                        _ => self.expr(&part, false),
                    }
                }
                if let E::Call(_, args) = &x.e {
                    let target = self.target(x).filter(|f| body.passes(f));
                    if let Some(f) = target {
                        if self.follow(&f, args, given) {
                            return;
                        }
                    }
                    self.handed(x, args);
                }
                body.see(self, x);
                if given && !passed {
                    body.give(self, x);
                }
            }
        }
    }

    /// `request.json().then([](value body) { .. })`
    fn passed_body(&mut self, x: &X) {
        let E::Call(f, args) = &x.e else { return };
        let E::Dot(Some(on), name, _) = &f.e else {
            return;
        };
        if !PASSED_ON.contains(&&**name) || !self.is_body(on) {
            return;
        }
        for a in args {
            let E::Fun(g) = &a.v.e else { continue };
            if let Some(name) = g.params.first().and_then(|p| p.names.last()) {
                let e = E::Name(vec![Rc::from(BODY)], Vec::new());
                let body = Rc::new(Ex { e, line: x.line });
                self.l.vars.insert(Rc::clone(name), (None, Some(body)));
            }
        }
    }

    /// A helper that is given the body of the request also reads from it.
    fn handed(&mut self, x: &X, args: &[Arg]) {
        if !args.iter().any(|a| self.is_body(&a.v)) {
            return;
        }
        let Some(f) = self.target(x) else { return };
        let kept = self.drafts.clone();
        self.follow(&f, args, false);
        self.drafts = kept;
    }

    fn is_body(&self, x: &X) -> bool {
        self.body.body_of(self, &self.origin(x)).is_some()
    }

    /// The current function ends here.
    fn leave(&mut self) {
        if self.given {
            self.flush();
        } else {
            self.exits.append(&mut self.drafts);
        }
        self.drafts = vec![Draft::default()];
        self.ended = true;
    }

    fn join(&mut self, more: Vec<Draft>) {
        for draft in more {
            if self.drafts.len() < 16 && !self.drafts.contains(&draft) {
                self.drafts.push(draft);
            }
        }
    }

    fn branch(&mut self, head: Option<&X>, arms: &[Arm], given: bool) {
        if let Some(head) = head {
            self.expr(head, false);
        }
        let before = self.drafts.clone();
        let mut after: Vec<Draft> = Vec::new();
        let mut complete = false;
        let mut open = false;
        let mut found = false;
        let mut carried: Vec<String> = Vec::new();
        for (i, arm) in arms.iter().enumerate() {
            let mut methods = self.body.arm_methods(self, head, &arm.pat);
            methods.append(&mut carried);
            if arm.body.is_empty() && i + 1 < arms.len() && !arm.pat.is_empty() {
                // Shares the code of the next one.
                carried = methods;
                continue;
            }
            let rest = arm.pat.is_empty()
                || arm
                    .pat
                    .first()
                    .is_some_and(|t| t.is("default") || t.is("_"));
            if !self.methods.is_empty() {
                let mine = methods.iter().any(|m| self.methods.contains(m));
                if (!methods.is_empty() && !mine) || (rest && found) {
                    continue;
                }
                found |= mine;
            }
            complete |= rest || found;
            self.drafts.clone_from(&before);
            self.ended = false;
            self.stmts(&arm.body, given);
            if !self.ended {
                open = true;
                let ends = std::mem::take(&mut self.drafts);
                self.drafts = std::mem::take(&mut after);
                self.join(ends);
                after = std::mem::take(&mut self.drafts);
            }
        }
        self.drafts = after;
        self.ended = complete && !open;
        if !complete {
            self.join(before);
        }
        if self.drafts.is_empty() {
            self.drafts.push(Draft::default());
        }
    }

    fn closure(&mut self, f: &Rc<Func>, given: bool) {
        for p in &f.params {
            if let (Some(name), false) = (p.names.first(), p.ty.name.is_empty()) {
                self.l
                    .vars
                    .entry(Rc::clone(name))
                    .or_insert_with(|| (Some(p.ty.clone()), None));
            }
        }
        let before = self.drafts.clone();
        let outer = (
            std::mem::replace(&mut self.given, given),
            std::mem::take(&mut self.exits),
        );
        self.stmts(&f.body(), given && implicit(f));
        if !self.ended && !given {
            self.leave();
        }
        self.ended = false;
        self.drafts = before;
        let (was, exits) = outer;
        self.given = was;
        let own = std::mem::replace(&mut self.exits, exits);
        self.join(own);
    }

    /// Read a function of the program that is called with the request or the
    /// response, as if it stood here.
    fn follow(&mut self, f: &Rc<Func>, args: &[Arg], given: bool) -> bool {
        let id = Rc::as_ptr(f);
        if self.active.contains(&id) || self.active.len() > 5 {
            return false;
        }
        let place = self.move_to(f, args);
        let outer = (
            std::mem::replace(&mut self.given, given),
            std::mem::take(&mut self.exits),
        );
        self.active.push(id);
        self.stmts(&f.body(), given && implicit(f));
        if !self.ended {
            self.leave();
        }
        self.active.pop();
        self.ended = false;
        self.given = outer.0;
        let exits = std::mem::replace(&mut self.exits, outer.1);
        self.move_back(place);
        self.drafts = Vec::new();
        if given {
            self.drafts.push(Draft {
                sent: true,
                ..Draft::default()
            });
        } else {
            self.join(exits);
        }
        if self.drafts.is_empty() {
            self.drafts.push(Draft::default());
        }
        true
    }

    fn move_to(&mut self, f: &Rc<Func>, args: &[Arg]) -> Outside {
        let l = self.enter(f, args);
        let place = Outside {
            l: std::mem::replace(&mut self.l, l),
            now: std::mem::replace(&mut self.now, f.body()),
            src: std::mem::replace(&mut self.src, Rc::clone(&f.src)),
            owner: std::mem::replace(&mut self.owner, f.owner.clone()),
        };
        self.fields();
        self.note();
        place
    }

    fn move_back(&mut self, place: Outside) {
        self.l = place.l;
        self.now = place.now;
        self.src = place.src;
        self.owner = place.owner;
    }

    /// The schema of what a function of the program gives for this call.
    pub fn returned(
        &mut self,
        f: &Rc<Func>,
        args: &[Arg],
        schema: &dyn Fn(&mut Self, &X) -> Value,
    ) -> Value {
        let id = Rc::as_ptr(f);
        if self.active.contains(&id) || self.active.len() > 8 {
            return model::unknown_schema();
        }
        let place = self.move_to(f, args);
        self.active.push(id);
        let body = f.body();
        let mut all: Vec<X> = Vec::new();
        returns(&body, &mut all, 0);
        if implicit(f) {
            all.extend(body.last().cloned());
        }
        let all: Vec<Value> = all.iter().map(|x| schema(self, x)).collect();
        self.active.pop();
        self.move_back(place);
        if all.is_empty() {
            return model::unknown_schema();
        }
        model::any_of(all)
    }

    /// The variables of a function with what this call gives them.
    fn enter(&mut self, f: &Func, args: &[Arg]) -> Locals {
        let mut l = Locals::of(f);
        for (i, p) in f.params.iter().enumerate() {
            let Some(name) = p.names.last() else { continue };
            let label = p.label.as_deref().unwrap_or(name).trim_start_matches('$');
            let by_name = args.iter().find(|a| a.label.as_deref() == Some(label));
            let Some(arg) = by_name.or_else(|| args.get(i).filter(|a| a.label.is_none())) else {
                continue;
            };
            let vague = p.ty.name.is_empty()
                || p.ty.name.len() == 1
                || p.ty.is(&[
                    "auto", "dynamic", "Object", "Any", "mixed", "anytype", "Json", "json",
                ]);
            let ty = if vague {
                self.sink.type_of(&arg.v, &self.l)
            } else {
                Some(p.ty.clone())
            };
            let mut same = self.literal(&arg.v);
            if self.is_body(&arg.v) {
                let e = E::Name(vec![Rc::from(BODY)], Vec::new());
                same = Some(Rc::new(Ex {
                    e,
                    line: arg.v.line,
                }));
            } else if ty.as_ref().is_none_or(|t| self.sink.vague(t, f.file)) {
                let body = self.body;
                let of = body.value(self, &arg.v);
                if !model::is_unknown_schema(&of) {
                    l.given.insert(Rc::clone(name), of);
                }
            }
            l.vars.insert(Rc::clone(name), (ty, same));
        }
        l
    }

    /// An argument that means the same inside another function.
    fn literal(&self, x: &X) -> Option<X> {
        let x = self.origin(x);
        let mut own = false;
        walk_all(std::slice::from_ref(&x), &mut |x| {
            if let E::Name(parts, _) = &x.e {
                own |= parts.len() == 1 && self.l.vars.contains_key(&parts[0]);
            }
        });
        (!own).then_some(x)
    }

    /// The function of the program a call goes to.
    pub fn target(&self, x: &X) -> Option<Rc<Func>> {
        let E::Call(f, _) = &x.e else { return None };
        let p = self.sink.p;
        let found = match &f.e {
            E::Name(parts, _) => match &parts[..] {
                [name] => {
                    if let Some((_, Some(v))) = self.l.vars.get(name) {
                        if let E::Fun(f) = &v.e {
                            return Some(Rc::clone(f));
                        }
                    }
                    let own = self.owner.as_ref().and_then(|o| p.method(o, name));
                    own.or_else(|| {
                        p.func(None, name, self.l.file)
                            .filter(|f| f.owner.is_none())
                    })
                }
                _ => {
                    let mut parts = p.expand(self.l.file, parts);
                    if let (true, Some(owner)) = (
                        matches!(&*parts[0], "self" | "static" | "Self"),
                        &self.owner,
                    ) {
                        parts[0] = Rc::clone(owner);
                    }
                    p.find(&parts, self.l.file)
                }
            },
            E::Dot(Some(base), name, _) => {
                let own = base
                    .path()
                    .is_some_and(|b| matches!(&*b, "this" | "self" | "$this" | "Self" | "static"));
                let owner = if own {
                    self.owner.as_ref().map(ToString::to_string)
                } else {
                    let ty = self.sink.type_of(base, &self.l);
                    ty.map(|t| self.sink.unwrapped(&t, self.l.file).name)
                        .or_else(|| base.path().filter(|b| p.types.contains_key(b.as_str())))
                };
                owner.and_then(|o| p.method(&o, name))
            }
            _ => None,
        };
        found.filter(|f| !f.src.is_empty()).cloned()
    }

    // ----- the response -----

    /// A new response: nothing set before counts for it.
    pub fn fresh(&mut self, status: &[i64], mime: Option<&str>, schema: Option<Value>) {
        let mut all = Vec::new();
        let given: Vec<Option<i64>> = if status.is_empty() {
            vec![None]
        } else {
            status.iter().map(|s| Some(*s)).collect()
        };
        for status in given {
            all.push(Draft {
                status,
                mime: mime.map(str::to_owned),
                schema: schema.clone(),
                sent: false,
            });
        }
        self.drafts = all;
    }

    pub fn set_status(&mut self, all: &[i64]) {
        if all.is_empty() {
            return;
        }
        let mut next: Vec<Draft> = Vec::new();
        for draft in &self.drafts {
            for status in all {
                let new = Draft {
                    status: Some(*status),
                    sent: false,
                    ..draft.clone()
                };
                if next.len() < 16 && !next.contains(&new) {
                    next.push(new);
                }
            }
        }
        self.drafts = next;
    }

    pub fn set_mime(&mut self, mime: &str) {
        for draft in &mut self.drafts {
            draft.mime = Some(mime.to_owned());
        }
    }

    pub fn set_schema(&mut self, schema: Value) {
        for draft in &mut self.drafts {
            draft.schema = Some(schema.clone());
            draft.sent = false;
        }
    }

    /// Answer with what was put together so far.
    pub fn send(&mut self) {
        let drafts = self.drafts.clone();
        for draft in drafts {
            self.put(&draft);
        }
        for draft in &mut self.drafts {
            draft.schema = None;
            draft.sent = true;
        }
    }

    /// Answer with what was set and not sent yet.
    fn flush(&mut self) {
        let drafts = std::mem::take(&mut self.drafts);
        for draft in drafts.iter().filter(|d| !d.sent && !d.blank()) {
            self.put(draft);
        }
        self.drafts.push(Draft::default());
    }

    fn put(&mut self, draft: &Draft) {
        let status = draft.status.unwrap_or(200);
        // These never have a body, whatever was set.
        let bare = matches!(status, 100..=199 | 204 | 304);
        let new = match (&draft.schema, &draft.mime) {
            _ if bare => empty(status),
            (Some(schema), mime) => {
                let usual = if schema.get("type").and_then(Value::as_str) == Some("string") {
                    TEXT
                } else {
                    JSON
                };
                reply(status, mime.as_deref().unwrap_or(usual), schema.clone())
            }
            _ => empty(status),
        };
        add_reply(&mut self.out.replies, new);
    }

    /// One whole answer that does not depend on what was set before.
    pub fn answer(&mut self, status: i64, mime: Option<&str>, schema: Option<Value>) {
        self.put(&Draft {
            status: Some(status),
            mime: mime.map(str::to_owned),
            schema,
            sent: false,
        });
    }

    /// An answer of which only the status may be known.
    pub fn unclear(&mut self, status: Option<i64>) {
        add_reply(&mut self.out.replies, unread(status));
    }

    // ----- the request -----

    pub fn param(&mut self, place: Place, name: &str, ty: Option<&Ty>, required: bool) {
        if name.is_empty() {
            return;
        }
        let schema = match ty {
            Some(ty) => self.sink.schema(ty, self.l.file),
            None => json!({"type": "string"}),
        };
        self.param_as(place, name, schema, required);
    }

    pub fn param_as(&mut self, place: Place, name: &str, schema: Value, required: bool) {
        // Not a parameter of its own: it says how to log in or what is sent.
        let quiet = place == Place::Header
            && [
                "authorization",
                "content-type",
                "accept",
                "cookie",
                "content-length",
                "host",
            ]
            .contains(&name.to_ascii_lowercase().as_str());
        let key = (place == Place::Header)
            .then(|| scheme_text(name))
            .flatten();
        if let Some(scheme) = key {
            let how = match self.sink.login_in("", &[&self.src]) {
                how @ Login::Needs(_) => how,
                _ => Login::Needs(vec![scheme]),
            };
            if !self.out.logins.contains(&how) {
                self.out.logins.push(how);
            }
            return;
        }
        if !quiet && !name.is_empty() {
            add_param(&mut self.out.params, param(place, name, schema, required));
        }
    }

    /// The body as raw text, whatever it holds. Reading it as something else
    /// says more.
    pub fn take_raw(&mut self) {
        if matches!(self.out.request, Request::None | Request::Unknown) {
            self.take(ANY, json!({}));
        }
    }

    pub fn take(&mut self, mime: &str, schema: Value) {
        if let Request::Bodies { bodies, .. } = &mut self.out.request {
            bodies.retain(|b| b.mime != ANY || mime == ANY);
            if bodies.is_empty() {
                self.out.request = Request::None;
            }
        }
        add_body(&mut self.out.request, mime, schema);
    }

    /// The whole body turned into a declared type, which says more than the
    /// keys that were read on the way.
    pub fn take_type(&mut self, mime: &str, schema: Value) {
        if let (Request::Bodies { bodies, .. }, true) =
            (&mut self.out.request, schema.get("$ref").is_some())
        {
            bodies.retain(|b| b.mime != mime);
            if bodies.is_empty() {
                self.out.request = Request::None;
            }
        }
        self.take(mime, schema);
    }

    /// A value that is read from somewhere inside the body.
    pub fn inside(&mut self, mime: &str, path: &[Step], schema: Value) {
        self.take(mime, nest(path, schema, false));
    }

    pub fn field(&mut self, mime: &str, name: &str, schema: Value) {
        self.take(mime, nest(&[Step::Key(name.to_owned())], schema, false));
    }

    // ----- values -----

    pub fn text(&self, x: &X) -> Option<String> {
        text_of(self.sink.p, x, &self.l)
    }

    /// What a variable was set to, through other variables.
    pub fn origin(&self, x: &X) -> X {
        let mut x = Rc::clone(x);
        for _ in 0..6 {
            let next = match &x.e {
                E::Name(parts, _) if parts.len() == 1 => {
                    self.l.vars.get(&parts[0]).and_then(|(_, v)| v.clone())
                }
                _ => None,
            };
            match next {
                Some(v) if !Rc::ptr_eq(&v, &x) => x = v,
                _ => break,
            }
        }
        x
    }

    /// The declared type of an expression.
    pub fn ty(&self, x: &X) -> Option<Ty> {
        self.sink.type_of(x, &self.l)
    }

    /// The statuses an expression can stand for.
    pub fn statuses(&self, x: &X) -> Vec<i64> {
        self.statuses_at(x, 0)
    }

    fn statuses_at(&self, x: &X, depth: u32) -> Vec<i64> {
        if depth > 8 {
            return Vec::new();
        }
        let fits = |n: i64| (100..600).contains(&n);
        match &x.e {
            E::Num(n) if fits(*n) => vec![*n],
            E::Branch(_, arms) => arms
                .iter()
                .filter_map(|a| a.body.last())
                .flat_map(|x| self.statuses_at(x, depth + 1))
                .collect(),
            E::Dot(Some(base), name, _)
                if matches!(
                    &**name,
                    "code" | "rawValue" | "value" | "value_of" | "statusCode"
                ) =>
            {
                self.statuses_at(base, depth + 1)
            }
            E::Name(..) | E::Dot(..) => {
                let from = self.origin(x);
                if !Rc::ptr_eq(&from, x) {
                    return self.statuses_at(&from, depth + 1);
                }
                let Some(path) = x.path() else {
                    return Vec::new();
                };
                let parts: Vec<Rc<str>> = path.split('.').map(Rc::from).collect();
                let global = parts.split_last().and_then(|(last, outer)| {
                    self.sink
                        .p
                        .global(outer.last().map(|o| &**o), last, self.l.file)?
                        .value
                        .clone()
                });
                if let Some(E::Num(n)) = global.as_ref().map(|v| &v.e) {
                    return vec![*n].into_iter().filter(|n| fits(*n)).collect();
                }
                let variable = matches!(&x.e, E::Name(p, _) if p.len() == 1 && self.l.vars.contains_key(&p[0]));
                if variable {
                    return Vec::new();
                }
                status_code(&path).into_iter().collect()
            }
            // A conversion, or a name written like a function.
            E::Call(f, args) => match &args[..] {
                [one] => self.statuses_at(&one.v, depth + 1),
                [] => f.path().and_then(|p| status_code(&p)).into_iter().collect(),
                _ => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    /// The schema of a value, also of one that is filled key by key.
    pub fn schema(&mut self, x: &X) -> Value {
        if let Some(schema) = self.text(x).as_deref().and_then(literal_json) {
            return schema;
        }
        if let E::Name(parts, _) = &x.e {
            if let [name] = &parts[..] {
                if let Some(schema) = self.written(name) {
                    return schema;
                }
            }
        }
        // Such variables may also stand somewhere inside of it.
        let mut names: Vec<Rc<str>> = Vec::new();
        if self.filling.len() < 5 {
            walk_all(std::slice::from_ref(x), &mut |x| {
                let E::Name(parts, _) = &x.e else { return };
                let [name] = &parts[..] else { return };
                let l = &self.l;
                if l.vars.contains_key(name) && !l.given.contains_key(name) && !names.contains(name)
                {
                    names.push(Rc::clone(name));
                }
            });
        }
        let made: Vec<(Rc<str>, Value)> = names
            .into_iter()
            .filter_map(|n| self.written(&n).map(|of| (n, of)))
            .collect();
        if made.is_empty() {
            return self.sink.value_schema(x, &self.l);
        }
        let mut l = self.l.clone();
        l.given.extend(made);
        self.sink.value_schema(x, &l)
    }

    /// What a variable is made into by setting its keys or adding elements one
    /// by one.
    pub fn written(&mut self, name: &str) -> Option<Value> {
        // Another function may have a variable of the same name.
        let around = self.active.last().copied();
        if self
            .filling
            .iter()
            .any(|(f, n)| *f == around && &**n == name)
        {
            return None;
        }
        let mut set: Vec<(Way, X)> = Vec::new();
        let now = Rc::clone(&self.now);
        walk_all(&now, &mut |x| match &x.e {
            E::Assign(to, v) => {
                if let Some(way) = self.way(to, name).filter(|w| !w.steps.is_empty()) {
                    set.push((way, Rc::clone(v)));
                }
            }
            E::Call(f, args) => {
                let E::Dot(Some(base), method, _) = &f.e else {
                    return;
                };
                match (&**method, &args[..]) {
                    (
                        "push_back" | "PushBack" | "append" | "add" | "emplace_back" | "push",
                        [.., v],
                    ) => {
                        if let Some(mut way) = self.way(base, name) {
                            way.steps.push(Step::Item);
                            set.push((way, Rc::clone(&v.v)));
                        }
                    }
                    ("emplace" | "insert" | "set" | "put" | "store", [k, v]) => {
                        let key = self.text(&k.v);
                        if let (Some(k), Some(mut way)) = (key, self.way(base, name)) {
                            way.steps.push(Step::Key(k));
                            set.push((way, Rc::clone(&v.v)));
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        });
        if set.is_empty() {
            return None;
        }
        let (declared, first) = self.l.vars.get(name).cloned().unwrap_or((None, None));
        // A type of a library says nothing about its elements.
        let foreign = |t: &Ty| {
            matches!(self.sink.basic(t, self.l.file), Basic::Named)
                && self.sink.p.decl(&t.name, self.l.file).is_none()
        };
        let told = declared.is_some_and(|t| !self.sink.vague(&t, self.l.file) && !foreign(&t));
        if told && set.iter().all(|(w, _)| matches!(w.steps[0], Step::Item)) {
            return None;
        }
        self.filling.push((around, Rc::from(name)));
        let body = self.body;
        let mut out = match (self.l.given.get(name).cloned(), first) {
            (Some(given), _) => given,
            (None, Some(v)) => body.value(self, &v),
            _ => Value::Null,
        };
        // `$all = []` says nothing when keys follow.
        let keys = set.iter().any(|(w, _)| matches!(w.steps[0], Step::Key(_)));
        let nothing = keys && out.get("items").is_some_and(model::is_unknown_schema);
        if nothing || (out.get("properties").is_none() && out.get("items").is_none()) {
            out = Value::Null;
        }
        for (way, v) in set {
            let known = match way.steps.first() {
                Some(Step::Key(k)) => out.get("properties").is_some_and(|p| p.get(k).is_some()),
                _ => false,
            };
            // A field of something else than an object made of keys.
            if way.dotted && !known {
                continue;
            }
            let of = body.value(self, &v);
            merge(&mut out, nest(&way.steps, of, true));
        }
        self.filling.pop();
        (!out.is_null()).then_some(out)
    }

    /// The steps from a variable to an expression.
    fn way(&self, x: &X, name: &str) -> Option<Way> {
        match &x.e {
            E::Name(p, _) if p.len() == 1 && &*p[0] == name => Some(Way::default()),
            E::Index(base, args) => {
                let mut way = self.way(base, name)?;
                way.steps.push(self.step(args)?);
                Some(way)
            }
            E::Dot(Some(base), field, _) => {
                let mut way = self.way(base, name)?;
                way.dotted = true;
                way.steps.push(Step::Key(field.to_string()));
                Some(way)
            }
            _ => None,
        }
    }

    /// What an index leads to: a key, an element or some computed key.
    pub fn step(&self, args: &[Arg]) -> Option<Step> {
        let Some(at) = args.first() else {
            return Some(Step::Item);
        };
        if let Some(k) = self.text(&at.v) {
            return Some(Step::Key(k));
        }
        if matches!(at.v.e, E::Num(_)) {
            return Some(Step::Item);
        }
        let ty = self.ty(&at.v)?;
        match self.sink.basic(&ty, self.l.file) {
            Basic::Value(of) if of["type"] == "integer" => Some(Step::Item),
            Basic::Value(of) if of["type"] == "string" => Some(Step::Any),
            _ => None,
        }
    }
}

/// How a place inside a variable is reached.
#[derive(Default)]
struct Way {
    steps: Vec<Step>,
    /// Through a field, not only through keys.
    dotted: bool,
}

/// Where a function was left to read another one.
struct Outside {
    l: Locals,
    now: Rc<Vec<X>>,
    src: Toks,
    owner: Option<Rc<str>>,
}

/// What a body returns, without looking into closures.
fn returns(body: &[X], out: &mut Vec<X>, depth: u32) {
    if depth > 60 {
        return;
    }
    for x in body {
        match &x.e {
            E::Return(Some(v)) => out.push(Rc::clone(v)),
            E::Fun(_) => {}
            _ => returns(&x.parts(), out, depth + 1),
        }
    }
}

/// Whether the last expression of a function is what it gives back.
fn implicit(f: &Func) -> bool {
    f.has("last") || (f.d != Dialect::Cpp && f.body().len() == 1)
}

/// The schema of JSON that is written out as text.
pub(crate) fn literal_json(text: &str) -> Option<Value> {
    if !text.trim_start().starts_with(['{', '[']) {
        return None;
    }
    let value: Value = serde_json::from_str(text).ok()?;
    Some(schema_of(&value))
}

fn schema_of(value: &Value) -> Value {
    match value {
        Value::Null => json!({"nullable": true}),
        Value::Bool(_) => json!({"type": "boolean"}),
        Value::Number(n) if n.is_f64() => json!({"type": "number"}),
        Value::Number(_) => json!({"type": "integer"}),
        Value::String(_) => json!({"type": "string"}),
        Value::Array(all) => {
            let items = all.iter().take(5).map(schema_of).collect();
            json!({"type": "array", "items": model::any_of(items)})
        }
        Value::Object(map) => {
            let props = map.iter().map(|(k, v)| (k.clone(), schema_of(v))).collect();
            model::object_schema(props, map.keys().cloned().collect())
        }
    }
}

/// What a call is on, its name, its types and its arguments.
type Called<'x> = (Option<&'x X>, &'x str, &'x [Ty], &'x [Arg]);

/// A call taken apart.
pub(crate) fn called(x: &X) -> Option<Called<'_>> {
    let E::Call(f, args) = &x.e else { return None };
    match &f.e {
        E::Name(parts, gens) => Some((None, parts.last()?, gens, args)),
        E::Dot(base, name, gens) => Some((base.as_ref(), name, gens, args)),
        _ => None,
    }
}

/// Everything a handler was seen to do, put into an operation.
pub(crate) fn fill(op: &mut model::Op, taken: Taken, logins: Vec<Login>) {
    for p in taken.params {
        add_param(&mut op.params, p);
    }
    op.request = taken.request;
    op.replies = taken.replies;
    let mut all = logins;
    all.extend(taken.logins);
    op.auth = super::out::combine(all);
}
