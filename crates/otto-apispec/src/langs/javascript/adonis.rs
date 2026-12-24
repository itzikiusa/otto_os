//! AdonisJS: one router for the whole program, groups, resources and named
//! middleware.

use std::rc::Rc;

use serde_json::{json, Value};

use super::files::hook_of;
use super::handler::{redirect_map, reply_map};
use super::interp::Js;
use super::login::Way;
use super::ops::rules_of;
use super::paths::{regex_schema, Form};
use super::project::Target;
use super::routers::{flat, method_name, verb};
use crate::ast::Nd;
use crate::langs::script::graph::{Entry, Flat, Route, Router, Use};
use crate::langs::script::record::string_schema;
use crate::langs::script::value::{bind, Class, Val};
use crate::model::{unknown_schema, Auth, Scheme};

const ROUTERS: &[&str] = &["@adonisjs/core/services/router", "@ioc:Adonis/Core/Route"];
const SERVERS: &[&str] = &["@adonisjs/core/services/server", "@ioc:Adonis/Core/Server"];

/// Action, methods, whether the id is in the path, and what follows it.
const ACTIONS: &[(&str, &[&str], bool, &str)] = &[
    ("index", &["GET"], false, ""),
    ("create", &["GET"], false, "/create"),
    ("store", &["POST"], false, ""),
    ("show", &["GET"], true, ""),
    ("edit", &["GET"], true, "/edit"),
    ("update", &["PUT", "PATCH"], true, ""),
    ("destroy", &["DELETE"], true, ""),
];

impl Js {
    /// Calls on the services Adonis exports.
    pub fn adonis_static(
        &self,
        pkg: &str,
        name: &str,
        args: &[Val],
        at: Option<&Nd>,
    ) -> Option<Val> {
        if pkg == "%adonis" {
            // middleware.auth({ guards: ['api'] })
            let word = name.strip_prefix("named.")?;
            return Some(self.adonis_named(word, args.first().cloned()));
        }
        if SERVERS.contains(&pkg) {
            match name.trim_start_matches("default.") {
                "use" | "middleware.register" => {
                    let main = self.adonis_main(at);
                    self.adonis_use(&main, args);
                }
                "middleware.registerNamed" => {
                    self.adonis_names(args.first()?);
                }
                _ => {}
            }
            self.registered(at);
            return Some(Val::Nothing);
        }
        if !ROUTERS.contains(&pkg) {
            return None;
        }
        let name = name.trim_start_matches("default.");
        if let Some(kind) = name.strip_prefix("matchers.") {
            return Some(Val::shaped(match kind {
                "number" => json!({"type": "integer"}),
                "uuid" => json!({"type": "string", "format": "uuid"}),
                _ => string_schema(),
            }));
        }
        if self.following() {
            return Some(Val::opaque(at));
        }
        let main = self.adonis_main(at);
        Some(self.adonis_call(&main, name, args.to_vec(), at))
    }

    fn adonis_main(&self, at: Option<&Nd>) -> Rc<Router> {
        let known = self
            .shared
            .borrow()
            .get("adonis:main")
            .and_then(Val::as_router);
        known.unwrap_or_else(|| {
            let main = self.new_router("adonis", true, None, at);
            self.shared
                .borrow_mut()
                .insert("adonis:main".to_owned(), Val::Router(Rc::clone(&main)));
            main
        })
    }

    /// The group whose callback runs now, or the whole program.
    fn adonis_open(&self, router: &Rc<Router>) -> Rc<Router> {
        if !router.is_app {
            return Rc::clone(router);
        }
        let open = self
            .shared
            .borrow()
            .get("adonis:open")
            .and_then(|l| l.items().last().and_then(Val::as_router));
        open.unwrap_or_else(|| Rc::clone(router))
    }

    fn adonis_child(&self, router: &Rc<Router>, at: Option<&Nd>) -> Rc<Router> {
        let child = self.new_router("adonis", false, None, at);
        let parent = self.adonis_open(router);
        self.mount(
            &parent,
            Ok(String::new()),
            Rc::clone(&child),
            Vec::new(),
            None,
            at,
        );
        child
    }

