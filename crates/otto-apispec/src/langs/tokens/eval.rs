//! Follows the code that builds routers.
//!
//! Only what decides a route is evaluated: strings, constants, routers and the
//! functions that take or return them. Every branch is taken, because a route
//! behind a condition is still a route. A framework says through [`Host`] what
//! its own calls mean; everything else is ordinary code of the program.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

use super::lex::{Dialect, Tok};
use super::prune::concerns;
use super::syn::{walk, Arg, Func, Global, Kind, Prm, Program, Ty, E, X};
use super::value::{callee, Call, Env, Obj, Path, Rec, Scope, V};

/// A middleware, filter or layer in front of a route.
#[derive(Clone)]
pub(crate) struct Guard {
    pub name: Rc<str>,
    pub v: V,
}

#[derive(Clone)]
pub(crate) struct Route {
    /// Upper-case methods; empty for any.
    pub methods: Vec<String>,
    pub path: Path,
    pub file: u32,
    pub line: u32,
    pub handler: V,
    pub guards: Vec<Guard>,
    /// What else the framework knows about the route.
    pub extra: V,
}

pub(crate) enum Item {
    Route(Rc<Route>),
    Mount {
        at: Path,
        node: usize,
        guards: Vec<Guard>,
        line: u32,
        file: u32,
    },
}

/// A router and what was added to it, in order.
pub(crate) struct Node {
    pub fw: &'static str,
    /// Its own prefix, whoever it is mounted in.
    pub at: Path,
    /// Further prefixes under which it has the same routes.
    pub also: Vec<String>,
    /// A prefix for what is added from now on.
    pub next: Path,
    /// Methods for the routes that name none.
    pub only: Vec<String>,
    /// What is added to it is named by hosts instead of paths.
    pub hosts: bool,
    /// The application itself, where the framework tells it from a router.
    pub app: bool,
    pub items: Vec<Item>,
    /// For everything in it, wherever it is mounted.
    pub guards: Vec<Guard>,
    pub mounted: bool,
    /// Handed to a function that nobody was seen to call.
    pub loose: bool,
}

/// A route with everything around it applied.
pub(crate) struct Hit {
    pub fw: &'static str,
    pub path: Path,
    pub route: Rc<Route>,
    pub guards: Vec<Guard>,
    pub loose: bool,
    /// Where the outermost mount stands whose prefix is not known.
    pub mount: Option<(u32, u32)>,
}

/// How a router was reached.
struct Way {
    prefix: Path,
    mount: Option<(u32, u32)>,
    loose: bool,
}

pub(crate) struct Look {
    pub file: u32,
    pub line: u32,
    pub text: String,
    pub reason: String,
}

/// What a framework's own names mean.
pub(crate) trait Host {
    /// A free function, a constructor or a static method, as `Router.new`.
    fn call(&self, it: &mut Interp<'_>, name: &str, c: &Call<'_>) -> Option<V>;
    fn method(&self, it: &mut Interp<'_>, on: &V, name: &str, c: &Call<'_>) -> Option<V>;
    /// The value of a parameter, field or variable of this type when the code
    /// gives none.
    fn of_type(&self, it: &mut Interp<'_>, ty: &Ty, file: u32) -> Option<V>;
    /// Words that make a function worth following.
    fn words(&self) -> &[&'static str];

    fn mac(&self, _: &mut Interp<'_>, _: &str, _: &[Tok], _: &Env, _: u32) -> Option<V> {
        None
    }

    /// `target.name = value`, or `target = value` with an empty name.
    fn assign(&self, _: &mut Interp<'_>, _: &V, _: &str, _: &V) -> bool {
        false
    }

    /// A value written field by field.
    fn make(&self, _: &mut Interp<'_>, _: &Ty, _: &V, _: &Env, _: u32) -> Option<V> {
        None
    }

    /// A value of the framework that is called like a function.
    fn applied(&self, _: &mut Interp<'_>, _: &V, _: &Call<'_>) -> Option<V> {
        None
    }

    /// Whether a value written without its type takes the declared one.
    fn typed(&self) -> bool {
        false
    }

    /// Whether a member of a router, such as `app.routes`, is a router too.
    fn part(&self, _fw: &str, _name: &str) -> bool {
        true
    }

    fn join(&self, _fw: &str, prefix: &str, path: &str) -> String {
        join(prefix, path)
    }

    /// Whether the framework calls this function through the object it is
    /// given, so that it says nothing on its own while the object may be seen.
    fn read_by_owner(&self, _: &Program, _: &Func) -> bool {
        false
    }

    /// What a function gave that nobody was seen to call.
    fn result(&self, _: &mut Interp<'_>, _: &Func, _: &V) {}
}

/// Prefix and path with one slash between them.
pub(crate) fn join(prefix: &str, path: &str) -> String {
    let left = prefix.trim_end_matches('/');
    let right = path.trim_start_matches('/');
    let out = match (left.is_empty(), right.is_empty()) {
        (_, true) => left.to_owned(),
        (true, false) => format!("/{right}"),
        (false, false) => format!("{left}/{right}"),
    };
    if out.starts_with('/') {
        out
    } else {
        format!("/{out}")
    }
}

const MAX_STEPS: u64 = 4_000_000;
const MAX_DEPTH: u32 = 100;

pub(crate) struct Interp<'p> {
    pub p: &'p Program,
    host: &'p dyn Host,
    pub nodes: Vec<Node>,
    pub looks: Vec<Look>,
    pub cut: bool,
    depth: u32,
    steps: u64,
    hot: HashSet<*const Func>,
    /// Names that make code worth following.
    words: HashSet<&'p str>,
    seen: HashSet<*const Func>,
    active: Vec<*const Func>,
    globals: HashMap<*const Global, V>,
    single: HashMap<Rc<str>, V>,
    scopes: Vec<Weak<Scope>>,
    objects: Vec<Weak<Obj>>,
    /// Routers made now belong to a function nobody was seen to call.
    loose: bool,
}

impl Drop for Interp<'_> {
    fn drop(&mut self) {
        // Closures keep the scope they are stored in alive.
        for scope in self.scopes.drain(..) {
            if let Some(scope) = scope.upgrade() {
                let vars = std::mem::take(&mut *scope.vars.borrow_mut());
                drop(vars);
            }
        }
        for obj in self.objects.drain(..) {
            if let Some(obj) = obj.upgrade() {
                let fields = std::mem::take(&mut *obj.f.borrow_mut());
                drop(fields);
            }
        }
    }
}

impl<'p> Interp<'p> {
    pub fn new(p: &'p Program, host: &'p dyn Host) -> Self {
        let mut it = Self {
            p,
            host,
            nodes: Vec::new(),
            looks: Vec::new(),
            cut: false,
            depth: 0,
            steps: 0,
            hot: HashSet::new(),
            words: HashSet::new(),
            seen: HashSet::new(),
            active: Vec::new(),
            globals: HashMap::new(),
            single: HashMap::new(),
            scopes: Vec::new(),
            objects: Vec::new(),
            loose: false,
        };
        it.find_hot();
        it
    }

