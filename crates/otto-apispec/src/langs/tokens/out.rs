//! From what was collected to operations, schemas and logins.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use serde_json::{json, Map, Value};

use super::eval::{Guard, Hit, Interp};
use super::lex::{split, Dialect, Tok, K};
use super::parse;
use super::syn::{walk, walk_all, Arg, Ex, Func, Global, Kind, Program, Ty, TypeDecl, E, X};
use super::value::{Env, V};
use crate::langs::Found;
use crate::model::{self, Auth, Body, Op, Param, Place, Reply, Request, Scheme};
use crate::NeedsLook;

/// What a type name means before the program's own types are looked at.
pub(crate) enum Basic {
    Value(Value),
    List(Ty),
    /// A fixed number of values in order.
    Tuple(Vec<Ty>),
    Map(Ty),
    /// The same as another type; also for wrappers and optional values.
    Same(Ty),
    /// Not a type of the language: look it up in the program.
    Named,
    Unknown,
}

/// The type of one property.
pub(crate) enum Of {
    Ty(Ty),
    Shape(Shape),
    Value(Value),
}

pub(crate) struct Prop {
    pub name: String,
    pub of: Of,
    pub required: bool,
    pub doc: Option<String>,
    /// Further keywords such as `minLength` or `default`.
    pub more: Map<String, Value>,
    /// Its own properties appear in its place.
    pub flat: bool,
}

impl Prop {
    pub fn new(name: &str, ty: Ty, required: bool) -> Self {
        Self {
            name: name.to_owned(),
            of: Of::Ty(ty),
            required,
            doc: None,
            more: Map::new(),
            flat: false,
        }
    }
}

/// What a declared type looks like on the wire.
pub(crate) enum Shape {
    Object(Vec<Prop>),
    /// One of these texts.
    Texts(Vec<String>),
    Any(Vec<Shape>),
    Same(Ty),
    Value(Value),
    /// An object that has more than these.
    Open(Vec<Prop>),
    /// What a function of the type gives, and what the word for the object itself
    /// stands for in it.
    Written(Rc<Func>, Option<(Rc<str>, Ty)>),
    Unknown,
}

/// How a call of a library puts together what it gives.
pub(crate) enum Built {
    /// This very value.
    Same(X),
    /// A list of such values.
    Items(X),
    /// An element of this list.
    Element(X),
    /// The fields of all of these objects; a later one goes before an earlier one.
    Joined(Vec<X>),
    /// Every element of a list put through a function.
    Mapped(X, Rc<Func>),
    /// Some of the fields of an object, or all but these.
    Kept(X, Vec<String>, bool),
    /// A value that may be left out.
    Maybe(Option<X>),
    Value(Value),
}

pub(crate) trait Lang {
    fn basic(&self, ty: &Ty) -> Basic;
    fn shape(&self, p: &Program, d: &TypeDecl) -> Shape;

    /// The type of an expression only this language knows about.
    fn type_of(&self, _: &Program, _: &X) -> Option<Ty> {
        None
    }

    /// What a call of a library gives, when it is made from its arguments.
    fn built(&self, _: &X) -> Option<Built> {
        None
    }

    /// The type an argument names where types are values: `read(User, body)`.
    fn type_in(&self, _: &X) -> Option<Ty> {
        None
    }

    /// Whether functions often do not say what they give, so that it has to be
    /// read from what they return.
    fn unsaid(&self) -> bool {
        false
    }

    /// What a method of a library type gives.
    fn method_type(&self, _owner: &Ty, _name: &str) -> Option<Ty> {
        None
    }

    /// Whether a field, or what a getter gives, can be nothing.
    fn nullable(&self, _: &Program, _owner: &TypeDecl, _name: &str) -> bool {
        false
    }

    /// Whether a type of another file has to be imported to be meant.
    fn strict(&self) -> bool {
        false
    }

    /// The type a caller sees: without futures and results.
    fn result<'t>(&self, ty: &'t Ty) -> &'t Ty {
        ty
    }
}

/// Variables of a function: their declared types and what they were set to.
#[derive(Clone, Default)]
pub(crate) struct Locals {
    pub vars: HashMap<Rc<str>, (Option<Ty>, Option<X>)>,
    /// What the caller handed over, where the function does not say its type.
    pub given: HashMap<Rc<str>, Value>,
    /// What a framework gives here: a header, a part of the path, a value of the
    /// body. By the address of the expression, which the function keeps alive.
    pub known: HashMap<*const Ex, Value>,
    /// Calls that change a variable, in order: `res.set_status(201)`.
    pub changes: Vec<(Rc<str>, X)>,
    pub file: u32,
    /// The type the function belongs to.
    pub owner: Option<Rc<str>>,
}

impl Locals {
    pub fn of(f: &Func) -> Self {
        let mut out = Self {
            file: f.file,
            owner: f.owner.clone(),
            ..Self::default()
        };
        for p in &f.params {
            if let [name] = &p.names[..] {
                let ty = (!p.ty.name.is_empty()).then(|| p.ty.clone());
                out.vars.insert(Rc::clone(name), (ty, None));
            } else {
                out.apart(&p.names, Some(&p.ty), None);
            }
        }
        let php = f.d == Dialect::Php;
        walk_all(&f.body(), &mut |x| match &x.e {
            E::Let(names, ty, v) if names.len() > 1 => out.apart(names, ty.as_ref(), v.as_ref()),
            E::Assign(to, v) if php && matches!(to.e, E::Map(_) | E::List(_)) => {
                out.unpacked(to, v)
            }
            E::Call(f, _) => {
                if let E::Dot(Some(on), ..) = &f.e {
                    // `$response->headers->set(..)`
                    let on = match &on.e {
                        E::Dot(Some(on), ..) if php => on,
                        _ => on,
                    };
                    if let E::Name(parts, _) = &on.e {
                        if let [name] = &parts[..] {
                            out.changes.push((Rc::clone(name), Rc::clone(x)));
                        }
                    }
                }
            }
            // `Some(file) => ..` holds what is asked about.
            E::Branch(Some(head), arms) => {
                for arm in arms {
                    if !arm.pat.first().is_some_and(|t| t.is("Some") || t.is("Ok")) {
                        continue;
                    }
                    if let [name] = &parse::pattern_names(&arm.pat)[..] {
                        out.vars
                            .entry(Rc::clone(name))
                            .or_insert_with(|| (None, Some(Rc::clone(head))));
                    }
                }
            }
            E::Let(names, ty, v) if names.len() == 1 => {
                let ty = ty.clone().filter(|t| !t.is(&["auto", "var", ""]));
                out.vars
                    .entry(Rc::clone(&names[0]))
                    .or_insert_with(|| (ty, v.clone()));
            }
            E::Assign(to, v) => {
                // `*res.status_mut() = StatusCode::CREATED`
                if let E::Call(f, _) = &to.e {
                    if let E::Dot(Some(on), what, _) = &f.e {
                        let set = match &**what {
                            "status_mut" => "set_status",
                            "body_mut" => "set_body",
                            _ => "",
                        };
                        if let (Some(name), false) = (on.path(), set.is_empty()) {
                            let line = x.line;
                            let e = E::Dot(Some(Rc::clone(on)), Rc::from(set), Vec::new());
                            let arg = Arg {
                                label: None,
                                v: Rc::clone(v),
                            };
                            let e = E::Call(Rc::new(Ex { e, line }), vec![arg]);
                            let call = Rc::new(Ex { e, line });
                            out.changes.push((Rc::from(name.as_str()), call));
                        }
                    }
                }
                if let E::Name(parts, _) = &to.e {
                    if let [name] = &parts[..] {
                        out.vars
                            .entry(Rc::clone(name))
                            .or_insert_with(|| (None, Some(Rc::clone(v))));
                    }
                }
            }
            // The variable of a loop is an element of what is looped over.
            E::Loop(names, Some(over), _) if names.len() == 1 => {
                let e = E::Index(Rc::clone(over), Vec::new());
                let item = Rc::new(Ex { e, line: x.line });
                out.vars
                    .entry(Rc::clone(&names[0]))
                    .or_insert_with(|| (None, Some(item)));
            }
            _ => {}
        });
        out.settle();
        out
    }

    /// In `let user = user.name;` the second `user` is an earlier one. Without
    /// this, following the variables would have no end.
    fn settle(&mut self) {
        let mut names: Vec<(u32, Rc<str>)> = self
            .vars
            .iter()
            .filter_map(|(name, (_, v))| Some((v.as_ref()?.line, Rc::clone(name))))
            .collect();
        names.sort_unstable();
        let mut done = HashSet::new();
        let mut earlier = Vec::new();
        for (_, name) in &names {
            self.circle(name, &mut Vec::new(), &mut done, &mut earlier);
        }
        for (name, all) in earlier {
            if let Some((_, Some(v))) = self.vars.get_mut(&name) {
                *v = Ex::before(v, &all);
            }
        }
    }

    /// Finds the variables that lead back to one of the open ones.
    fn circle(
        &self,
        name: &Rc<str>,
        open: &mut Vec<Rc<str>>,
        done: &mut HashSet<Rc<str>>,
        earlier: &mut Vec<(Rc<str>, HashSet<Rc<str>>)>,
    ) {
        let Some((_, Some(v))) = self.vars.get(name) else {
            return;
        };
        // A function that calls itself is noticed where it is called.
        if matches!(v.e, E::Fun(_)) || !done.insert(Rc::clone(name)) {
            return;
        }
        let mut used: Vec<Rc<str>> = Vec::new();
        walk(v, &mut |x| {
            if let Some(n) = x.variable().filter(|n| !used.contains(n)) {
                used.push(Rc::clone(n));
            }
        });
        open.push(Rc::clone(name));
        let (back, on): (Vec<_>, Vec<_>) = used.into_iter().partition(|n| open.contains(n));
        for n in &on {
            self.circle(n, open, done, earlier);
        }
        open.pop();
        if !back.is_empty() {
            earlier.push((Rc::clone(name), back.into_iter().collect()));
        }
    }

    /// Variables a tuple is taken apart into.
    fn apart(&mut self, names: &[Rc<str>], ty: Option<&Ty>, v: Option<&X>) {
        let types = ty.and_then(|t| t.find(&["()"])).map(|t| &t.args[..]);
        let types = types.filter(|t| t.len() == names.len());
        for (i, name) in names.iter().enumerate() {
            let ty = types.map(|t| t[i].clone());
            let part = v.map(|v| match &v.e {
                E::Tuple(all) if all.len() == names.len() => Rc::clone(&all[i]),
                _ => {
                    let at = Rc::new(Ex {
                        e: E::Num(i as i64),
                        line: v.line,
                    });
                    let e = E::Index(Rc::clone(v), vec![Arg { label: None, v: at }]);
                    Rc::new(Ex { e, line: v.line })
                }
            });
            if ty.is_some() || part.is_some() {
                self.vars
                    .entry(Rc::clone(name))
                    .or_insert_with(|| (ty, part));
            }
        }
    }

