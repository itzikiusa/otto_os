//! What the routers of Laravel, Lumen, Slim and Symfony mean.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use super::symfony::{imported as taken_in, Front};
use crate::langs::tokens::eval::{host_guard, join, kept, packed, Guard, Host, Interp, Route};
use crate::langs::tokens::lex::Dialect;
use crate::langs::tokens::parse::args;
use crate::langs::tokens::syn::{walk, Arg, Field, Func, Program, Ty, E, X};
use crate::langs::tokens::value::{source, Call, Path, Rec, V};

pub(super) const VERBS: &[&str] = &["get", "post", "put", "patch", "delete", "options", "head"];

pub(super) fn imported(p: &Program, file: u32) -> Option<&'static str> {
    let rel = p.rel(file);
    if p.uses(file, &["Slim"]) {
        return Some("slim");
    }
    let routes = rel.starts_with("routes/") || rel.contains("/routes/");
    if p.uses(file, &["Illuminate", "Lumen"]) || (routes && p.uses(file, &["Route", "$router"])) {
        return Some("laravel");
    }
    p.uses(file, &["Symfony", "Sensio", "FOS"]).then_some("symfony")
}

/// Marks a guard that is taken off again.
const OFF: char = '!';

fn off(mut g: Guard) -> Guard {
    g.name = Rc::from(format!("{OFF}{}", g.name).as_str());
    g
}

/// Values that stand for a class: `UserController::class`, `'UserController'`.
pub(super) fn class_of(v: &V) -> Option<String> {
    let text = match v {
        V::Name(n) => n.to_string(),
        V::Str(s) => s.replace('\\', "."),
        V::Obj(o) => o.ty.to_string(),
        _ => return None,
    };
    let text = text.strip_suffix(".class").unwrap_or(&text);
    text.rsplit('.').next().filter(|n| !n.is_empty()).map(str::to_owned)
}

/// Text put together from class names and strings: `Home::class . ':show'`.
fn spoken(p: &Program, x: &X, file: u32) -> Option<String> {
    match &x.e {
        E::Str(s) => Some(s.replace('\\', ".").trim_start_matches('.').to_owned()),
        E::Cat(parts) => parts.iter().map(|x| spoken(p, x, file)).collect(),
        E::Name(parts, _) if parts.last().is_some_and(|l| &**l == "class") => {
            Some(p.expand(file, &parts[..parts.len() - 1]).join("."))
        }
        _ => None,
    }
}

/// The last piece of text in an expression: `__DIR__ . '/../routes/api.php'`.
fn last_text(x: &X) -> Option<String> {
    match &x.e {
        E::Str(s) => Some(s.to_string()),
        E::Cat(parts) => parts.last().and_then(last_text),
        E::Call(_, args) => args.last().and_then(|a| last_text(&a.v)),
        _ => None,
    }
}

/// The file of the program a relative name leads to.
fn file_at(p: &Program, name: &str, from: u32) -> Option<u32> {
    let tail: Vec<&str> = name.split('/').filter(|s| !matches!(*s, "" | "." | "..")).collect();
    if tail.is_empty() {
        return None;
    }
    let mut tail = tail.join("/");
    if !tail.ends_with(".php") {
        tail.push_str(".php");
    }
    let here = p.rel(from);
    let shared = |rel: &str| rel.split('/').zip(here.split('/')).take_while(|(a, b)| a == b).count();
    (0..p.files.len() as u32)
        .filter(|f| {
            let rel = p.rel(*f);
            rel == tail || rel.ends_with(&format!("/{tail}"))
        })
        .max_by_key(|f| shared(p.rel(*f)))
}

/// Routes of files elsewhere that a configuration takes in.
pub(super) struct Import {
    pub dir: String,
    pub rec: Rc<Rec>,
}

pub(super) struct PhpHost {
    main: &'static str,
    /// The router of each file that adds routes without making one.
    files: RefCell<HashMap<u32, usize>>,
    /// Groups of Laravel that are open now, with their controllers.
    open: RefCell<Vec<(usize, Option<String>)>>,
    /// Routers that stand for another one while a group is read.
    turned: RefCell<Vec<(usize, usize)>>,
    /// Short names of middleware.
    alias: RefCell<HashMap<String, V>>,
    /// Resources and configured routes, written once all is known about them.
    held: RefCell<Vec<(usize, Rc<Rec>)>>,
    pub imports: RefCell<Vec<Import>>,
    /// Parameters of a path the program finds the value of itself.
    pub bound: RefCell<Vec<String>>,
    /// Words of Laravel's resources that the program has its own for.
    verbs: RefCell<HashMap<String, String>>,
    /// Names of the parameters of all resources.
    parameters: RefCell<HashMap<String, String>>,
}

impl PhpHost {
    pub fn new(p: &Program) -> Self {
        let mut best = ("", 0);
        for fw in ["laravel", "symfony", "slim"] {
            let n = (0..p.files.len()).filter(|f| imported(p, *f as u32) == Some(fw)).count();
            if n > best.1 {
                best = (fw, n);
            }
        }
        Self {
            main: best.0,
            files: RefCell::default(),
            open: RefCell::default(),
            turned: RefCell::default(),
            alias: RefCell::default(),
            held: RefCell::default(),
            imports: RefCell::default(),
            bound: RefCell::default(),
            verbs: RefCell::default(),
            parameters: RefCell::default(),
        }
    }