    /// Functions that name something of a framework, and those that call them.
    fn find_hot(&mut self) {
        let common = [
            "new", "init", "get", "set", "main", "run", "default", "clone", "start", "build",
            "create", "from", "into", "next", "call", "add", "handle", "index", "show", "map",
        ];
        let p = self.p;
        let mut words: HashSet<&'p str> = self.host.words().iter().copied().collect();
        // What holds a router, whatever it is called.
        let mut held: Vec<&'p str> = Vec::new();
        let holds = |ty: Option<&Ty>, value: Option<&X>| {
            let named = |t: &Ty| words.contains(t.name.as_str());
            let mut hit = ty.is_some_and(|t| named(t) || t.args.iter().any(named));
            if let (Some(x), false) = (value, hit) {
                walk(x, &mut |x| {
                    if let E::Name(parts, _) = &x.e {
                        hit |= parts.iter().any(|p| words.contains(&**p));
                    }
                });
            }
            hit
        };
        for f in p.types.values().flatten().flat_map(|d| &d.fields) {
            if holds(Some(&f.ty), f.default.as_ref()) {
                held.push(&f.name);
            }
        }
        for g in p.globals.values().flatten() {
            if holds(g.ty.as_ref(), g.value.as_ref()) {
                held.push(&g.name);
            }
        }
        words.extend(held.into_iter().filter(|n| n.len() > 2 && !common.contains(n)));
        loop {
            let before = self.hot.len();
            for f in &p.funcs {
                let id = Rc::as_ptr(f);
                if self.hot.contains(&id) {
                    continue;
                }
                let mut typed = f.params.iter().map(|p| &p.ty).chain(f.ret.iter());
                let by_type = typed.any(|t| {
                    words.contains(t.name.as_str())
                        || t.args.iter().any(|a| words.contains(a.name.as_str()))
                });
                if by_type || mentions(&f.src, &words, 0) {
                    self.hot.insert(id);
                    if f.name.len() > 2 && !common.contains(&&*f.name) {
                        words.insert(&f.name);
                    }
                }
            }
            if self.hot.len() == before {
                break;
            }
        }
        self.words = words;
    }

    /// Follow the whole program.
    pub fn run(&mut self) {
        let p = self.p;
        let mut files: HashMap<u32, Env> = HashMap::new();
        for (file, x) in &p.top {
            let env = match files.get(file) {
                Some(env) => Rc::clone(env),
                None => {
                    let env = self.scope(None, None, None, *file);
                    files.insert(*file, Rc::clone(&env));
                    env
                }
            };
            self.eval(x, &env);
        }
        // A function that others name is reached through them.
        let hot: Vec<&Rc<Func>> = p
            .funcs
            .iter()
            .filter(|f| self.hot.contains(&Rc::as_ptr(f)))
            .collect();
        let names: HashSet<&str> = hot.iter().map(|f| &*f.name).collect();
        let mut callers: HashMap<*const Func, HashSet<*const Func>> = HashMap::new();
        for f in &hot {
            named_in(p, &f.src, f, &names, &mut callers);
        }
        let mut globals: Vec<&Rc<Global>> = p.globals.values().flatten().collect();
        globals.sort_by_key(|g| (g.file, Rc::clone(&g.name)));
        for x in globals.iter().filter_map(|g| g.value.as_ref()) {
            walk(x, &mut |x| {
                let last = match &x.e {
                    E::Name(parts, _) => parts.last(),
                    E::Dot(_, name, _) => Some(name),
                    _ => None,
                };
                for f in last.filter(|n| names.contains(&***n)).into_iter().flat_map(|n| p.named(n)) {
                    callers.entry(Rc::as_ptr(f)).or_default().insert(std::ptr::null());
                }
            });
        }
        let words = self.host.words();
        for f in &hot {
            // One that adds to the router it is given needs a caller; a library may
            // call it by a name that stands nowhere.
            let given = f.params.iter().any(|p| p.ty.find(words).is_some());
            let owned = self.host.read_by_owner(p, f);
            if !given && !owned && !callers.contains_key(&Rc::as_ptr(f)) {
                self.start(f);
            }
        }
        // A router that is a variable of its file and is built in one go.
        for g in globals {
            let mut routes = false;
            if let Some(x) = &g.value {
                walk(x, &mut |x| {
                    routes |= matches!(&x.e, E::Name(parts, _) if parts.iter().any(|n| words.contains(&&**n)));
                });
            }
            if routes {
                self.global(g);
            }
        }
        // What is left is named somewhere but was not reached, outermost first.
        self.loose = true;
        loop {
            let left: Vec<&&Rc<Func>> = hot
                .iter()
                .filter(|f| !self.seen.contains(&Rc::as_ptr(f)) && !f.src.is_empty())
                .collect();
            let free = |f: &&&&Rc<Func>| {
                callers
                    .get(&Rc::as_ptr(f))
                    .is_none_or(|by| by.iter().all(|c| self.seen.contains(c)))
            };
            // Methods are often called through a type that is not known.
            let next = left
                .iter()
                .find(|f| f.owner.is_none() && free(f))
                .or_else(|| left.iter().find(|f| free(f) && !self.host.read_by_owner(p, f)))
                .or_else(|| left.iter().find(free))
                .or(left.first());
            let Some(next) = next else { break };
            self.start(next);
        }
        self.loose = false;
    }

    /// Run a function nobody calls.
    fn start(&mut self, f: &Rc<Func>) {
        if self.seen.contains(&Rc::as_ptr(f)) || f.src.is_empty() {
            return;
        }
        let this = f.owner.as_ref().map(|o| self.instance(o, f.file));
        let v = self.invoke(f, None, this, Vec::new());
        let host = self.host;
        host.result(self, f, &v);
    }

    /// The one value that stands for objects of a type nobody was seen to make.
    pub fn instance(&mut self, ty: &Rc<str>, file: u32) -> V {
        if let Some(v) = self.single.get(ty) {
            return v.clone();
        }
        let host = self.host;
        let v = host
            .of_type(self, &Ty::new(ty, Vec::new()), file)
            .unwrap_or_else(|| self.object(ty, file));
        self.single.insert(Rc::clone(ty), v.clone());
        v
    }

    fn object(&mut self, ty: &Rc<str>, file: u32) -> V {
        let obj = Rc::new(Obj {
            ty: Rc::clone(ty),
            file,
            f: RefCell::new(HashMap::new()),
        });
        self.objects.push(Rc::downgrade(&obj));
        V::Obj(obj)
    }

    fn scope(
        &mut self,
        up: Option<Env>,
        this: Option<V>,
        owner: Option<Rc<str>>,
        file: u32,
    ) -> Env {
        let returns = Rc::new(RefCell::new(Vec::new()));
        let env = Rc::new(Scope {
            vars: RefCell::new(HashMap::new()),
            up,
            this,
            owner,
            file,
            returns,
        });
        self.scopes.push(Rc::downgrade(&env));
        env
    }

    /// The scope outside of all functions of a file.
    pub fn outside(&mut self, file: u32) -> Env {
        self.scope(None, None, None, file)
    }

    /// A scope inside a function; what it returns, the function returns.
    fn inner(&mut self, up: &Env) -> Env {
        let env = Rc::new(Scope {
            vars: RefCell::new(HashMap::new()),
            up: Some(Rc::clone(up)),
            this: up.this.clone(),
            owner: up.owner.clone(),
            file: up.file,
            returns: Rc::clone(&up.returns),
        });
        self.scopes.push(Rc::downgrade(&env));
        env
    }

    // ----- routers -----

    pub fn node(&mut self, fw: &'static str) -> V {
        self.nodes.push(Node {
            fw,
            at: Ok(String::new()),
            also: Vec::new(),
            next: Ok(String::new()),
            only: Vec::new(),
            hosts: false,
            app: false,
            items: Vec::new(),
            guards: Vec::new(),
            mounted: false,
            loose: self.loose,
        });
        V::Node(self.nodes.len() - 1)
    }

    pub fn fw(&self, node: usize) -> &'static str {
        self.nodes[node].fw
    }

    pub fn route(&mut self, node: usize, route: Route) {
        self.nodes[node].items.push(Item::Route(Rc::new(route)));
    }