    /// `['id' => $id] = $data;` and `[$a, $b] = $pair;`
    fn unpacked(&mut self, to: &X, v: &X) {
        let named: Vec<(X, X)> = match &to.e {
            E::Map(pairs) => pairs.clone(),
            E::List(names) => names
                .iter()
                .enumerate()
                .map(|(i, name)| {
                    let at = E::Num(i as i64);
                    (
                        Rc::new(Ex {
                            e: at,
                            line: v.line,
                        }),
                        Rc::clone(name),
                    )
                })
                .collect(),
            _ => return,
        };
        for (at, name) in named {
            let E::Name(parts, _) = &name.e else { continue };
            let [name] = &parts[..] else { continue };
            let part = match (&v.e, &at.e) {
                (E::List(all), E::Num(i)) => all.get(*i as usize).cloned(),
                _ => None,
            };
            let part = part.unwrap_or_else(|| {
                let e = E::Index(Rc::clone(v), vec![Arg { label: None, v: at }]);
                Rc::new(Ex { e, line: v.line })
            });
            self.vars
                .entry(Rc::clone(name))
                .or_insert((None, Some(part)));
        }
    }

    /// A string an expression stands for, through variables of the function.
    pub fn text(&self, x: &X) -> Option<String> {
        match &x.e {
            E::Str(s) => Some(s.to_string()),
            E::As(x, _) => self.text(x),
            E::Name(parts, _) => match &parts[..] {
                [name] => match self.vars.get(name)? {
                    (_, Some(v)) if !matches!(v.e, E::Name(..)) => self.text(v),
                    _ => None,
                },
                _ => None,
            },
            // Text in another form: `U("x")`, `String("x")`.
            E::Call(f, args) => {
                let ([one], E::Name(parts, _)) = (&args[..], &f.e) else {
                    return None;
                };
                let holds = [
                    "U",
                    "_T",
                    "_XPLATSTR",
                    "String",
                    "string",
                    "string_view",
                    "s",
                ];
                let last = parts.last()?;
                holds
                    .contains(&&**last)
                    .then(|| self.text(&one.v))
                    .flatten()
            }
            _ => None,
        }
    }
}

pub(crate) struct Sink<'p> {
    pub p: &'p Program,
    pub lang: &'p dyn Lang,
    pub found: Found,
    known: HashSet<(String, String, String, u32)>,
    /// Types whose fields are being read now, by file and line.
    open: Vec<(u32, u32)>,
    /// The variables around the handler that is read now.
    pub around: Option<Env>,
}

const MAX_DEPTH: u32 = 24;

/// Why a program that was not followed to its end needs a look.
pub(crate) const TOO_LONG: &str =
    "The program is too large to be followed to its end, so routes may be missing.";

/// Why something that nests without end needs a look.
pub(crate) const TOO_DEEP: &str =
    "The code here nests too deep to be followed, so something may be missing.";

impl<'p> Sink<'p> {
    pub fn new(p: &'p Program, lang: &'p dyn Lang) -> Self {
        let mut out = Self {
            p,
            lang,
            found: Found::default(),
            known: HashSet::new(),
            open: Vec::new(),
            around: None,
        };
        for (file, line) in &p.cuts {
            out.look(*file, *line, "..", TOO_DEEP);
        }
        out
    }

    pub fn look(&mut self, file: u32, line: u32, text: &str, reason: &str) {
        let look = NeedsLook {
            file: self.p.rel(file).to_owned(),
            line,
            text: text.to_owned(),
            reason: reason.to_owned(),
        };
        if !self.found.needs_look.contains(&look) {
            self.found.needs_look.push(look);
        }
    }

    /// Everything the evaluation could not resolve.
    pub fn looks_of(&mut self, it: &Interp<'_>) {
        self.around = None;
        for look in it.looks.iter().chain(&it.empty_mounts()) {
            self.look(look.file, look.line, &look.text, &look.reason);
        }
        self.found.truncated |= it.cut;
    }

    /// Says that a framework is used although nothing of it could be read. The
    /// names are words of the source with the framework they stand for.
    pub fn nothing(&mut self, names: &[(&str, &str)]) {
        if !(self.found.ops.is_empty() && self.found.needs_look.is_empty()) {
            return;
        }
        let p = self.p;
        for (word, framework) in names {
            let mut files = 0..u32::try_from(p.files.len()).unwrap_or(0);
            if let Some(file) = files.find(|f| p.uses(*f, &[word])) {
                let why = "This framework is used, but none of its routes could be read.";
                self.look(file, 1, framework, why);
                return;
            }
        }
    }

    /// The path of a hit, or a remark when it is not known.
    pub fn path_of(&mut self, hit: &Hit) -> Option<String> {
        self.around = match &hit.route.handler {
            V::Fun(_, env) => Some(Rc::clone(env)),
            _ => None,
        };
        match &hit.path {
            Ok(path) => Some(path.clone()),
            Err(text) => {
                let methods = if hit.route.methods.is_empty() {
                    "ANY".to_owned()
                } else {
                    hit.route.methods.join("|")
                };
                let (file, line) = hit.mount.unwrap_or((hit.route.file, hit.route.line));
                let mut text = format!("{methods} {text}");
                if let Some(f) = hit.route.handler.fun().filter(|f| !f.name.is_empty()) {
                    text.push_str(&format!(" ({})", f.name));
                }
                self.look(
                    file,
                    line,
                    &text,
                    "The path of this route is only known at run time.",
                );
                None
            }
        }
    }

    /// Add one operation per method, each only once.
    pub fn add(&mut self, op: &Op, methods: &[String]) {
        let any = ["ANY".to_owned()];
        let methods = if methods.is_empty() {
            &any[..]
        } else {
            methods
        };
        for method in methods {
            let host = op.host.as_deref().unwrap_or("");
            let place = format!("{host}{}{:?}", op.path, op.patterns);
            let key = (method.clone(), place, op.file.clone(), op.line);
            if self.known.insert(key) {
                let mut op = op.clone();
                op.method.clone_from(method);
                self.found.ops.push(op);
            }
        }
    }

    // ----- schemas -----

    pub fn schema(&mut self, ty: &Ty, file: u32) -> Value {
        self.schema_at(ty, file, 0)
    }

    fn schema_at(&mut self, ty: &Ty, file: u32, depth: u32) -> Value {
        if depth > MAX_DEPTH || ty.name.is_empty() {
            return model::unknown_schema();
        }
        match self.basic(ty, file) {
            Basic::Tuple(all) => {
                let n = all.len();
                let items = all
                    .iter()
                    .map(|t| self.schema_at(t, file, depth + 1))
                    .collect();
                json!({"type": "array", "items": model::any_of(items), "minItems": n, "maxItems": n})
            }
            Basic::Value(v) => v,
            Basic::Unknown => model::unknown_schema(),
            Basic::Same(inner) => self.schema_at(&inner, file, depth + 1),
            Basic::List(inner) => {
                let items = self.schema_at(&inner, file, depth + 1);
                json!({"type": "array", "items": items})
            }
            Basic::Map(inner) => {
                let values = self.schema_at(&inner, file, depth + 1);
                json!({"type": "object", "additionalProperties": values})
            }
            Basic::Named => self.named(ty, file, depth),
        }
    }

    /// What a type name means here: a type of the program goes before one the
    /// language or a library has under the same name.
    pub fn basic(&self, ty: &Ty, file: u32) -> Basic {
        // Its path is an expression.
        if ty.is(&["decltype"]) {
            return Basic::Unknown;
        }
        let parts: Vec<Rc<str>> = ty.path.split('.').map(Rc::from).collect();
        let full = self.p.expand(file, &parts);
        let usual = match full.last() {
            // Imported under another name.
            Some(last) if **last != *ty.name => self.lang.basic(&Ty {
                name: last.to_string(),
                ..ty.clone()
            }),
            _ => self.lang.basic(ty),
        };
        if matches!(usual, Basic::Named) {
            return usual;
        }
        if full.len() > 1 && !self.p.local(&full[0]) {
            return usual;
        }
        let own = self.p.decl(&ty.name, file).is_some_and(|d| {
            let near = d.file == file || full.len() > 1 || !self.lang.strict();
            near && d.kind != Kind::Open && !d.tuple.iter().any(|t| t.name == ty.name)
        });
        if own {
            Basic::Named
        } else {
            usual
        }
    }

    fn named(&mut self, ty: &Ty, file: u32, depth: u32) -> Value {
        let p = self.p;
        let Some(d) = p.decl(&ty.name, file) else {
            return model::unknown_schema();
        };
        let binds: Vec<(Rc<str>, Ty)> = d
            .generics
            .iter()
            .cloned()
            .zip(ty.args.iter().cloned())
            .collect();
        let rel = p.rel(d.file);
        let shown = Ty {
            path: ty.name.clone(),
            ..ty.clone()
        }
        .show();
        let identity = format!("{rel}:{}:{shown}", d.line);
        let owner = rel
            .rsplit('/')
            .next()
            .and_then(|n| n.split('.').next())
            .unwrap_or("");
        let shape = self.lang.shape(p, d);
        if matches!(shape, Shape::Unknown) || self.endless(d) {
            return model::unknown_schema();
        }
        let place = (d.file, d.line);
        if let Shape::Same(to) = &shape {
            self.open.push(place);
            let schema = self.schema_at(&bind(to, &binds), d.file, depth + 1);
            self.open.pop();
            return schema;
        }
        let (name, new) = self.found.components.claim(&identity, &shown, owner);
        if new {
            self.open.push(place);
            let mut schema = self.shape(shape, &binds, d.file, depth + 1);
            self.open.pop();
            if let (Some(doc), Some(map)) = (&d.doc, schema.as_object_mut()) {
                map.entry("description").or_insert_with(|| json!(&**doc));
            }
            self.found.components.fill(&name, schema);
        }
        model::reference(&name)
    }

    /// `struct List<T> { next: List<Vec<T>> }` is another type every time.
    fn endless(&mut self, d: &TypeDecl) -> bool {
        let endless = self.open.iter().filter(|p| **p == (d.file, d.line)).count() > 3;
        if endless {
            self.look(
                d.file,
                d.line,
                &d.name,
                "This type contains itself with other types each time.",
            );
        }
        endless
    }

    fn shape(&mut self, shape: Shape, binds: &[(Rc<str>, Ty)], file: u32, depth: u32) -> Value {
        match shape {
            Shape::Object(props) => {
                let (props, required) = self.props(props, binds, file, depth);
                model::object_schema(props, required)
            }
            Shape::Texts(all) => json!({"type": "string", "enum": all}),
            Shape::Any(all) => {
                let all = all
                    .into_iter()
                    .map(|s| self.shape(s, binds, file, depth + 1))
                    .collect();
                model::any_of(all)
            }
            Shape::Same(ty) => self.schema_at(&bind(&ty, binds), file, depth + 1),
            Shape::Value(v) => v,
            Shape::Open(props) => {
                let (props, required) = self.props(props, binds, file, depth);
                let mut schema = model::object_schema(props, required);
                schema["additionalProperties"] = json!(true);
                schema
            }
            Shape::Written(f, this) => {
                let mut l = Locals::of(&f);
                if let Some((name, ty)) = this {
                    l.vars.insert(name, (Some(ty), None));
                }
                match handed_back(&f.body()) {
                    Some(x) if depth < MAX_DEPTH => self.value_at(&x, &l, depth + 1),
                    _ => model::unknown_schema(),
                }
            }
            Shape::Unknown => model::unknown_schema(),
        }
    }

