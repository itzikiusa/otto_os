//! Routers, what they hold and where they are mounted, and the operations that
//! follow from them.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use serde_json::{json, Value};

use super::common::path_names;
use super::eval::{Adding, Args, CallIn, Code, Frame, Host, Obj, Target, Val, Vm};
use super::handler::{add_reply, untold, with_body, Reading, Throw, JSON, TEXT};
use super::ir::*;
use super::program::Program;
use super::schema::Schemas;
use super::status::{status_of, status_of_exception};
use crate::langs::Found;
use crate::model::{object_schema, Auth, Op, Place, Reply, Scheme};
use crate::text::{literal_colons, optional_paths, to_openapi_path};
use crate::NeedsLook;

/// What a route or a guard says about logging in.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Login {
    Open,
    /// Needed; the schemes are empty when the code does not say how.
    Need(Vec<Scheme>),
    /// One of the login methods set up under these names.
    Named {
        names: Vec<String>,
        optional: bool,
    },
}

/// Something that runs before the routes of a router.
#[derive(Clone, Default)]
pub(crate) struct Guard {
    pub login: Option<Login>,
    /// Path pattern it is limited to, below its router.
    pub on: Option<String>,
    /// What it reads and may answer itself.
    pub reading: Option<Rc<Reading>>,
}

impl Guard {
    pub fn login(login: Login) -> Self {
        Self {
            login: Some(login),
            ..Self::default()
        }
    }

    /// A filter that was read: it asks for a login when it turns requests away.
    pub fn read(reading: Reading, on: Option<String>) -> Self {
        let (rejects, keys) = reading.login();
        Self {
            login: rejects.then_some(Login::Need(keys)),
            on,
            reading: Some(Rc::new(reading)),
        }
    }

    /// Whether it does anything a route should know of.
    pub fn matters(&self) -> bool {
        self.login.is_some()
            || self
                .reading
                .as_ref()
                .is_some_and(|r| !r.params.is_empty() || !r.replies.is_empty())
    }
}

#[derive(Default)]
pub(crate) struct Route {
    pub op: Op,
    pub reading: Reading,
    pub login: Option<Login>,
    /// The class whose own error handlers apply.
    pub class: String,
    /// Why the path is not known.
    pub unclear: Option<String>,
    pub guards: Vec<Guard>,
}

struct Mount {
    parent: usize,
    /// `None` when the prefix is worked out at run time.
    prefix: Option<String>,
    guards: Vec<Guard>,
}

/// How a node came to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Origin {
    /// Made by the program.
    Made,
    /// Handed to a function nobody calls.
    Orphan,
    /// Injected by the framework.
    Injected,
}

/// Routers inside each other that are followed from a route to the server.
const MAX_MOUNTS: usize = 200;
/// Places one router can be mounted at, over all the routers around it.
const MAX_WAYS: usize = 200;
const MANY_WAYS: &str = "The routers around this route are nested too deep or mounted at too many places; not all paths are listed.";

pub(crate) struct Node {
    pub framework: &'static str,
    pub origin: Origin,
    /// A path all its routes start with, wherever it is mounted.
    pub prefix: String,
    /// The path the settings put before all routes does not hold for these.
    pub bare: bool,
    /// The method all its routes have, for frameworks that nest methods.
    pub method: Option<String>,
    mounts: Vec<Mount>,
    routes: Vec<Route>,
    guards: Vec<Guard>,
}

/// One line of a central list of access rules; the first that fits decides.
#[derive(Debug, Clone)]
pub(crate) struct Rule {
    /// Rules with the same number belong to one list.
    pub list: usize,
    /// Empty for every method.
    pub methods: Vec<String>,
    /// Ant patterns; empty for every path.
    pub paths: Vec<String>,
    /// The part of the application the list is for; empty for all of it.
    pub within: Vec<String>,
    pub login: Login,
}

/// Replies made for exceptions of one type.
struct Catcher {
    /// The class it is limited to, or empty.
    class: String,
    ty: String,
    replies: Vec<Reply>,
}

/// Knows the calls of one framework.
pub(crate) trait Dialect {
    /// Packages whose import shows the framework is used in a file. An empty
    /// name stands for one that is used without any import.
    fn packages(&self) -> &[&str];
    /// Calls that add routes or mount routers.
    fn triggers(&self) -> &[&str];
    fn call(&self, w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val>;
    fn member(&self, _w: &mut Web<'_>, _vm: &Vm<'_>, _recv: &Val, _name: &str) -> Option<Val> {
        None
    }
    fn index(&self, _w: &mut Web<'_>, _vm: &Vm<'_>, _recv: &Val, _at: &[Val]) -> Option<Val> {
        None
    }
    fn infix(
        &self,
        _w: &mut Web<'_>,
        _vm: &Vm<'_>,
        _frame: &Frame,
        _ends: (&Val, &str, &Val),
        _line: u32,
    ) -> Option<Val> {
        None
    }
    fn set(
        &self,
        _w: &mut Web<'_>,
        _vm: &Vm<'_>,
        _frame: &Frame,
        _to: &Target,
        _val: &Val,
        _line: u32,
    ) -> bool {
        false
    }
    fn create(
        &self,
        _w: &mut Web<'_>,
        _vm: &Vm<'_>,
        _frame: &Frame,
        _ty: &Type,
        _args: &Args,
        _line: u32,
    ) -> Option<Val> {
        None
    }
    fn given(&self, _w: &mut Web<'_>, _ty: &Type, _injected: bool) -> Option<Val> {
        None
    }
    /// A class the framework itself makes an object of; its constructor and
    /// setup method run without being called.
    fn starts(&self, _w: &mut Web<'_>, _vm: &Vm<'_>, _class: &Rc<Class>) -> bool {
        false
    }
    /// The constructor of a library class got these arguments from a class of the
    /// program that extends it.
    fn based(&self, _w: &mut Web<'_>, _vm: &Vm<'_>, _frame: &Frame, _parent: &Type, _args: &Args) {}
}

pub(crate) struct Web<'p> {
    pub schemas: Schemas<'p>,
    pub nodes: Vec<Node>,
    pub rules: Vec<Rule>,
    /// Login schemes set up for the whole program.
    pub schemes: Vec<Scheme>,
    /// Login methods with a name.
    pub providers: HashMap<String, Vec<Scheme>>,
    pub found: Found,
    /// The path the settings put before all routes of a framework, as seen from
    /// a source file.
    pub base: fn(&Program, &str, &str) -> Option<String>,
    pub reads: Vec<Reading>,
    /// Routers that calls without a receiver belong to, the innermost last.
    pub scope: Vec<usize>,
    /// Request values handed out, by number; without a place it is a form field.
    pub values: Vec<(Option<Place>, String)>,
    dialects: Rc<[Rc<dyn Dialect>]>,
    catchers: Vec<Catcher>,
    known_throws: HashMap<*const Func, Rc<Vec<Throw>>>,
    /// Things a dialect keeps by number, such as half-built routes.
    pub kept: Vec<Kept>,
    /// What was stated about a route before its handler is known, by such number.
    pub told: HashMap<usize, Reading>,
    /// Classes whose annotated methods were added to a router.
    pub done: HashSet<String>,
}