    /// The routes added to a router itself.
    pub fn own_routes(&self, node: usize) -> Vec<Rc<Route>> {
        self.nodes[node]
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Route(r) => Some(Rc::clone(r)),
                Item::Mount { .. } => None,
            })
            .collect()
    }

    pub fn replace_route(&mut self, node: usize, old: &Rc<Route>, new: Route) {
        for item in &mut self.nodes[node].items {
            if matches!(item, Item::Route(r) if Rc::ptr_eq(r, old)) {
                *item = Item::Route(Rc::new(new));
                return;
            }
        }
    }

    /// Whether a function was followed or named as a value.
    pub fn started(&self, f: &Rc<Func>) -> bool {
        self.seen.contains(&Rc::as_ptr(f))
    }

    /// A function of the program as a value.
    pub fn fun(&mut self, f: &Rc<Func>) -> V {
        self.seen.insert(Rc::as_ptr(f));
        let env = self.scope(None, None, f.owner.clone(), f.file);
        V::Fun(Rc::clone(f), env)
    }

    pub fn mount(&mut self, parent: usize, at: Path, child: usize, guards: Vec<Guard>, c: &Call<'_>) {
        if parent == child {
            return;
        }
        self.nodes[child].mounted = true;
        self.nodes[parent].items.push(Item::Mount {
            at,
            node: child,
            guards,
            line: c.line,
            file: c.file(),
        });
    }

    /// A router whose routes are added to this one under a prefix.
    pub fn child(&mut self, parent: usize, at: Path, guards: Vec<Guard>, c: &Call<'_>) -> V {
        let v = self.node(self.nodes[parent].fw);
        if let V::Node(n) = v {
            self.mount(parent, at, n, guards, c);
        }
        v
    }

    /// Guard what is already in a router, but nothing that is added later.
    pub fn guard_added(&mut self, node: usize, guard: Guard) {
        for item in &mut self.nodes[node].items {
            match item {
                Item::Route(r) => {
                    let mut copy = (**r).clone();
                    copy.guards.push(guard.clone());
                    *r = Rc::new(copy);
                }
                Item::Mount { guards, .. } => guards.push(guard.clone()),
            }
        }
    }

    pub fn look(&mut self, file: u32, line: u32, text: String, reason: &str) {
        self.looks.push(Look {
            file,
            line,
            text,
            reason: reason.to_owned(),
        });
    }

    /// Every route from every router that is not part of another one.
    pub fn hits(&self) -> Vec<Hit> {
        let mut out = Vec::new();
        for (i, node) in self.nodes.iter().enumerate() {
            if !node.mounted {
                self.flatten(i, &Way { prefix: Ok(String::new()), mount: None, loose: node.loose }, &[], 0, &mut out);
            }
        }
        // A function that adds routes to what it is given may be read on its own
        // before its caller is; what the caller made of it counts.
        let placed: HashSet<(u32, u32)> = out
            .iter()
            .filter(|h| !h.loose)
            .map(|h| (h.route.file, h.route.line))
            .collect();
        out.retain(|h| !h.loose || !placed.contains(&(h.route.file, h.route.line)));
        for hit in &mut out {
            if let Ok(path) = &hit.path {
                hit.guards.retain(|g| match &g.v {
                    V::Fun(f, _) => concerns(self.p, f, path),
                    _ => true,
                });
            }
        }
        out
    }

    fn flatten(
        &self,
        i: usize,
        way: &Way,
        outer: &[Guard],
        depth: u32,
        out: &mut Vec<Hit>,
    ) {
        if depth > 40 || out.len() > 50_000 {
            return;
        }
        let node = &self.nodes[i];
        self.flatten_at(i, &node.at, way, outer, depth, out);
        for at in &node.also {
            self.flatten_at(i, &Ok(at.clone()), way, outer, depth, out);
        }
    }

    fn flatten_at(
        &self,
        i: usize,
        at: &Path,
        way: &Way,
        outer: &[Guard],
        depth: u32,
        out: &mut Vec<Hit>,
    ) {
        let node = &self.nodes[i];
        let mut around = outer.to_vec();
        around.extend(node.guards.iter().cloned());
        let whole;
        let prefix = match at {
            Ok(at) if at.is_empty() => &way.prefix,
            at => {
                whole = self.both(node.fw, &way.prefix, at);
                &whole
            }
        };
        let join = |at: &Path| self.both(node.fw, prefix, at);
        for item in &node.items {
            match item {
                Item::Route(r) => {
                    let mut guards = around.clone();
                    guards.extend(r.guards.iter().cloned());
                    let mut route = Rc::clone(r);
                    if route.methods.is_empty() && !node.only.is_empty() {
                        Rc::make_mut(&mut route).methods.clone_from(&node.only);
                    }
                    out.push(Hit {
                        fw: node.fw,
                        path: join(&r.path),
                        route,
                        guards,
                        loose: way.loose,
                        mount: way.mount,
                    });
                }
                Item::Mount {
                    at,
                    node: child,
                    guards,
                    line,
                    file,
                } => {
                    let mut all = around.clone();
                    all.extend(guards.iter().cloned());
                    let unknown = at.is_err() || self.nodes[*child].at.is_err();
                    let inner = Way {
                        prefix: join(at),
                        mount: way.mount.or(unknown.then_some((*file, *line))),
                        loose: way.loose,
                    };
                    self.flatten(*child, &inner, &all, depth + 1, out);
                }
            }
        }
    }

    /// A prefix and a path, or the text of both when one is not known.
    pub fn both(&self, fw: &str, prefix: &Path, at: &Path) -> Path {
        if let (Ok(p), Ok(a)) = (prefix, at) {
            return Ok(self.host.join(fw, p, a));
        }
        let show = |x: &Path| match x {
            Ok(s) => s.clone(),
            Err(e) => format!("<{e}>"),
        };
        Err(format!("{}{}", show(prefix), show(at)))
    }

    /// The middleware given as an argument; one per element of a list.
    pub fn guards(&self, c: &Call<'_>, i: usize) -> Vec<Guard> {
        let v = c.arg(i);
        let name = c.xs.get(i).map(|a| callee(&a.v)).unwrap_or_default();
        let mut all = Vec::new();
        for one in v.items() {
            match &one {
                V::Rec(r) if r.tag == "many" => all.extend(r.get("all").items()),
                V::List(inner) => all.extend(inner.iter().cloned()),
                _ => all.push(one),
            }
        }
        if all.is_empty() {
            return vec![Guard {
                name: Rc::from(name.as_str()),
                v,
            }];
        }
        all.into_iter()
            .map(|v| {
                if v.rec("guard").is_some() {
                    return unpacked(&v);
                }
                let own = match &v {
                    V::Fun(f, _) if !f.name.is_empty() => f.name.to_string(),
                    V::Obj(o) => o.ty.to_string(),
                    V::Name(n) => n.to_string(),
                    V::Str(s) => s.to_string(),
                    V::Rec(r) => match r.get("name") {
                        V::Str(s) => s.to_string(),
                        _ => name.clone(),
                    },
                    _ => name.clone(),
                };
                Guard {
                    name: Rc::from(own.as_str()),
                    v,
                }
            })
            .collect()
    }

    /// Mounts whose prefix is not known and that hold no route to show it.
    pub fn empty_mounts(&self) -> Vec<Look> {
        let mut out = Vec::new();
        for node in &self.nodes {
            for item in &node.items {
                if let Item::Mount {
                    at: Err(text),
                    node: child,
                    line,
                    file,
                    ..
                } = item
                {
                    if self.nodes[*child].items.is_empty() {
                        out.push(Look {
                            file: *file,
                            line: *line,
                            text: text.clone(),
                            reason: "A router is mounted here, but its prefix and routes could not be read.".to_owned(),
                        });
                    }
                }
            }
        }
        out
    }

    // ----- functions -----

    /// Call a function or closure of the program.
    pub fn apply(&mut self, f: &V, args: Vec<V>) -> V {
        let args = args.into_iter().map(|v| (None, v)).collect();
        self.apply_named(f, args)
    }

    pub fn apply_named(&mut self, f: &V, args: Vec<(Option<Rc<str>>, V)>) -> V {
        match f {
            V::Fun(f, env) => {
                let this = env.this.clone();
                self.invoke(&Rc::clone(f), Some(Rc::clone(env)), this, args)
            }
            V::Name(name) => {
                // A type whose value is called: `router.add(Users())`.
                match self.p.decl(name, 0) {
                    Some(d) => {
                        let (name, file) = (Rc::clone(&d.name), d.file);
                        self.construct(&name, args, file)
                    }
                    None => V::Nil,
                }
            }
            _ => V::Nil,
        }
    }

    /// Like [`Self::gather`], for a member of an object that lists its parts:
    /// `var body: some RouterMiddleware { .. }`.
    pub fn gather_of(&mut self, on: &V, name: &str) -> Option<Vec<V>> {
        let V::Obj(obj) = on else { return None };
        let f = Rc::clone(self.p.method(&obj.ty, name)?);
        self.seen.insert(Rc::as_ptr(&f));
        let env = self.scope(None, Some(on.clone()), f.owner.clone(), f.file);
        Some(self.gather(&V::Fun(f, env), Vec::new()))
    }

    /// Run a closure and give the value of every statement in it, as a result
    /// builder does.
    pub fn gather(&mut self, f: &V, args: Vec<V>) -> Vec<V> {
        let V::Fun(f, env) = f else {
            return Vec::new();
        };
        if self.depth > MAX_DEPTH {
            return Vec::new();
        }
        self.seen.insert(Rc::as_ptr(f));
        let env = self.scope(Some(Rc::clone(env)), env.this.clone(), env.owner.clone(), f.file);
        let args = args.into_iter().map(|v| (None, v)).collect();
        self.bind(f, &env, args);
        self.depth += 1;
        let mut out = Vec::new();
        for x in f.body().iter() {
            let v = self.eval(x, &env);
            out.extend(v.items());
        }
        self.depth -= 1;
        out.extend(env.returns.borrow().iter().flat_map(V::items));
        out
    }

    pub fn invoke(
        &mut self,
        f: &Rc<Func>,
        up: Option<Env>,
        this: Option<V>,
        args: Vec<(Option<Rc<str>>, V)>,
    ) -> V {
        let id = Rc::as_ptr(f);
        let again = self.active.iter().filter(|a| **a == id).count();
        if self.depth > MAX_DEPTH || again > 1 {
            return V::Nil;
        }
        let declared = up.is_none();
        if declared && !self.hot.contains(&id) && f.src.len() > 60 {
            return V::Nil;
        }
        self.seen.insert(id);
        let owner = f
            .owner
            .clone()
            .or_else(|| up.as_ref().and_then(|e| e.owner.clone()));
        let env = self.scope(up, this, owner, f.file);
        self.bind(f, &env, args);
        self.depth += 1;
        self.active.push(id);
        let body = f.body();
        let mut last = V::Nil;
        for x in body.iter() {
            last = self.eval(x, &env);
        }
        self.active.pop();
        self.depth -= 1;
        let mut all: Vec<V> = env.returns.borrow_mut().drain(..).collect();
        if f.d == Dialect::Rust || body.len() == 1 {
            all.push(last);
        }
        let out = self.merge(all);
        if matches!(out, V::Map(_)) && self.host.typed() {
            let ty = f.ret.as_ref().map(|t| t.inside(&["!", "?"]));
            return self.shaped(ty, out, &env, f.line);
        }
        out
    }

    fn bind(&mut self, f: &Func, env: &Env, args: Vec<(Option<Rc<str>>, V)>) {
        let mut rest = args;
        let mut params = &f.params[..];
        if f.d == Dialect::Zig && f.has("self") && rest.len() < params.len() {
            // Called on a value, which is the first parameter.
            if let (Some(this), [first, others @ ..]) = (&env.this, params) {
                if let Some(name) = first.names.first() {
                    env.define(name, this.clone());
                }
                params = others;
            }
        }
        for p in params {
            let label = p.label.as_deref().unwrap_or(p.name());
            let plain = label.trim_start_matches('$');
            let at = rest
                .iter()
                .position(|(l, _)| {
                    l.as_deref()
                        .is_some_and(|l| l == plain || l == p.name().trim_start_matches('$'))
                })
                .or_else(|| {
                    if p.named {
                        None
                    } else {
                        rest.iter().position(|(l, _)| l.is_none())
                    }
                });
            let mut v = at.map(|at| rest.remove(at).1).unwrap_or_default();
            if v.is_nil() {
                v = self.default_of(p, env);
            }
            if p.names.len() > 1 {
                for (i, name) in p.names.iter().enumerate() {
                    let item = match &v {
                        V::List(all) => all.get(i).cloned().unwrap_or_default(),
                        _ => V::Nil,
                    };
                    env.define(name, item);
                }
                continue;
            }
            let Some(name) = p.names.first() else {
                continue;
            };
            let own = matches!(p.label.as_deref(), Some("this" | "own"));
            if own {
                if let Some(V::Obj(obj)) = &env.this {
                    let field = Rc::from(name.trim_start_matches('$'));
                    obj.f.borrow_mut().insert(field, v.clone());
                }
            }
            env.define(name, v);
        }
        // `{ $0.get("x") }`
        if f.d == Dialect::Swift && f.params.is_empty() {
            for (i, (_, v)) in rest.into_iter().enumerate() {
                env.define(&Rc::from(format!("${i}").as_str()), v);
            }
        }
    }

    fn default_of(&mut self, p: &Prm, env: &Env) -> V {
        if let Some(x) = &p.default {
            let v = self.eval(x, env);
            if !v.is_nil() {
                return v;
            }
        }
        let host = self.host;
        host.of_type(self, &p.ty, env.file).unwrap_or_default()
    }

    /// One value for the several a function or a branch may give.
    fn merge(&mut self, all: Vec<V>) -> V {
        let mut nodes: Vec<usize> = all.iter().filter_map(V::node).collect();
        nodes.dedup();
        if nodes.len() > 1 {
            let fw = self.nodes[nodes[0]].fw;
            let both = self.node(fw);
            if let V::Node(parent) = both {
                for n in nodes {
                    self.nodes[n].mounted = true;
                    self.nodes[parent].items.push(Item::Mount {
                        at: Ok(String::new()),
                        node: n,
                        guards: Vec::new(),
                        line: 0,
                        file: 0,
                    });
                }
            }
            return both;
        }
        if let Some(n) = nodes.first() {
            return V::Node(*n);
        }
        all.iter()
            .find(|v| matches!(v, V::Rec(_)))
            .or_else(|| all.iter().find(|v| !matches!(v, V::Nil | V::Null)))
            .cloned()
            .unwrap_or_default()
    }

    /// Make an object of a type of the program.
    pub fn construct(
        &mut self,
        ty: &Rc<str>,
        args: Vec<(Option<Rc<str>>, V)>,
        file: u32,
    ) -> V {
        let obj = self.object(ty, file);
        let p = self.p;
        let ctor = [&**ty, "init", "__construct", "constructor"]
            .into_iter()
            .find_map(|name| p.method(ty, name));
        if let Some(f) = ctor {
            self.invoke(f, None, Some(obj.clone()), args);
        } else if let (V::Obj(o), Some(d)) = (&obj, p.decl(ty, file)) {
            for (i, (label, v)) in args.into_iter().enumerate() {
                let name = label.or_else(|| d.fields.get(i).map(|f| Rc::clone(&f.name)));
                if let Some(name) = name {
                    o.f.borrow_mut().insert(name, v);
                }
            }
        }
        obj
    }

    /// A method of the program on an object, without arguments.
    pub fn send(&mut self, on: &V, name: &str, args: Vec<V>) -> Option<V> {
        let V::Obj(obj) = on else { return None };
        let p = self.p;
        let f = p.method(&obj.ty, name)?;
        let args = args.into_iter().map(|v| (None, v)).collect();
        Some(self.invoke(f, None, Some(on.clone()), args))
    }

    // ----- expressions -----

    fn all(&mut self, body: &[X], env: &Env) -> V {
        let mut last = V::Nil;
        for x in body {
            last = self.eval(x, env);
        }
        last
    }

    pub fn eval(&mut self, x: &X, env: &Env) -> V {
        self.steps += 1;
        if self.steps > MAX_STEPS || self.depth > MAX_DEPTH {
            self.cut |= self.steps > MAX_STEPS;
            return V::Nil;
        }
        self.depth += 1;
        let v = self.eval_at(x, env);
        self.depth -= 1;
        v
    }

    fn eval_at(&mut self, x: &X, env: &Env) -> V {
        match &x.e {
            E::Str(s) => V::Str(Rc::clone(s)),
            E::Num(n) => V::Num(*n),
            E::Real => V::Nil,
            E::Bool(b) => V::Bool(*b),
            E::Null => V::Null,
            E::Cat(parts) => self.concat(parts, env),
            E::Name(parts, _) => self.name(parts, env),
            E::Dot(None, name, _) => V::Name(Rc::from(format!(".{name}").as_str())),
            E::Dot(Some(base), name, _) => {
                let on = self.eval(base, env);
                self.member(&on, name)
            }
            E::Call(f, args) => match &f.e {
                E::Dot(Some(_), ..) => self.chain(x, env),
                _ => self.call(f, args, env, x.line),
            },
            E::Index(base, args) => {
                let on = self.eval(base, env);
                let key = args.first().map(|a| self.eval(&a.v, env)).unwrap_or_default();
                match (&on, &key) {
                    (V::List(all), V::Num(i)) => usize::try_from(*i)
                        .ok()
                        .and_then(|i| all.get(i).cloned())
                        .unwrap_or_default(),
                    (V::Map(_), V::Str(s)) => on.at(s),
                    _ => V::Nil,
                }
            }
            E::Fun(f) => V::Fun(Rc::clone(f), Rc::clone(env)),
            E::Macro(name, toks) => {
                let host = self.host;
                host.mac(self, name, toks, env, x.line).unwrap_or_default()
            }
            E::List(items) | E::Tuple(items) => {
                let items = items.iter().map(|i| self.eval(i, env)).collect();
                V::list(items)
            }
            E::Map(pairs) => {
                let pairs = pairs
                    .iter()
                    .map(|(k, v)| {
                        // A bare word is a key in a Dart or PHP map only when quoted.
                        let k = self.eval(k, env);
                        (k, self.eval(v, env))
                    })
                    .collect();
                V::Map(Rc::new(pairs))
            }
            E::Make(ty, fields) => self.make(ty.as_ref(), fields, env, x.line),
            E::Bin(op, a, b) => {
                let (a, b) = (self.eval(a, env), self.eval(b, env));
                binary(op, a, b)
            }
            E::Assign(to, from) => {
                let v = self.eval(from, env);
                self.assign(to, v.clone(), env);
                v
            }
            E::As(x, _) => self.eval(x, env),
            E::Not(x) => match self.eval(x, env) {
                V::Bool(b) => V::Bool(!b),
                _ => V::Nil,
            },
            E::Block(body) => {
                let env = self.inner(env);
                self.all(body, &env)
            }
            E::Other(body) => self.all(body, env),
            E::Branch(head, arms) => {
                if let Some(head) = head {
                    self.eval(head, env);
                }
                let mut out = Vec::new();
                for arm in arms {
                    let env = self.inner(env);
                    out.push(self.all(&arm.body, &env));
                }
                self.merge(out)
            }
            E::Loop(names, over, body) => {
                let over = over.as_ref().map(|o| self.eval(o, env)).unwrap_or_default();
                self.repeat(names, &over, body, env);
                V::Nil
            }
            E::Cascade(base, calls) => {
                let on = self.eval(base, env);
                let env = self.inner(env);
                env.define(&Rc::from("\0it"), on.clone());
                for call in calls {
                    self.eval(call, &env);
                }
                on
            }
            E::It => env.get("\0it").unwrap_or_default(),
            E::Return(v) => {
                let v = v.as_ref().map(|v| self.eval(v, env)).unwrap_or_default();
                env.returns.borrow_mut().push(v);
                V::Nil
            }
            E::Let(names, ty, v) => {
                self.declare(names, ty.as_ref(), v.as_ref(), env);
                V::Nil
            }
        }
    }

    fn declare(&mut self, names: &[Rc<str>], ty: Option<&Ty>, v: Option<&X>, env: &Env) {
        let mut value = v.map(|v| self.eval(v, env)).unwrap_or_default();
        if matches!(value, V::Map(_)) && self.host.typed() {
            value = self.shaped(ty.map(|t| t.inside(&["!", "?"])), value, env, 0);
        }
        if value.is_nil() || matches!(value, V::Null) {
            if let Some(ty) = ty {
                let host = self.host;
                let given = host.of_type(self, ty, env.file);
                value = match given {
                    Some(v) => v,
                    None if v.is_none() && self.p.decl(&ty.name, env.file).is_some() => {
                        let name = Rc::from(ty.name.as_str());
                        self.construct(&name, Vec::new(), env.file)
                    }
                    None => value,
                };
            }
        }
        if let [name] = names {
            env.define(name, value);
            return;
        }
        for (i, name) in names.iter().enumerate() {
            let item = match &value {
                V::List(all) => all.get(i).cloned().unwrap_or_default(),
                _ => V::Nil,
            };
            env.define(name, item);
        }
    }

    fn repeat(&mut self, names: &[Rc<str>], over: &V, body: &[X], env: &Env) {
        let rounds: Vec<Vec<V>> = match over {
            V::List(all) if all.len() <= 200 => all
                .iter()
                .map(|v| match v {
                    V::List(parts) if names.len() > 1 => parts.to_vec(),
                    v => vec![v.clone()],
                })
                .collect(),
            V::Map(all) if all.len() <= 200 => all
                .iter()
                .map(|(k, v)| {
                    if names.len() > 1 {
                        vec![k.clone(), v.clone()]
                    } else {
                        vec![v.clone()]
                    }
                })
                .collect(),
            // Once, with nothing known about the item.
            _ => vec![Vec::new()],
        };
        for round in rounds {
            let env = self.inner(env);
            for (i, name) in names.iter().enumerate() {
                env.define(name, round.get(i).cloned().unwrap_or_default());
            }
            self.all(body, &env);
        }
    }

    fn make(&mut self, ty: Option<&Ty>, fields: &[(Rc<str>, X)], env: &Env, line: u32) -> V {
        let pairs: Vec<(V, V)> = fields
            .iter()
            .map(|(k, v)| (V::Str(Rc::clone(k)), self.eval(v, env)))
            .collect();
        self.shaped(ty, V::Map(Rc::new(pairs)), env, line)
    }

    /// Fields as a value of a type.
    fn shaped(&mut self, ty: Option<&Ty>, map: V, env: &Env, line: u32) -> V {
        let Some(ty) = ty else { return map };
        let host = self.host;
        if let Some(v) = host.make(self, ty, &map, env, line) {
            return v;
        }
        let name = if ty.is(&["Self"]) {
            env.owner.clone()
        } else {
            self.p.decl(&ty.name, env.file).map(|d| Rc::clone(&d.name))
        };
        let Some(name) = name else { return map };
        let obj = self.object(&name, env.file);
        if let (V::Obj(o), V::Map(pairs)) = (&obj, &map) {
            for (k, v) in pairs.iter() {
                if let V::Str(k) = k {
                    o.f.borrow_mut().insert(Rc::clone(k), v.clone());
                }
            }
        }
        obj
    }

    fn concat(&mut self, parts: &[X], env: &Env) -> V {
        let values: Vec<V> = parts.iter().map(|p| self.eval(p, env)).collect();
        // Lists are joined with the same sign.
        if values.iter().any(|v| matches!(v, V::List(_))) {
            return V::list(values.iter().flat_map(V::items).collect());
        }
        let mut out = String::new();
        for v in &values {
            match v.text() {
                Some(t) => out.push_str(&t),
                None if before_path(&out) => out.push('0'),
                None => return V::Nil,
            }
        }
        V::str(&out)
    }

    fn assign(&mut self, to: &X, v: V, env: &Env) {
        let host = self.host;
        match &to.e {
            E::Name(parts, _) if parts.len() == 1 => {
                if env.set(&parts[0], v.clone()) {
                    return;
                }
                if let Some(V::Obj(obj)) = &env.this {
                    let known = self
                        .p
                        .decl(&obj.ty, obj.file)
                        .is_some_and(|d| d.fields.iter().any(|f| f.name == parts[0]));
                    if known {
                        // A router that is given its address or options.
                        if let Some(old @ V::Node(_)) = self.field(&V::Obj(Rc::clone(obj)), &parts[0]) {
                            if !matches!(v, V::Node(_) | V::Rec(_)) {
                                host.assign(self, &old, "", &v);
                                return;
                            }
                        }
                        obj.f.borrow_mut().insert(Rc::clone(&parts[0]), v);
                        return;
                    }
                }
                env.define(&parts[0], v);
            }
            E::Dot(Some(base), name, _) => {
                let on = self.eval(base, env);
                if host.assign(self, &on, name, &v) {
                    return;
                }
                if let V::Obj(obj) = &on {
                    obj.f.borrow_mut().insert(Rc::clone(name), v);
                }
            }
            E::Call(..) => {
                let on = self.eval(to, env);
                host.assign(self, &on, "", &v);
            }
            E::Tuple(items) | E::List(items) => {
                for (i, item) in items.iter().enumerate() {
                    let part = match &v {
                        V::List(all) => all.get(i).cloned().unwrap_or_default(),
                        _ => V::Nil,
                    };
                    self.assign(item, part, env);
                }
            }
            _ => {}
        }
    }

    // ----- names -----

    fn name(&mut self, parts: &[Rc<str>], env: &Env) -> V {
        let p = self.p;
        let known = parts.first().is_some_and(|n| env.get(n).is_some());
        let full;
        let parts = if known {
            parts
        } else {
            full = p.expand(env.file, parts);
            &full[..]
        };
        let Some(last) = parts.last() else {
            return V::Nil;
        };
        if parts.len() == 1 {
            if let Some(v) = env.get(last) {
                return v;
            }
            if matches!(&**last, "self" | "this" | "$this") {
                return env.this.clone().unwrap_or_default();
            }
            if let Some(this) = env.this.clone() {
                if let Some(v) = self.field(&this, last) {
                    return v;
                }
            }
            if let Some(owner) = env.owner.clone() {
                if let Some(f) = p.method(&owner, last) {
                    return self.function(f, env.this.clone());
                }
                if let Some(g) = p.global(Some(&owner), last, env.file) {
                    return self.global(g);
                }
            }
            if let Some(g) = p.global(None, last, env.file) {
                return self.global(g);
            }
            if p.types.contains_key(last) {
                return V::Name(Rc::clone(last));
            }
            if let Some(f) = p.func(None, last, env.file) {
                return self.function(f, None);
            }
            return V::Name(Rc::clone(last));
        }
        let parts = owned(parts, env);
        let outer = &parts[parts.len() - 2];
        if let Some(g) = p.global(Some(outer), last, env.file) {
            return self.global(g);
        }
        if let Some(f) = p.find(&parts, env.file) {
            return self.function(f, None);
        }
        V::Name(Rc::from(parts.join(".").as_str()))
    }

    fn function(&mut self, f: &Rc<Func>, this: Option<V>) -> V {
        let env = self.scope(None, this, f.owner.clone(), f.file);
        // Something computed when it is read.
        if f.has("get") && f.params.is_empty() {
            return self.invoke(f, None, env.this.clone(), Vec::new());
        }
        V::Fun(Rc::clone(f), env)
    }

    pub fn global(&mut self, g: &Rc<Global>) -> V {
        let id = Rc::as_ptr(g);
        if let Some(v) = self.globals.get(&id) {
            return v.clone();
        }
        // Taken before it is known, in case it refers to itself.
        self.globals.insert(id, V::Nil);
        let env = self.scope(None, None, g.owner.clone(), g.file);
        let name = Rc::from("\0global");
        self.declare(
            std::slice::from_ref(&name),
            g.ty.as_ref(),
            g.value.as_ref(),
            &env,
        );
        let v = env.get(&name).unwrap_or_default();
        self.globals.insert(id, v.clone());
        v
    }

    /// A stored or computed field of an object.
    fn field(&mut self, on: &V, name: &Rc<str>) -> Option<V> {
        let V::Obj(obj) = on else { return None };
        if let Some(v) = obj.f.borrow().get(name) {
            return Some(v.clone());
        }
        let p = self.p;
        let mut decl = p.decl(&obj.ty, obj.file);
        for _ in 0..6 {
            let Some(d) = decl else { break };
            if let Some(field) = d.fields.iter().find(|f| f.name == *name) {
                let env = self.scope(None, Some(on.clone()), Some(Rc::clone(&obj.ty)), d.file);
                let host = self.host;
                let v = match &field.default {
                    Some(x) => self.eval(x, &env),
                    None => V::Nil,
                };
                let v = if v.is_nil() {
                    host.of_type(self, &field.ty, d.file).unwrap_or_default()
                } else {
                    v
                };
                obj.f.borrow_mut().insert(Rc::clone(name), v.clone());
                return Some(v);
            }
            decl = d.supers.first().and_then(|s| p.decl(&s.name, d.file));
        }
        let f = p.method(&obj.ty, name).filter(|f| f.has("get"))?;
        Some(self.invoke(f, None, Some(on.clone()), Vec::new()))
    }

    fn member(&mut self, on: &V, name: &Rc<str>) -> V {
        if let Some(v) = self.field(on, name) {
            return v;
        }
        let p = self.p;
        match on {
            V::Obj(obj) => match p.method(&obj.ty, name) {
                Some(f) => self.function(f, Some(on.clone())),
                None => V::Nil,
            },
            V::Map(_) => on.at(name),
            V::List(all) => name
                .parse::<usize>()
                .ok()
                .and_then(|i| all.get(i).cloned())
                .unwrap_or_default(),
            V::Name(base) => {
                let owner = base.rsplit('.').next().unwrap_or(base);
                // The value behind a case of an enum.
                if matches!(&**name, "rawValue" | "value") {
                    if let Some(v) = self.case_value(base) {
                        return v;
                    }
                }
                if let Some(g) = p.global(Some(owner), name, 0) {
                    return self.global(g);
                }
                if let Some(f) = p.func(Some(base), name, u32::MAX) {
                    return self.function(f, None);
                }
                V::Name(Rc::from(format!("{base}.{name}").as_str()))
            }
            // A router's own router: `app.routes`, `builder.router`.
            V::Node(n) if self.host.part(self.fw(*n), name) => on.clone(),
            V::Rec(r) => r.get(name),
            // The same text in another form.
            V::Str(_) if matches!(&**name, "pathComponents" | "description" | "rawValue" | "value") => on.clone(),
            _ => V::Nil,
        }
    }

    fn case_value(&mut self, path: &str) -> Option<V> {
        let (owner, case) = path.rsplit_once('.')?;
        let owner = owner.rsplit('.').next().unwrap_or(owner);
        let d = self.p.decl(owner, 0)?;
        let v = d.variants.iter().find(|v| &*v.name == case)?;
        match &v.value {
            Some(x) => {
                let env = self.scope(None, None, None, d.file);
                Some(self.eval(x, &env))
            }
            None => Some(V::str(case)),
        }
    }

    // ----- calls -----

    /// Calls on calls. Routers are often built in one expression with hundreds of
    /// them, so they are taken one after the other instead of one in the other.
    fn chain(&mut self, x: &X, env: &Env) -> V {
        let host = self.host;
        let mut spine: Vec<&X> = Vec::new();
        let mut first = x;
        while let E::Call(f, _) = &first.e {
            let E::Dot(Some(base), ..) = &f.e else { break };
            spine.push(first);
            first = base;
        }
        let mut on = self.eval(first, env);
        for x in spine.into_iter().rev() {
            let E::Call(f, args) = &x.e else { continue };
            let E::Dot(Some(base), name, gens) = &f.e else {
                continue;
            };
            let c = self.arguments(args, gens, env, f.line);
            on = match host.method(self, &on, name, &c) {
                Some(v) => v,
                None => self.method(base, &on, name, c),
            };
        }
        on
    }

    fn call(&mut self, f: &X, args: &[Arg], env: &Env, line: u32) -> V {
        let host = self.host;
        let p = self.p;
        let gens: &[Ty] = match &f.e {
            E::Name(_, g) | E::Dot(_, _, g) => g,
            _ => &[],
        };
        let c = self.arguments(args, gens, env, line);
        let (parts, name): (Vec<Rc<str>>, String) = match &f.e {
            E::Name(parts, _) => {
                let parts = match env.get(&parts[0]) {
                    Some(_) => parts.clone(),
                    None => p.expand(env.file, parts),
                };
                let name = parts.join(".");
                (parts, name)
            }
            E::Dot(None, name, _) => (Vec::new(), format!(".{name}")),
            _ => {
                let callee = self.eval(f, env);
                if let Some(v) = host.applied(self, &callee, &c) {
                    return v;
                }
                return self.apply_named(&callee, c.args);
            }
        };
        if parts.len() == 1 {
            match env.get(&parts[0]) {
                Some(v @ V::Fun(..)) => return self.apply_named(&v, c.args),
                Some(v @ (V::Node(_) | V::Rec(_))) => {
                    if let Some(v) = host.applied(self, &v, &c) {
                        return v;
                    }
                }
                _ => {}
            }
        }
        if let Some(v) = host.call(self, &name, &c) {
            return v;
        }
        let Some(last) = parts.last() else {
            return V::Nil;
        };
        if parts.len() > 1 {
            let parts = owned(&parts, env);
            if let Some(f) = p.find(&parts, env.file) {
                let this = match &f.owner {
                    Some(owner) if f.has("self") => Some(self.instance(owner, env.file)),
                    _ => None,
                };
                return self.invoke(f, None, this, c.args);
            }
            if let Some(d) = p.decl(last, env.file) {
                let (name, file) = (Rc::clone(&d.name), d.file);
                return self.construct(&name, c.args, file);
            }
            // What a type gets without code of its own: `Shop::default()`.
            if matches!(&**last, "default" | "new") {
                let owner = &parts[parts.len() - 2];
                let own = p.decl(owner, env.file).filter(|d| d.kind != Kind::Open);
                if let Some(d) = own {
                    let (name, file) = (Rc::clone(&d.name), d.file);
                    return self.construct(&name, c.args, file);
                }
            }
            return self.passed(last, &c);
        }
        if let Some(owner) = &env.owner {
            if let Some(f) = p.method(owner, last) {
                return self.invoke(f, None, env.this.clone(), c.args);
            }
        }
        if let Some(d) = p.decl(last, env.file).filter(|d| d.kind != Kind::Open) {
            let (name, file) = (Rc::clone(&d.name), d.file);
            return self.construct(&name, c.args, file);
        }
        if let Some(f) = p.func(None, last, env.file) {
            return self.invoke(f, None, None, c.args);
        }
        // A variable that holds a function of a type nobody read.
        self.passed(last, &c)
    }

    fn arguments<'a>(&mut self, xs: &'a [Arg], gens: &'a [Ty], env: &Env, line: u32) -> Call<'a> {
        let args = xs
            .iter()
            .map(|a| (a.label.clone(), self.eval(&a.v, env)))
            .collect();
        Call {
            args,
            xs,
            gens,
            env: Rc::clone(env),
            line,
        }
    }

    fn method(&mut self, base: &X, on: &V, name: &Rc<str>, c: Call<'_>) -> V {
        let p = self.p;
        match on {
            V::Obj(obj) => {
                if let Some(f) = p.method(&obj.ty, name) {
                    return self.invoke(f, None, Some(on.clone()), c.args);
                }
                if let Some(v) = self.field(on, name) {
                    return self.apply_named(&v, c.args);
                }
            }
            V::Name(owner) => {
                if let Some(f) = p.func(Some(owner), name, c.file()) {
                    return self.invoke(f, None, None, c.args);
                }
            }
            V::List(items) => {
                if let Some(v) = self.list_method(base, items, name, &c) {
                    return v;
                }
            }
            V::Node(_) | V::Rec(_) => {
                // A method the program adds to the framework's type.
                let own = p.named(name).find(|f| f.owner.is_some() && f.has("self"));
                if let Some(f) = own {
                    if self.hot.contains(&Rc::as_ptr(f)) {
                        return self.invoke(f, None, Some(on.clone()), c.args);
                    }
                }
                return on.clone();
            }
            V::Fun(..) if matches!(&**name, "call" | "callAsFunction") => {
                return self.apply_named(on, c.args);
            }
            _ => {}
        }
        // What only changes how a value is held gives the value itself.
        const SAME: &[&str] = &[
            "to_string", "to_owned", "into", "as_str", "as_ref", "clone", "unwrap", "expect",
            "c_str", "data", "str", "toString", "to_vec", "iter", "into_iter", "iter_mut",
            "collect", "boxed", "borrow", "as_mut", "string", "get", "value", "unwrap_or_default",
            "toList", "values", "try_into", "ok", "map_err", "context", "bind", "enumerated",
        ];
        if SAME.contains(&&**name) {
            return on.clone();
        }
        // The value to go on with when there is none.
        if matches!(
            &**name,
            "unwrap_or" | "unwrap_or_else" | "value_or" | "getOrElse" | "or_else"
        ) {
            if !matches!(on, V::Nil | V::Null | V::Name(_)) {
                return on.clone();
            }
            return match c.arg(0) {
                f @ V::Fun(..) => self.apply(&f, Vec::new()),
                v => v,
            };
        }
        if let Some(v) = text_method(on, name, &c) {
            return v;
        }
        match self.passed("", &c) {
            v @ (V::Node(_) | V::Rec(_)) if matches!(on, V::Nil | V::Name(_)) => v,
            _ => V::Nil,
        }
    }

    /// What a call to something that is not in the program gives.
    fn passed(&mut self, name: &str, c: &Call<'_>) -> V {
        // A closure that builds routers is run, whoever would run it.
        for (_, v) in &c.args {
            let V::Fun(f, _) = v else { continue };
            if f.name.is_empty() && mentions(&f.src, &self.words, 0) {
                let made = self.apply(v, Vec::new());
                if matches!(made, V::Node(_) | V::Rec(_)) {
                    return made;
                }
            }
        }
        passed(name, c)
    }

    fn list_method(
        &mut self,
        base: &X,
        items: &Rc<Vec<V>>,
        name: &str,
        c: &Call<'_>,
    ) -> Option<V> {
        match name {
            "push" | "append" | "push_back" | "add" | "emplace_back" | "extend" | "addAll" => {
                let mut all = items.to_vec();
                for v in c.args.iter().map(|(_, v)| v) {
                    if matches!(name, "extend" | "addAll") {
                        all.extend(v.items());
                    } else {
                        all.push(v.clone());
                    }
                }
                self.assign(base, V::list(all), &c.env);
                Some(V::Nil)
            }
            "back" | "last" if c.args.is_empty() => items.last().cloned(),
            "front" | "first" if c.args.is_empty() => items.first().cloned(),
            "map" | "for_each" | "forEach" | "flat_map" | "flatMap" | "compactMap"
            | "filter_map" => {
                let f = c.last();
                let mut out = Vec::new();
                for item in items.iter().take(200) {
                    out.push(self.apply(&f, vec![item.clone()]));
                }
                Some(V::list(out))
            }
            "fold" | "reduce" => {
                let f = c.last();
                let mut acc = c.arg(0);
                for item in items.iter().take(200) {
                    acc = self.apply(&f, vec![acc, item.clone()]);
                }
                Some(acc)
            }
            _ => None,
        }
    }

    /// Make a record of a framework.
    pub fn rec(&self, tag: &'static str, c: &Call<'_>, fields: Vec<(&'static str, V)>) -> V {
        V::Rec(Rc::new(Rec {
            tag,
            f: RefCell::new(fields.into_iter().collect()),
            file: c.file(),
            line: c.line,
        }))
    }
}