    fn props(
        &mut self,
        props: Vec<Prop>,
        binds: &[(Rc<str>, Ty)],
        file: u32,
        depth: u32,
    ) -> (Vec<(String, Value)>, Vec<String>) {
        let mut out = Vec::new();
        let mut required = Vec::new();
        for prop in props {
            if prop.flat && depth < MAX_DEPTH {
                if let Of::Ty(ty) = &prop.of {
                    let ty = self.unwrapped(&bind(ty, binds), file);
                    let d = self.p.decl(&ty.name, file);
                    if d.is_some_and(|d| self.endless(d)) {
                        continue;
                    }
                    if let Some((inner, file)) = self.props_of(&ty, file) {
                        self.open.extend(d.map(|d| (d.file, d.line)));
                        let (more, needed) = self.props(inner, &[], file, depth + 1);
                        if d.is_some() {
                            self.open.pop();
                        }
                        out.extend(more);
                        required.extend(needed);
                        continue;
                    }
                }
            }
            let schema = match prop.of {
                Of::Ty(ty) => self.schema_at(&bind(&ty, binds), file, depth + 1),
                Of::Shape(shape) => self.shape(shape, binds, file, depth + 1),
                Of::Value(v) => v,
            };
            if prop.required {
                required.push(prop.name.clone());
            }
            out.push((prop.name, extended(schema, prop.more, prop.doc)));
        }
        (out, required)
    }

    /// A type without optional and other wrappers.
    pub fn unwrapped(&self, ty: &Ty, file: u32) -> Ty {
        let mut ty = ty.clone();
        for _ in 0..8 {
            match self.basic(&ty, file) {
                Basic::Same(inner) => ty = inner,
                _ => break,
            }
        }
        ty
    }

    /// The properties of a declared object type and the file it is in.
    pub fn props_of(&self, ty: &Ty, file: u32) -> Option<(Vec<Prop>, u32)> {
        let mut ty = self.unwrapped(ty, file);
        let mut file = file;
        for _ in 0..6 {
            if !matches!(self.basic(&ty, file), Basic::Named) {
                return None;
            }
            let d = self.p.decl(&ty.name, file)?;
            let binds: Vec<(Rc<str>, Ty)> = d
                .generics
                .iter()
                .cloned()
                .zip(ty.args.iter().cloned())
                .collect();
            file = d.file;
            match self.lang.shape(self.p, d) {
                Shape::Object(mut props) | Shape::Open(mut props) => {
                    for prop in &mut props {
                        if let Of::Ty(of) = &mut prop.of {
                            *of = bind(of, &binds);
                        }
                    }
                    return Some((props, file));
                }
                Shape::Same(inner) => ty = self.unwrapped(&bind(&inner, &binds), file),
                _ => return None,
            }
        }
        None
    }

    /// Whether a declared type may have more fields than are known.
    fn more_fields(&self, ty: &Ty, file: u32) -> bool {
        let ty = self.unwrapped(ty, file);
        let d = self.p.decl(&ty.name, file);
        d.is_some_and(|d| matches!(self.lang.shape(self.p, d), Shape::Open(_)))
    }

    /// One parameter per property of a type, or a remark when it has none.
    pub fn params_of(&mut self, ty: &Ty, place: Place, file: u32) -> Option<Vec<Param>> {
        let (props, file) = self.props_of(ty, file)?;
        let (all, required) = self.props(props, &[], file, 0);
        Some(
            all.into_iter()
                .map(|(name, mut schema)| {
                    // A parameter is there or not; it cannot be null.
                    if let Some(map) = schema.as_object_mut() {
                        map.shift_remove("nullable");
                    }
                    (name, schema)
                })
                .map(|(name, mut schema)| Param {
                    place,
                    required: place == Place::Path || required.contains(&name),
                    description: schema
                        .as_object_mut()
                        .and_then(|m| m.shift_remove("description"))
                        .filter(|_| !model::is_unknown_schema(&schema))
                        .and_then(|d| d.as_str().map(str::to_owned)),
                    name,
                    schema,
                })
                .collect(),
        )
    }

    // ----- expressions -----

    /// The declared or evident type of an expression.
    pub fn type_of(&self, x: &X, l: &Locals) -> Option<Ty> {
        self.type_at(x, l, 0)
    }

    fn type_at(&self, x: &X, l: &Locals, depth: u32) -> Option<Ty> {
        if depth > 12 {
            return None;
        }
        if let Some(ty) = self.lang.type_of(self.p, x) {
            return Some(ty);
        }
        let args: &[Arg] = match &x.e {
            E::Call(_, args) => args,
            _ => &[],
        };
        let result = |f: &Rc<Func>| {
            let given = self.lang.result(f.ret.as_ref()?);
            // What is called on may be the first parameter.
            let before = f.params.len().saturating_sub(args.len());
            let asked = f.params.iter().skip(before).zip(args);
            let types = asked.filter(|(p, _)| p.ty.is(&["type"]));
            let types = types
                .filter_map(|(p, a)| Some((Rc::clone(p.names.last()?), self.lang.type_in(&a.v)?)));
            Some(bind(given, &types.collect::<Vec<_>>()))
        };
        match &x.e {
            E::Name(parts, _) => {
                let [name] = &parts[..] else { return None };
                let Some(known) = l.vars.get(name) else {
                    // Set at the top of a file.
                    let g = self.p.global(None, name, l.file)?;
                    let ty = g.ty.clone().filter(|t| !t.name.is_empty());
                    return ty.or_else(|| self.type_at(g.value.as_ref()?, l, depth + 1));
                };
                match known {
                    (Some(ty), _) => Some(self.lang.result(ty).clone()),
                    (None, Some(v)) if !std::ptr::eq(&**v, &**x) => self.type_at(v, l, depth + 1),
                    _ => None,
                }
            }
            E::Make(Some(ty), _) => Some(ty.clone()),
            E::Call(f, _) => match &f.e {
                E::Name(parts, gens) => {
                    let parts = self.p.expand(l.file, parts);
                    let last = parts.last()?;
                    let owner = parts.len().checked_sub(2).and_then(|i| parts.get(i));
                    if let Some(owner) = owner {
                        if let Some(f) = self.p.find(&parts, l.file) {
                            let ty = result(f)?;
                            return Some(meant(ty, owner));
                        }
                        if matches!(&**last, "new" | "default" | "from") {
                            self.p.decl(owner, l.file)?;
                            return Some(Ty::new(owner, Vec::new()));
                        }
                    }
                    if self.p.decl(last, l.file).is_some() {
                        return Some(Ty::new(last, gens.clone()));
                    }
                    self.p.func(None, last, l.file).and_then(result)
                }
                E::Dot(Some(base), name, _) => {
                    const SAME: &[&str] = &[
                        "clone",
                        "into",
                        "unwrap",
                        "expect",
                        "to_owned",
                        "unwrap_or_default",
                        "ok_or",
                        "ok_or_else",
                        "map_err",
                        "context",
                        "toJson",
                        "toJSON",
                        "to_json",
                        "cloned",
                        "get",
                        "value",
                        "unwrap_or_else",
                        "unwrap_or",
                        "as_ref",
                        "into_inner",
                        "value_or",
                    ];
                    let on = self.type_at(base, l, depth + 1);
                    if on.is_some() && SAME.contains(&&**name) {
                        return on;
                    }
                    let owner = on.or_else(|| {
                        // `Type.method()` where types are written like values.
                        let path = base.path()?;
                        self.p.decl(&path, l.file)?;
                        Some(Ty::new(&path, Vec::new()))
                    });
                    match owner {
                        Some(owner) => {
                            let owner = self.unwrapped(&owner, l.file);
                            match self.p.method(&owner.name, name) {
                                Some(f) => result(f).map(|ty| meant(ty, &owner.name)),
                                None => self.lang.method_type(&owner, name),
                            }
                        }
                        // A method of only one type can be meant.
                        None => {
                            let mut all = self.p.named(name).filter(|f| f.owner.is_some());
                            let one = all.next()?;
                            all.next().is_none().then(|| result(one))?
                        }
                    }
                }
                _ => None,
            },
            E::Dot(Some(base), name, _) => {
                let ty = self.unwrapped(&self.type_at(base, l, depth + 1)?, l.file);
                if let (true, Ok(i)) = (ty.is(&["()"]), name.parse::<usize>()) {
                    return ty.args.get(i).cloned();
                }
                // The value inside a wrapper.
                if matches!(&**name, "0" | "await") {
                    return Some(ty);
                }
                let field = self.p.decl(&ty.name, l.file).and_then(|d| {
                    let field = d.fields.iter().find(|f| f.name == *name)?;
                    Some(field.ty.clone())
                });
                field.or_else(|| self.lang.method_type(&ty, name))
            }
            E::Branch(_, arms) => arms
                .iter()
                .filter_map(|a| a.body.last())
                .find_map(|x| self.type_at(x, l, depth + 1)),
            E::Block(body) => body.last().and_then(|x| self.type_at(x, l, depth + 1)),
            E::Other(body) => body.last().and_then(|x| self.type_at(x, l, depth + 1)),
            E::Cascade(base, _) => self.type_at(base, l, depth + 1),
            E::As(x, ty) => {
                if ty.is(&["Map", "dynamic", "Object", "List"]) {
                    if let Some(known) = self.type_at(x, l, depth + 1) {
                        return Some(known);
                    }
                }
                Some(ty.clone())
            }
            E::Index(base, at) => {
                if let Some(E::Num(i)) = at.first().map(|a| &a.v.e) {
                    let ty = self.unwrapped(&self.type_at(base, l, depth + 1)?, l.file);
                    if let Basic::Tuple(all) = self.basic(&ty, l.file) {
                        return all.get(usize::try_from(*i).ok()?).cloned();
                    }
                }
                self.element(base, l, depth + 1)
            }
            E::Bin(op, a, b) if matches!(&**op, "??" | "orelse" | "catch") => self
                .type_at(a, l, depth + 1)
                .or_else(|| self.type_at(b, l, depth + 1)),
            _ => None,
        }
    }

    /// Whether a type says nothing about the value, or only that there are several.
    pub fn vague(&self, ty: &Ty, file: u32) -> bool {
        match self.basic(&self.unwrapped(ty, file), file) {
            Basic::Unknown => true,
            Basic::List(of) => self.vague(&of, file),
            _ => false,
        }
    }

    /// The type of the elements of a list or of the values of a map.
    fn element(&self, x: &X, l: &Locals, depth: u32) -> Option<Ty> {
        let ty = self.unwrapped(&self.type_at(x, l, depth)?, l.file);
        match self.basic(&ty, l.file) {
            Basic::List(inner) | Basic::Map(inner) => Some(inner),
            _ => None,
        }
    }