    fn fw(&self, p: &Program, file: u32) -> &'static str {
        imported(p, file).unwrap_or(self.main)
    }

    fn file_node(&self, it: &mut Interp<'_>, file: u32, fw: &'static str) -> usize {
        if let Some(n) = self.files.borrow().get(&file) {
            return *n;
        }
        let n = it.nodes.len();
        it.node(fw);
        self.files.borrow_mut().insert(file, n);
        n
    }

    fn current(&self, it: &mut Interp<'_>, file: u32) -> usize {
        let open = self.open.borrow().last().map(|(n, _)| *n);
        open.unwrap_or_else(|| self.file_node(it, file, "laravel"))
    }

    fn facade(it: &Interp<'_>, c: &Call<'_>) -> V {
        it.rec("facade", c, Vec::new())
    }

    /// The guards that stay when some of them are taken off again.
    pub fn left(&self, all: Vec<Guard>) -> Vec<Guard> {
        let (gone, all): (Vec<Guard>, Vec<Guard>) = all.into_iter().partition(|g| g.name.starts_with(OFF));
        let gone: Vec<(String, Rc<str>)> = gone
            .into_iter()
            .map(|mut g| {
                g.name = Rc::from(g.name.trim_start_matches(OFF));
                (g.name.to_string(), self.meaning(&g).name)
            })
            .collect();
        let kept = |g: &Guard| {
            let real = self.meaning(g).name;
            !gone.iter().any(|(name, meant)| **name == *g.name || *meant == real)
        };
        all.into_iter().filter(kept).collect()
    }

    /// What a short name of a middleware stands for.
    pub fn meaning(&self, guard: &Guard) -> Guard {
        let short = guard.name.split(':').next().unwrap_or("");
        let class = |v: &V| class_of(v).map(|n| Rc::from(n.as_str()));
        match self.alias.borrow().get(short) {
            Some(v) => Guard {
                name: class(v).unwrap_or_else(|| Rc::clone(&guard.name)),
                v: v.clone(),
            },
            None => Guard {
                name: class(&guard.v)
                    .filter(|_| matches!(guard.v, V::Name(_)))
                    .unwrap_or_else(|| Rc::clone(&guard.name)),
                v: guard.v.clone(),
            },
        }
    }

    fn take_aliases(&self, v: &V) {
        if let V::Map(all) = v {
            for (k, v) in all.iter() {
                if let Some(k) = k.text() {
                    self.alias.borrow_mut().insert(k, v.clone());
                }
            }
        }
    }

    // ----- handlers -----

    /// The function a route names, or a record with the name when it is not in
    /// the program.
    fn handler(it: &mut Interp<'_>, c: &Call<'_>, i: usize, controller: Option<&str>) -> V {
        let mut v = c.arg(i);
        if let V::Map(all) = &v {
            // Lumen: `['uses' => 'X@show', 'middleware' => 'auth']`
            let uses = v.at("uses");
            v = if uses.is_nil() {
                let other = all.iter().map(|(_, v)| v).find(|v| matches!(v, V::Fun(..)));
                other.cloned().unwrap_or_default()
            } else {
                uses
            };
        }
        if matches!(v, V::Fun(..)) {
            return v;
        }
        let (class, name) = match &v {
            V::List(all) if all.len() == 2 => (class_of(&all[0]), all[1].text()),
            _ => {
                let x = c.xs.get(i).map(|a| &a.v);
                let said = x.and_then(|x| spoken(it.p, x, c.file())).or_else(|| match &v {
                    V::Str(s) => Some(s.replace('\\', ".")),
                    V::Name(n) => n.strip_suffix(".class").map(str::to_owned),
                    _ => None,
                });
                let said = said.unwrap_or_default().replace("::", ":");
                match (said.split_once(['@', ':']), controller) {
                    (Some((class, name)), _) => (Some(class.to_owned()), Some(name.to_owned())),
                    (None, Some(class)) if matches!(v, V::Str(_)) => (Some(class.to_owned()), Some(said)),
                    _ => (Some(said).filter(|s| !s.is_empty()), None),
                }
            }
        };
        let class = class.or_else(|| controller.map(str::to_owned));
        Self::method_of(it, c, class.as_deref(), name.as_deref())
    }

    pub fn method_of(it: &mut Interp<'_>, c: &Call<'_>, class: Option<&str>, name: Option<&str>) -> V {
        let Some(class) = class else {
            let text = c.xs.last().map(|a| source(&a.v)).unwrap_or_default();
            return it.rec("missing", c, vec![("name", V::str(&text))]);
        };
        let short = class.rsplit('.').next().unwrap_or(class);
        let name = name.unwrap_or("__invoke");
        match it.p.method(short, name).cloned() {
            Some(f) => it.fun(&f),
            None => it.rec("missing", c, vec![("name", V::str(&format!("{short}.{name}")))]),
        }
    }

    fn guards_of(v: &V) -> Vec<Guard> {
        v.items()
            .into_iter()
            .map(|v| Guard {
                name: Rc::from(v.text().or_else(|| class_of(&v)).unwrap_or_default().as_str()),
                v,
            })
            .collect()
    }

    fn given(c: &Call<'_>) -> Vec<Guard> {
        c.args.iter().flat_map(|(_, v)| Self::guards_of(v)).collect()
    }

    // ----- files -----

    /// `require 'routes.php'`: the function the file returns, or its routes
    /// added to the router that is in scope.
    fn loaded(&self, it: &mut Interp<'_>, c: &Call<'_>) -> Option<V> {
        let name = c.arg(0).text().or_else(|| c.xs.first().and_then(|a| last_text(&a.v)))?;
        let file = file_at(it.p, &name, c.file())?;
        let p = it.p;
        let returned = p.top.iter().find_map(|(f, x)| match &x.e {
            E::Return(Some(v)) if *f == file => Some(v),
            _ => None,
        });
        if let Some(x) = returned {
            let env = it.outside(file);
            return Some(it.eval(x, &env));
        }
        let around = ["$app", "$router", "$group", "$routes"]
            .iter()
            .find_map(|n| c.env.get(n)?.node());
        let parent = match around {
            Some(n) => self.now(n),
            None => self.open.borrow().last().map(|(n, _)| *n)?,
        };
        let fw = it.fw(parent);
        let child = self.file_node(it, file, fw);
        it.mount(parent, Ok(String::new()), child, Vec::new(), c);
        Some(V::Nil)
    }

    fn now(&self, node: usize) -> usize {
        let turned = self.turned.borrow();
        turned.iter().rev().find(|(from, _)| *from == node).map_or(node, |(_, to)| *to)
    }

    // ----- Laravel -----

    fn laravel(&self, it: &mut Interp<'_>, attrs: Option<&Rc<Rec>>, name: &str, c: &Call<'_>) -> Option<V> {
        let controller = attrs
            .and_then(|r| class_of(&r.get("controller")))
            .or_else(|| self.open.borrow().last().and_then(|(_, c)| c.clone()));
        let guards = attrs.map(|r| kept(r, "guards")).unwrap_or_default();
        let prefix = attrs.map(|r| r.get("prefix")).unwrap_or_default();
        let (methods, at) = match name {
            "group" => {
                self.group(it, attrs, c);
                return Some(V::Nil);
            }
            // `$app->singleton(Kernel::class, ..)` is about services.
            "singleton" if matches!(c.arg(0), V::Name(_)) => return Some(V::Nil),
            "routeMiddleware" | "aliasMiddleware" => {
                match c.arg(0) {
                    all @ V::Map(_) => self.take_aliases(&all),
                    name => self.take_aliases(&V::Map(Rc::new(vec![(name, c.arg(1))]))),
                }
                return Some(V::Nil);
            }
            "resource" | "apiResource" | "singleton" | "apiSingleton" => {
                let path = c.path(0);
                return Some(self.resource(it, name, path, (&c.arg(1), &c.arg(2)), attrs, c));
            }
            "resources" | "apiResources" | "singletons" => {
                if let V::Map(all) = c.arg(0) {
                    for (k, v) in all.iter() {
                        let path = k.text().ok_or_else(|| "resource".to_owned());
                        self.resource(it, name.trim_end_matches('s'), path, (v, &c.arg(1)), attrs, c);
                    }
                }
                return Some(V::Nil);
            }
            "prefix" | "middleware" | "controller" | "namespace" | "name" | "as" | "domain"
            | "withoutMiddleware" | "scopeBindings" | "withoutScopedBindings" | "where"
            | "whereNumber" | "whereUuid" | "can" => {
                return Some(Self::attribute(it, attrs, name, c));
            }
            "any" => (Vec::new(), 0),
            "match" => {
                let all = c.arg(0).items().into_iter().filter_map(|v| v.text());
                (all.map(|m| m.to_uppercase()).collect(), 1)
            }
            "view" | "inertia" => (vec!["GET".to_owned()], 0),
            "redirect" | "permanentRedirect" => (Vec::new(), 0),
            "fallback" => (vec!["GET".to_owned()], usize::MAX),
            "pattern" => return Some(V::Nil),
            "bind" => {
                self.bound.borrow_mut().extend(c.arg(0).text());
                return Some(V::Nil);
            }
            "resourceVerbs" | "resourceParameters" => {
                let into = if name == "resourceVerbs" { &self.verbs } else { &self.parameters };
                if let V::Map(all) = c.arg(0) {
                    let all = all.iter().filter_map(|(k, v)| Some((k.text()?, v.text()?)));
                    into.borrow_mut().extend(all);
                }
                return Some(V::Nil);
            }
            _ if VERBS.contains(&name) => (vec![name.to_uppercase()], 0),
            _ => return None,
        };
        let path = if at == usize::MAX {
            Ok("{fallbackPlaceholder}".to_owned())
        } else {
            c.path(at)
        };
        let handler = match name {
            "view" | "inertia" | "redirect" | "permanentRedirect" => {
                let status = if name == "redirect" { c.arg(2) } else { V::Nil };
                it.rec("ready", c, vec![("what", V::str(name)), ("status", status)])
            }
            _ => Self::handler(it, c, at.wrapping_add(1), controller.as_deref()),
        };
        let mut guards = guards;
        if let own @ V::Map(_) = c.arg(at.wrapping_add(1)) {
            guards.extend(Self::guards_of(&own.at("middleware")));
        }
        let extra = it.rec("route", c, Vec::new());
        let node = self.current(it, c.file());
        let path = match prefix.text() {
            Some(prefix) => it.both("laravel", &Ok(prefix), &path),
            None => path,
        };
        it.route(
            node,
            Route {
                methods,
                path,
                file: c.file(),
                line: c.line,
                handler,
                guards,
                extra: extra.clone(),
            },
        );
        Some(extra)
    }

    /// `Route::prefix('x')->middleware('auth')`: kept until a group or a route.
    fn attribute(it: &mut Interp<'_>, attrs: Option<&Rc<Rec>>, name: &str, c: &Call<'_>) -> V {
        let v = it.rec("attrs", c, Vec::new());
        let V::Rec(new) = &v else { return v };
        if let Some(old) = attrs {
            for field in ["prefix", "guards", "controller"] {
                let kept = old.get(field);
                if !kept.is_nil() {
                    new.set(field, kept);
                }
            }
        }
        match name {
            "prefix" => {
                let before = new.get("prefix").text().unwrap_or_default();
                let own = match c.path(0) {
                    Ok(own) => own,
                    Err(code) => format!("{{{}}}", code.trim_start_matches('$')),
                };
                let whole = join(&before, &own);
                new.set("prefix", V::str(&whole));
            }
            "middleware" => {
                for g in Self::given(c) {
                    new.push("guards", packed(&g));
                }
            }
            "withoutMiddleware" => {
                for g in Self::given(c) {
                    new.push("guards", packed(&off(g)));
                }
            }
            "domain" => {
                if let Some(g) = host_guard(&c.arg(0)) {
                    new.push("guards", packed(&g));
                }
            }
            "controller" => new.set("controller", c.arg(0)),
            _ => {}
        }
        v
    }

    fn group(&self, it: &mut Interp<'_>, attrs: Option<&Rc<Rec>>, c: &Call<'_>) {
        let mut guards = attrs.map(|r| kept(r, "guards")).unwrap_or_default();
        let mut at: Path = Ok(attrs.and_then(|r| r.get("prefix").text()).unwrap_or_default());
        let mut controller = attrs.and_then(|r| class_of(&r.get("controller")));
        let own = c.arg(0);
        if matches!(own, V::Map(_)) {
            guards.extend(Self::guards_of(&own.at("middleware")));
            guards.extend(host_guard(&own.at("domain")));
            controller = controller.or_else(|| class_of(&own.at("controller")));
            if let Some(prefix) = own.at("prefix").text() {
                at = it.both("laravel", &at, &Ok(prefix));
            }
        }
        let controller = controller.or_else(|| self.open.borrow().last().and_then(|(_, c)| c.clone()));
        let parent = self.current(it, c.file());
        let V::Node(child) = it.child(parent, at, guards, c) else {
            return;
        };
        let last = c.last();
        if matches!(last, V::Fun(..)) {
            self.open.borrow_mut().push((child, controller));
            let router = Self::facade(it, c);
            it.apply(&last, vec![router]);
            self.open.borrow_mut().pop();
            return;
        }
        // The routes of one or more files.
        let mut names: Vec<String> = last.items().iter().filter_map(V::text).collect();
        if names.is_empty() {
            names.extend(c.xs.last().and_then(|a| last_text(&a.v)));
        }
        for name in names {
            self.mount_file(it, child, Ok(String::new()), &name, c);
        }
    }

    fn mount_file(&self, it: &mut Interp<'_>, parent: usize, at: Path, name: &str, c: &Call<'_>) {
        if let Some(file) = file_at(it.p, name, c.file()) {
            let node = self.file_node(it, file, "laravel");
            it.mount(parent, at, node, Vec::new(), c);
        }
    }

    fn resource(
        &self,
        it: &mut Interp<'_>,
        kind: &str,
        path: Path,
        (class, own): (&V, &V),
        attrs: Option<&Rc<Rec>>,
        c: &Call<'_>,
    ) -> V {
        let node = self.current(it, c.file());
        let prefix = attrs.map(|r| r.get("prefix")).unwrap_or_default();
        let guards = attrs.map(|r| r.get("guards")).unwrap_or_default();
        let mut fields = vec![
            ("kind", V::str(kind)),
            ("class", class_of(class).map(|n| V::str(&n)).unwrap_or_default()),
            ("prefix", prefix),
            ("guards", guards),
        ];
        match path {
            Ok(path) => fields.push(("path", V::str(&path))),
            Err(code) => fields.push(("code", V::str(&code))),
        }
        let v = it.rec("resource", c, fields);
        if let V::Rec(r) = &v {
            for option in ["only", "except", "parameters", "shallow"] {
                let given = own.at(option);
                if !given.is_nil() {
                    r.set(option, given);
                }
            }
            self.held.borrow_mut().push((node, Rc::clone(r)));
        }
        v
    }

    /// `->withRouting(web: .., api: .., apiPrefix: ..)`
    fn routing(&self, it: &mut Interp<'_>, c: &Call<'_>) {
        let V::Node(root) = it.node("laravel") else { return };
        let prefix = c.named("apiPrefix").and_then(|v| v.text());
        for a in c.xs {
            let label = a.label.as_deref().unwrap_or("");
            let at = match label {
                "api" => prefix.clone().unwrap_or_else(|| "api".to_owned()),
                "web" => String::new(),
                _ => continue,
            };
            let mut names: Vec<String> = match &a.v.e {
                E::List(all) => all.iter().filter_map(last_text).collect(),
                _ => Vec::new(),
            };
            names.extend(last_text(&a.v));
            for name in names {
                self.mount_file(it, root, Ok(at.clone()), &name, c);
            }
        }
        if let Some(path) = c.named("health").and_then(|v| v.text()) {
            let handler = it.rec("ready", c, vec![("what", V::str("view"))]);
            it.route(
                root,
                Route {
                    methods: vec!["GET".to_owned()],
                    path: Ok(path),
                    file: c.file(),
                    line: c.line,
                    handler,
                    guards: Vec::new(),
                    extra: V::Nil,
                },
            );
        }
        for label in ["then", "using"] {
            if let Some(f @ V::Fun(..)) = c.named(label) {
                self.open.borrow_mut().push((root, None));
                it.apply(&f, Vec::new());
                self.open.borrow_mut().pop();
            }
        }
    }

    // ----- Slim -----

    fn slim(&self, it: &mut Interp<'_>, node: usize, name: &str, c: &Call<'_>) -> Option<V> {
        let (methods, at) = match name {
            "any" => (Vec::new(), 0),
            "map" => {
                let all = c.arg(0).items().into_iter().filter_map(|v| v.text());
                (all.map(|m| m.to_uppercase()).collect(), 1)
            }
            _ if VERBS.contains(&name) => (vec![name.to_uppercase()], 0),
            "redirect" => (vec!["GET".to_owned()], 0),
            "add" => {
                let guards = Self::given(c);
                it.nodes[node].guards.extend(guards);
                return Some(V::Node(node));
            }
            "setBasePath" => {
                it.nodes[node].at = c.path(0);
                return Some(V::Node(node));
            }
            "group" => return Some(self.slim_group(it, node, c)),
            "register" => {
                // A function that is given the router: `$app->register($routes)`.
                it.apply(&c.arg(0), vec![V::Node(node)]);
                return Some(V::Node(node));
            }
            _ => return None,
        };
        let extra = it.rec("route", c, Vec::new());
        let handler = if name == "redirect" {
            it.rec("ready", c, vec![("what", V::str(name)), ("status", c.arg(2))])
        } else {
            // Slim 2 took middleware between the path and the handler.
            Self::handler(it, c, c.args.len().saturating_sub(1).max(at + 1), None)
        };
        it.route(
            node,
            Route {
                methods,
                path: c.path(at),
                file: c.file(),
                line: c.line,
                handler,
                guards: Vec::new(),
                extra: extra.clone(),
            },
        );
        Some(extra)
    }

    fn slim_group(&self, it: &mut Interp<'_>, node: usize, c: &Call<'_>) -> V {
        let group = it.child(node, c.path(0), Vec::new(), c);
        let V::Node(child) = group else { return group };
        let f = match c.last() {
            f @ V::Fun(..) => f,
            _ => Self::handler(it, c, c.args.len().saturating_sub(1), None),
        };
        if let V::Fun(f, env) = &f {
            if f.params.is_empty() {
                // Slim 3 binds the group to the closure.
                self.turned.borrow_mut().push((node, child));
                it.invoke(f, Some(Rc::clone(env)), Some(group.clone()), Vec::new());
                self.turned.borrow_mut().pop();
            } else {
                let args = vec![(None, group.clone())];
                it.invoke(f, Some(Rc::clone(env)), env.this.clone(), args);
            }
        }
        group
    }

    // ----- Symfony -----

    fn symfony(&self, it: &mut Interp<'_>, node: usize, name: &str, c: &Call<'_>) -> Option<V> {
        match name {
            "add" => {
                let v = match c.arg(1) {
                    V::Rec(r) if r.tag == "stated" => V::Rec(r),
                    _ => {
                        let mut fields = Vec::new();
                        match c.arg(1) {
                            all @ V::Map(_) => fields.push(("path", V::list(all.items()))),
                            _ => fields.push(match c.path(1) {
                                Ok(path) => ("path", V::str(&path)),
                                Err(code) => ("code", V::str(&code)),
                            }),
                        }
                        it.rec("stated", c, fields)
                    }
                };
                if let V::Rec(r) = &v {
                    self.held.borrow_mut().push((node, Rc::clone(r)));
                }
                Some(v)
            }
            "import" => {
                let v = it.rec("import", c, Vec::new());
                let dir = c.arg(0).text().or_else(|| match c.arg(0) {
                    all @ V::Map(_) => all.at("path").text(),
                    _ => c.xs.first().and_then(|a| last_text(&a.v)),
                });
                if let (V::Rec(r), Some(dir)) = (&v, dir) {
                    self.imports.borrow_mut().push(Import {
                        dir,
                        rec: Rc::clone(r),
                    });
                }
                Some(v)
            }
            "collection" => Some(it.child(node, Ok(String::new()), Vec::new(), c)),
            "prefix" if matches!(c.arg(0), V::Map(_)) => {
                let text = c.xs.first().map(|a| source(&a.v)).unwrap_or_default();
                it.look(c.file(), c.line, text, "This prefix is another one for each language.");
                Some(V::Node(node))
            }
            "prefix" | "addPrefix" => {
                it.nodes[node].at = c.path(0);
                Some(V::Node(node))
            }
            "addCollection" => {
                if let V::Node(n) = c.arg(0) {
                    it.mount(node, Ok(String::new()), n, Vec::new(), c);
                }
                Some(V::Nil)
            }
            _ => None,
        }
    }

    // ----- what was kept -----

    /// Functions a file returns, and routes that had to wait for their options.
    /// `fronts` is what the YAML files put around files with routes.
    pub fn rest(&self, it: &mut Interp<'_>, fronts: &[Front]) {
        let p = it.p;
        for (file, x) in &p.top {
            if let E::Return(Some(v)) = &x.e {
                if let E::Fun(f) = &v.e {
                    if !it.started(f) {
                        let env = it.outside(*file);
                        it.invoke(f, Some(env), None, Vec::new());
                    }
                }
            }
        }
        let held = std::mem::take(&mut *self.held.borrow_mut());
        for (node, r) in held {
            let env = it.outside(r.file);
            let c = Call {
                args: Vec::new(),
                xs: &[],
                gens: &[],
                env,
                line: r.line,
            };
            if r.tag == "resource" {
                self.resource_routes(it, node, &r, &c);
            } else {
                stated(it, node, &r, &c);
            }
        }
        self.take_in(it, fronts);
        for (file, node) in self.files.borrow().iter() {
            let rel = p.rel(*file);
            let web = rel == "routes/web.php" || rel.ends_with("/routes/web.php");
            it.nodes[*node].loose |= !web;
        }
        for d in p.types.values().flatten() {
            let named = |f: &&Field| {
                matches!(&*f.name, "routeMiddleware" | "middlewareAliases")
            };
            for x in d.fields.iter().filter(named).filter_map(|f| f.default.clone()) {
                let env = it.outside(d.file);
                let v = it.eval(&x, &env);
                self.take_aliases(&v);
            }
        }
    }
}