/// Marks a host that is handed on like a guard.
const HOST: char = '@';

/// A guard that lets one host through.
pub(crate) fn host_guard(v: &V) -> Option<Guard> {
    let name = v.text()?;
    Some(Guard {
        name: Rc::from(format!("{HOST}{name}").as_str()),
        v: V::Nil,
    })
}

/// Take the host out of what stands around a route; the innermost counts.
pub(crate) fn host_of(guards: &mut Vec<Guard>) -> Option<String> {
    let last = guards.iter().rfind(|g| g.name.starts_with(HOST));
    let last = last.map(|g| g.name[1..].to_owned());
    guards.retain(|g| !g.name.starts_with(HOST));
    last
}

/// A guard as a value, to keep it in a record.
pub(crate) fn packed(g: &Guard) -> V {
    let mut f = std::collections::BTreeMap::new();
    f.insert("name", V::Str(Rc::clone(&g.name)));
    f.insert("v", g.v.clone());
    V::Rec(Rc::new(Rec {
        tag: "guard",
        f: RefCell::new(f),
        file: 0,
        line: 0,
    }))
}

pub(crate) fn unpacked(v: &V) -> Guard {
    let V::Rec(r) = v else {
        return Guard {
            name: Rc::from(""),
            v: v.clone(),
        };
    };
    Guard {
        name: match r.get("name") {
            V::Str(s) => s,
            _ => Rc::from(""),
        },
        v: r.get("v"),
    }
}