    /// A list made out of another one by a function: `users.map((u) => ..)`.
    fn mapped(&mut self, base: &X, f: &Rc<Func>, l: &Locals, listed: bool, depth: u32) -> Value {
        let mut inner = Locals::of(f);
        let item = self.element(base, l, depth);
        let shown = match &item {
            Some(_) => None,
            None => {
                let of = self.value_at(base, l, depth + 1);
                self.resolved(&of).get("items").cloned()
            }
        };
        if !listed && item.is_none() && shown.is_none() {
            return model::unknown_schema();
        }
        let name = f.params.first().and_then(|p| p.names.first().cloned());
        let name = name.unwrap_or_else(|| Rc::from("$0"));
        if let Some(item) = item {
            let slot = inner.vars.entry(name).or_insert((None, None));
            slot.0.get_or_insert(item);
        }
        inner.known.clone_from(&l.known);
        inner.given.clone_from(&l.given);
        if let Some(shown) = shown {
            let name = f.params.first().and_then(|p| p.names.first().cloned());
            inner
                .given
                .insert(name.unwrap_or_else(|| Rc::from("$0")), shown);
        }
        for (name, known) in &l.vars {
            inner
                .vars
                .entry(Rc::clone(name))
                .or_insert_with(|| known.clone());
        }
        let Some(given) = handed_back(&f.body()) else {
            return model::unknown_schema();
        };
        let items = self.value_at(&given, &inner, depth + 1);
        json!({"type": "array", "items": items})
    }

    /// The object a literal with keys makes, also with keys behind a condition
    /// and with the content of other objects in it.
    fn object(&mut self, pairs: &[(X, X)], l: &Locals, depth: u32) -> Value {
        let mut props: Vec<(String, Value)> = Vec::new();
        let mut needed = Vec::new();
        let mut open = false;
        for (k, v) in pairs {
            let (key, sure) = match &k.e {
                E::Branch(_, arms) => (arms.first().and_then(|a| a.body.last()), false),
                _ => (
                    Some(k),
                    !matches!(self.lang.built(v), Some(Built::Maybe(_))),
                ),
            };
            let name = key.and_then(|k| match &k.e {
                E::Str(s) => Some(s.to_string()),
                _ => l.text(k),
            });
            if let Some(name) = name {
                let schema = self.value_at(v, l, depth + 1);
                if sure {
                    needed.push(name.clone());
                }
                props.push((name, schema));
                continue;
            }
            if !matches!(k.e, E::Num(_)) {
                // Keys that are computed: only the values are known.
                let of = self.value_at(v, l, depth + 1);
                return json!({"type": "object", "additionalProperties": of});
            }
            // The content of another object: `...user.toJson()`.
            let inner = match &v.e {
                E::Map(pairs) => Some(self.object(pairs, l, depth + 1)),
                _ => self
                    .type_at(v, l, depth + 1)
                    .and_then(|ty| self.props_of(&ty, l.file))
                    .map(|(all, file)| {
                        let (props, required) = self.props(all, &[], file, depth + 1);
                        model::object_schema(props, required)
                    })
                    .or_else(|| {
                        let of = self.value_at(v, l, depth + 1);
                        Some(self.resolved(&of))
                    }),
            };
            let fields = inner
                .as_ref()
                .and_then(|s| s.get("properties")?.as_object());
            match fields {
                Some(fields) => {
                    let must = inner.as_ref().and_then(|s| s.get("required")?.as_array());
                    let must = must.filter(|_| sure);
                    needed.extend(
                        must.into_iter()
                            .flatten()
                            .filter_map(|n| n.as_str().map(str::to_owned)),
                    );
                    props.extend(fields.iter().map(|(n, s)| (n.clone(), s.clone())));
                }
                None => open = true,
            }
        }
        let mut schema = model::object_schema(props, needed);
        if let (true, Some(map)) = (open, schema.as_object_mut()) {
            map.insert("additionalProperties".to_owned(), json!(true));
        }
        schema
    }

    /// The schema of a value that is written out or whose type is known.
    pub fn value_schema(&mut self, x: &X, l: &Locals) -> Value {
        self.value_at(x, l, 0)
    }

    fn value_at(&mut self, x: &X, l: &Locals, depth: u32) -> Value {
        if depth > 12 {
            return model::unknown_schema();
        }
        if let Some(known) = l.known.get(&Rc::as_ptr(x)) {
            return known.clone();
        }
        if let E::Call(..) | E::Dot(..) = &x.e {
            // A method of the program goes before one of the library.
            let method = match &x.e {
                E::Call(f, _) => matches!(f.e, E::Dot(Some(_), ..)),
                _ => true,
            };
            let own = method && self.type_of(x, l).is_some_and(|t| !self.vague(&t, l.file));
            if let Some(built) = self.lang.built(x).filter(|_| !own) {
                return self.built(built, l, depth + 1);
            }
        }
        if self.lang.unsaid() && matches!(x.e, E::Call(..) | E::Dot(..) | E::Name(..)) {
            if let Some(of) = self.handed(x, l, depth) {
                return of;
            }
        }
        match &x.e {
            E::Str(_) | E::Cat(_) => json!({"type": "string"}),
            E::Num(_) => json!({"type": "integer"}),
            E::Real => json!({"type": "number"}),
            E::Bool(_) => json!({"type": "boolean"}),
            E::List(items) => {
                let all = items
                    .iter()
                    .take(5)
                    .map(|i| match &i.e {
                        E::Loop(_, _, body) => match body.last() {
                            Some(x) => self.value_at(x, l, depth + 1),
                            None => model::unknown_schema(),
                        },
                        _ => self.value_at(i, l, depth + 1),
                    })
                    .collect();
                json!({"type": "array", "items": model::any_of(all)})
            }
            E::Call(f, args) if matches!(&f.e, E::Dot(Some(_), ..)) => {
                let E::Dot(Some(base), name, _) = &f.e else {
                    return model::unknown_schema();
                };
                if let Some(ty) = self.type_of(x, l) {
                    let of = self.schema(&ty, l.file);
                    return self.or_null(of, base, name, l);
                }
                let mapper = |x: &X, args: &[Arg]| match (&x.e, args.last().map(|a| &a.v.e)) {
                    (E::Dot(Some(base), name, _), Some(E::Fun(g))) if &**name == "map" => {
                        Some((Rc::clone(base), Rc::clone(g)))
                    }
                    _ => None,
                };
                if let Some((base, g)) = mapper(f, args) {
                    return self.mapped(&base, &g, l, false, depth + 1);
                }
                if matches!(&**name, "toList" | "collect" | "toArray" | "all" | "values") {
                    if let E::Call(f, args) = &base.e {
                        if let Some((base, g)) = mapper(f, args) {
                            return self.mapped(&base, &g, l, true, depth + 1);
                        }
                    }
                    return self.value_at(base, l, depth + 1);
                }
                model::unknown_schema()
            }
            E::Map(pairs) => self.object(pairs, l, depth),
            E::Make(None, fields) => {
                let mut props = Vec::new();
                for (k, v) in fields {
                    props.push((k.to_string(), self.value_at(v, l, depth + 1)));
                }
                let names = props.iter().map(|(n, _)| n.clone()).collect();
                model::object_schema(props, names)
            }
            E::Macro(name, toks) if name.ends_with("json") || &**name == "data" => {
                let inner = json_literal(x.line, toks, l.file);
                self.value_at(&inner, l, depth + 1)
            }
            E::Macro(name, _) if name.ends_with("format") => json!({"type": "string"}),
            E::Macro(name, toks) if name.ends_with("vec") => {
                let all = split(toks, ",")
                    .into_iter()
                    .take(5)
                    .map(|part| {
                        let end = part.iter().position(|t| t.is(";")).unwrap_or(part.len());
                        let one = parse::expr(Dialect::Rust, l.file, &part[..end]);
                        self.value_at(&one, l, depth + 1)
                    })
                    .collect();
                json!({"type": "array", "items": model::any_of(all)})
            }
            E::Name(parts, _) => {
                if let Some(known) = parts.first().and_then(|n| l.given.get(n)) {
                    if parts.len() == 1 {
                        return known.clone();
                    }
                }
                let set = match &parts[..] {
                    [name] => l.vars.get(name).and_then(|(_, v)| v.clone()),
                    _ => None,
                };
                if let Some(ty) = self.type_of(x, l) {
                    // `array` says less than the value.
                    let more = set.filter(|v| self.vague(&ty, l.file) && !std::ptr::eq(&**v, &**x));
                    let more = more.map(|v| self.value_at(&v, l, depth + 1));
                    return match more.filter(|of| !model::is_unknown_schema(of)) {
                        Some(of) => of,
                        None => self.schema(&ty, l.file),
                    };
                }
                match set {
                    Some(v) if !std::ptr::eq(&*v, &**x) => self.value_at(&v, l, depth + 1),
                    _ => self.constant(parts, l, depth + 1),
                }
            }
            E::Dot(Some(base), name, _) => self.member(x, base, name, l, depth),
            E::Index(base, args) => match self.type_of(x, l).filter(|t| !self.vague(t, l.file)) {
                Some(ty) => self.schema(&ty, l.file),
                None => {
                    let on = self.value_at(base, l, depth + 1);
                    let key = args.first().and_then(|a| text_of(self.p, &a.v, l));
                    self.pick(&on, key.as_deref())
                }
            },
            E::Branch(_, arms) => {
                let all = arms
                    .iter()
                    .filter_map(|a| a.body.last())
                    .map(|b| self.value_at(b, l, depth + 1))
                    .collect();
                model::any_of(all)
            }
            E::Bin(op, a, b) if matches!(&**op, "??" | "||" | "or" | "?:" | "orelse" | "catch") => {
                let mut of = match self.type_of(x, l) {
                    Some(ty) => self.schema(&ty, l.file),
                    None => {
                        let mut first = self.value_at(a, l, depth + 1);
                        if model::is_unknown_schema(&first) {
                            self.value_at(b, l, depth + 1)
                        } else {
                            // What stands behind takes the place of nothing.
                            if let (Some(map), false) =
                                (first.as_object_mut(), matches!(b.e, E::Null))
                            {
                                map.shift_remove("nullable");
                            }
                            first
                        }
                    }
                };
                // `$x['a'] ?? null`
                if &**op == "??" && matches!(b.e, E::Null) && of.get("type").is_some() {
                    of["nullable"] = json!(true);
                }
                of
            }
            E::As(inner, _) | E::Cascade(inner, _) => match self.type_of(x, l) {
                Some(ty) if !self.vague(&ty, l.file) => self.schema(&ty, l.file),
                _ => self.value_at(inner, l, depth + 1),
            },
            E::Not(_) => json!({"type": "boolean"}),
            E::Bin(op, ..)
                if matches!(&**op, "==" | "!=" | "===" | "!==" | "<" | ">" | "<=" | ">=") =>
            {
                json!({"type": "boolean"})
            }
            E::Bin(op, a, _) if &**op == "+" && matches!(a.e, E::Bin(..)) && adds_text(x) => {
                json!({"type": "string"})
            }
            E::Bin(op, a, b) if matches!(&**op, "+" | "-" | "*" | "/" | "%") => {
                let sides = [
                    self.value_at(a, l, depth + 1),
                    self.value_at(b, l, depth + 1),
                ];
                // Two arrays of PHP: the keys of the first one stay.
                if &**op == "+"
                    && sides
                        .iter()
                        .all(|s| self.resolved(s).get("properties").is_some())
                {
                    let [a, b] = sides;
                    return self.joined(vec![b, a]);
                }
                // `[one] * 3` and `some + more`
                let lists: Vec<Value> = sides
                    .iter()
                    .filter(|s| s["type"] == "array")
                    .cloned()
                    .collect();
                if !lists.is_empty() && matches!(&**op, "+" | "-" | "*") {
                    return if &**op == "+" {
                        self.joined(lists)
                    } else {
                        lists[0].clone()
                    };
                }
                let one = |kind: &str| sides.iter().find(|s| s["type"] == kind).cloned();
                one("string")
                    .or_else(|| one("number"))
                    .or_else(|| one("integer"))
                    .unwrap_or_else(model::unknown_schema)
            }
            _ => match self.type_of(x, l) {
                Some(ty) => self.schema(&ty, l.file),
                None => model::unknown_schema(),
            },
        }
    }