    pub fn adonis_call(
        &self,
        router: &Rc<Router>,
        name: &str,
        args: Vec<Val>,
        at: Option<&Nd>,
    ) -> Val {
        let me = Val::Router(Rc::clone(router));
        self.registered(at);
        // Whatever a route, a group or a resource is refined with.
        match name {
            "prefix" if !router.is_app => {
                if let Some(path) = args.first() {
                    let outer = self.path_text(path);
                    let mut data = router.data.borrow_mut();
                    data.prefix = match (outer, data.prefix.clone()) {
                        (Ok(a), Ok(b)) => Ok((rules_of("adonis").join)(&a, &b)),
                        (Err(a), Ok(b)) if b.is_empty() => Err(a),
                        (Err(a), Ok(b) | Err(b)) => Err(format!("{a} + {b}")),
                        (Ok(a), Err(b)) => Err(format!("{a} + {b}")),
                    };
                }
                return me;
            }
            "use" | "middleware" => {
                if router.prop("%resource").is_some() {
                    self.adonis_resource_use(router, &args);
                } else {
                    self.adonis_use(router, &args);
                }
                return me;
            }
            "where" => {
                if let (Some(key), Some(rule)) = (args.first().and_then(Val::as_str), args.get(1)) {
                    router.set_prop(&format!("where:{key}"), rule.clone());
                }
                return me;
            }
            "domain" => {
                if let Some(host) = args.first().and_then(Val::as_str) {
                    router.set_prop("%host", Val::str(host));
                }
                return me;
            }
            "namespace" => {
                if let Some(space) = args.first() {
                    router.set_prop("%namespace", space.clone());
                }
                return me;
            }
            "only" | "except" | "apiOnly" | "params" | "shallow" => {
                let given = args.first().cloned().unwrap_or(Val::Bool(true));
                router.set_prop(&format!("%{name}"), given);
                self.adonis_resource(router);
                return me;
            }
            "named" => {
                if let Some(table) = args.first() {
                    self.adonis_names(table);
                }
                return Val::ext("%adonis", &["named"]);
            }
            _ => {}
        }
        if let Some(path) = router.prop("%on") {
            // router.on('/old').redirect('/new')
            let answer = if name.starts_with("redirect") {
                let status = args.iter().find_map(|a| a.entry("status"));
                redirect_map(status.unwrap_or(Val::Num(302.0)))
            } else {
                reply_map(
                    Some(Val::shaped(string_schema())),
                    None,
                    Some("text/html".to_owned()),
                )
            };
            self.adonis_route(router, &["GET".to_owned()], &path, answer, at);
            return me;
        }
        match name {
            "group" => {
                let child = self.adonis_child(router, at);
                let mut open = self
                    .shared
                    .borrow()
                    .get("adonis:open")
                    .map(Val::items)
                    .unwrap_or_default();
                open.push(Val::Router(Rc::clone(&child)));
                self.shared
                    .borrow_mut()
                    .insert("adonis:open".to_owned(), Val::list(open.clone()));
                if let Some(run) = args.last() {
                    self.call_val(run, Vec::new(), at);
                }
                open.pop();
                self.shared
                    .borrow_mut()
                    .insert("adonis:open".to_owned(), Val::list(open));
                Val::Router(child)
            }
            "on" => {
                let child = self.adonis_child(router, at);
                child.set_prop("%on", args.first().cloned().unwrap_or(Val::Nothing));
                Val::Router(child)
            }
            "route" => {
                let methods: Vec<String> = args
                    .get(1)
                    .map(Val::items)
                    .unwrap_or_default()
                    .iter()
                    .filter_map(Val::as_str)
                    .map(|m| method_name(&m))
                    .collect();
                let child = self.adonis_child(router, at);
                if let (Some(path), Some(handler)) = (args.first(), args.get(2)) {
                    self.adonis_route(&child, &methods, path, handler.clone(), at);
                }
                Val::Router(child)
            }
            "resource" | "shallowResource" => {
                let child = self.adonis_child(router, at);
                child.set_prop("%resource", args.first().cloned().unwrap_or(Val::Nothing));
                child.set_prop("%controller", args.get(1).cloned().unwrap_or(Val::Nothing));
                if name == "shallowResource" {
                    child.set_prop("%shallow", Val::Bool(true));
                }
                self.adonis_resource(&child);
                Val::Router(child)
            }
            _ => match verb(name) {
                Some(method) => {
                    let child = self.adonis_child(router, at);
                    if let (Some(path), Some(handler)) = (args.first(), args.get(1)) {
                        self.adonis_route(&child, &[method], path, handler.clone(), at);
                    }
                    Val::Router(child)
                }
                // Names, domains and the like do not change what is served.
                None => me,
            },
        }
    }