impl PhpHost {
    /// Mount the PHP files with routes that other files lead to.
    fn take_in(&self, it: &mut Interp<'_>, fronts: &[Front]) {
        let p = it.p;
        let mut all: Vec<(u32, u32, Front)> = Vec::new();
        for (i, front) in self.imports.borrow().iter().zip(taken_in(p, &self.imports.borrow())) {
            all.push((i.rec.file, i.rec.line, front));
        }
        all.extend(fronts.iter().map(|f| (0, 0, f.clone())));
        for (from, line, front) in all {
            let target = (0..p.files.len() as u32).find(|f| p.rel(*f) == front.at);
            let Some(child) = target.and_then(|f| self.files.borrow().get(&f).copied()) else {
                continue;
            };
            let parent = match self.files.borrow().get(&from) {
                Some(n) if line > 0 => *n,
                _ => match it.node("symfony") {
                    V::Node(n) => n,
                    _ => continue,
                },
            };
            let c = Call {
                args: Vec::new(),
                xs: &[],
                gens: &[],
                env: it.outside(from),
                line,
            };
            let mut prefixes: Vec<String> = front.prefixes.into_iter().map(|(_, p)| p).collect();
            if prefixes.is_empty() {
                prefixes.push(String::new());
            }
            for prefix in prefixes {
                it.mount(parent, Ok(prefix), child, Vec::new(), &c);
            }
        }
    }