    /// What a reference stands for.
    fn resolved(&self, of: &Value) -> Value {
        let name = of
            .get("$ref")
            .and_then(Value::as_str)
            .and_then(|r| r.rsplit('/').next());
        let known = name.and_then(|n| self.found.components.schemas.get(n));
        known.unwrap_or(of).clone()
    }

    /// The part of a value behind a key, or any element of a list.
    fn pick(&self, of: &Value, key: Option<&str>) -> Value {
        let of = self.resolved(of);
        if model::is_unknown_schema(&of) || of.as_object().is_none_or(Map::is_empty) {
            return of;
        }
        let one = match key {
            Some(key) => of.get("properties").and_then(|p| p.get(key)),
            None => of.get("items"),
        };
        match (one, of.get("additionalProperties")) {
            (Some(one), _) => one.clone(),
            (None, Some(rest @ Value::Object(_))) => rest.clone(),
            (None, Some(Value::Bool(true))) => json!({}),
            _ => model::unknown_schema(),
        }
    }

    /// A field of a value: `album.title`.
    /// What a member of an object gives, which may be nothing.
    fn or_null(&self, of: Value, base: &X, name: &str, l: &Locals) -> Value {
        let on = self.type_of(base, l).map(|t| self.unwrapped(&t, l.file));
        let owner = on.and_then(|t| self.p.decl(&t.name, l.file));
        if !owner.is_some_and(|d| self.lang.nullable(self.p, d, name))
            || model::is_unknown_schema(&of)
        {
            return of;
        }
        let more = Map::from_iter([("nullable".to_owned(), json!(true))]);
        extended(of, more, None)
    }

    fn member(&mut self, x: &X, base: &X, name: &str, l: &Locals, depth: u32) -> Value {
        if let Some(ty) = self.type_of(x, l).filter(|t| !self.vague(t, l.file)) {
            let of = self.schema(&ty, l.file);
            return self.or_null(of, base, name, l);
        }
        if let Some(ty) = self.type_of(base, l) {
            let ty = self.unwrapped(&ty, l.file);
            let case = self
                .p
                .decl(&ty.name, l.file)
                .is_some_and(|d| d.kind == Kind::Enum);
            if case && matches!(name, "value" | "rawValue") {
                return self.schema(&ty, l.file);
            }
            if let Some((all, file)) = self.props_of(&ty, l.file) {
                if let Some(one) = all.into_iter().find(|p| p.name == name) {
                    let (mut all, _) = self.props(vec![one], &[], file, depth + 1);
                    return all.pop().map_or_else(model::unknown_schema, |(_, of)| of);
                }
                if self.more_fields(&ty, l.file) {
                    return json!({});
                }
            }
        }
        let on = self.value_at(base, l, depth + 1);
        self.pick(&on, Some(name))
    }