/// State of a chain of calls that ends in a route.
#[derive(Default, Clone)]
pub(crate) struct Kept {
    pub node: usize,
    pub paths: Vec<String>,
    pub methods: Vec<String>,
    pub login: Option<Login>,
    pub text: Option<String>,
    pub vals: Vec<Val>,
    pub flag: bool,
    pub line: u32,
}

impl<'p> Web<'p> {
    pub fn new(prog: &'p Program, dialects: Vec<Rc<dyn Dialect>>) -> Self {
        Self {
            schemas: Schemas::new(prog),
            nodes: Vec::new(),
            rules: Vec::new(),
            schemes: Vec::new(),
            providers: HashMap::new(),
            found: Found::default(),
            base: |_, _, _| None,
            reads: Vec::new(),
            scope: Vec::new(),
            values: Vec::new(),
            dialects: dialects.into(),
            catchers: Vec::new(),
            known_throws: HashMap::new(),
            kept: Vec::new(),
            told: HashMap::new(),
            done: HashSet::new(),
        }
    }

    // ---- building ----

    /// The path in front of all routes of a router is worked out at run time:
    /// where they are is then not known.
    pub fn unknown_front(&mut self, id: usize, file: &str, line: u32, what: &str) {
        let reason = "The path before all routes is worked out at run time.";
        self.need(file, line, what, reason);
        self.nodes[id].origin = Origin::Orphan;
    }

    /// The same for a whole application: that part belongs to the address of the
    /// server, so the routes are listed without it.
    pub fn open_front(&mut self, file: &str, line: u32, what: &str) {
        let reason = "All paths start with a part that is worked out at run time; it is left out.";
        let mut all = self.found.needs_look.iter();
        if !all.any(|n| n.text == what && n.reason == reason) {
            self.need(file, line, what, reason);
        }
    }

    pub fn node(&mut self, framework: &'static str, origin: Origin) -> usize {
        self.nodes.push(Node {
            framework,
            origin,
            prefix: String::new(),
            bare: false,
            method: None,
            mounts: Vec::new(),
            routes: Vec::new(),
            guards: Vec::new(),
        });
        self.nodes.len() - 1
    }

    pub fn keep(&mut self, kept: Kept) -> usize {
        self.kept.push(kept);
        self.kept.len() - 1
    }

    pub fn mount(
        &mut self,
        child: usize,
        parent: usize,
        prefix: Option<String>,
        guards: Vec<Guard>,
    ) {
        if child != parent {
            self.nodes[child].mounts.push(Mount {
                parent,
                prefix,
                guards,
            });
        }
    }

    /// A new router below another one.
    pub fn below(&mut self, parent: usize, prefix: Option<String>) -> usize {
        let framework = self.nodes[parent].framework;
        let child = self.node(framework, Origin::Made);
        self.mount(child, parent, prefix, Vec::new());
        child
    }

    /// What runs before the routes of a router itself.
    pub fn guards_of(&self, node: usize) -> Vec<Guard> {
        self.nodes[node].guards.clone()
    }

    /// Names of the parameters in the prefixes a router is below.
    pub fn names_around(&self, node: usize) -> Vec<String> {
        let mut out = Vec::new();
        let mut at = node;
        for _ in 0..24 {
            out.extend(path_names(&self.nodes[at].prefix));
            let Some(mount) = self.nodes[at].mounts.first() else {
                break;
            };
            out.extend(path_names(mount.prefix.as_deref().unwrap_or("")));
            at = mount.parent;
        }
        out
    }

    /// Whether a router or one around it needs a login.
    pub fn login_around(&self, node: usize) -> bool {
        let needs = |g: &Guard| match &g.login {
            Some(Login::Need(_)) => true,
            Some(Login::Named { optional, .. }) => !optional,
            _ => false,
        };
        let mut at = node;
        for _ in 0..24 {
            if self.nodes[at].guards.iter().any(needs) {
                return true;
            }
            match self.nodes[at].mounts.first() {
                Some(mount) => at = mount.parent,
                None => return false,
            }
        }
        false
    }

    pub fn guard(&mut self, node: usize, guard: Guard) {
        self.nodes[node].guards.push(guard);
    }

    pub fn route(&mut self, node: usize, route: Route) {
        self.nodes[node].routes.push(route);
    }

    /// The login of the last route of a router, for chains such as
    /// `.requireAuthorization()`.
    pub fn last_route(&mut self, node: usize) -> Option<&mut Route> {
        self.nodes[node].routes.last_mut()
    }

    /// Whether a router other than this one has a route from there.
    pub fn knows_beside(&self, node: usize, file: &str, line: u32) -> bool {
        let route = |r: &Route| r.op.file == file && r.op.line == line;
        let mut others = self.nodes.iter().enumerate().filter(|(i, _)| *i != node);
        others.any(|(_, n)| n.routes.iter().any(route))
    }

    /// Whether a route or a remark already stands for this line.
    pub fn knows(&self, file: &str, line: u32) -> bool {
        let route = |r: &Route| r.op.file == file && r.op.line == line;
        self.nodes.iter().any(|n| n.routes.iter().any(route))
            || self
                .found
                .needs_look
                .iter()
                .any(|n| n.file == file && n.line == line)
    }

    pub fn route_count(&self, node: usize) -> usize {
        self.nodes[node].routes.len()
    }

    pub fn routes_from(&mut self, node: usize, from: usize) -> &mut [Route] {
        let at = from.min(self.nodes[node].routes.len());
        &mut self.nodes[node].routes[at..]
    }

    /// The parts of an operation every reader fills in the same way.
    pub fn op(&self, node: usize, method: &str, path: &str, frame: &Frame, line: u32) -> Op {
        Op {
            method: method.to_uppercase(),
            path: path.to_owned(),
            file: frame.file().to_string(),
            line,
            framework: self.nodes[node].framework.to_owned(),
            ..Op::default()
        }
    }

    pub fn need(&mut self, file: &str, line: u32, text: &str, reason: &str) {
        let known = self
            .found
            .needs_look
            .iter()
            .any(|n| n.file == file && n.line == line && n.text == text);
        if !known {
            self.found.needs_look.push(NeedsLook {
                file: file.to_owned(),
                line,
                text: text.to_owned(),
                reason: reason.to_owned(),
            });
        }
    }

    pub fn note(&mut self, text: &str) {
        if !self.found.notes.iter().any(|n| n == text) {
            self.found.notes.push(text.to_owned());
        }
    }

    pub fn catcher(&mut self, ty: &str, replies: Vec<Reply>) {
        self.catcher_in("", ty, replies);
    }

    /// A handler of errors that only sees those of one class.
    pub fn catcher_in(&mut self, class: &str, ty: &str, replies: Vec<Reply>) {
        if !self.catchers.iter().any(|c| c.ty == ty && c.class == class) {
            self.catchers.push(Catcher {
                class: class.to_owned(),
                ty: ty.to_owned(),
                replies,
            });
        }
    }