    /// `Routes::config(['shop' => ['path' => '/shop', ..]])`
    fn listed(&self, it: &mut Interp<'_>, all: &V, x: Option<&X>, c: &Call<'_>, depth: u8) {
        let V::Map(all) = all else { return };
        let node = self.file_node(it, c.file(), "symfony");
        let written = match x.map(|x| &x.e) {
            Some(E::Map(pairs)) if pairs.len() == all.len() => &pairs[..],
            _ => &[],
        };
        for (i, (name, one)) in all.iter().enumerate() {
            let here = written.get(i);
            let c = &Call {
                args: Vec::new(),
                xs: &[],
                gens: &[],
                env: Rc::clone(&c.env),
                line: here.map_or(c.line, |(k, _)| k.line),
            };
            if name.text().is_some_and(|n| n.starts_with("when@")) && depth == 0 {
                self.listed(it, one, here.map(|(_, x)| x), c, 1);
                continue;
            }
            let mut fields: Vec<(&'static str, V)> = ["methods", "requirements", "defaults", "prefix", "host"]
                .iter()
                .map(|f| (*f, one.at(f)))
                .filter(|(_, v)| !v.is_nil())
                .collect();
            if let Some(dir) = one.at("resource").text().or_else(|| one.at("resource").at("path").text()) {
                fields.push(("bare_root", one.at("trailing_slash_on_root")));
                if let V::Rec(rec) = it.rec("import", c, fields) {
                    self.imports.borrow_mut().push(Import { dir, rec });
                }
                continue;
            }
            let path = match one.at("path") {
                V::Nil if one.at("alias").is_nil() => ("code", V::str(&name.text().unwrap_or_default())),
                V::Nil => continue,
                path => ("path", path),
            };
            fields.push(path);
            let controller = match one.at("controller") {
                V::Nil => one.at("defaults").at("_controller"),
                v => v,
            };
            fields.push(("controller", controller));
            if let V::Rec(rec) = it.rec("stated", c, fields) {
                self.held.borrow_mut().push((node, rec));
            }
        }
    }
}

const ACTIONS: &[(&str, &str, &str)] = &[
    ("index", "GET", ""),
    ("create", "GET", "/create"),
    ("store", "POST", ""),
    ("show", "GET", "/{}"),
    ("edit", "GET", "/{}/edit"),
    ("update", "PUT|PATCH", "/{}"),
    ("destroy", "DELETE", "/{}"),
];

/// The singular of a resource name, as Laravel makes it for the parameter.
fn singular(name: &str) -> String {
    let odd = [
        ("people", "person"), ("children", "child"), ("men", "man"), ("women", "woman"),
        ("media", "medium"), ("data", "datum"), ("criteria", "criterion"), ("indices", "index"),
        ("mice", "mouse"), ("feet", "foot"), ("news", "news"), ("series", "series"),
        ("movies", "movie"), ("cookies", "cookie"), ("statuses", "status"), ("aliases", "alias"),
        ("analyses", "analysis"), ("shoes", "shoe"), ("caches", "cache"),
    ];
    let head_len = name.rfind(['-', '_']).map_or(0, |i| i + 1);
    let (head, word) = name.split_at(head_len);
    let one = odd.iter().find(|(many, _)| *many == word).map(|(_, one)| (*one).to_owned());
    let one = one.unwrap_or_else(|| {
        if let Some(stem) = word.strip_suffix("ies") {
            return format!("{stem}y");
        }
        let es = ["sses", "shes", "ches", "xes", "zzes", "oes"];
        if es.iter().any(|end| word.ends_with(end)) {
            return word[..word.len() - 2].to_owned();
        }
        let keeps = ["ss", "us", "is"].iter().any(|end| word.ends_with(end));
        match word.strip_suffix('s') {
            Some(stem) if !keeps => stem.to_owned(),
            _ => word.to_owned(),
        }
    });
    format!("{head}{one}").replace('-', "_")
}

impl PhpHost {
    /// The routes of `Route::resource('photos.comments', X::class)`.
    fn resource_routes(&self, it: &mut Interp<'_>, node: usize, r: &Rc<Rec>, c: &Call<'_>) {
        let kind = r.get("kind").text().unwrap_or_default();
        let single = kind.to_lowercase().contains("singleton");
        let Some(path) = r.get("path").text() else {
            let code = r.get("code").text().unwrap_or_default();
            it.look(r.file, r.line, code, "The name of this resource is only known at run time.");
            return;
        };
        let class = r.get("class").text();
        let texts = |name: &str| -> Vec<String> {
            r.get(name).items().iter().filter_map(V::text).collect()
        };
        let (only, except) = (texts("only"), texts("except"));
        let shallow = matches!(r.get("shallow"), V::Bool(true));
        let creatable = matches!(r.get("creatable"), V::Bool(true));
        let deletes = creatable || matches!(r.get("destroyable"), V::Bool(true));
        // Everything before the last slash is a prefix.
        let (front, names) = match path.trim_matches('/').rsplit_once('/') {
            Some((front, names)) => (format!("{front}/"), names.to_owned()),
            None => (String::new(), path.trim_matches('/').to_owned()),
        };
        let parts: Vec<&str> = names.split('.').collect();
        let parameters = r.get("parameters");
        let given = |name: &str| {
            let own = parameters.at(name).text();
            let own = own.or_else(|| self.parameters.borrow().get(name).cloned());
            own.unwrap_or_else(|| singular(name))
        };
        let last = parts.last().copied().unwrap_or("");
        let mut nested = front.clone();
        for part in &parts[..parts.len() - 1] {
            nested.push_str(&format!("{part}/{{{}}}/", given(part)));
        }
        for (action, method, tail) in ACTIONS {
            let page = matches!(*action, "create" | "edit");
            let left_out = (kind.starts_with("api") && page)
                || (!only.is_empty() && !only.iter().any(|o| o == action))
                || except.iter().any(|o| o == action);
            let one = match *action {
                "index" => single,
                "create" | "store" => single && !creatable,
                "destroy" => single && !deletes,
                _ => false,
            };
            if left_out || one {
                continue;
            }
            let own = matches!(*action, "show" | "edit" | "update" | "destroy");
            let base = if shallow && own { &front } else { &nested };
            let tail = if single {
                tail.replace("/{}", "")
            } else {
                tail.replace("{}", &format!("{{{}}}", given(last)))
            };
            // `Route::resourceVerbs(['create' => 'nieuw'])`
            let tail = match self.verbs.borrow().get(*action).filter(|_| page) {
                Some(word) => tail.replace(action, word),
                None => tail,
            };
            let handler = PhpHost::method_of(it, c, class.as_deref(), Some(action));
            let own = format!("{base}{last}{tail}");
            let path = match r.get("prefix").text() {
                Some(prefix) => join(&prefix, &own),
                None => own,
            };
            it.route(
                node,
                Route {
                    methods: method.split('|').map(str::to_owned).collect(),
                    path: Ok(path),
                    file: r.file,
                    line: r.line,
                    handler,
                    guards: kept(r, "guards"),
                    extra: V::Nil,
                },
            );
        }
    }
}

/// A route of a Symfony configuration file.
fn stated(it: &mut Interp<'_>, node: usize, r: &Rc<Rec>, c: &Call<'_>) {
    let all: Vec<Path> = match r.get("path") {
        V::Nil => vec![Err(r.get("code").text().unwrap_or_default())],
        v => v.items().iter().filter_map(V::text).map(Ok).collect(),
    };
    let what = r.get("controller");
    let (class, name) = match &what {
        V::List(all) if all.len() == 2 => (class_of(&all[0]), all[1].text()),
        v => {
            let said = class_or_text(v);
            match said.split_once("::") {
                Some((class, name)) => (Some(class.to_owned()), Some(name.to_owned())),
                None => (Some(said).filter(|s| !s.is_empty()), None),
            }
        }
    };
    let handler = PhpHost::method_of(it, c, class.as_deref(), name.as_deref());
    let extra = it.rec("route", c, vec![
        ("where", r.get("requirements")),
        ("defaults", r.get("defaults")),
        ("host", r.get("host")),
    ]);
    let methods: Vec<String> = r
        .get("methods")
        .items()
        .iter()
        .filter_map(V::text)
        .flat_map(|t| t.split('|').map(str::to_uppercase).collect::<Vec<_>>())
        .collect();
    for path in all {
        it.route(
            node,
            Route {
                methods: methods.clone(),
                path,
                file: r.file,
                line: r.line,
                handler: handler.clone(),
                guards: Vec::new(),
                extra: extra.clone(),
            },
        );
    }
}

fn class_or_text(v: &V) -> String {
    match v {
        V::Str(s) => s.replace('\\', "."),
        v => class_of(v).unwrap_or_default(),
    }
}

impl Host for PhpHost {
    fn words(&self) -> &[&'static str] {
        &[
            "Route", "Router", "Registrar", "AppFactory", "RouteCollectorProxy", "RouteCollection",
            "RouteCollectorProxyInterface", "RoutingConfigurator", "RouteCollectionBuilder",
            "$router", "$routes", "$group", "Slim", "withRouting", "Routes",
        ]
    }