/// The guards kept in a field of a record.
pub(crate) fn kept(r: &Rec, field: &str) -> Vec<Guard> {
    r.get(field).items().iter().map(unpacked).collect()
}

/// `Self`, `self` and `static` stand for the type around them.
fn owned(parts: &[Rc<str>], env: &Env) -> Vec<Rc<str>> {
    let mut parts = parts.to_vec();
    if let (true, Some(owner)) = (
        matches!(&*parts[0], "Self" | "self" | "static"),
        env.owner.as_ref(),
    ) {
        parts[0] = Rc::clone(owner);
    }
    parts
}

/// A wrapper from elsewhere, such as `Arc::new(router)` or `std::move(router)`,
/// gives what it was handed when that is a router.
fn passed(name: &str, c: &Call<'_>) -> V {
    let routers: Vec<&V> = c
        .args
        .iter()
        .map(|(_, v)| v)
        .filter(|v| matches!(v, V::Node(_) | V::Rec(_)))
        .collect();
    match routers[..] {
        [one] => one.clone(),
        // A name for the same value held in another way. Anything else may
        // look the text up, as `env::var("X")` does.
        _ => match &c.args[..] {
            [(_, v @ (V::Str(_) | V::Obj(_) | V::List(_) | V::Fun(..)))] if HOLDERS.contains(&name) => {
                v.clone()
            }
            _ => V::Nil,
        },
    }
}