    /// What the error handlers of one class answer.
    pub fn local_replies(&self, class: &str) -> Vec<Reply> {
        let own = self.catchers.iter().filter(|c| c.class == class);
        own.flat_map(|c| c.replies.iter().cloned()).collect()
    }

    // ---- reading handlers ----

    pub fn now(&mut self) -> Option<&mut Reading> {
        self.reads.last_mut()
    }

    /// Run a handler and collect what it does. `on` is the receiver of a lambda.
    pub fn handle(
        &mut self,
        vm: &Vm<'_>,
        handler: &Val,
        on: Option<Val>,
        args: Args,
    ) -> (Reading, Val) {
        let before = vm.shallow.replace(true);
        self.reads.push(Reading::new());
        let val = match on {
            Some(on) => vm.invoke_on(self, handler, on, args),
            None => vm.invoke(self, handler, args),
        };
        vm.shallow.set(before);
        (self.reads.pop().unwrap_or_default(), val)
    }

    /// The handler of a route of an annotated method, with its parameters given.
    pub fn handle_method(
        &mut self,
        vm: &Vm<'_>,
        func: &Rc<Func>,
        on: Val,
        args: Args,
    ) -> (Reading, Val) {
        let before = vm.shallow.replace(true);
        self.reads.push(Reading::new());
        let ty = vm.type_of(&on).unwrap_or_default();
        let declared = vm.result_type(func, &ty);
        let val = vm.execute(self, func, vec![on], args, &[], declared);
        vm.shallow.set(before);
        (self.reads.pop().unwrap_or_default(), val)
    }

    /// Note a header the handler reads; one that carries a credential may be how
    /// it checks a login.
    pub fn header_read(&mut self, name: &str, schema: Value, required: bool) {
        let Some(now) = self.reads.last_mut() else {
            return;
        };
        if is_credential(name) {
            let key = Scheme::Header(name.to_owned());
            if !now.keys.contains(&key) {
                now.keys.push(key);
            }
        }
        if !matches!(
            name.to_ascii_lowercase().as_str(),
            "authorization" | "accept" | "content-type"
        ) {
            now.param(Place::Header, name, schema, required);
        }
    }

    pub fn cookie_read(&mut self, name: &str, schema: Value, required: bool) {
        let Some(now) = self.reads.last_mut() else {
            return;
        };
        let lower = name.to_ascii_lowercase();
        if is_credential(name) || ["session", "sid", "jwt"].iter().any(|w| lower.contains(w)) {
            let key = Scheme::Cookie(name.to_owned());
            if !now.keys.contains(&key) {
                now.keys.push(key);
            }
        }
        now.param(Place::Cookie, name, schema, required);
    }

    /// The error an exception value stands for.
    pub fn throw_of(&mut self, vm: &Vm<'_>, val: &Val) -> Vec<Throw> {
        let mut out = Vec::new();
        for v in val.each() {
            match &v {
                Val::Obj(o) => out.push(Throw {
                    ty: o.ty.clone(),
                    status: self.object_status(vm, o),
                }),
                Val::Typed(t) => out.push(Throw {
                    ty: t.clone(),
                    status: self.class_status(vm, t),
                }),
                Val::Sym(s) if s.is_call => {
                    // `WebApplicationException` answers with 500 unless told otherwise.
                    let plain = match s.name.as_str() {
                        "WebApplicationException" | "HttpResponseException" => Some(500),
                        name => status_of_exception(name),
                    };
                    let status = s
                        .args
                        .iter()
                        .filter(|(_, v)| !matches!(v, Val::Str(_)))
                        .find_map(|(_, v)| status_of(v))
                        .or(plain)
                        .or_else(|| s.recv.is_some().then(|| status_of(&v)).flatten());
                    out.push(Throw {
                        ty: Type::plain(&s.name),
                        status,
                    });
                }
                _ => {}
            }
        }
        out
    }

    fn object_status(&mut self, vm: &Vm<'_>, obj: &Rc<Obj>) -> Option<i64> {
        self.class_status(vm, &obj.ty).or_else(|| {
            let fields = obj.fields.borrow();
            let named = |k: &str| k.to_lowercase().contains("status") || k == "code";
            let mut told: Vec<_> = fields.iter().filter(|(k, _)| named(k)).collect();
            // A `code` can also be a number of the program's own.
            told.sort_by_key(|(k, _)| (k.as_str() == "code", *k));
            told.into_iter().find_map(|(_, v)| status_of(v))
        })
    }

    /// The status a class of the program gives its exceptions: by annotation or
    /// by what it hands to its parent.
    fn class_status(&mut self, vm: &Vm<'_>, ty: &Type) -> Option<i64> {
        let lineage = vm.prog.lineage(ty);
        if lineage.is_empty() {
            return status_of_exception(ty.simple());
        }
        for (class, _) in lineage {
            let scope = vm.prog.scope_of(&class)?;
            if let Some(a) = anno(&class.annos, "ResponseStatus") {
                let e = a.first_of(&["value", "code"]).or_else(|| a.value());
                if let Some(e) = e {
                    return status_of(&vm.constant(e, &scope));
                }
            }
            for parent in &class.parents {
                if vm.prog.parent_class(&class, parent, &scope).is_some() {
                    continue;
                }
                let given = class
                    .super_args
                    .iter()
                    .map(|a| vm.constant(&a.value, &scope))
                    .filter(|v| !matches!(v, Val::Str(_)))
                    .find_map(|v| status_of(&v));
                if let Some(s) = given.or_else(|| status_of_exception(parent.simple())) {
                    return Some(s);
                }
            }
        }
        None
    }

    // ---- result ----

    /// Everything found, as operations.
    pub fn finish(mut self) -> Found {
        self.join_injected();
        let mut ops = Vec::new();
        for id in 0..self.nodes.len() {
            let routes = std::mem::take(&mut self.nodes[id].routes);
            if routes.is_empty() {
                continue;
            }
            let mut cut = false;
            let ways = self.ways(id, &mut Vec::new(), &mut cut);
            if let Some(first) = routes.first().filter(|_| cut) {
                let (file, line) = (first.op.file.clone(), first.op.line);
                let text = format!("{} {}", first.op.method, first.op.path);
                self.need(&file, line, &text, MANY_WAYS);
            }
            for route in routes {
                self.emit(route, &ways, &mut ops);
            }
        }
        // Code that ran twice registered the same line twice.
        let mut seen: HashSet<(String, String, String, u32)> = HashSet::new();
        ops.retain(|o| seen.insert((o.method.clone(), o.path.clone(), o.file.clone(), o.line)));
        let mut found = self.found;
        found.components = self.schemas.into_components(&mut ops);
        found.ops = ops;
        found
    }

    /// A router handed over by injection is the one the program made, when there
    /// is just one.
    fn join_injected(&mut self) {
        for id in 0..self.nodes.len() {
            if self.nodes[id].origin != Origin::Injected || !self.nodes[id].mounts.is_empty() {
                continue;
            }
            let framework = self.nodes[id].framework;
            let made: Vec<usize> = (0..self.nodes.len())
                .filter(|i| {
                    let n = &self.nodes[*i];
                    n.framework == framework && n.origin == Origin::Made && n.mounts.is_empty()
                })
                .collect();
            if let [only] = made.as_slice() {
                self.mount(id, *only, Some(String::new()), Vec::new());
            }
        }
    }