    fn join(&self, fw: &str, prefix: &str, path: &str) -> String {
        if fw != "laravel" {
            return format!("{prefix}{path}");
        }
        let (a, b) = (prefix.trim_matches('/'), path.trim_matches('/'));
        match (a.is_empty(), b.is_empty()) {
            (true, _) => format!("/{b}"),
            (_, true) => format!("/{a}"),
            _ => format!("/{a}/{b}"),
        }
    }

    fn call(&self, it: &mut Interp<'_>, name: &str, c: &Call<'_>) -> Option<V> {
        match name {
            "require" => return Some(self.loaded(it, c).unwrap_or_default()),
            "env" | "config" => return Some(c.arg(1)),
            "base_path" | "app_path" => return Some(c.arg(0)),
            "Slim.App" | "Slim.Slim" => return Some(it.node("slim")),
            "Laravel.Lumen.Application" => {
                let router = Self::facade(it, c);
                return Some(it.rec("facade", c, vec![("router", router)]));
            }
            "Symfony.Component.Routing.RouteCollection" => return Some(it.node("symfony")),
            "Symfony.Component.Routing.Route" => {
                let mut fields = vec![
                    ("controller", c.arg(1).at("_controller")),
                    ("methods", c.arg(6)),
                ];
                fields.push(match c.path(0) {
                    Ok(path) => ("path", V::str(&path)),
                    Err(code) => ("code", V::str(&code)),
                });
                return Some(it.rec("stated", c, fields));
            }
            _ => {}
        }
        let (class, method) = name.rsplit_once('.')?;
        let short = class.rsplit('.').next().unwrap_or(class);
        match short {
            "AppFactory" | "Bridge" if method.starts_with("create") => Some(it.node("slim")),
            "Route" if class == "Route" || class.starts_with("Illuminate") => {
                self.laravel(it, None, method, c)
            }
            "Routes" if method == "config" => {
                self.listed(it, &c.arg(0), c.xs.first().map(|a| &a.v), c, 0);
                Some(V::Nil)
            }
            "Auth" | "Fortify" | "Passport" | "Broadcast" if method == "routes" => {
                it.look(
                    c.file(),
                    c.line,
                    format!("{short}::routes()"),
                    "These routes come from a package.",
                );
                Some(V::Nil)
            }
            _ => None,
        }
    }