    fn adonis_route(
        &self,
        router: &Rc<Router>,
        methods: &[String],
        path: &Val,
        handler: Val,
        at: Option<&Nd>,
    ) {
        let (file, line) = Js::place_of(at);
        router.push(Entry::Route(Rc::new(Route {
            methods: methods.to_vec(),
            path: self.path_text(path),
            handlers: vec![handler],
            options: None,
            file,
            line,
            conditional: self.unsure.get() > 0,
            generic: false,
        })));
    }

    /// Build the routes of a resource again after it was refined.
    fn adonis_resource(&self, router: &Rc<Router>) {
        let Some(name) = router.prop("%resource") else {
            return;
        };
        let Some(name) = name.as_str() else {
            self.look_at(
                &router.file,
                router.line,
                &super::eval::written(&name),
                "The name of the resource is only known at run time.",
            );
            return;
        };
        let controller = router.prop("%controller").unwrap_or(Val::Nothing);
        let list = |key: &str| -> Option<Vec<String>> {
            let given = router.prop(key)?;
            Some(given.items().iter().filter_map(Val::as_str).collect())
        };
        let only = list("%only");
        let except = list("%except").unwrap_or_default();
        let api = router.prop("%apiOnly").is_some();
        let shallow = router.prop("%shallow").is_some();
        let renamed = router.prop("%params").unwrap_or(Val::Nothing);
        let given = |segment: &str| renamed.entry(segment).and_then(|n| n.as_str());

        let segments: Vec<&str> = name.split('.').collect();
        let own = segments.last().copied().unwrap_or("");
        let mut parents = String::new();
        for parent in &segments[..segments.len() - 1] {
            let param = given(parent).unwrap_or_else(|| {
                let last = parent.rsplit('/').next().unwrap_or(parent);
                format!("{}_id", singular(&last.replace('-', "_")))
            });
            parents.push_str(&format!("/{parent}/:{param}"));
        }
        let id = given(own).unwrap_or_else(|| "id".to_owned());
        let uses = router.prop("%uses").map(|u| u.items()).unwrap_or_default();

        router
            .data
            .borrow_mut()
            .entries
            .retain(|e| !matches!(e, Entry::Route(_)));
        for (action, methods, with_id, tail) in ACTIONS {
            let wanted = only.as_ref().is_none_or(|o| o.iter().any(|a| a == action))
                && !except.iter().any(|a| a == action)
                && !(api && matches!(*action, "create" | "edit"));
            if !wanted {
                continue;
            }
            let base = if *with_id && shallow { "" } else { &parents };
            let path = if *with_id {
                format!("{base}/{own}/:{id}{tail}")
            } else {
                format!("{base}/{own}{tail}")
            };
            let mut handlers: Vec<Val> = Vec::new();
            for used in &uses {
                let actions: Vec<String> = used
                    .entry("actions")
                    .map(|a| a.items().iter().filter_map(Val::as_str).collect())
                    .unwrap_or_default();
                if actions.iter().any(|a| a == "*" || a == action) {
                    handlers.extend(used.entry("run").map(|r| r.items()).unwrap_or_default());
                }
            }
            handlers.push(Val::list(vec![controller.clone(), Val::str(action)]));
            router.push(Entry::Route(Rc::new(Route {
                methods: methods.iter().map(|m| (*m).to_owned()).collect(),
                path: Ok(path),
                handlers,
                options: None,
                file: router.file.clone(),
                line: router.line,
                conditional: self.unsure.get() > 0,
                generic: false,
            })));
        }
    }