    /// Every way a router is reached: the prefix, and the guards on the way with
    /// the prefix they start at. The prefix is `None` when it is not known.
    fn ways(&self, id: usize, seen: &mut Vec<usize>, cut: &mut bool) -> Vec<Way> {
        let node = &self.nodes[id];
        if seen.contains(&id) {
            return Vec::new();
        }
        if seen.len() >= MAX_MOUNTS {
            *cut = true;
            return Vec::new();
        }
        seen.push(id);
        let mut out = Vec::new();
        if node.mounts.is_empty() {
            out.push(Way {
                prefix: (node.origin != Origin::Orphan).then(String::new),
                context: node.prefix.clone(),
                bare: node.bare,
                guards: Vec::new(),
            });
        }
        for mount in &node.mounts {
            for mut way in self.ways(mount.parent, seen, cut) {
                if out.len() >= MAX_WAYS {
                    *cut = true;
                    break;
                }
                for guard in &mount.guards {
                    way.guards
                        .push((way.prefix.clone().unwrap_or_default(), guard.clone()));
                }
                way.prefix = match (&way.prefix, &mount.prefix) {
                    (Some(a), Some(b)) => Some(join(a, b)),
                    _ => None,
                };
                out.push(way);
            }
        }
        seen.pop();
        for way in &mut out {
            way.prefix = way.prefix.as_ref().map(|p| join(p, &node.prefix));
            let at = way.prefix.clone().unwrap_or_default();
            way.guards
                .extend(node.guards.iter().map(|g| (at.clone(), g.clone())));
        }
        out
    }

    fn emit(&mut self, route: Route, ways: &[Way], ops: &mut Vec<Op>) {
        let text = format!("{} {}", route.op.method, route.op.path);
        if let Some(reason) = &route.unclear {
            self.need(&route.op.file, route.op.line, &text, reason);
            return;
        }
        let mut reached = false;
        let mut done: Vec<String> = Vec::new();
        for way in ways {
            let Some(prefix) = &way.prefix else {
                continue;
            };
            reached = true;
            let mut full = join(prefix, &route.op.path);
            // The root of a router below a prefix keeps its slash, and so does that
            // of a whole application.
            let root = match route.op.framework.as_str() {
                "vertx" => route.op.path == "/" && full != "/",
                "javalin" | "jooby" => way.context.len() > 1 && full == join("", &way.context),
                _ => false,
            };
            if root && !full.ends_with('/') {
                full.push('/');
            }
            for path in optional_paths(&full) {
                if done.contains(&path) {
                    continue;
                }
                done.push(path.clone());
                ops.push(self.operation(&route, way, path));
            }
        }
        if !reached {
            self.need(
                &route.op.file,
                route.op.line,
                &text,
                "This route is on a router that is not mounted in the code that was read, so \
                 its full path is not known.",
            );
        }
    }

    fn operation(&mut self, route: &Route, way: &Way, path: String) -> Op {
        let mut op = route.op.clone();
        let mut reading = Reading::default();
        reading.absorb(&route.reading);
        let start = way.prefix.clone().unwrap_or_default();
        let own = route.guards.iter().map(|g| (start.clone(), g.clone()));
        let guards: Vec<Guard> = way
            .guards
            .iter()
            .cloned()
            .chain(own)
            .filter(|(at, g)| match &g.on {
                Some(pattern) => ant_match(&join(at, pattern), &path),
                None => true,
            })
            .map(|(_, g)| g)
            .collect();
        for part in guards.iter().filter_map(|g| g.reading.as_ref()) {
            reading.absorb(part);
        }
        let (_, names) = to_openapi_path(&colons(&op.framework, &path));
        let mut base = (self.base)(self.schemas.prog, &op.framework, &op.file);
        if let Some(front) = base.take_if(|b| b.contains("${")) {
            self.open_front(&op.file, op.line, &front);
        }
        let full = match base.filter(|_| !way.bare) {
            Some(base) => join(&base, &path),
            None => path.clone(),
        };
        op.path = colons(&op.framework, &full);
        // A name read from both the path and the query.
        let (asked, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut reading.params)
            .into_iter()
            .partition(|p| {
                p.place == Place::Path
                    && !names.contains(&p.name)
                    && reading.loose.contains(&p.name)
            });
        reading.params = kept;
        for p in asked {
            reading.param(Place::Query, &p.name, p.schema, false);
        }
        op.params.extend(reading.params);
        op.params
            .retain(|p| p.place != Place::Path || names.contains(&p.name));
        op.request = route.reading.request();
        op.replies.extend(reading.replies);
        for throw in &reading.throws {
            for reply in self.caught(throw, route) {
                add_reply(&mut op.replies, reply);
            }
        }
        op.replies.sort_by_key(|r| r.status.unwrap_or(999));
        op.notes.extend(route.reading.notes.iter().cloned());
        // The guard nearest to the route decides, then the central rules.
        let login = route
            .login
            .clone()
            .or_else(|| guards.iter().rev().find_map(|g| g.login.clone()))
            .or_else(|| self.rule_for(&op.method, &path));
        op.auth = self.auth(login, route, &mut op.notes);
        // A credential that is a login is not listed as a parameter as well.
        if let Auth::Schemes { any_of, .. } = &op.auth {
            let used: Vec<Scheme> = any_of.iter().flatten().cloned().collect();
            op.params.retain(|p| {
                !used.iter().any(|s| match s {
                    Scheme::Header(n) => p.place == Place::Header && p.name.eq_ignore_ascii_case(n),
                    Scheme::Cookie(n) => p.place == Place::Cookie && p.name == *n,
                    Scheme::Query(n) => p.place == Place::Query && p.name == *n,
                    _ => false,
                })
            });
        }
        op
    }

    /// What the central access rules say of a request.
    pub fn rule_for(&self, method: &str, path: &str) -> Option<Login> {
        let list = self
            .rules
            .iter()
            .find(|r| r.within.is_empty() || r.within.iter().any(|p| ant_match(p, path)))?
            .list;
        self.rules
            .iter()
            .filter(|r| r.list == list)
            .find(|r| {
                (r.methods.is_empty() || r.methods.iter().any(|m| m == method))
                    && (r.paths.is_empty() || r.paths.iter().any(|p| ant_match(p, path)))
            })
            .map(|r| r.login.clone())
    }

    /// The method of a router or of the nearest one around it.
    pub fn method_around(&self, node: usize) -> Option<String> {
        let mut at = node;
        for _ in 0..24 {
            if let Some(m) = &self.nodes[at].method {
                return Some(m.clone());
            }
            at = self.nodes[at].mounts.first()?.parent;
        }
        None
    }