const HOLDERS: &[&str] = &[
    "new", "from", "Some", "Ok", "String", "string", "string_view", "move", "forward", "into",
    "make_shared", "make_unique", "ref", "cref", "shared_ptr", "unique_ptr", "function", "pin",
    "Substring", "StaticString", "AnyView", "unsafe", "borrowed", "Borrowed", "Owned", "u", "b",
];

fn text_method(on: &V, name: &str, c: &Call<'_>) -> Option<V> {
    let s = on.as_str()?;
    let arg = c.arg(0);
    Some(match name {
        "to_lowercase" | "toLowerCase" | "lowercased" => V::str(&s.to_lowercase()),
        "to_uppercase" | "toUpperCase" | "uppercased" => V::str(&s.to_uppercase()),
        "trim" => V::str(s.trim()),
        "append" | "concat" | "appending" | "add" => V::str(&format!("{s}{}", arg.text()?)),
        "trim_end_matches" => V::str(s.trim_end_matches(arg.as_str()?)),
        "trim_start_matches" => V::str(s.trim_start_matches(arg.as_str()?)),
        "replace" => V::str(&s.replace(arg.as_str()?, c.arg(1).as_str()?)),
        _ => return None,
    })
}

/// Whether the host or the port of an address comes next. Which one it is
/// says nothing about the path.
fn before_path(text: &str) -> bool {
    text.ends_with("://") || text.contains("://") && text.ends_with(':')
}