    /// .use('*', mw), .use(['store'], mw) and .middleware({ store: ['auth'] })
    fn adonis_resource_use(&self, router: &Rc<Router>, args: &[Val]) {
        let mut uses = router.prop("%uses").map(|u| u.items()).unwrap_or_default();
        let mut add = |actions: Val, run: &Val| {
            uses.push(Val::map(vec![
                ("actions".to_owned(), actions),
                ("run".to_owned(), Val::list(self.adonis_middleware(run))),
            ]));
        };
        match (args.first(), args.get(1)) {
            (Some(actions), Some(run)) => add(actions.clone(), run),
            (Some(Val::Map(table)), None) if table.get("%hook").is_none() => {
                for (action, run) in table.items.borrow().iter() {
                    add(Val::str(action), run);
                }
            }
            (Some(run), None) => add(Val::str("*"), run),
            _ => {}
        }
        router.set_prop("%uses", Val::list(uses));
        self.adonis_resource(router);
    }

    /// Bind middleware to everything a router holds, also what came before.
    fn adonis_use(&self, router: &Rc<Router>, args: &[Val]) {
        let handlers: Vec<Val> = args
            .iter()
            .flat_map(|a| self.adonis_middleware(a))
            .collect();
        router.data.borrow_mut().entries.insert(
            0,
            Entry::Use(Rc::new(Use {
                path: None,
                handlers,
            })),
        );
    }

    fn adonis_middleware(&self, val: &Val) -> Vec<Val> {
        flat(std::slice::from_ref(val))
            .into_iter()
            .map(|one| match &one {
                // 'auth:web,api' of version 5
                Val::Str(text) => {
                    let (name, rest) = text.split_once(':').unwrap_or((text.as_ref(), ""));
                    let options: Vec<Val> = rest
                        .split(',')
                        .filter(|g| !g.is_empty())
                        .map(Val::str)
                        .collect();
                    self.adonis_named(name, Some(Val::list(options)))
                }
                Val::Func(_) | Val::Class(_) => hook_of(one.clone(), self.exchange("adonis")),
                _ => one,
            })
            .collect()
    }

    fn adonis_names(&self, table: &Val) {
        for (name, run) in table.entries() {
            self.shared
                .borrow_mut()
                .insert(format!("adonis:named:{name}"), run);
        }
    }

    fn adonis_named(&self, name: &str, options: Option<Val>) -> Val {
        let run = self
            .shared
            .borrow()
            .get(&format!("adonis:named:{name}"))
            .cloned();
        let mut args = self.exchange("adonis");
        args.push(options.unwrap_or(Val::Nothing));
        match run {
            Some(run) => hook_of(run, args),
            // Kept by its name, which may say that it is a login.
            None => Val::call(Val::ext("%adonis", &[name]), Vec::new(), Vec::new(), None),
        }
    }

    // ----- Handlers -----

    /// The function behind [Controller, 'method'] or 'Controller.method'.
    pub fn adonis_handler(&self, val: &Val, route: &Flat) -> Val {
        let (class, method) = match val {
            Val::List(items) => {
                let items = items.borrow().clone();
                let method = items
                    .get(1)
                    .and_then(Val::as_str)
                    .unwrap_or_else(|| "handle".to_owned());
                let class = match items.first() {
                    Some(Val::Str(text)) => self.adonis_controller(text, route),
                    Some(other) => self.adonis_class(other),
                    None => None,
                };
                (class, method)
            }
            Val::Str(text) => {
                let (name, method) = text.rsplit_once('.').unwrap_or((text.as_ref(), "handle"));
                (self.adonis_controller(name, route), method.to_owned())
            }
            Val::Class(class) => (Some(Rc::clone(class)), "handle".to_owned()),
            other => return other.clone(),
        };
        let Some(class) = class else {
            return Val::Nothing;
        };
        match class.find_method(&method) {
            Some(func) => {
                let owner = self.stand_in(&class);
                bind(&func, owner)
            }
            None => Val::Nothing,
        }
    }