    fn auth(&self, login: Option<Login>, route: &Route, notes: &mut Vec<String>) -> Auth {
        let (rejects, keys) = route.reading.login();
        let known = |given: Vec<Scheme>| {
            if !given.is_empty() {
                given
            } else if rejects && !keys.is_empty() {
                keys.clone()
            } else {
                self.schemes.clone()
            }
        };
        let (schemes, optional) = match login {
            Some(Login::Open) => return Auth::None,
            Some(Login::Need(s)) => (known(s), false),
            Some(Login::Named { names, optional }) => {
                let mut all: Vec<Scheme> = Vec::new();
                for scheme in names.iter().filter_map(|n| self.providers.get(n)).flatten() {
                    if !all.contains(scheme) {
                        all.push(scheme.clone());
                    }
                }
                (known(all), optional)
            }
            None if rejects && !keys.is_empty() => (keys, false),
            None => return Auth::None,
        };
        if schemes.is_empty() {
            notes.push("Needs a login; the code does not show which kind.".to_owned());
            return Auth::Unknown;
        }
        Auth::Schemes {
            any_of: schemes.into_iter().map(|s| vec![s]).collect(),
            optional,
        }
    }

    /// What the program answers for an error.
    fn caught(&self, throw: &Throw, route: &Route) -> Vec<Reply> {
        let class = route.class.as_str();
        let prog = self.schemas.prog;
        let mut names = vec![throw.ty.name.clone(), throw.ty.simple().to_owned()];
        for (class, _) in prog.lineage(&throw.ty) {
            names.push(class.fq.clone());
            names.extend(class.parents.iter().map(|p| p.simple().to_owned()));
        }
        if throw.status.is_some() {
            names.push("ResponseStatusException".to_owned());
        }
        names.extend(
            ["RuntimeException", "Exception", "Throwable"]
                .iter()
                .map(|s| (*s).to_owned()),
        );
        let within: &[&str] = if class.is_empty() {
            &[""]
        } else {
            &[class, ""]
        };
        for at in within {
            for name in &names {
                let known = |c: &&Catcher| c.class == *at && c.ty == *name;
                if let Some(c) = self.catchers.iter().find(known) {
                    return c.replies.clone();
                }
            }
        }
        match throw.status {
            Some(s) => error_page(&route.op.framework, s),
            None => Vec::new(),
        }
    }
}

/// What a framework itself writes for an error with a status, where it is always
/// the same.
fn error_page(framework: &str, status: i64) -> Vec<Reply> {
    let status = Some(status);
    match framework {
        // By what the client accepts.
        "javalin" => {
            let details = json!({"type": "object", "additionalProperties": {"type": "string"}});
            let fields = vec![
                ("title".to_owned(), text()),
                ("status".to_owned(), json!({"type": "integer"})),
                ("type".to_owned(), text()),
                ("details".to_owned(), details),
            ];
            let page = object_schema(fields, Vec::new());
            vec![
                with_body(status, TEXT, text()),
                with_body(status, JSON, page),
            ]
        }
        "servicestack" => vec![with_body(status, JSON, response_status())],
        _ => vec![untold(status)],
    }
}

/// The body of every failed request of ServiceStack.
pub(crate) fn response_status() -> Value {
    json!({
        "type": "object",
        "properties": {
            "responseStatus": {
                "type": "object",
                "properties": {
                    "errorCode": {"type": "string"},
                    "message": {"type": "string"},
                    "errors": {"type": "array", "items": {"type": "object"}},
                },
            },
        },
    })
}

#[derive(Clone)]
struct Way {
    prefix: Option<String>,
    /// The path the whole application is served below.
    context: String,
    bare: bool,
    guards: Vec<(String, Guard)>,
}

fn is_credential(name: &str) -> bool {
    let lower = name.to_ascii_lowercase().replace(['-', '_'], "");
    [
        "authorization",
        "apikey",
        "token",
        "secret",
        "xauth",
        "accesskey",
    ]
    .iter()
    .any(|w| lower.contains(w))
}

/// Put two paths together with one slash between them.
pub(crate) fn join(prefix: &str, path: &str) -> String {
    let tail = path.trim_start_matches('/');
    let head = prefix.trim_end_matches('/');
    let mut out = if tail.is_empty() {
        head.to_owned()
    } else {
        format!("{head}/{tail}")
    };
    if !out.starts_with('/') {
        out.insert(0, '/');
    }
    out
}

/// Whether an Ant-style pattern fits a path: `?`, `*` in one segment, `**`
/// for any number of them. A path parameter only fits a wildcard or another
/// parameter.
pub(crate) fn ant_match(pattern: &str, path: &str) -> bool {
    fn segments(text: &str) -> Vec<&str> {
        text.split('/').filter(|s| !s.is_empty()).collect()
    }
    fn one(pattern: &str, text: &str) -> bool {
        if pattern == "*" || pattern.starts_with(['{', ':', '<']) {
            return true;
        }
        match pattern.split_once('*') {
            Some((head, tail)) => {
                text.len() >= head.len() + tail.len()
                    && text.starts_with(head)
                    && text.ends_with(tail.trim_start_matches('*'))
            }
            None => pattern == text,
        }
    }
    let (pattern, path) = (segments(pattern), segments(path));
    let (mut p, mut t) = (0, 0);
    // The last `**` and how far it reaches so far.
    let mut open: Option<(usize, usize)> = None;
    loop {
        match (pattern.get(p), path.get(t)) {
            (None, None) => return true,
            (Some(&"**"), _) => {
                open = Some((p, t));
                p += 1;
            }
            // `{*rest}` and `{proxy+}` take everything that follows.
            (Some(want), _) if want.starts_with("{*") || want.starts_with("{+") => return true,
            (Some(want), Some(is)) if one(want, is) => {
                p += 1;
                t += 1;
            }
            _ => match open.as_mut() {
                Some((at, taken)) if *taken < path.len() => {
                    *taken += 1;
                    (p, t) = (*at + 1, *taken);
                }
                _ => return false,
            },
        }
    }
}

/// The name shown for a handler.
pub(crate) fn handler_name(val: &Val) -> String {
    match val {
        Val::Fn(c) => match (&c.code, c.func().and_then(|f| f.owner.as_deref())) {
            (Code::Func(f), Some(owner)) => format!("{}.{}", last_part(owner), f.name),
            (Code::Func(f), None) => f.name.clone(),
            _ => String::new(),
        },
        Val::Obj(o) if !o.class.fq.contains('#') => o.class.name.clone(),
        Val::Type(t) | Val::Typed(t) => t.simple().to_owned(),
        Val::Sym(s) if !s.is_call => s.name.clone(),
        Val::Any(list) => list.first().map(handler_name).unwrap_or_default(),
        _ => String::new(),
    }
}