    fn method(&self, it: &mut Interp<'_>, on: &V, name: &str, c: &Call<'_>) -> Option<V> {
        match name {
            "withRouting" => {
                self.routing(it, c);
                return Some(on.clone());
            }
            "withMiddleware" => {
                let settings = it.rec("middleware", c, Vec::new());
                it.apply(&c.arg(0), vec![settings]);
                return Some(on.clone());
            }
            _ => {}
        }
        match on {
            V::Rec(r) => match r.tag {
                "facade" => return self.laravel(it, None, name, c),
                "attrs" => return self.laravel(it, Some(r), name, c),
                "middleware" => {
                    if name == "alias" {
                        self.take_aliases(&c.arg(0));
                    }
                    return Some(on.clone());
                }
                "route" => {
                    match name {
                        "middleware" | "add" => {
                            for g in Self::given(c) {
                                r.push("guards", packed(&g));
                            }
                        }
                        "domain" => {
                            if let Some(g) = host_guard(&c.arg(0)) {
                                r.push("guards", packed(&g));
                            }
                        }
                        "withoutMiddleware" => {
                            for g in Self::given(c) {
                                r.push("guards", packed(&off(g)));
                            }
                        }
                        "where" => match c.arg(0) {
                            all @ V::Map(_) => r.set("where", all),
                            name => r.set("where", V::Map(Rc::new(vec![(name, c.arg(1))]))),
                        },
                        "whereNumber" | "whereUuid" => {
                            let of = if name == "whereUuid" { "uuid" } else { "int" };
                            let all = c.arg(0).items().into_iter().map(|n| (n, V::str(of)));
                            r.set("where", V::Map(Rc::new(all.collect())));
                        }
                        _ => {}
                    }
                    return Some(on.clone());
                }
                "resource" => {
                    if name == "withoutMiddleware" {
                        for g in Self::given(c) {
                            r.push("guards", packed(&off(g)));
                        }
                    }
                    if name == "middleware" {
                        for g in Self::given(c) {
                            r.push("guards", packed(&g));
                        }
                    }
                    let fields = ["only", "except", "parameters", "shallow", "creatable", "destroyable"];
                    let Some(field) = fields.into_iter().find(|f| *f == name) else {
                        return Some(on.clone());
                    };
                    let v = match (field, c.args.len()) {
                        ("shallow" | "creatable" | "destroyable", 0) => V::Bool(true),
                        (_, 0 | 1) => c.arg(0),
                        _ => V::list(c.plain()),
                    };
                    r.set(field, v);
                    return Some(on.clone());
                }
                "stated" | "import" => {
                    let fields = ["controller", "methods", "prefix", "requirements", "defaults", "host"];
                    if let Some(field) = fields.into_iter().find(|f| *f == name) {
                        r.set(field, c.arg(0));
                    }
                    // `->prefix('/x', trailingSlashOnRoot: false)`
                    let root = c.named("trailingSlashOnRoot").unwrap_or_else(|| c.arg(1));
                    if name == "prefix" && !root.is_nil() {
                        r.set("bare_root", root);
                    }
                    return Some(on.clone());
                }
                _ => return None,
            },
            V::Name(n) if n.starts_with('$') => {
                // A variable the file was given by the one that loads it.
                let router = matches!(&**n, "$router" | "$app" | "$route" | "$group" | "$api" | "$routes");
                if !router {
                    return None;
                }
                let fw = self.fw(it.p, c.file());
                return match fw {
                    "laravel" => self.laravel(it, None, name, c),
                    "slim" => {
                        let node = self.file_node(it, c.file(), fw);
                        self.slim(it, self.now(node), name, c)
                    }
                    _ => None,
                };
            }
            _ => {}
        }
        let node = self.now(on.node()?);
        match it.fw(node) {
            "slim" => self.slim(it, node, name, c),
            "symfony" => self.symfony(it, node, name, c),
            _ => None,
        }
    }