fn binary(op: &str, a: V, b: V) -> V {
    match op {
        "??" | "orelse" | "||" | "or" | "catch" => {
            if matches!(a, V::Nil | V::Null) {
                b
            } else {
                a
            }
        }
        // Flags such as `Method.get | Method.post`.
        "|" => {
            let mut all = a.items();
            all.extend(b.items());
            V::list(all)
        }
        "+" if matches!(a, V::List(_)) || matches!(b, V::List(_)) => {
            let mut all = a.items();
            all.extend(b.items());
            V::list(all)
        }
        "+" => match (a.text(), b.text()) {
            (Some(a), Some(b)) => V::str(&format!("{a}{b}")),
            (Some(a), None) if before_path(&a) => V::str(&format!("{a}0")),
            _ => V::Nil,
        },
        _ => V::Nil,
    }
}

fn mentions(toks: &[Tok], words: &HashSet<&str>, depth: u32) -> bool {
    depth < 200
        && toks.iter().any(|t| {
            t.id().is_some_and(|id| words.contains(id)) || mentions(t.kids(), words, depth + 1)
        })
}

/// Which functions a body names, for each of them who names it.
fn named_in(
    p: &Program,
    toks: &[Tok],
    f: &Rc<Func>,
    names: &HashSet<&str>,
    out: &mut HashMap<*const Func, HashSet<*const Func>>,
) {
    let own = Rc::as_ptr(f);
    for (i, t) in toks.iter().enumerate() {
        // A parameter of the same name is not the function.
        let own_name = f.params.iter().any(|p| p.names.contains(&t.s));
        if !own_name && t.id().is_some_and(|id| names.contains(id)) {
            let behind = i > 0 && (toks[i - 1].is("::") || toks[i - 1].is("."));
            let by = (behind && i > 1).then(|| toks[i - 2].id()).flatten();
            let parts = match by {
                Some(q) => vec![Rc::from(q), Rc::clone(&t.s)],
                None => vec![Rc::clone(&t.s)],
            };
            let exact = if behind && by.is_none() {
                None
            } else {
                p.find(&p.expand(f.file, &parts), f.file)
            };
            let all: Vec<&Rc<Func>> = match exact {
                Some(g) => vec![g],
                None => p.named(&t.s).collect(),
            };
            for g in all.into_iter().map(Rc::as_ptr).filter(|g| *g != own) {
                out.entry(g).or_default().insert(own);
            }
        }
        named_in(p, t.kids(), f, names, out);
    }
}