impl Host for Web<'_> {
    fn call(&mut self, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
        for (_, v) in c.args {
            self.credential(v);
        }
        if let (Some(recv), Some(first), "equals" | "Equals") = (c.recv, c.arg(0), c.name) {
            self.compared(recv, first);
        }
        let dialects = Rc::clone(&self.dialects);
        dialects.iter().find_map(|d| d.call(self, vm, frame, c))
    }

    fn member(&mut self, vm: &Vm<'_>, recv: &Val, name: &str, _line: u32) -> Option<Val> {
        let dialects = Rc::clone(&self.dialects);
        dialects.iter().find_map(|d| d.member(self, vm, recv, name))
    }

    fn index(&mut self, vm: &Vm<'_>, recv: &Val, at: &[Val], _line: u32) -> Option<Val> {
        let dialects = Rc::clone(&self.dialects);
        dialects.iter().find_map(|d| d.index(self, vm, recv, at))
    }

    fn infix(
        &mut self,
        vm: &Vm<'_>,
        frame: &Frame,
        left: &Val,
        op: &str,
        right: &Val,
        line: u32,
    ) -> Option<Val> {
        if matches!(op, "==" | "!=" | "=" | "<>" | "===") {
            self.compared(left, right);
        }
        let dialects = Rc::clone(&self.dialects);
        dialects
            .iter()
            .find_map(|d| d.infix(self, vm, frame, (left, op, right), line))
    }

    fn cast(&mut self, val: &Val, ty: &Type) -> Option<Val> {
        self.used_as(val, ty)
    }

    fn set(&mut self, vm: &Vm<'_>, frame: &Frame, to: &Target, val: &Val, line: u32) -> bool {
        let dialects = Rc::clone(&self.dialects);
        dialects
            .iter()
            .any(|d| d.set(self, vm, frame, to, val, line))
    }

    fn create(
        &mut self,
        vm: &Vm<'_>,
        frame: &Frame,
        ty: &Type,
        args: &Args,
        line: u32,
    ) -> Option<Val> {
        let dialects = Rc::clone(&self.dialects);
        dialects
            .iter()
            .find_map(|d| d.create(self, vm, frame, ty, args, line))
    }

    fn given(&mut self, _vm: &Vm<'_>, ty: &Type, injected: bool) -> Option<Val> {
        let dialects = Rc::clone(&self.dialects);
        dialects.iter().find_map(|d| d.given(self, ty, injected))
    }

    fn based(&mut self, vm: &Vm<'_>, frame: &Frame, parent: &Type, args: &Args) {
        let dialects = Rc::clone(&self.dialects);
        for d in dialects.iter() {
            d.based(self, vm, frame, parent, args);
        }
    }

    fn lost(&mut self, val: &Val) {
        lose(self, val, 0);
    }

    fn thrown(&mut self, vm: &Vm<'_>, val: &Val, _line: u32) {
        if self.reads.is_empty() {
            return;
        }
        let list = self.throw_of(vm, val);
        if let Some(now) = self.reads.last_mut() {
            for throw in list {
                now.thrown(throw);
            }
        }
    }

    fn skipped(&mut self, vm: &Vm<'_>, func: &Rc<Func>, on: &Type) {
        if self.reads.is_empty() {
            return;
        }
        let key = Rc::as_ptr(func);
        let known = match self.known_throws.get(&key) {
            Some(known) => Rc::clone(known),
            None => {
                // Held while it runs, so that recursion ends.
                self.known_throws.insert(key, Rc::new(Vec::new()));
                self.reads.push(Reading::new());
                let declared = vm.result_type(func, on);
                vm.execute(
                    self,
                    func,
                    vec![Val::Typed(on.clone())],
                    Vec::new(),
                    &[],
                    declared,
                );
                let throws = Rc::new(self.reads.pop().unwrap_or_default().throws);
                self.known_throws.insert(key, Rc::clone(&throws));
                throws
            }
        };
        if let Some(now) = self.reads.last_mut() {
            for throw in known.iter() {
                if !now.throws.contains(throw) {
                    now.throws.push(throw.clone());
                }
            }
        }
    }

    fn fork(&mut self, conditional: bool) {
        if let Some(now) = self.reads.last_mut() {
            now.fork(conditional);
        }
    }

    fn tried(&mut self, caught: bool) {
        if let Some(now) = self.reads.last_mut() {
            now.tried(caught);
        }
    }

    fn branch(&mut self) {
        if let Some(now) = self.reads.last_mut() {
            now.branch();
        }
    }

    fn join(&mut self, covers_all: bool) {
        if let Some(now) = self.reads.last_mut() {
            now.join(covers_all);
        }
    }

    fn enter(&mut self) {
        if let Some(now) = self.reads.last_mut() {
            now.enter();
        }
    }

    fn returned(&mut self) {
        if let Some(now) = self.reads.last_mut() {
            now.returned();
        }
    }

    fn leave(&mut self) {
        if let Some(now) = self.reads.last_mut() {
            now.leave();
        }
    }
}

// ---- where to start ----

/// Classes whose methods the framework calls for a request; running them as
/// setup code would say nothing.
const CONTROLLERS: &[&str] = &["Controller", "RestController", "ApiController", "Path"];

/// Run the code that sets routes up, callers before the functions they call.
pub(crate) fn run_setup(w: &mut Web<'_>, vm: &Vm<'_>) {
    let prog = vm.prog;
    let dialects = Rc::clone(&w.dialects);
    let used: Vec<Rc<dyn Dialect>> = dialects
        .iter()
        .filter(|d| d.packages().contains(&"") || prog.uses(d.packages()))
        .cloned()
        .collect();
    if used.is_empty() {
        return;
    }
    let triggers: HashSet<&str> = used.iter().flat_map(|d| d.triggers()).copied().collect();
    let plan = Plan::new(prog, &triggers);
    *vm.adding.borrow_mut() = Some(plan.adding(prog));

    for unit in &prog.units {
        if !unit.stmts.is_empty() {
            vm.program(w, unit);
        }
    }
    for func in plan.funcs.iter().filter(|f| is_main(f)) {
        start(w, vm, func);
    }
    let mut classes = prog.all_classes();
    classes.retain(|c| !c.is_abstract() && !c.fq.contains('#'));
    for class in &classes {
        if !plan.built.contains(&class.name) && used.iter().any(|d| d.starts(w, vm, class)) {
            continue;
        }
        // An object whose constructor adds routes, made by injection.
        let own = !plan.built.contains(&class.name) && plan.constructs(class);
        if own && !has_anno(&class.annos, CONTROLLERS) {
            vm.make(w, class);
        }
    }
    plan.fields(w, vm, false);
    for uncalled in [true, false] {
        for takes_router in [false, true] {
            for func in &plan.funcs {
                if plan.called.contains(&func.name) == uncalled
                    || vm.ran.borrow().contains(&Rc::as_ptr(func))
                    || func.body.is_none()
                    || takes_node(w, vm, func) != takes_router
                {
                    continue;
                }
                let owner = func.owner.as_ref().and_then(|o| prog.class(o));
                if owner.is_some_and(|c| has_anno(&c.annos, CONTROLLERS)) {
                    continue;
                }
                let first = w.nodes.len();
                let val = start(w, vm, func);
                // Called from somewhere that could not be followed: where the
                // router it returns ends up is not known.
                if !uncalled {
                    lose(w, &val, first);
                }
            }
        }
    }
    // A class some code names, though making an object of it was not seen.
    for class in &classes {
        let reached = vm.made.borrow().contains(&class.fq) || {
            let ran = vm.ran.borrow();
            class.methods.iter().any(|m| ran.contains(&Rc::as_ptr(m)))
        };
        if plan.built.contains(&class.name) && !reached {
            let _ = used.iter().any(|d| d.starts(w, vm, class));
        }
    }
    plan.fields(w, vm, true);
    // What a handler calls without giving it the request adds none.
    vm.adding.replace(Some(Adding::default()));
    vm.refill();
}