    fn of_instance(&self, owner: Option<&str>, name: &str, file: u32) -> Option<&'p Rc<Global>> {
        let mut todo = vec![owner?.to_owned()];
        let mut at = 0;
        while let Some(owner) = todo.get(at).cloned() {
            if let Some(g) = self.p.global(Some(&owner), name, file) {
                return Some(g);
            }
            let all = self.p.types.get(owner.as_str()).into_iter().flatten();
            for up in all.flat_map(|d| d.supers.iter()) {
                if todo.len() < 20 && !todo.contains(&up.name) {
                    todo.push(up.name.clone());
                }
            }
            at += 1;
        }
        None
    }

    /// `self::USUAL`, `Settings.usual`
    fn constant(&mut self, parts: &[Rc<str>], l: &Locals, depth: u32) -> Value {
        let Some(name) = parts.last() else {
            return model::unknown_schema();
        };
        let owner = match parts.len().checked_sub(2).map(|i| &parts[i]) {
            Some(o) if matches!(&**o, "self" | "static" | "Self") => l.owner.clone(),
            Some(o) => Some(Rc::clone(o)),
            None => None,
        };
        let known = match (&owner, parts.len()) {
            // A variable of an instance is that of its class or of a parent.
            (None, 1) if name.starts_with('@') => {
                self.of_instance(l.owner.as_deref(), name, l.file)
            }
            (None, 1) => {
                let own = l
                    .owner
                    .as_deref()
                    .and_then(|o| self.p.global(Some(o), name, l.file));
                own.or_else(|| self.p.global(None, name, l.file))
            }
            (owner, _) => self.p.global(owner.as_deref(), name, l.file),
        };
        let Some(g) = known.cloned() else {
            return model::unknown_schema();
        };
        if let Some(ty) =
            g.ty.as_ref()
                .filter(|t| !t.name.is_empty() && !self.vague(t, g.file))
        {
            return self.schema(ty, g.file);
        }
        let around = Locals {
            file: g.file,
            owner: g.owner.clone(),
            known: l.known.clone(),
            ..Locals::default()
        };
        match &g.value {
            Some(v) => self.value_at(v, &around, depth + 1),
            None => model::unknown_schema(),
        }
    }

    /// The function of the program a call or a bare name stands for.
    pub fn own_function(&self, x: &X, l: &Locals) -> Option<Rc<Func>> {
        let (f, called) = match &x.e {
            E::Call(f, _) => (f, true),
            _ => (x, false),
        };
        let own = |owner: &str, name: &str| self.p.method(owner, name).cloned();
        let mine = |word: &str| matches!(word, "this" | "self" | "$this" | "Self" | "static");
        match &f.e {
            E::Name(parts, _) => match &parts[..] {
                [name] => {
                    if l.vars.contains_key(name) || l.given.contains_key(name) {
                        return None;
                    }
                    let method = l.owner.as_deref().and_then(|o| own(o, name));
                    let free = || {
                        self.p
                            .func(None, name, l.file)
                            .filter(|f| f.owner.is_none())
                            .cloned()
                    };
                    method.or_else(free)
                }
                [.., owner, name] if called => match (mine(owner), l.owner.as_deref()) {
                    (true, Some(o)) => own(o, name),
                    (true, None) => None,
                    _ => own(owner, name),
                },
                _ => None,
            },
            E::Dot(Some(base), name, _) => {
                if base.path().is_some_and(|p| mine(&p)) {
                    return own(l.owner.as_deref()?, name);
                }
                own(&self.unwrapped(&self.type_of(base, l)?, l.file).name, name)
            }
            _ => None,
        }
    }

    /// What a function of the program returns that does not say its type.
    fn handed(&mut self, x: &X, l: &Locals, depth: u32) -> Option<Value> {
        let f = self.own_function(x, l).filter(|_| depth < 8)?;
        let own = |t: &Ty| t.is(&["self", "static", "Self", "$this"]) || !self.vague(t, f.file);
        if f.ret.as_ref().is_some_and(own) {
            return None;
        }
        let args: &[Arg] = match &x.e {
            E::Call(_, args) => args,
            _ => &[],
        };
        let given = handed_back(&f.body())?;
        let mut inner = Locals::of(&f);
        inner.known.clone_from(&l.known);
        let mut used: Vec<&str> = vec!["do"];
        for (i, p) in f.params.iter().enumerate() {
            let Some(name) = p.names.last() else { continue };
            let label = p.label.as_deref().unwrap_or(name).trim_start_matches('$');
            used.push(label);
            let by_name = args.iter().find(|a| a.label.as_deref() == Some(label));
            let arg = by_name.or_else(|| args.get(i).filter(|a| a.label.is_none()));
            if !p.ty.name.is_empty() && !self.vague(&p.ty, f.file) {
                continue;
            }
            let of = match (arg, &p.default) {
                (Some(a), _) => self.value_at(&a.v, l, depth + 1),
                (None, Some(d)) => self.value_at(d, &inner, depth + 1),
                (None, None) => continue,
            };
            if !model::is_unknown_schema(&of) {
                inner.given.insert(Rc::clone(name), of);
            }
        }
        // Ruby hands over what is left in one hash: `tour(id: 2)`.
        let left = |a: &&Arg| a.label.as_deref().is_some_and(|l| !used.contains(&l));
        let left: Vec<&Arg> = args.iter().filter(left).collect();
        if let (Some(last), false) = (
            f.params.last().and_then(|p| p.names.last()),
            left.is_empty(),
        ) {
            let mut props = Vec::new();
            for a in left {
                let of = self.value_at(&a.v, l, depth + 1);
                props.push((a.label.as_deref().unwrap_or("").to_owned(), of));
            }
            let names = props.iter().map(|(n, _)| n.clone()).collect();
            inner
                .given
                .insert(Rc::clone(last), model::object_schema(props, names));
        }
        Some(self.value_at(&given, &inner, depth + 1))
    }

    fn built(&mut self, built: Built, l: &Locals, depth: u32) -> Value {
        match built {
            Built::Same(x) | Built::Maybe(Some(x)) => match &x.e {
                E::Fun(f) => match handed_back(&f.body()) {
                    Some(x) => self.value_at(&x, l, depth),
                    None => model::unknown_schema(),
                },
                _ => self.value_at(&x, l, depth),
            },
            Built::Items(x) => json!({"type": "array", "items": self.value_at(&x, l, depth)}),
            Built::Element(x) => {
                let on = self.value_at(&x, l, depth);
                self.pick(&on, None)
            }
            Built::Joined(all) => {
                let all = all.iter().map(|x| self.value_at(x, l, depth)).collect();
                self.joined(all)
            }
            Built::Mapped(base, f) => self.mapped(&base, &f, l, true, depth),
            Built::Kept(x, names, these) => {
                let of = self.value_at(&x, l, depth);
                let mut of = self.resolved(&of);
                if let Some(all) = of.get_mut("properties").and_then(Value::as_object_mut) {
                    all.retain(|name, _| names.contains(name) == these);
                }
                if let Some(must) = of.get_mut("required").and_then(Value::as_array_mut) {
                    must.retain(|n| {
                        n.as_str()
                            .is_some_and(|n| names.iter().any(|k| k == n) == these)
                    });
                }
                of
            }
            Built::Maybe(None) => json!({}),
            Built::Value(v) => v,
        }
    }

    /// One object with the fields of several, the later ones first.
    fn joined(&self, all: Vec<Value>) -> Value {
        let all: Vec<Value> = all.iter().map(|v| self.resolved(v)).collect();
        if all.iter().all(|v| v.get("items").is_some()) {
            let items = all.iter().map(|v| v["items"].clone()).collect();
            return json!({"type": "array", "items": model::any_of(items)});
        }
        let mut props: Vec<(String, Value)> = Vec::new();
        let mut required: Vec<String> = Vec::new();
        let mut open = false;
        for one in &all {
            let Some(own) = one.get("properties").and_then(Value::as_object) else {
                open = true;
                continue;
            };
            open |= one.get("additionalProperties").is_some();
            props.extend(own.iter().map(|(k, v)| (k.clone(), v.clone())));
            let must = one
                .get("required")
                .and_then(Value::as_array)
                .into_iter()
                .flatten();
            for name in must.filter_map(Value::as_str) {
                if !required.iter().any(|r| r == name) {
                    required.push(name.to_owned());
                }
            }
        }
        if props.is_empty() {
            return model::unknown_schema();
        }
        let mut out = model::object_schema(props, required);
        if open {
            out["additionalProperties"] = json!(true);
        }
        out
    }

    // ----- logins -----

    /// What a guard asks for.
    pub fn login(&self, g: &Guard) -> Login {
        let mut src: Vec<&[Tok]> = Vec::new();
        let p = self.p;
        let held;
        match &g.v {
            V::Fun(f, _) => {
                held = Rc::clone(f);
                src.push(&held.src);
            }
            V::Obj(o) => src.extend(p.methods(&o.ty).map(|f| &*f.src)),
            V::Name(n) => {
                let last = n.rsplit('.').next().unwrap_or(n);
                src.extend(p.methods(last).map(|f| &*f.src));
                if src.is_empty() {
                    src.extend(p.func(None, last, 0).map(|f| &*f.src));
                }
            }
            _ => {}
        }
        if src.is_empty() {
            let last = g.name.rsplit('.').next().unwrap_or(&g.name);
            src.extend(p.methods(last).map(|f| &*f.src));
        }
        self.login_in(&g.name, &src)
    }

    /// The login that code with this name asks for.
    pub fn login_in(&self, name: &str, src: &[&[Tok]]) -> Login {
        let mut all = Vec::new();
        for toks in src {
            self.schemes(toks, &mut all, 0);
        }
        all.sort();
        all.dedup();
        // The header alone says less than how it is used.
        if all.len() > 1
            && all
                .iter()
                .any(|s| matches!(s, Scheme::Bearer | Scheme::Basic))
        {
            all.retain(|s| *s != Scheme::Header("Authorization".to_owned()));
        }
        let lower = name.to_ascii_lowercase();
        if !all.is_empty() {
            return if lower.contains("optional") {
                Login::Optional(all)
            } else {
                Login::Needs(all)
            };
        }
        if !authy(&lower) {
            return Login::No;
        }
        if src.is_empty() {
            if lower.contains("bearer") || lower.contains("jwt") {
                return Login::Needs(vec![Scheme::Bearer]);
            }
            if lower.contains("basic") {
                return Login::Needs(vec![Scheme::Basic]);
            }
        }
        Login::Unclear
    }

    fn schemes(&self, toks: &[Tok], out: &mut Vec<Scheme>, depth: u32) {
        for (i, t) in toks.iter().enumerate() {
            match t.k {
                K::G => self.schemes(t.kids(), out, depth),
                K::Str => {
                    out.extend(scheme_text(&t.s));
                    self.schemes(t.kids(), out, depth);
                }
                K::Id => {
                    out.extend(scheme_word(&t.s));
                    let called = toks.get(i + 1).is_some_and(|n| n.group("("));
                    if called && depth < 2 {
                        if let Some(f) = self.p.named(&t.s).find(|f| !f.src.is_empty()) {
                            if f.src.len() < 400 {
                                self.schemes(&f.src, out, depth + 1);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    pub fn auth(&self, guards: &[Guard], more: Vec<Login>) -> Auth {
        let mut all: Vec<Login> = guards.iter().map(|g| self.login(g)).collect();
        all.extend(more);
        combine(all)
    }
}

/// The first value a function returns, or its last expression.
pub(crate) fn handed_back(body: &[X]) -> Option<X> {
    let mut given: Option<X> = None;
    walk_all(body, &mut |x| {
        if let E::Return(Some(v)) = &x.e {
            given.get_or_insert_with(|| Rc::clone(v));
        }
    });
    given.or_else(|| body.last().cloned())
}

/// Put the bodies of a request in order once the handler is read. The fields
/// that come with an upload are in the same body; `either` when the framework
/// reads a form where it reads JSON.
pub(crate) fn settle(request: &mut Request, either: bool) {
    let Request::Bodies { bodies, .. } = request else {
        return;
    };
    if let Some(at) = bodies.iter().position(|b| b.mime == MULTIPART) {
        let mut whole = bodies.swap_remove(at);
        for other in bodies.iter() {
            let from = other.schema.get("properties").and_then(Value::as_object);
            let into = whole
                .schema
                .get_mut("properties")
                .and_then(Value::as_object_mut);
            if let (Some(from), Some(into)) = (from, into) {
                for (name, of) in from {
                    into.entry(name.clone()).or_insert_with(|| of.clone());
                }
            }
        }
        *bodies = vec![whole];
        return;
    }
    if let ([one], true) = (&bodies[..], either) {
        if one.mime == JSON {
            let mut form = one.clone();
            FORM.clone_into(&mut form.mime);
            bodies.push(form);
        }
    }
}

/// The type itself where a method says that it gives its own type.
fn meant(ty: Ty, owner: &str) -> Ty {
    if ty.is(&["Self", "self", "static", "$this"]) {
        Ty::new(owner, Vec::new())
    } else {
        ty
    }
}

fn bind(ty: &Ty, binds: &[(Rc<str>, Ty)]) -> Ty {
    if ty.args.is_empty() {
        if let Some((_, to)) = binds.iter().find(|(n, _)| **n == *ty.name) {
            return to.clone();
        }
        return ty.clone();
    }
    Ty {
        name: ty.name.clone(),
        path: ty.path.clone(),
        args: ty.args.iter().map(|a| bind(a, binds)).collect(),
    }
}

/// A schema with more keywords; a reference is wrapped, as it allows none.
/// Whether a text is among the parts of a sum, however many there are.
fn adds_text(x: &X) -> bool {
    let is = |x: &X| matches!(x.e, E::Str(_) | E::Cat(_));
    let mut at = x;
    while let E::Bin(op, a, b) = &at.e {
        if &**op != "+" {
            return false;
        }
        if is(b) {
            return true;
        }
        at = a;
    }
    is(at)
}

fn extended(schema: Value, mut more: Map<String, Value>, doc: Option<String>) -> Value {
    if let Some(doc) = doc.filter(|d| !d.is_empty()) {
        more.insert("description".to_owned(), json!(doc));
    }
    if more.is_empty() {
        return schema;
    }
    if schema.get("$ref").is_some() {
        more.insert("allOf".to_owned(), json!([schema]));
        return Value::Object(more);
    }
    match schema {
        Value::Object(mut map) => {
            map.extend(more);
            Value::Object(map)
        }
        other => other,
    }
}

/// The value inside `json!( .. )`.
fn json_literal(line: u32, toks: &[Tok], file: u32) -> X {
    let x = |e: E| Rc::new(super::syn::Ex { e, line });
    match toks {
        [t] if t.group("{") => {
            let pairs = split(t.kids(), ",")
                .into_iter()
                .filter_map(|part| {
                    let at = part.iter().position(|t| t.is(":"))?;
                    let key = parse::expr(Dialect::Rust, file, &part[..at]);
                    Some((key, json_literal(line, &part[at + 1..], file)))
                })
                .collect();
            x(E::Map(pairs))
        }
        [t] if t.group("[") => x(E::List(
            split(t.kids(), ",")
                .into_iter()
                .map(|part| json_literal(line, part, file))
                .collect(),
        )),
        _ => parse::expr(Dialect::Rust, file, toks),
    }
}

/// What a middleware or a parameter says about logging in.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Login {
    No,
    /// It asks for something, but not in a way that could be read.
    Unclear,
    Needs(Vec<Scheme>),
    Optional(Vec<Scheme>),
}

pub(crate) fn combine(all: Vec<Login>) -> Auth {
    let mut needed: Vec<Vec<Scheme>> = Vec::new();
    let mut optional: Vec<Scheme> = Vec::new();
    let mut unclear = false;
    for login in all {
        match login {
            Login::No => {}
            Login::Unclear => unclear = true,
            Login::Needs(s) => {
                if !needed.contains(&s) {
                    needed.push(s);
                }
            }
            Login::Optional(s) => optional.extend(s),
        }
    }
    if needed.is_empty() {
        if unclear {
            return Auth::Unknown;
        }
        if optional.is_empty() {
            return Auth::None;
        }
        optional.sort();
        optional.dedup();
        return Auth::Schemes {
            any_of: optional.into_iter().map(|s| vec![s]).collect(),
            optional: true,
        };
    }
    // Each guard takes one of its own ways; all guards have to pass.
    let mut sets: Vec<Vec<Scheme>> = vec![Vec::new()];
    for ways in needed.into_iter().take(4) {
        sets = sets
            .iter()
            .flat_map(|set| {
                ways.iter().map(|way| {
                    let mut set = set.clone();
                    if !set.contains(way) {
                        set.push(way.clone());
                    }
                    set
                })
            })
            .take(16)
            .collect();
    }
    Auth::Schemes {
        any_of: sets,
        optional: false,
    }
}

/// Whether a lower-case name is about logging in.
pub(crate) fn authy(lower: &str) -> bool {
    let words = [
        "jwt",
        "login",
        "logged",
        "token",
        "bearer",
        "protect",
        "permission",
        "credential",
        "apikey",
        "api_key",
        "require_user",
        "requireuser",
        "currentuser",
        "current_user",
        "require_role",
        "requirerole",
        "claims",
        "secured",
    ];
    if lower.contains("csrf") {
        return false;
    }
    let auth = lower.match_indices("auth").any(|(i, _)| {
        let rest = &lower[i + 4..];
        // An author is not a login, but authorization is.
        !rest.starts_with("or") || rest.starts_with("ori")
    });
    auth || words.iter().any(|w| lower.contains(w))
}

pub(crate) fn scheme_text(text: &str) -> Option<Scheme> {
    let lower = text.trim().to_ascii_lowercase();
    match lower.as_str() {
        "bearer" | "bearer {}" => return Some(Scheme::Bearer),
        "basic" | "basic {}" => return Some(Scheme::Basic),
        "authorization" => return Some(Scheme::Header("Authorization".to_owned())),
        _ => {}
    }
    if lower.starts_with("bearer ") || lower.starts_with("^bearer") {
        return Some(Scheme::Bearer);
    }
    let named = lower.len() < 40
        && !lower.contains(' ')
        && (lower.starts_with("x-") || lower.starts_with("api"))
        && ["key", "token", "auth", "secret"]
            .iter()
            .any(|w| lower.contains(w));
    named.then(|| Scheme::Header(text.trim().to_owned()))
}

fn scheme_word(word: &str) -> Option<Scheme> {
    match word {
        "AUTHORIZATION" | "authorization" => Some(Scheme::Header("Authorization".to_owned())),
        "Bearer" | "BearerAuth" | "bearer_auth" | "bearerAuth" | "bearerAuthorization" => {
            Some(Scheme::Bearer)
        }
        "BasicAuth" | "basic_auth" | "basicAuth" | "BasicCredentials" | "basicAuthorization" => {
            Some(Scheme::Basic)
        }
        _ => None,
    }
}

/// The number of a status however it is named: `CREATED`, `k201Created`,
/// `notFound`, `CODE_404`.
pub(crate) fn status_code(name: &str) -> Option<i64> {
    let name = name.rsplit(['.', ':']).next().unwrap_or(name);
    // `kNoContent`
    let short = name
        .strip_prefix('k')
        .filter(|r| r.starts_with(|c: char| c.is_ascii_uppercase()));
    let name = short.unwrap_or(name);
    let digits: String = name.chars().filter(char::is_ascii_digit).collect();
    if digits.len() == 3 {
        return digits.parse().ok().filter(|n| (100..600).contains(n));
    }
    let plain: String = name
        .chars()
        .filter(char::is_ascii_alphabetic)
        .collect::<String>()
        .to_ascii_lowercase();
    let plain = plain
        .strip_prefix("status")
        .or_else(|| plain.strip_prefix("http"))
        .unwrap_or(&plain);
    let known = [
        ("continue", 100),
        ("switchingprotocols", 101),
        ("ok", 200),
        ("created", 201),
        ("accepted", 202),
        ("nonauthoritativeinformation", 203),
        ("nocontent", 204),
        ("resetcontent", 205),
        ("partialcontent", 206),
        ("multiplechoices", 300),
        ("movedpermanently", 301),
        ("found", 302),
        ("seeother", 303),
        ("notmodified", 304),
        ("temporaryredirect", 307),
        ("permanentredirect", 308),
        ("badrequest", 400),
        ("unauthorized", 401),
        ("paymentrequired", 402),
        ("forbidden", 403),
        ("notfound", 404),
        ("methodnotallowed", 405),
        ("notacceptable", 406),
        ("requesttimeout", 408),
        ("conflict", 409),
        ("gone", 410),
        ("lengthrequired", 411),
        ("preconditionfailed", 412),
        ("payloadtoolarge", 413),
        ("contenttoolarge", 413),
        ("requestentitytoolarge", 413),
        ("uritoolong", 414),
        ("unsupportedmediatype", 415),
        ("rangenotsatisfiable", 416),
        ("expectationfailed", 417),
        ("imateapot", 418),
        ("misdirectedrequest", 421),
        ("unprocessableentity", 422),
        ("unprocessablecontent", 422),
        ("locked", 423),
        ("faileddependency", 424),
        ("upgraderequired", 426),
        ("preconditionrequired", 428),
        ("toomanyrequests", 429),
        ("unavailableforlegalreasons", 451),
        ("internalservererror", 500),
        ("internalerror", 500),
        ("notimplemented", 501),
        ("badgateway", 502),
        ("serviceunavailable", 503),
        ("gatewaytimeout", 504),
    ];
    known.iter().find(|(n, _)| *n == plain).map(|(_, c)| *c)
}

/// How a framework writes parameters into a path.
#[derive(Clone, Copy, Default)]
pub(crate) struct Style {
    /// `:id`
    pub colon: bool,
    /// What stands in `<..>` is a type and not a name.
    pub types: bool,
}

/// A parameter of a path with what the path says about its type.
pub(crate) type Hint = (String, String);

/// Any of the usual forms of a path as `/a/{id}/b`, a plain colon doubled: `:id`, `<id>`, `<int>`,
/// `<id|regex>`, `{id:regex}`, `{{id}}`, `{**rest}`, `*rest`.
pub(crate) fn template(path: &str, style: Style) -> (String, Vec<Hint>) {
    let chars: Vec<char> = path.chars().collect();
    let mut out = String::new();
    let mut hints: Vec<Hint> = Vec::new();
    let mut i = 0;
    // What follows a name tells whether it may be left out; a star in front of it
    // or `path` behind it that it takes the rest of the path.
    let push =
        |out: &mut String, hints: &mut Vec<Hint>, name: &str, hint: &str, mark: (bool, bool)| {
            let (rest, optional) = mark;
            let mut name = name.to_owned();
            if name.is_empty() || name == "_" {
                name = format!("param{}", hints.len() + 1);
            }
            if hints.iter().any(|(n, _)| *n == name) {
                name = format!("{name}{}", hints.len() + 1);
            }
            let whole = out.ends_with('/');
            out.push_str(if rest { "{*" } else { "{" });
            out.push_str(&name);
            out.push_str(if optional && whole { "?}" } else { "}" });
            hints.push((name, hint.to_owned()));
        };
    let word = |from: usize| {
        chars[from..]
            .iter()
            .take_while(|c| c.is_alphanumeric() || **c == '_')
            .count()
    };
    while i < chars.len() {
        let c = chars[i];
        // `/items:batch` and `/items/{id}:cancel` hold plain colons.
        let start = i == 0 || !(chars[i - 1].is_alphanumeric() || "}>\\".contains(chars[i - 1]));
        if c == '{' || c == '<' {
            let close = if c == '{' { '}' } else { '>' };
            let mut depth = 0;
            let mut end = i;
            while end < chars.len() {
                match chars[end] {
                    '\\' => end += 1,
                    x if x == c => depth += 1,
                    x if x == close => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                end += 1;
            }
            let inner: String = chars[i + 1..end.min(chars.len()).max(i + 1)]
                .iter()
                .collect();
            let inner = inner.trim_matches(|x| x == '{' || x == '}').trim();
            let plain = inner.trim_start_matches(['*', '+', '?', '.']);
            let cut = plain.find([':', '|', '.']).unwrap_or(plain.len());
            let (name, rest) = plain.split_at(cut);
            i = end + 1;
            // `{tail}*`
            let star = chars.get(i) == Some(&'*');
            i += usize::from(star);
            let open = star
                || inner.starts_with(['*', '+'])
                || inner.ends_with("..")
                || matches!(rest, ":.*" | ":.+" | "|.*" | "|.+" | ":path");
            let last = matches!(chars.get(i), None | Some('/'));
            let mark = (open, last && name.ends_with('?'));
            let name = name.trim_end_matches('?').trim();
            let regex = name.contains(['\\', '[', '(', '+', '^', '$']);
            if style.types && c == '<' {
                push(
                    &mut out,
                    &mut hints,
                    "",
                    name,
                    (open || name == "path", false),
                );
            } else if regex {
                push(&mut out, &mut hints, "", name, mark);
            } else {
                let hint = rest.trim_start_matches([':', '|', '.']).trim();
                push(&mut out, &mut hints, name, hint, mark);
            }
        } else if c == ':' && style.colon && start && word(i + 1) > 0 {
            let len = word(i + 1);
            let name: String = chars[i + 1..i + 1 + len].iter().collect();
            i += 1 + len;
            // A type or a pattern right behind the name.
            let mut hint = String::new();
            match chars.get(i) {
                Some(':') => {
                    while i + 1 < chars.len() && chars[i + 1] != '/' {
                        i += 1;
                        hint.push(chars[i]);
                    }
                    i += 1;
                }
                Some(open @ ('(' | '<')) => {
                    let close = if *open == '(' { ')' } else { '>' };
                    let open = *open;
                    let mut depth = 0;
                    while i < chars.len() {
                        if chars[i] == open {
                            depth += 1;
                        } else if chars[i] == close {
                            depth -= 1;
                        }
                        hint.push(chars[i]);
                        i += 1;
                        if depth == 0 {
                            break;
                        }
                    }
                }
                _ => {}
            }
            let mut optional = chars.get(i) == Some(&'?');
            i += usize::from(optional);
            optional &= matches!(chars.get(i), None | Some('/'));
            // `:rest*` and `:rest(.*)`
            let hint = hint.trim_matches(['(', ')', '<', '>']);
            let star = chars.get(i) == Some(&'*');
            i += usize::from(star);
            push(
                &mut out,
                &mut hints,
                &name,
                hint,
                (star || hint == ".*", optional),
            );
        } else if c == '*' {
            while chars.get(i) == Some(&'*') {
                i += 1;
            }
            let len = word(i);
            if len > 0 {
                let name: String = chars[i..i + len].iter().collect();
                push(&mut out, &mut hints, &name, "path", (true, false));
                i += len;
            } else {
                out.push('*');
            }
        } else {
            match c {
                // The core reads a single colon as the start of a name.
                ':' => out.push_str("::"),
                '\\' if chars.get(i + 1) == Some(&':') => {}
                _ => out.push(c),
            }
            i += 1;
        }
    }
    (out, hints)
}

/// The schema a type or pattern in a path stands for, when it says something.
pub(crate) fn hinted(hint: &str) -> Option<Value> {
    let plain = hint.trim_matches(['^', '$', '(', ')']);
    Some(match plain {
        "int" | "uint" | "num" | "integer" | "i32" | "i64" | "u32" | "u64" | "Int" | "UInt" => {
            json!({"type": "integer"})
        }
        "\\d+" | "[0-9]+" | "\\d*" | "[0-9]*" => json!({"type": "integer"}),
        "double" | "float" | "number" | "Double" | "Float" => json!({"type": "number"}),
        "uuid" | "UUID" | "guid" => json!({"type": "string", "format": "uuid"}),
        "date" => json!({"type": "string", "format": "date"}),
        "bool" | "Bool" => json!({"type": "boolean"}),
        "string" | "str" | "String" => text(),
        _ => return None,
    })
}

/// Give the parameters of a path the types the path itself states, and the
/// operation what the router demands of them.
pub(crate) fn add_hints(op: &mut Op, hints: &[Hint]) {
    for (name, hint) in hints {
        if let Some(schema) = hinted(hint) {
            add_param(&mut op.params, param(Place::Path, name, schema, true));
        }
    }
    op.patterns = demands(hints);
}

/// The hints that say which values a route is for. A mark for the rest of the
/// path is none.
pub(crate) fn demands(hints: &[Hint]) -> BTreeMap<String, String> {
    let all = hints
        .iter()
        .filter(|(_, hint)| !matches!(hint.as_str(), "" | ".*" | ".+" | "path" | "*"));
    all.cloned().collect()
}

/// The names of the parameters in a path, in order.
pub(crate) fn placeholders(path: &str) -> Vec<String> {
    let (template, _) = crate::text::to_openapi_path(path);
    template
        .split('{')
        .skip(1)
        .filter_map(|part| {
            part.split_once('}')
                .map(|(name, _)| name.trim_end_matches('?').to_owned())
        })
        .collect()
}

/// The text of a string, a variable that holds one or a constant.
pub(crate) fn text_of(p: &Program, x: &X, l: &Locals) -> Option<String> {
    if let Some(s) = l.text(x) {
        return Some(s);
    }
    let path = x.path()?;
    let parts: Vec<Rc<str>> = path.split('.').map(Rc::from).collect();
    let parts = p.expand(l.file, &parts);
    let (last, outer) = parts.split_last()?;
    let g = p.global(outer.last().map(|o| &**o), last, l.file)?;
    match g.value.as_ref().map(|v| &v.e) {
        Some(E::Str(s)) => Some(s.to_string()),
        _ => None,
    }
}

pub(crate) const JSON: &str = "application/json";
pub(crate) const FORM: &str = "application/x-www-form-urlencoded";
pub(crate) const MULTIPART: &str = "multipart/form-data";
pub(crate) const TEXT: &str = "text/plain";
pub(crate) const HTML: &str = "text/html";
pub(crate) const BYTES: &str = "application/octet-stream";

pub(crate) fn reply(status: i64, mime: &str, schema: Value) -> Reply {
    Reply {
        status: Some(status),
        mime: Some(mime.to_owned()),
        unknown: model::is_unknown_schema(&schema),
        schema: Some(schema),
    }
}

/// A reply without a body.
pub(crate) fn empty(status: i64) -> Reply {
    Reply {
        status: Some(status),
        mime: None,
        schema: None,
        unknown: false,
    }
}

/// A reply of which only the status may be known.
pub(crate) fn unread(status: Option<i64>) -> Reply {
    Reply {
        status,
        mime: None,
        schema: None,
        unknown: true,
    }
}

/// The media type web servers give a file, by its name.
pub(crate) fn mime_of_file(name: &str) -> Option<&'static str> {
    let short = name.rsplit(['/', '\\']).next()?;
    let (_, ending) = short.rsplit_once('.')?;
    Some(match ending.to_ascii_lowercase().as_str() {
        "txt" | "log" => TEXT,
        "html" | "htm" => HTML,
        "json" | "map" => JSON,
        "css" => "text/css",
        "csv" => "text/csv",
        "md" => "text/markdown",
        "js" | "mjs" => "text/javascript",
        "xml" => "text/xml",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "wasm" => "application/wasm",
        "ico" => "image/x-icon",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "mp4" => "video/mp4",
        "mp3" => "audio/mpeg",
        _ => return None,
    })
}

/// The answer of a route that hands out one file, or any file of a folder.
pub(crate) fn file_reply(name: Option<&str>) -> Reply {
    let mime = name.and_then(mime_of_file).unwrap_or("*/*");
    reply(
        200,
        mime,
        if mime.starts_with("text/") {
            text()
        } else {
            binary()
        },
    )
}

pub(crate) fn text() -> Value {
    json!({"type": "string"})
}

pub(crate) fn binary() -> Value {
    json!({"type": "string", "format": "binary"})
}

pub(crate) fn param(place: Place, name: &str, schema: Value, required: bool) -> Param {
    Param {
        place,
        name: name.to_owned(),
        schema,
        required: required || place == Place::Path,
        description: None,
    }
}

/// Add a parameter once; a later one with a better type replaces it.
pub(crate) fn add_param(all: &mut Vec<Param>, new: Param) {
    let known = all
        .iter_mut()
        .find(|p| p.place == new.place && p.name.eq_ignore_ascii_case(&new.name));
    match known {
        Some(old) => {
            if model::is_unknown_schema(&old.schema) || old.schema == text() {
                old.schema = new.schema;
            }
            old.required |= new.required;
        }
        None => all.push(new),
    }
}

/// Add a reply unless the same status already has a known body.
pub(crate) fn add_reply(all: &mut Vec<Reply>, new: Reply) {
    let known = all
        .iter_mut()
        .find(|r| r.status == new.status && (r.mime == new.mime || new.unknown || r.unknown));
    match known {
        Some(old) if old.unknown && !new.unknown => *old = new,
        Some(old) if new.unknown || old.schema == new.schema => {}
        Some(old) => {
            if let (Some(a), Some(b)) = (old.schema.take(), new.schema) {
                old.schema = Some(model::any_of(vec![a, b]));
            }
        }
        None => all.push(new),
    }
}

pub(crate) fn body(mime: &str, schema: Value) -> Request {
    Request::Bodies {
        bodies: vec![Body {
            mime: mime.to_owned(),
            schema,
        }],
        required: true,
    }
}

/// Add a way to send the body.
pub(crate) fn add_body(request: &mut Request, mime: &str, schema: Value) {
    match request {
        Request::Bodies { bodies, .. } => {
            let same = bodies.iter_mut().find(|b| b.mime == mime);
            match same {
                Some(b) if open(&b.schema) => {
                    if !model::is_unknown_schema(&schema) {
                        b.schema = schema;
                    }
                }
                Some(b) if b.schema == schema || open(&schema) => {}
                Some(b) => merge_fields(&mut b.schema, schema),
                None => bodies.push(Body {
                    mime: mime.to_owned(),
                    schema,
                }),
            }
        }
        _ => *request = body(mime, schema),
    }
}

/// Whether a schema says nothing about the value.
fn open(schema: &Value) -> bool {
    model::is_unknown_schema(schema) || schema.as_object().is_none_or(Map::is_empty)
}

/// Two reads of the same body: the fields of both.
fn merge_fields(old: &mut Value, new: Value) {
    let both = |key: &str| old.get(key).is_some() && new.get(key).is_some();
    let keyed =
        |v: &Value| v.get("properties").is_some() || v.get("additionalProperties").is_some();
    if both("properties") || both("items") || (keyed(old) && keyed(&new)) {
        merge(old, new);
        return;
    }
    let first = std::mem::take(old);
    *old = model::any_of(vec![first, new]);
}

/// Put what another look at the same value showed into its schema. What was
/// known before stays.
pub(crate) fn merge(old: &mut Value, new: Value) {
    if open(old) {
        if !model::is_unknown_schema(&new) {
            *old = new;
        }
        return;
    }
    if let (Some(rest), Some(map)) = (new.get("additionalProperties"), old.as_object_mut()) {
        map.entry("additionalProperties")
            .or_insert_with(|| rest.clone());
        if let (None, Some(props)) = (map.get("properties"), new.get("properties")) {
            map.insert("properties".to_owned(), props.clone());
        }
    }
    if let (Some(to), Some(from)) = (old.get_mut("items"), new.get("items")) {
        merge(to, from.clone());
        return;
    }
    let (Some(to), Some(from)) = (
        old.get_mut("properties").and_then(Value::as_object_mut),
        new.get("properties").and_then(Value::as_object),
    ) else {
        return;
    };
    for (k, v) in from {
        match to.get_mut(k) {
            Some(known) => merge(known, v.clone()),
            None => {
                to.insert(k.clone(), v.clone());
            }
        }
    }
    let must = new.get("required").and_then(Value::as_array);
    if let (Some(must), Some(map)) = (must, old.as_object_mut()) {
        let all = map.entry("required").or_insert_with(|| json!([]));
        if let Some(all) = all.as_array_mut() {
            for name in must {
                if !all.contains(name) {
                    all.push(name.clone());
                }
            }
        }
    }
}

/// One step from a value into what it holds.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Step {
    Key(String),
    /// Any element of a list.
    Item,
    /// A key that is computed.
    Any,
}

/// The schema of a value that has `of` at the end of these steps.
pub(crate) fn nest(path: &[Step], of: Value, needed: bool) -> Value {
    path.iter().rev().fold(of, |of, step| match step {
        Step::Key(k) => {
            let must = if needed { vec![k.clone()] } else { Vec::new() };
            model::object_schema(vec![(k.clone(), of)], must)
        }
        Step::Item => json!({"type": "array", "items": of}),
        Step::Any => json!({"type": "object", "additionalProperties": of}),
    })
}

/// One field of a form.
pub(crate) fn add_field(request: &mut Request, mime: &str, name: &str, schema: Value) {
    let one = model::object_schema(vec![(name.to_owned(), schema)], Vec::new());
    add_body(request, mime, one);
}

/// First line and the rest of a documentation comment.
pub(crate) fn describe(op: &mut Op, doc: Option<&str>) {
    let Some(doc) = doc.map(str::trim).filter(|d| !d.is_empty()) else {
        return;
    };
    let (first, rest) = doc.split_once('\n').unwrap_or((doc, ""));
    op.summary = Some(first.trim().trim_end_matches('.').to_owned());
    let rest = rest.trim();
    if !rest.is_empty() {
        op.description = Some(rest.to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_of_every_form() {
        let colon = Style {
            colon: true,
            types: false,
        };
        let types = Style {
            colon: false,
            types: true,
        };
        for (path, style, want) in [
            ("/a/:id/b", colon, "/a/{id}/b"),
            ("/a/:id:[0-9]+/b", colon, "/a/{id}/b"),
            ("/a/:id(\\d{4})", colon, "/a/{id}"),
            ("/a/:id<\\d+>/c", colon, "/a/{id}/c"),
            ("/a/{id:[0-9]{2}}/x", Style::default(), "/a/{id}/x"),
            ("/a/{id|[a-z]+}", Style::default(), "/a/{id}"),
            ("/a/<path..>", Style::default(), "/a/{*path}"),
            ("/a/{**rest}", Style::default(), "/a/{*rest}"),
            ("/a/{*?rest}", Style::default(), "/a/{*rest}"),
            ("/a/{{name}}", Style::default(), "/a/{name}"),
            ("/a/*rest", Style::default(), "/a/{*rest}"),
            ("/a/*", Style::default(), "/a/*"),
            ("/a/<int>/<string>", types, "/a/{param1}/{param2}"),
            ("/a/{tail}*", Style::default(), "/a/{*tail}"),
            ("/a/:id?", colon, "/a/{id?}"),
            ("/a/{id?}/b", Style::default(), "/a/{id?}/b"),
            ("/a:b/{id}:c", colon, "/a::b/{id}::c"),
            ("/a:b/<id>:c", Style::default(), "/a::b/{id}::c"),
            ("/a\\:b", colon, "/a::b"),
        ] {
            assert_eq!(template(path, style).0, want, "{path}");
        }
        let (_, hints) = template("/a/{id:num}", Style::default());
        assert_eq!(hints[0].1, "num");
    }

    #[test]
    fn statuses_by_any_name() {
        for (name, code) in [
            ("StatusCode.CREATED", 201),
            ("k404NotFound", 404),
            ("Status.CODE_500", 500),
            ("notFound", 404),
            ("Http.Code.No_Content", 204),
            ("im_a_teapot", 418),
            ("unprocessable_entity", 422),
        ] {
            assert_eq!(status_code(name), Some(code), "{name}");
        }
        assert_eq!(status_code("whatever"), None);
    }

    #[test]
    fn an_author_is_not_a_login() {
        assert!(!authy("authors"));
        assert!(authy("authorize"));
        assert!(authy("requireauth"));
        assert!(!authy("csrf_token"));
    }

    #[test]
    fn guards_combine_into_one_requirement() {
        let auth = combine(vec![
            Login::No,
            Login::Needs(vec![Scheme::Bearer, Scheme::Basic]),
            Login::Needs(vec![Scheme::Header("X-Key".to_owned())]),
        ]);
        let Auth::Schemes { any_of, optional } = auth else {
            panic!("a login is needed");
        };
        assert!(!optional);
        assert_eq!(any_of.len(), 2);
        assert!(any_of.iter().all(|set| set.len() == 2));
        assert!(matches!(combine(vec![Login::Unclear]), Auth::Unknown));
    }

    #[test]
    fn fields_of_a_form_are_put_together() {
        let mut request = Request::None;
        add_field(&mut request, FORM, "a", text());
        add_field(&mut request, FORM, "b", text());
        let Request::Bodies { bodies, .. } = request else {
            panic!("there is a body");
        };
        assert_eq!(bodies.len(), 1);
        assert!(bodies[0].schema["properties"].get("b").is_some());
    }
}