    /// A controller, also one that is imported when it is needed.
    fn adonis_class(&self, val: &Val) -> Option<Rc<Class>> {
        self.deeper(None, || self.adonis_class_in(val))
    }

    fn adonis_class_in(&self, val: &Val) -> Option<Rc<Class>> {
        match val {
            Val::Class(class) => Some(Rc::clone(class)),
            Val::Func(func) => {
                let made = self.call_func(func, Vec::new(), None, None);
                match made {
                    Val::Func(_) => None,
                    other => self.adonis_class(&other),
                }
            }
            Val::Module(id) => match self.export_of(*id, "default")? {
                Val::Class(class) => Some(class),
                _ => None,
            },
            Val::Map(map) => self.adonis_class(&map.get("default")?),
            _ => None,
        }
    }

    fn adonis_controller(&self, name: &str, route: &Flat) -> Option<Rc<Class>> {
        let from = &route.route.file;
        let space = route
            .chain
            .iter()
            .rev()
            .find_map(|r| r.prop("%namespace"))
            .and_then(|n| n.as_str())
            .unwrap_or_else(|| "App/Controllers/Http".to_owned());
        let full = if name.starts_with('#') || name.starts_with("App/") {
            name.to_owned()
        } else {
            format!("{space}/{name}")
        };
        let file = match self.project.resolve(&full, from) {
            Target::File(file) => Some(file),
            Target::Library(_) => {
                let home = self
                    .project
                    .package_of(from)
                    .map(|(dir, _)| dir.clone())
                    .unwrap_or_default();
                let below = full.replacen("App/", "app/", 1);
                self.project
                    .file(format!("{home}/{below}").trim_start_matches('/'))
            }
        }?;
        let module = self.load(&file)?;
        self.adonis_class(&Val::Module(module.id))
    }

    /// Types that where() gives to parameters.
    pub fn adonis_types(&self, route: &Flat, forms: &[Form]) -> Vec<Form> {
        let mut out = forms.to_vec();
        for form in &mut out {
            for name in super::ops::names_of(&form.path) {
                if !form.types.iter().any(|(n, _)| *n == name) {
                    form.types.push((name, string_schema()));
                }
            }
            let mut demanded = Vec::new();
            for (name, schema) in &mut form.types {
                let rule = route
                    .chain
                    .iter()
                    .rev()
                    .find_map(|r| r.prop(&format!("where:{name}")));
                let Some(rule) = rule else { continue };
                let cast = match rule.entry("cast") {
                    Some(cast) => {
                        let text = Val::shaped(string_schema());
                        Some(self.call_val(&cast, vec![text], None))
                    }
                    // The matchers that come with the router.
                    None => rule
                        .as_sym()
                        .and_then(|s| s.ty.as_ref())
                        .map(|_| rule.clone()),
                };
                if let Some(cast) = cast {
                    let mut shared = self.shared.borrow_mut();
                    let table = shared
                        .entry("local:%casts".to_owned())
                        .or_insert_with(|| Val::map(Vec::new()));
                    if let Val::Map(table) = table {
                        table.set(name, cast);
                    }
                }
                let rule = rule.entry("match").unwrap_or(rule);
                match &rule {
                    Val::Regex(text) | Val::Str(text) => {
                        demanded.push((name.clone(), text.to_string()));
                        if let Some(known) = regex_schema(text) {
                            *schema = known;
                        }
                    }
                    other => {
                        if let Some(crate::langs::script::value::Ty::Schema(known)) =
                            other.as_sym().and_then(|s| s.ty.as_ref())
                        {
                            *schema = Value::clone(known);
                            let word = known.get("format").or(known.get("type"));
                            if let Some(word) = word.and_then(Value::as_str) {
                                demanded.push((name.clone(), word.to_owned()));
                            }
                        }
                    }
                }
            }
            form.patterns.extend(demanded);
        }
        out
    }