/// Mark the routers in a value made since `first` as not mounted anywhere known.
fn lose(w: &mut Web<'_>, val: &Val, first: usize) {
    for v in val.items() {
        if let Val::Host(_, id) = v {
            let made = id >= first && id < w.nodes.len();
            if made && w.nodes[id].mounts.is_empty() {
                w.nodes[id].origin = Origin::Orphan;
            }
        }
    }
}

fn is_main(f: &Func) -> bool {
    f.name == "main" || f.name == "Main"
}

fn start(w: &mut Web<'_>, vm: &Vm<'_>, func: &Rc<Func>) -> Val {
    let this = match func.owner.as_ref().and_then(|o| vm.prog.class(o)) {
        Some(class) if func.is("static") => vec![Val::Type(Type::plain(&class.fq))],
        Some(class) if class.is_abstract() => {
            // Run for each class below that has no such method of its own.
            let mut out = Vec::new();
            for sub in vm.prog.subclasses(&class.fq) {
                let ty = Type::plain(&sub.fq);
                let same = |(f, _): &(Rc<Func>, Type)| Rc::ptr_eq(f, func);
                let found = vm.prog.find_method(&ty, &func.name, func.params.len());
                if sub.is_abstract() || !found.is_some_and(|f| same(&f)) {
                    continue;
                }
                let this = vec![Val::Obj(vm.injected(&sub, ty))];
                out.push(vm.execute(w, func, this, Vec::new(), &[], None));
            }
            return Val::any(out);
        }
        Some(class) => {
            let class = Rc::clone(class);
            vec![Val::Obj(vm.injected(&class, Type::plain(&class.fq)))]
        }
        None => match &func.receiver {
            Some(ty) => {
                let scope = vm.prog.func_scope(func);
                let ty = scope.map_or_else(|| ty.clone(), |s| vm.prog.resolve(ty, &s, &[]));
                vec![vm.instance(w, &ty)]
            }
            None => Vec::new(),
        },
    };
    let args = match vm.prog.func_scope(func) {
        Some(scope) if is_injected(func) => {
            vm.injected_args(w, &Frame::new(scope, Vec::new()), func)
        }
        _ => Vec::new(),
    };
    vm.execute(w, func, this, args, &[], None)
}

/// A method the framework calls itself with objects it has.
fn is_injected(func: &Func) -> bool {
    has_anno(
        &func.annos,
        &[
            "Bean",
            "Inject",
            "Autowired",
            "Produces",
            "Provides",
            "Singleton",
            "PostConstruct",
        ],
    ) || func
        .params
        .iter()
        .any(|p| has_anno(&p.annos, &["Observes", "ObservesAsync"]))
}

/// Whether a function needs a router from its caller.
fn takes_node(w: &mut Web<'_>, vm: &Vm<'_>, func: &Rc<Func>) -> bool {
    let Some(scope) = vm.prog.func_scope(func).filter(|_| !is_injected(func)) else {
        return false;
    };
    let types = func
        .receiver
        .iter()
        .chain(func.params.iter().filter_map(|p| p.ty.as_ref()));
    for ty in types {
        let ty = vm.prog.resolve(ty, &scope, &[]);
        let before = w.nodes.len();
        let orphan = match w.given(vm, &ty, false) {
            Some(Val::Host(_, id)) if w.nodes.len() > before && id < w.nodes.len() => {
                w.nodes[id].origin == Origin::Orphan
            }
            _ => false,
        };
        w.nodes.truncate(before);
        if orphan {
            return true;
        }
    }
    false
}

/// Which functions take part in adding routes.
struct Plan {
    /// Those that no constructor is.
    funcs: Vec<Rc<Func>>,
    all: HashSet<*const Func>,
    called: HashSet<String>,
    /// Names that may stand for making an object of a class.
    built: HashSet<String>,
    interesting: HashSet<String>,
    /// Every plain name in the program.
    mentioned: HashSet<String>,
}

impl Plan {
    fn new(prog: &Program, triggers: &HashSet<&str>) -> Self {
        let mut called = HashSet::new();
        let mut mentioned = HashSet::new();
        let mut built = HashSet::new();
        let mut note = |e: &Expr| {
            if let Ex::Name(n) | Ex::Member(_, n) | Ex::Ref(_, n) = &*e.ex {
                mentioned.insert(n.clone());
            }
            if let Ex::Call(c) = &*e.ex {
                mentioned.insert(c.name.clone());
            }
            // `client.GetBoats()` says nothing about a class named GetBoats.
            if !matches!(&*e.ex, Ex::Call(c) if c.recv.is_some()) {
                built.extend(name_of(e));
            }
        };
        let mut all: Vec<(Rc<Func>, HashSet<String>)> = Vec::new();
        for class in prog.all_classes() {
            for func in class.methods.iter().chain(&class.ctors) {
                all.push((
                    Rc::clone(func),
                    names_in(func.body.as_deref().unwrap_or(&[])),
                ));
            }
            // Calls outside of methods count as well.
            visit_class(&class, &mut |e| {
                called.extend(name_of(e));
                note(e);
            });
        }
        for unit in &prog.units {
            for func in &unit.funcs {
                visit(func.body.as_deref().unwrap_or(&[]), &mut note);
                let names = names_in(func.body.as_deref().unwrap_or(&[]));
                called.extend(names.iter().cloned());
                all.push((Rc::clone(func), names));
            }
            visit(&unit.stmts, &mut |e| {
                called.extend(name_of(e));
                note(e);
            });
            for field in &unit.fields {
                if let Some(e) = &field.init {
                    visit_expr(e, &mut |e| {
                        called.extend(name_of(e));
                        note(e);
                    });
                }
            }
        }
        let mut interesting: HashSet<String> = triggers.iter().map(|s| (*s).to_owned()).collect();
        interesting.extend(handed_code(prog, triggers));
        let mut chosen: HashSet<usize> = HashSet::new();
        // How many functions have a name, and how many of those are chosen.
        let mut sharing: HashMap<&str, (usize, usize)> = HashMap::new();
        for (func, _) in &all {
            sharing.entry(&func.name).or_default().0 += 1;
        }
        // The classes whose method of a name is chosen: `new Parts()` next to
        // `add` says which `add` it is, however many there are.
        let mut homes: HashMap<&str, HashSet<&str>> = HashMap::new();
        loop {
            let before = chosen.len();
            for (i, (func, names)) in all.iter().enumerate() {
                let known = |n: &String| {
                    let homes = homes.get(n.as_str());
                    interesting.contains(n)
                        || homes.is_some_and(|all| all.iter().any(|c| names.contains(*c)))
                };
                if chosen.contains(&i) || !names.iter().any(known) {
                    continue;
                }
                chosen.insert(i);
                if let Some(owner) = &func.owner {
                    let home = homes.entry(func.name.as_str()).or_default();
                    home.insert(last_part(owner));
                }
                let (of, have) = sharing.entry(&func.name).or_default();
                *have += 1;
                // `get` and the like say nothing about who calls them, nor does a
                // name that mostly stands for something else.
                if !triggers.contains(func.name.as_str()) && *have * 2 >= *of {
                    interesting.insert(func.name.clone());
                }
            }
            if chosen.len() == before {
                break;
            }
        }
        let funcs = all
            .iter()
            .enumerate()
            .filter(|(i, (f, _))| {
                let ctor = f
                    .owner
                    .as_deref()
                    .is_some_and(|o| last_part(o) == f.name || f.is("primary"));
                (chosen.contains(i) || is_main(f)) && !ctor
            })
            .map(|(_, (f, _))| Rc::clone(f))
            .collect();
        let all = chosen.iter().map(|i| Rc::as_ptr(&all[*i].0)).collect();
        Self {
            funcs,
            all,
            called,
            built,
            interesting,
            mentioned,
        }
    }