    fn of_type(&self, it: &mut Interp<'_>, ty: &Ty, file: u32) -> Option<V> {
        let ty = ty.inside(&["?"]);
        let name = [Rc::from(ty.name.as_str())];
        let full = it.p.expand(file, &name).join(".");
        let short = full.rsplit('.').next().unwrap_or("");
        match self.fw(it.p, file) {
            "slim" => ["App", "RouteCollectorProxy", "RouteCollectorProxyInterface"]
                .contains(&short)
                .then(|| it.node("slim")),
            "symfony" => ["RoutingConfigurator", "RouteCollection", "RouteCollectionBuilder"]
                .contains(&short)
                .then(|| V::Node(self.file_node(it, file, "symfony"))),
            "laravel" if full.starts_with("Illuminate") && matches!(short, "Router" | "Registrar") => {
                let env = it.outside(file);
                let c = Call {
                    args: Vec::new(),
                    xs: &[],
                    gens: &[],
                    env,
                    line: 0,
                };
                Some(Self::facade(it, &c))
            }
            _ => None,
        }
    }
}

/// The middleware a Laravel controller puts on its own actions.
pub(super) fn own_guards(p: &Program, f: &Func) -> Vec<Guard> {
    let Some(owner) = &f.owner else { return Vec::new() };
    let mut out = Vec::new();
    let mut add = |x: &X, limits: &[(String, Vec<String>)]| {
        let fits = limits.iter().all(|(kind, names)| {
            names.iter().any(|n| **n == *f.name) == (kind == "only")
        });
        let name = match &x.e {
            E::Str(s) => Some(s.to_string()),
            E::Name(parts, _) => p.expand(f.file, &parts[..parts.len().max(2) - 1]).last().map(ToString::to_string),
            _ => None,
        };
        if let Some(name) = name.filter(|_| fits) {
            let v = V::str(&name);
            out.push(Guard { name: Rc::from(name.as_str()), v });
        }
    };
    let texts = |x: &X| -> Vec<String> {
        let mut out = Vec::new();
        walk(x, &mut |x| {
            if let E::Str(s) = &x.e {
                out.push(s.to_string());
            }
        });
        out
    };
    let limits = |args: &[Arg]| -> Vec<(String, Vec<String>)> {
        args.iter()
            .filter_map(|a| Some((a.label.as_deref()?.to_owned(), texts(&a.v))))
            .filter(|(l, _)| matches!(l.as_str(), "only" | "except"))
            .collect()
    };
    // `#[Middleware('auth', only: ['store'])]`
    let d = p.decl(owner, f.file);
    for a in d.iter().flat_map(|d| &d.attrs).chain(&f.attrs) {
        if a.last() == "Middleware" {
            let args = args(Dialect::Php, f.file, &a.args);
            if let Some(one) = args.first() {
                add(&one.v, &limits(&args));
            }
        }
    }
    // `$this->middleware('auth')->only('store');`
    if let Some(made) = p.method(owner, "__construct") {
        for x in made.body().iter() {
            let mut limits = Vec::new();
            let mut at = Rc::clone(x);
            while let E::Call(g, args) = &at.e {
                let E::Dot(Some(base), name, _) = &g.e else { break };
                let first = args.first().map(|a| &a.v);
                match (&**name, first) {
                    ("only" | "except", Some(x)) => limits.push((name.to_string(), texts(x))),
                    ("middleware", Some(x)) => match &x.e {
                        E::List(all) => all.iter().for_each(|x| add(x, &limits)),
                        _ => add(x, &limits),
                    },
                    _ => {}
                }
                let base = Rc::clone(base);
                at = base;
            }
        }
    }
    // `public static function middleware(): array`
    let listed = p.method(owner, "middleware").filter(|m| m.has("static"));
    for x in listed.into_iter().flat_map(|m| m.body().to_vec()) {
        let E::Return(Some(v)) = &x.e else { continue };
        let E::List(all) = &v.e else { continue };
        for x in all {
            match &x.e {
                E::Call(_, args) => {
                    if let Some(a) = args.first() {
                        add(&a.v, &limits(args));
                    }
                }
                _ => add(x, &[]),
            }
        }
    }
    out
}