    // ----- Login -----

    /// The auth middleware of an application. False when a class is not one.
    pub fn adonis_auth(&self, class: &Rc<Class>, options: Option<&Val>, way: &mut Way) -> bool {
        let code = class.nd.text();
        let asks = ["authenticateUsing", "auth.authenticate", ".authenticate("]
            .iter()
            .any(|w| code.contains(w));
        let looks = code.contains("auth.use(") || code.contains("auth.check");
        let throws = code.contains("throw ") || code.contains("AuthenticationException");
        if !asks && !looks {
            return false;
        }
        let named = match options {
            Some(Val::List(_)) => options.cloned(),
            Some(other) => other.entry("guards"),
            None => None,
        };
        let schemes = self.adonis_schemes(&named.unwrap_or(Val::Nothing));
        if !asks && !throws {
            // Silent: it only fills in who the caller is.
            way.offered.extend(schemes);
            return true;
        }
        if schemes.is_empty() {
            way.add(Auth::Unknown);
        } else {
            way.add(super::login::any(&schemes, false));
        }
        way.record.reply(Some(401), None, Some(unknown_schema()));
        way.record.denies = false;
        true
    }

    /// What the guards of config/auth.ts ask for.
    pub fn adonis_schemes(&self, named: &Val) -> Vec<Scheme> {
        let config = |name: &str| -> Val {
            for (dir, _) in &self.project.packages {
                let path = format!("{dir}/config/{name}");
                let Some(rel) = self.project.file(path.trim_start_matches('/')) else {
                    continue;
                };
                let Some(module) = self.load(&rel) else {
                    continue;
                };
                let Some(val) = self.export_of(module.id, "default") else {
                    continue;
                };
                if let Some((_, args, _)) = val.as_call() {
                    return args.first().cloned().unwrap_or(Val::Nothing);
                }
                return val;
            }
            Val::Nothing
        };
        let auth = config("auth");
        let guards = auth.entry("guards").unwrap_or(Val::Nothing);
        let mut names: Vec<String> = named.items().iter().filter_map(Val::as_str).collect();
        if names.is_empty() {
            let default = auth.entry("default").or_else(|| auth.entry("guard"));
            names.extend(default.and_then(|d| d.as_str()));
        }
        let mut out: Vec<Scheme> = Vec::new();
        for name in names {
            let Some(guard) = guards.entry(&name) else {
                continue;
            };
            let driver = guard
                .entry("driver")
                .and_then(|d| d.as_str())
                .unwrap_or_else(|| guard.words());
            let scheme = match driver.to_ascii_lowercase() {
                d if d.contains("session") => {
                    let cookie = config("session")
                        .entry("cookieName")
                        .and_then(|c| c.as_str())
                        .unwrap_or_else(|| "adonis-session".to_owned());
                    Scheme::Cookie(cookie)
                }
                d if d.contains("basic") => Scheme::Basic,
                d if d.contains("token") || d == "oat" || d.contains("jwt") => Scheme::Bearer,
                _ => continue,
            };
            if !out.contains(&scheme) {
                out.push(scheme);
            }
        }
        out
    }
}

/// The singular Adonis makes of a resource name, for the regular forms.
fn singular(word: &str) -> String {
    if let Some(stem) = word.strip_suffix("ies") {
        return format!("{stem}y");
    }
    for ending in ["sses", "xes", "ches", "shes", "zes"] {
        if word.ends_with(ending) {
            return word[..word.len() - 2].to_owned();
        }
    }
    match word {
        "people" => "person".to_owned(),
        "children" => "child".to_owned(),
        _ if word.ends_with("ss") || word.ends_with("us") => word.to_owned(),
        _ => word.strip_suffix('s').unwrap_or(word).to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::singular;

    #[test]
    fn names_of_parents() {
        assert_eq!(singular("crates"), "crate");
        assert_eq!(singular("berries"), "berry");
        assert_eq!(singular("boxes"), "box");
        assert_eq!(singular("status"), "status");
    }
}