    /// Work out values that hold routes and that no code was seen to use. With
    /// `mentioned` also those that are used somewhere that was not reached, whose
    /// place is then not known.
    fn fields(&self, w: &mut Web<'_>, vm: &Vm<'_>, mentioned: bool) {
        let wanted = |f: &Field| {
            let mut found = false;
            if let Some(e) = &f.init {
                visit_expr(e, &mut |e| {
                    found |= name_of(e).is_some_and(|n| self.interesting.contains(&n));
                });
            }
            found
                && (mentioned || !self.mentioned.contains(&f.name))
                && !vm.worked_out.borrow().contains(&std::ptr::from_ref(f))
        };
        for unit in &vm.prog.units {
            for field in &unit.fields {
                if wanted(field) {
                    let first = w.nodes.len();
                    let val = vm.top(w, unit, &field.name);
                    if mentioned {
                        lose(w, &val, first);
                    }
                }
            }
            for class in &unit.classes {
                if class.is_abstract()
                    || class.fq.contains('#')
                    || has_anno(&class.annos, CONTROLLERS)
                {
                    continue;
                }
                for field in &class.fields {
                    if wanted(field) {
                        let first = w.nodes.len();
                        let on = Val::Obj(vm.injected(class, Type::plain(&class.fq)));
                        let val = vm.field(w, &on, &field.name, field.line);
                        if mentioned {
                            lose(w, &val, first);
                        }
                    }
                }
            }
        }
    }

    fn adding(&self, prog: &Program) -> Adding {
        let mut classes = prog.all_classes();
        classes.retain(|c| self.constructs(c));
        Adding {
            funcs: self.all.clone(),
            classes: classes.iter().map(|c| c.fq.clone()).collect(),
        }
    }

    /// Whether making an object of a class adds routes.
    fn constructs(&self, class: &Class) -> bool {
        let mut found = false;
        let mut look = |e: &Expr| {
            found |= name_of(e).is_some_and(|n| self.interesting.contains(&n));
        };
        visit(&class.inits, &mut look);
        for arg in &class.super_args {
            visit_expr(&arg.value, &mut look);
        }
        for ctor in &class.ctors {
            if let Some(Chain::Own(args) | Chain::Parent(args)) = &ctor.chain {
                for arg in args {
                    visit_expr(&arg.value, &mut look);
                }
            }
            visit(ctor.body.as_deref().unwrap_or(&[]), &mut look);
        }
        found
    }
}

/// The names under which classes keep code that adds routes and that the classes
/// below hand to them: `abstract class Part(val routes: Router.() -> Unit)`.
fn handed_code(prog: &Program, triggers: &HashSet<&str>) -> HashSet<String> {
    let mut out = HashSet::new();
    for class in prog.all_classes() {
        let mut adds = false;
        for arg in &class.super_args {
            visit_expr(&arg.value, &mut |e| {
                adds |= name_of(e).is_some_and(|n| triggers.contains(n.as_str()));
            });
        }
        let Some(scope) = prog.scope_of(&class).filter(|_| adds) else {
            continue;
        };
        for parent in &class.parents {
            let Some(parent) = prog.parent_class(&class, parent, &scope) else {
                continue;
            };
            let code = parent.fields.iter().filter(|f| {
                let ty = f.ty.as_ref();
                ty.is_some_and(|t| t.name.starts_with("fn"))
            });
            out.extend(code.map(|f| f.name.clone()));
        }
    }
    out
}

fn name_of(e: &Expr) -> Option<String> {
    match &*e.ex {
        Ex::Call(c) => Some(c.name.clone()),
        Ex::Ref(_, name) | Ex::Infix(_, name, _) => Some(name.clone()),
        Ex::New(new) => Some(new.ty.simple().to_owned()),
        // C#: `MapGet("/x", GetAll)`.
        Ex::Name(name) | Ex::Member(_, name) => {
            name.starts_with(char::is_uppercase).then(|| name.clone())
        }
        _ => None,
    }
}

fn names_in(body: &[Stmt]) -> HashSet<String> {
    let mut out = HashSet::new();
    visit(body, &mut |e| out.extend(name_of(e)));
    out
}

/// A string parameter's schema.
pub(crate) fn text() -> Value {
    json!({"type": "string"})
}

/// A path whose colons that are text are doubled. Most frameworks write their
/// parameters in braces; a few know `:id` everywhere or at the start of a segment.
fn colons(framework: &str, path: &str) -> String {
    match framework {
        // The generic reader decided already: it has the path as it was written.
        "vertx" | "play" | "generic" => path.to_owned(),
        "javalin" | "jooby" | "spark" => {
            let parts: Vec<String> = path
                .split('/')
                .map(|part| match part.strip_prefix(':') {
                    // The name goes on to the end of the segment: `:order-id`.
                    Some(name) if framework != "jooby" && name.contains('-') => {
                        format!("{{{name}}}")
                    }
                    Some(rest) => format!(":{}", literal_colons(rest)),
                    None => literal_colons(part),
                })
                .collect();
            parts.join("/")
        }
        _ => literal_colons(path),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn colons_that_are_text() {
        use super::colons;
        assert_eq!(
            colons("spring", "/items/{id:\\d+}:cancel"),
            "/items/{id:\\d+}::cancel"
        );
        assert_eq!(colons("spark", "/items/:id/x:batch"), "/items/:id/x::batch");
        assert_eq!(colons("vertx", "/items/:id"), "/items/:id");
    }

    use super::*;

    #[test]
    fn paths_are_joined_with_one_slash() {
        assert_eq!(join("/api/", "/orders"), "/api/orders");
        assert_eq!(join("", "orders"), "/orders");
        assert_eq!(join("/api", ""), "/api");
        assert_eq!(join("", ""), "/");
    }

    #[test]
    fn ant_patterns_fit_whole_paths() {
        assert!(ant_match("/api/**", "/api/orders/{id}"));
        assert!(ant_match("/api/*/items", "/api/{id}/items"));
        assert!(ant_match("/**", "/"));
        assert!(!ant_match("/api/*", "/api/orders/{id}"));
        assert!(!ant_match("/admin/**", "/api/admin"));
        assert!(ant_match("/files/*.txt", "/files/a.txt"));
    }
}
