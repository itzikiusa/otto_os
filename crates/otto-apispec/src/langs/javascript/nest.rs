//! Controllers: NestJS, and other libraries that mark classes and methods.

use std::rc::Rc;

use serde_json::{json, Value};

use super::handler::status_word;
use super::interp::Js;
use super::login::Way;
use super::ops::{Info, Kind};
use super::routers::{flat, verb};
use super::versions::{gather, Condition};
use crate::ast::Nd;
use crate::langs::script::graph::PathText;
use crate::langs::script::record::{string_schema, Record};
use crate::langs::script::value::{Class, Func, Http, Slot, Val};
use crate::model::{is_unknown_schema, unknown_schema, Auth, Op, Reply};

/// An application made with NestFactory, with its settings.
pub(super) struct NestApp {
    /// Tells the application apart from others. The value itself is kept, or
    /// another one could get its address.
    value: Val,
    root: Val,
    prefix: PathText,
    exclude: Vec<Val>,
    versioning: Option<Val>,
    guards: Vec<Val>,
    /// Whether it waits for requests. One that only hands out settings, or is
    /// closed again, does not.
    listens: bool,
}

/// A decorator: library, name and arguments.
struct Mark {
    pkg: String,
    word: String,
    args: Vec<Val>,
}

struct Consumer {
    apply: Vec<Val>,
    exclude: Vec<Val>,
    targets: Vec<Val>,
}

/// Where the version of a request is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Versioning {
    Path,
    Header,
    MediaType,
    Custom,
}

/// The type given to enableVersioning; the path is the default.
fn version_kind(options: &Val) -> Versioning {
    let kind = options.entry("type").and_then(|t| {
        t.ext_name()
            .map(|(_, n)| n)
            .or_else(|| t.as_int().map(|i| i.to_string()))
    });
    match kind.as_deref().map(|k| k.rsplit('.').next().unwrap_or(k)) {
        None | Some("URI" | "0") => Versioning::Path,
        Some("HEADER" | "1") => Versioning::Header,
        Some("MEDIA_TYPE" | "2") => Versioning::MediaType,
        Some(_) => Versioning::Custom,
    }
}

fn is_neutral(version: &Val) -> bool {
    version
        .ext_name()
        .is_some_and(|(_, n)| n.ends_with("VERSION_NEUTRAL"))
}

/// What holds for all controllers of an application.
#[derive(Default)]
struct Around {
    prefix: Option<PathText>,
    exclude: Vec<Val>,
    versioning: Option<Val>,
    guards: Vec<Val>,
    consumers: Vec<Consumer>,
}

struct Module {
    class: Rc<Class>,
    controllers: Vec<Rc<Class>>,
}

/// if (prefix) { app.setGlobalPrefix(prefix); }
fn only_if_set(call: &Nd) -> bool {
    let Some(asked) = call
        .field("arguments")
        .and_then(|a| a.kids().first().cloned())
    else {
        return false;
    };
    let mut up = call.parent();
    for _ in 0..5 {
        let Some(nd) = up else { return false };
        let condition = match nd.kind() {
            "if_statement" => nd.field("condition"),
            "binary_expression" => nd.field("left"),
            "arrow_function" | "function_declaration" | "method_definition" => return false,
            _ => None,
        };
        if condition.is_some_and(|c| c.text().contains(asked.text())) {
            return true;
        }
        up = nd.parent();
    }
    false
}

impl Js {
    // ----- Settings of the application -----

    /// Calls on what NestFactory.create gave, and on the middleware consumer.
    pub fn nest_app_call(
        &self,
        of: &Val,
        name: &str,
        args: &[Val],
        at: Option<&Nd>,
    ) -> Option<Val> {
        let (pkg, start) = of.origin()?;
        if pkg == "@nestjs/common" && start == "%consumer" {
            if name == "forRoutes" {
                let mut consumer = Consumer {
                    apply: Vec::new(),
                    exclude: Vec::new(),
                    targets: flat(args),
                };
                let mut link = of.clone();
                while let Some((inner, given)) =
                    link.as_call().map(|(o, a, _)| (o.clone(), a.to_vec()))
                {
                    let Some((next, word)) = inner.as_member() else {
                        break;
                    };
                    match word {
                        "apply" => consumer.apply = flat(&given),
                        "exclude" => consumer.exclude = flat(&given),
                        _ => {}
                    }
                    link = next.clone();
                }
                let packed = Val::map(vec![
                    ("apply".to_owned(), Val::list(consumer.apply)),
                    ("exclude".to_owned(), Val::list(consumer.exclude)),
                    ("targets".to_owned(), Val::list(consumer.targets)),
                ]);
                let mut shared = self.shared.borrow_mut();
                let list = shared
                    .entry("nest:consumers".to_owned())
                    .or_insert_with(|| Val::list(Vec::new()));
                if let Val::List(items) = list {
                    items.borrow_mut().push(packed);
                }
                return Some(Val::ext("@nestjs/common", &["%consumer"]));
            }
            return Some(Val::call(
                Val::member(of.clone(), name, at),
                args.to_vec(),
                Vec::new(),
                at,
            ));
        }
        // reflector.getAllAndOverride(KEY, [...]) while a guard runs
        if self.following() && matches!(name, "get" | "getAllAndOverride" | "getAllAndMerge") {
            if let Some(val) = self.metadata(args.first()) {
                return Some(val);
            }
        }
        if pkg != "@nestjs/core" || !start.starts_with("NestFactory.create") {
            return None;
        }
        let key = of.address();
        let (_, given, _) = of.as_call()?;
        let mut apps = self.nest.borrow_mut();
        let index = match apps.iter().position(|a| a.value.address() == key) {
            Some(index) => index,
            None => {
                apps.push(NestApp {
                    value: of.clone(),
                    root: given.first().cloned().unwrap_or(Val::Nothing),
                    prefix: Ok(String::new()),
                    exclude: Vec::new(),
                    versioning: None,
                    guards: Vec::new(),
                    listens: false,
                });
                apps.len() - 1
            }
        };
        let app = &mut apps[index];
        match name {
            "setGlobalPrefix" => {
                if let Some(prefix) = args.first() {
                    let text = self.path_text(prefix);
                    // Without the setting there is no prefix, and the routes stay.
                    if text.is_err() && at.is_some_and(only_if_set) {
                        self.notes.borrow_mut().insert(
                            "All routes get a prefix here if a setting is there; they are listed without it."
                                .to_owned(),
                        );
                    } else {
                        app.prefix = text;
                    }
                }
                if let Some(exclude) = args.get(1).and_then(|o| o.entry("exclude")) {
                    app.exclude = exclude.items();
                }
            }
            "enableVersioning" => {
                app.versioning = Some(
                    args.first()
                        .cloned()
                        .unwrap_or_else(|| Val::map(Vec::new())),
                );
            }
            "useGlobalGuards" => app.guards.extend(flat(args)),
            "listen" | "listenAsync" => app.listens = true,
            "get" | "resolve" => {
                let root = app.root.clone();
                drop(apps);
                self.nest_settings(&root);
                let given = args.first().and_then(|key| self.nest_given(key));
                return Some(given.unwrap_or_else(|| Val::opaque(at)));
            }
            "getHttpAdapter" | "getHttpServer" => return Some(Val::opaque(at)),
            _ => {}
        }
        Some(of.clone())
    }

    /// The value SetMetadata stored under a key on the route being followed.
    /// None when the call is not about metadata.
    fn metadata(&self, key: Option<&Val>) -> Option<Val> {
        if !self.shared.borrow().contains_key("local:%meta") {
            return None;
        }
        let key = super::eval::entry_key(key?);
        Some(
            self.shared
                .borrow()
                .get(&format!("local:meta:{key}"))
                .cloned()
                .unwrap_or(Val::Nothing),
        )
    }

    // ----- Decorators -----

    fn marks(&self, vals: &[(Val, u32)]) -> Vec<Mark> {
        let mut out = Vec::new();
        for (val, _) in vals {
            self.mark(val, &mut out, 0);
        }
        out
    }

    fn mark(&self, val: &Val, out: &mut Vec<Mark>, depth: u32) {
        let (of, args) = match val.as_call() {
            Some((of, args, _)) => (of.clone(), args.to_vec()),
            None => (val.clone(), Vec::new()),
        };
        let Some((pkg, name)) = of.ext_name() else {
            // param.query.string('page') and Reflector.createDecorator()
            if let Some((pkg, start)) = of.origin() {
                let word = match of.as_member() {
                    Some((_, member)) => format!("{start}.{member}"),
                    None => start,
                };
                out.push(Mark {
                    pkg: pkg.to_owned(),
                    word,
                    args,
                });
            }
            return;
        };
        if name.ends_with("applyDecorators") && depth < 6 {
            for one in flat(&args) {
                self.mark(&one, out, depth + 1);
            }
            return;
        }
        out.push(Mark {
            pkg: pkg.to_owned(),
            word: name,
            args,
        });
    }

    // ----- Modules -----

    /// Every operation of the controllers in the repository.
    /// The second list is what decorators of the repository itself look like,
    /// which only counts when their own code did not register it.
    pub fn controllers(&self) -> (Vec<Op>, Vec<Op>) {
        let mut own = Vec::new();
        let classes = self.classes.borrow().clone();
        let mut out = Vec::new();
        let mut done: Vec<usize> = Vec::new();
        self.learn_strategies(&classes);
        let mut apps = std::mem::take(&mut *self.nest.borrow_mut());
        // The same module may be started twice; the one that listens counts.
        apps.sort_by_key(|a| !a.listens);
        for app in &apps {
            let (Some(root), given) = self.module_made(&app.root) else {
                continue;
            };
            let mut around = Around {
                prefix: Some(app.prefix.clone()),
                exclude: app.exclude.clone(),
                versioning: app.versioning.clone(),
                guards: app.guards.clone(),
                consumers: Vec::new(),
            };
            let ops = self.nest_modules(&root, given, &mut around, &mut done);
            out.extend(self.by_condition(ops));
        }
        if apps.is_empty() {
            // Without a visible start every module nobody imports is one.
            for root in self.loose_modules(&classes) {
                let mut around = Around::default();
                out.extend(self.nest_modules(&root, Val::Nothing, &mut around, &mut done));
            }
        }
        for class in &classes {
            let id = Val::Class(Rc::clone(class)).address();
            if done.contains(&id) {
                continue;
            }
            let marks = self.marks(&class.decorators);
            let Some(mark) = marks.iter().find(|m| is_controller(m)) else {
                if self.bare_controller(class) {
                    out.extend(self.controller(class, &Around::default(), ""));
                }
                continue;
            };
            if mark.pkg == "@nestjs/common" {
                if !apps.is_empty() && self.has_routes(class) {
                    self.look_at(
                        &class.nd.f.rel,
                        class.nd.line(),
                        &class.name,
                        "This controller belongs to no module that is part of the application.",
                    );
                } else {
                    out.extend(self.controller(class, &Around::default(), ""));
                }
                continue;
            }
            let prefix = self.outer_prefix(class, &mark.pkg);
            let around = Around {
                prefix: Some(prefix),
                ..Around::default()
            };
            let found = self.controller(class, &around, "");
            if mark.pkg == "%local" {
                own.extend(found);
            } else {
                out.extend(found);
            }
        }
        (out, own)
    }

    /// One operation for the methods that only differ in their version.
    fn by_condition(&self, ops: Vec<Op>) -> Vec<Op> {
        let conditions = self.conditions.borrow();
        let paired = ops
            .into_iter()
            .map(|op| {
                let key = (op.method.clone(), op.path.clone(), op.file.clone(), op.line);
                let condition = conditions.get(&key).cloned().unwrap_or_default();
                (op, condition)
            })
            .collect();
        gather(paired)
    }

    /// The version of a method, when it does not travel in the path.
    fn version_asked(&self, around: &Around, version: Option<&Val>, info: &mut Info) -> Condition {
        let Some(options) = &around.versioning else {
            return Condition::default();
        };
        let kind = version_kind(options);
        if kind == Versioning::Path {
            return Condition::default();
        }
        let version = version
            .cloned()
            .or_else(|| options.entry("defaultVersion"))
            .unwrap_or(Val::Nothing);
        let mut needed = true;
        let mut versions = Vec::new();
        for v in version.items() {
            if is_neutral(&v) {
                needed = false;
                continue;
            }
            versions.push(
                v.display()
                    .unwrap_or_else(|| "one known at run time".to_owned()),
            );
        }
        if versions.is_empty() {
            return Condition::default();
        }
        let text = |key: &str| options.entry(key).and_then(|v| v.as_str());
        let header = if kind == Versioning::Header {
            text("header")
        } else {
            None
        };
        match kind {
            Versioning::MediaType => info.notes.push(format!(
                "The version is part of the Accept header, after {}.",
                text("key").unwrap_or_else(|| "a key".to_owned())
            )),
            _ if header.is_none() => info
                .notes
                .push("The code decides from the request which version is asked for.".to_owned()),
            _ => {}
        }
        Condition {
            versions,
            header,
            needed,
            ..Condition::default()
        }
    }

    /// The controllers of LoopBack are classes without a mark of their own.
    fn bare_controller(&self, class: &Rc<Class>) -> bool {
        let methods = class.methods.borrow().clone();
        methods.iter().any(|(_, f)| {
            self.marks(&f.decorators)
                .iter()
                .any(|m| m.pkg.starts_with("@loopback/") && route_mark(m).is_some())
        })
    }

    fn has_routes(&self, class: &Rc<Class>) -> bool {
        class.line_up().iter().any(|c| {
            c.methods.borrow().iter().any(|(_, f)| {
                self.marks(&f.decorators)
                    .iter()
                    .any(|m| route_mark(m).is_some())
            })
        })
    }

    /// Prefixes that other libraries set for all controllers.
    fn outer_prefix(&self, class: &Rc<Class>, pkg: &str) -> PathText {
        let known = self.shared.borrow().get(&format!("prefix:{pkg}")).cloned();
        if let Some(prefix) = known {
            return self.path_text(&prefix);
        }
        if pkg.starts_with("@tsoa/") || pkg == "tsoa" {
            for (rel, config) in &self.project.json {
                if rel.ends_with("tsoa.json") {
                    let base = config
                        .get("routes")
                        .and_then(|r| r.get("basePath"))
                        .and_then(Value::as_str);
                    if let Some(base) = base {
                        return Ok(format!("/{}", base.trim_matches('/')));
                    }
                }
            }
        }
        if pkg.starts_with("@tsed/") {
            for other in self.classes.borrow().iter() {
                for mark in self.marks(&other.decorators) {
                    if !mark.word.ends_with("Configuration")
                        && !mark.word.ends_with("ServerSettings")
                    {
                        continue;
                    }
                    let Some(mounts) = mark.args.first().and_then(|a| a.entry("mount")) else {
                        continue;
                    };
                    let entries = mounts.entries();
                    for (path, what) in &entries {
                        let listed = what.items().iter().any(|v| match v {
                            Val::Class(c) => Rc::ptr_eq(c, class),
                            _ => false,
                        });
                        if listed || entries.len() == 1 {
                            return Ok(path.clone());
                        }
                    }
                }
            }
        }
        Ok(String::new())
    }

    /// PrometheusModule.register(): the routes come from the library.
    fn unread_module(&self, class: &Rc<Class>, one: &Val) {
        let made = one.as_call().map_or(one, |(of, _, _)| of);
        let Some((pkg, name)) = made.ext_name() else {
            return;
        };
        let known = matches!(
            pkg,
            "@willsoto/nestjs-prometheus"
                | "@nestjs/graphql"
                | "@nestjs/serve-static"
                | "@bull-board/nestjs"
                | "@adminjs/nestjs"
                | "@thallesp/nestjs-better-auth"
        );
        if known && !name.contains("forFeature") {
            self.look_at(
                &class.nd.f.rel,
                class.nd.line(),
                &name,
                "This library adds routes of its own, which are not listed.",
            );
        }
    }

    fn module_class(&self, val: &Val) -> Option<Rc<Class>> {
        self.module_made(val).0
    }

    /// The class of an entry of "imports", with the settings it was given.
    pub(super) fn module_made(&self, val: &Val) -> (Option<Rc<Class>>, Val) {
        self.deeper((None, Val::Nothing), || self.module_made_in(val))
    }

    fn module_made_in(&self, val: &Val) -> (Option<Rc<Class>>, Val) {
        match val {
            Val::Class(class) => (Some(Rc::clone(class)), Val::Nothing),
            Val::Map(map) => match map.get("module") {
                Some(inner) => (self.module_class(&inner), val.clone()),
                None => (None, Val::Nothing),
            },
            Val::Func(func) => {
                let made = self.call_func(func, Vec::new(), None, None);
                self.module_made(&made)
            }
            Val::Sym(_) => {
                // forwardRef(() => OtherModule), and
                // ConditionalModule.registerWhen(OtherModule, 'USE_OTHER')
                let Some((of, args, _)) = val.as_call() else {
                    return (None, Val::Nothing);
                };
                let chosen = of
                    .ext_name()
                    .is_some_and(|(_, n)| n.ends_with(".registerWhen"));
                match args.first() {
                    Some(func @ Val::Func(_)) => self.module_made(func),
                    Some(inner) if chosen => self.module_made(inner),
                    _ => (None, Val::Nothing),
                }
            }
            _ => (None, Val::Nothing),
        }
    }

    /// The settings of a module: those of its decorator and, for a dynamic
    /// module, those it was imported with.
    pub(super) fn module_meta(&self, class: &Rc<Class>, given: &Val) -> Vec<Val> {
        let mut out: Vec<Val> = self
            .marks(&class.decorators)
            .into_iter()
            .filter(|m| m.word.ends_with("Module") && m.pkg == "@nestjs/common")
            .filter_map(|m| m.args.into_iter().next())
            .collect();
        if let Val::Map(_) = given {
            out.push(given.clone());
        }
        out
    }

    fn loose_modules(&self, classes: &[Rc<Class>]) -> Vec<Rc<Class>> {
        let mut imported: Vec<usize> = Vec::new();
        let mut modules = Vec::new();
        for class in classes {
            let metas = self.module_meta(class, &Val::Nothing);
            if metas.is_empty() {
                continue;
            }
            modules.push(Rc::clone(class));
            for meta in metas {
                for one in flat(&[meta.entry("imports").unwrap_or(Val::Nothing)]) {
                    if let Some(inner) = self.module_class(&one) {
                        imported.push(Val::Class(inner).address());
                    }
                }
            }
        }
        modules.retain(|m| !imported.contains(&Val::Class(Rc::clone(m)).address()));
        modules
    }

    fn nest_modules(
        &self,
        root: &Rc<Class>,
        given: Val,
        around: &mut Around,
        done: &mut Vec<usize>,
    ) -> Vec<Op> {
        let mut queue: Vec<(Rc<Class>, Val)> = vec![(Rc::clone(root), given)];
        let mut seen: Vec<usize> = Vec::new();
        let mut modules: Vec<Module> = Vec::new();
        let mut paths: Vec<(usize, PathText)> = Vec::new();
        while !queue.is_empty() {
            let (class, given) = queue.remove(0);
            let id = Val::Class(Rc::clone(&class)).address();
            let again = seen.contains(&id);
            if again && !matches!(given, Val::Map(_)) || seen.len() > 5_000 {
                continue;
            }
            seen.push(id);
            let mut controllers: Vec<Rc<Class>> = Vec::new();
            for meta in self.module_meta(&class, &given) {
                for one in flat(&[meta.entry("controllers").unwrap_or(Val::Nothing)]) {
                    if let Val::Class(controller) = one {
                        controllers.push(controller);
                    }
                }
                for one in flat(&[meta.entry("providers").unwrap_or(Val::Nothing)]) {
                    let token = one
                        .entry("provide")
                        .and_then(|p| p.ext_name().map(|(_, n)| n));
                    if token.is_some_and(|t| t.ends_with("APP_GUARD")) {
                        let guard = one
                            .entry("useClass")
                            .or_else(|| one.entry("useValue"))
                            .or_else(|| one.entry("useExisting"))
                            .or_else(|| match one.entry("useFactory") {
                                Some(make @ Val::Func(_)) => {
                                    Some(self.call_val(&make, Vec::new(), None))
                                }
                                _ => None,
                            });
                        around.guards.extend(guard);
                    }
                }
                for one in flat(&[meta.entry("imports").unwrap_or(Val::Nothing)]) {
                    let table = one.as_call().and_then(|(of, args, _)| {
                        let (_, name) = of.ext_name()?;
                        (name.starts_with("RouterModule.")).then(|| args.to_vec())
                    });
                    if let Some(args) = table {
                        for entry in flat(&args) {
                            self.module_paths(&entry, &Ok(String::new()), &mut paths);
                        }
                        continue;
                    }
                    self.unread_module(&class, &one);
                    if let (Some(inner), given) = self.module_made(&one) {
                        queue.push((inner, given));
                    }
                }
            }
            if let Some(func) = class.find_method("configure") {
                if !again {
                    let consumer = Val::ext("@nestjs/common", &["%consumer"]);
                    let this = self.stand_in(&class);
                    self.call_func(&func, vec![consumer], Some(this), None);
                }
            }
            modules.push(Module { class, controllers });
        }
        let packed = self.shared.borrow_mut().remove("nest:consumers");
        for one in packed.map(|p| p.items()).unwrap_or_default() {
            let list = |key: &str| one.entry(key).map(|l| l.items()).unwrap_or_default();
            around.consumers.push(Consumer {
                apply: list("apply"),
                exclude: list("exclude"),
                targets: list("targets"),
            });
        }
        let mut out = Vec::new();
        for module in &modules {
            let id = Val::Class(Rc::clone(&module.class)).address();
            let below = paths.iter().find(|(m, _)| *m == id).map(|(_, p)| p.clone());
            let below = match below {
                Some(Ok(path)) => path,
                Some(Err(code)) => {
                    for controller in &module.controllers {
                        self.look_at(
                            &controller.nd.f.rel,
                            controller.nd.line(),
                            &code,
                            "The path of the module is only known at run time.",
                        );
                    }
                    continue;
                }
                None => String::new(),
            };
            for controller in &module.controllers {
                let id = Val::Class(Rc::clone(controller)).address();
                if done.contains(&id) {
                    continue;
                }
                done.push(id);
                out.extend(self.controller(controller, around, &below));
            }
        }
        out
    }

    /// RouterModule.register([{ path, module, children }])
    fn module_paths(&self, entry: &Val, base: &PathText, out: &mut Vec<(usize, PathText)>) {
        self.deeper((), || self.module_paths_in(entry, base, out))
    }

    fn module_paths_in(&self, entry: &Val, base: &PathText, out: &mut Vec<(usize, PathText)>) {
        if let Val::Class(_) = entry {
            out.push((entry.address(), base.clone()));
            return;
        }
        let own = match entry.entry("path") {
            Some(path) => match (base, self.path_text(&path)) {
                (Ok(a), Ok(b)) => Ok(join(a, &b)),
                (Err(a), _) => Err(a.clone()),
                (_, Err(b)) => Err(b),
            },
            None => base.clone(),
        };
        if let Some(class) = entry.entry("module").and_then(|m| self.module_class(&m)) {
            out.push((Val::Class(class).address(), own.clone()));
        }
        for child in entry
            .entry("children")
            .map(|c| c.items())
            .unwrap_or_default()
        {
            self.module_paths(&child, &own, out);
        }
    }

    // ----- One controller -----

    fn controller(&self, class: &Rc<Class>, around: &Around, module_path: &str) -> Vec<Op> {
        let marks = self.marks(&class.decorators);
        let mark = marks.iter().find(|m| is_controller(m));
        if mark.is_none() && !self.bare_controller(class) {
            return Vec::new();
        }
        let first = mark
            .and_then(|m| m.args.first().cloned())
            .unwrap_or(Val::Nothing);
        let (path, version) = match &first {
            Val::Map(_) => (
                first.entry("path").unwrap_or(Val::Nothing),
                first.entry("version"),
            ),
            other => (other.clone(), None),
        };
        let version = version.or_else(|| {
            marks
                .iter()
                .find(|m| m.word == "Version")
                .and_then(|m| m.args.first().cloned())
        });
        let paths = self.mark_paths(&path);
        let mut out = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        for owner in class.line_up() {
            let methods = owner.methods.borrow().clone();
            for (name, func) in methods {
                if seen.contains(&name) {
                    continue;
                }
                seen.push(name);
                let own = self.marks(&func.decorators);
                for route in own.iter().filter(|m| route_mark(m).is_some()) {
                    let nest = route.pkg == "@nestjs/common";
                    let line = func
                        .decorators
                        .first()
                        .map_or_else(|| func.nd.line(), |(_, l)| *l);
                    let base = Info {
                        framework: if nest { "nestjs" } else { "generic" }.to_owned(),
                        file: func.nd.f.rel.clone(),
                        line,
                        handler: format!("{}.{}", class.name, func.name),
                        ..Info::default()
                    };
                    let subs = self.route_paths(route);
                    for controller_path in &paths {
                        for sub in &subs {
                            let method_version = own
                                .iter()
                                .find(|m| m.word == "Version")
                                .and_then(|m| m.args.first().cloned())
                                .or_else(|| version.clone());
                            let full = self.full_paths(
                                around,
                                module_path,
                                controller_path,
                                sub,
                                method_version.as_ref(),
                                route,
                            );
                            for full in full {
                                match full {
                                    Ok(path) => {
                                        let mut info = base.clone();
                                        let condition = self.version_asked(
                                            around,
                                            method_version.as_ref(),
                                            &mut info,
                                        );
                                        let ops = self.as_one(|| {
                                            self.controller_op(
                                                class, &func, &marks, &own, route, around, &path,
                                                info,
                                            )
                                        });
                                        self.keep_condition(&ops, &condition);
                                        out.extend(ops);
                                    }
                                    Err(code) => self.look_at(
                                        &base.file,
                                        base.line,
                                        &code,
                                        "The path is only known at run time.",
                                    ),
                                }
                            }
                        }
                    }
                }
            }
        }
        out
    }

    fn keep_condition(&self, ops: &[Op], condition: &Condition) {
        if condition.versions.is_empty() {
            return;
        }
        let mut conditions = self.conditions.borrow_mut();
        for op in ops {
            let key = (op.method.clone(), op.path.clone(), op.file.clone(), op.line);
            conditions.insert(key, condition.clone());
        }
    }

    fn mark_paths(&self, val: &Val) -> Vec<PathText> {
        self.deeper(Vec::new(), || self.mark_paths_in(val))
    }

    fn mark_paths_in(&self, val: &Val) -> Vec<PathText> {
        match val {
            Val::Nothing => vec![Ok(String::new())],
            Val::List(items) => {
                let items = items.borrow().clone();
                items.iter().map(|v| self.path_text(v)).collect()
            }
            Val::Map(map) => match map.get("path") {
                Some(path) => self.mark_paths(&path),
                None => vec![Ok(String::new())],
            },
            other => vec![self.path_text(other)],
        }
    }

    fn route_paths(&self, route: &Mark) -> Vec<PathText> {
        let first = match route.args.first() {
            // An HTTP method first: @Route('GET', '/x')
            Some(Val::Str(text)) if verb(text).is_some() && route.args.len() > 1 => {
                route.args.get(1)
            }
            other => other,
        };
        self.mark_paths(first.unwrap_or(&Val::Nothing))
    }

    /// Prefix, version, module, controller and method put together.
    fn full_paths(
        &self,
        around: &Around,
        module_path: &str,
        controller: &PathText,
        sub: &PathText,
        version: Option<&Val>,
        route: &Mark,
    ) -> Vec<PathText> {
        let plain = match (controller, sub) {
            (Ok(a), Ok(b)) => join(&join(module_path, a), b),
            (Err(a), Err(b)) => return vec![Err(format!("{a} + {b}"))],
            (Err(a), Ok(b)) => return vec![Err(format!("{a} + {b}"))],
            (Ok(a), Err(b)) => return vec![Err(format!("{} + {b}", join(module_path, a)))],
        };
        let method = route_mark(route).map(|(m, _)| m).unwrap_or_default();
        let excluded = around
            .exclude
            .iter()
            .any(|rule| excluded_by(rule, &plain, &method));
        let prefix = match &around.prefix {
            Some(Ok(prefix)) if !excluded => prefix.clone(),
            Some(Err(code)) if !excluded => return vec![Err(format!("{code} + {plain}"))],
            _ => String::new(),
        };
        let Some(options) = &around.versioning else {
            return vec![Ok(join(&prefix, &plain))];
        };
        if version_kind(options) != Versioning::Path {
            return vec![Ok(join(&prefix, &plain))];
        }
        let mark = match options.entry("prefix") {
            Some(Val::Str(text)) => text.to_string(),
            Some(Val::Bool(false)) => String::new(),
            _ => "v".to_owned(),
        };
        let version = version
            .cloned()
            .or_else(|| options.entry("defaultVersion"))
            .unwrap_or(Val::Nothing);
        let versions = version.items();
        if versions.is_empty() {
            return vec![Ok(join(&prefix, &plain))];
        }
        versions
            .iter()
            .map(|v| {
                if is_neutral(v) {
                    return Ok(join(&prefix, &plain));
                }
                match v.display() {
                    Some(text) => Ok(join(&join(&prefix, &format!("{mark}{text}")), &plain)),
                    None => Err(format!("{} + {plain}", super::eval::written(v))),
                }
            })
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn controller_op(
        &self,
        class: &Rc<Class>,
        func: &Rc<Func>,
        class_marks: &[Mark],
        marks: &[Mark],
        route: &Mark,
        around: &Around,
        path: &str,
        mut info: Info,
    ) -> Vec<Op> {
        let Some((method, sse)) = route_mark(route) else {
            return Vec::new();
        };
        // LoopBack and tsoa write {id}; both forms may stand in one path.
        let braces = path.contains('{') && info.framework == "generic";
        let plain = if braces {
            path.replace('{', ":").replace('}', "")
        } else {
            path.to_owned()
        };
        let forms = match self.nest_forms(&info, &plain) {
            Ok(forms) => forms,
            Err(reason) => {
                self.look_at(&info.file, info.line, &format!("{method} {path}"), &reason);
                return Vec::new();
            }
        };
        self.fresh(path);
        *self.method.borrow_mut() = Some(method.clone());
        self.default_notes(path, &mut info);
        // Express sends a string as a page, Fastify as plain text.
        let on_express = info.framework != "nestjs" || !self.on_fastify(&info.file);
        if info.framework == "nestjs" && on_express {
            self.shared
                .borrow_mut()
                .insert("local:%pages".to_owned(), Val::Bool(true));
        }

        // Metadata of the class first; the method wins.
        {
            let mut shared = self.shared.borrow_mut();
            shared.insert("local:%meta".to_owned(), Val::Bool(true));
            for mark in class_marks.iter().chain(marks) {
                let pair = match mark.word.rsplit('.').next().unwrap_or("") {
                    "SetMetadata" => (mark.args.first(), mark.args.get(1)),
                    _ => (None, None),
                };
                if let (Some(key), Some(val)) = pair {
                    let key = super::eval::entry_key(key);
                    shared.insert(format!("local:meta:{key}"), val.clone());
                }
            }
        }

        let mut way = Way::default();
        for consumer in &around.consumers {
            if consumer.covers(class, path, &method) {
                for one in &consumer.apply {
                    self.pass(one, "express", false, &mut way);
                }
            }
        }
        for guard in &around.guards {
            self.guard(guard, &mut way);
        }
        let mut status = if method == "POST" && info.framework == "nestjs" {
            201
        } else {
            200
        };
        let mut declared = Record::default();
        for (mark, on_method) in class_marks
            .iter()
            .map(|m| (m, false))
            .chain(marks.iter().map(|m| (m, true)))
        {
            self.apply_mark(
                mark,
                on_method,
                &mut status,
                &mut declared,
                &mut info,
                &mut way,
            );
        }
        self.doc_of(func, &mut info);

        let kind = Kind {
            family: "express",
            returns: true,
            status,
        };
        let mut args = Vec::new();
        let params = self.recorded(|| {
            self.note(|r| *r = declared.clone());
            for param in self.params_of(&func.nd) {
                let marks = self.marks(&self.decorators(&param.decorators, &func.scope));
                let ty = param.ty.clone();
                let taken = self.parameter(&marks, &param, ty.as_ref(), func);
                args.push(taken);
            }
        });
        let owner = self.stand_in(class);
        let bound = crate::langs::script::value::bind(func, owner);
        let handler = info.handler.clone();
        let mut record = self.run(Some(&bound), kind, params, &mut way, &mut info, Some(args));
        info.handler = handler;
        self.settle_reply(func, status, sse, &mut record, &info);
        self.assemble(&method, &forms, record, &way, info)
    }

    /// Whether Nest runs on Fastify here.
    fn on_fastify(&self, file: &str) -> bool {
        self.project
            .version_of(file, "@nestjs/platform-fastify")
            .is_some()
            && self
                .project
                .version_of(file, "@nestjs/platform-express")
                .is_none()
    }

    /// The reply of a method that hands its answer to the framework.
    fn settle_reply(
        &self,
        func: &Rc<Func>,
        status: i64,
        sse: bool,
        record: &mut Record,
        info: &Info,
    ) {
        if sse {
            record.replies.retain(|r| r.status != Some(status));
            record.reply(
                Some(200),
                Some("text/event-stream".to_owned()),
                Some(string_schema()),
            );
            return;
        }
        if let Some(view) = record.mime.clone().filter(|m| m == "text/html") {
            record.replies.retain(|r| r.status != Some(status));
            record.reply(Some(status), Some(view), Some(string_schema()));
            return;
        }
        let good = record
            .replies
            .iter()
            .any(|r| r.status.is_some_and(|s| s < 400));
        let stated = info
            .replies
            .iter()
            .any(|r| r.status.is_some_and(|s| s < 400));
        if good || stated {
            return;
        }
        // Nothing came back: without a type that is certain only for void.
        let declared = func.nd.field_text("return_type");
        let empty = declared.contains("void") || func.nd.field("return_type").is_none();
        record.reply(Some(status), None, (!empty).then(unknown_schema));
    }

    fn nest_forms(&self, info: &Info, path: &str) -> Result<Vec<super::paths::Form>, String> {
        let modern = info.framework == "nestjs"
            && self
                .project
                .version_of(&info.file, "@nestjs/common")
                .and_then(|v| {
                    v.trim_start_matches(|c: char| !c.is_ascii_digit())
                        .split('.')
                        .next()?
                        .parse::<u32>()
                        .ok()
                })
                .is_some_and(|n| n >= 11);
        let dialect = if modern {
            super::paths::Dialect::Braces
        } else {
            super::paths::Dialect::Colon
        };
        match super::paths::forms(dialect, path) {
            // The older forms still work, Nest rewrites them.
            Err(_) if modern => super::paths::forms(super::paths::Dialect::Colon, path),
            other => other,
        }
    }

    /// What one decorator says about the operation.
    fn apply_mark(
        &self,
        mark: &Mark,
        on_method: bool,
        status: &mut i64,
        declared: &mut Record,
        info: &mut Info,
        way: &mut Way,
    ) {
        let word = mark
            .word
            .rsplit('.')
            .next()
            .unwrap_or(&mark.word)
            .to_owned();
        let first = mark.args.first();
        match word.as_str() {
            "HttpCode" | "SuccessResponse" => {
                if let Some(code) = first.and_then(|v| {
                    v.as_int()
                        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                }) {
                    *status = code;
                }
            }
            "Redirect" => {
                let code = mark.args.get(1).and_then(Val::as_int).unwrap_or(302);
                let words = !self.on_fastify(&info.file);
                declared.replies.push(Reply {
                    status: Some(code),
                    mime: words.then(|| "text/plain".to_owned()),
                    schema: words.then(string_schema),
                    unknown: false,
                });
                info.replies.append(&mut declared.replies);
            }
            "Render" | "View" => declared.mime = Some("text/html".to_owned()),
            "Header" | "Produces" | "ContentType" if on_method => {
                let (key, val) = if word == "Header" {
                    (first.and_then(Val::as_str), mark.args.get(1))
                } else {
                    (Some("content-type".to_owned()), first)
                };
                if key.is_some_and(|k| k.eq_ignore_ascii_case("content-type")) {
                    declared.mime = val
                        .and_then(Val::as_str)
                        .map(|m| super::handler::full_mime(&m));
                }
            }
            "UseGuards" | "UseGuard" => {
                for guard in flat(&mark.args) {
                    self.guard(&guard, way);
                }
            }
            "UseBefore" | "Use" | "UseAuth" | "Middlewares" => {
                for one in flat(&mark.args) {
                    self.pass(&one, "express", true, way);
                }
            }
            // inversify: middleware follows the path
            "controller" | "httpGet" | "httpPost" | "httpPut" | "httpPatch" | "httpDelete"
            | "httpHead" | "all" | "httpMethod" => {
                for one in flat(mark.args.get(1..).unwrap_or_default()) {
                    if one.as_str().is_none() {
                        self.pass(&one, "express", true, way);
                    }
                }
            }
            "Authorized" => way.add(Auth::Unknown),
            "Security" | "authenticate" => {
                let schemes = first.map(|v| match v {
                    Val::Str(name) => Val::list(vec![Val::map(vec![(
                        name.to_string(),
                        Val::list(Vec::new()),
                    )])]),
                    other => Val::list(vec![other.clone()]),
                });
                let login = schemes
                    .and_then(|s| self.security(&s))
                    .unwrap_or(Auth::Unknown);
                way.add(login);
            }
            "UseInterceptors" => {
                for one in flat(&mark.args) {
                    self.upload(&one, declared);
                }
            }
            "ApiTags" | "Tags" => info.say("tags", &Val::list(flat(&mark.args))),
            "ApiOperation" => {
                for (key, val) in first.map(Val::entries).unwrap_or_default() {
                    info.say(&key, &val);
                }
            }
            "Summary" | "summary" => info.summary = first.and_then(Val::as_str),
            "Description" => info.description = first.and_then(Val::as_str),
            "Deprecated" | "ApiDeprecated" => info.deprecated = true,
            "OperationId" => info.operation_id = first.and_then(Val::as_str),
            "ApiConsumes" | "Consumes" => {
                let mimes: Vec<Val> = flat(&mark.args);
                if mimes
                    .iter()
                    .any(|m| m.as_str().is_some_and(|m| m == "multipart/form-data"))
                {
                    self.shared
                        .borrow_mut()
                        .insert("local:%multipart".to_owned(), Val::Bool(true));
                }
            }
            "ApiBody" => {
                let Some(options) = first else { return };
                let (schema, _) = self.option_schema(options, unknown_schema());
                if !is_unknown_schema(&schema) {
                    declared.body("application/json", schema);
                }
                declared.body_optional =
                    matches!(options.entry("required"), Some(Val::Bool(false)));
            }
            "ApiQuery" | "ApiParam" | "ApiHeader" | "ApiCookie" => {
                let slot = match word.as_str() {
                    "ApiQuery" => Slot::Query,
                    "ApiParam" => Slot::Path,
                    "ApiCookie" => Slot::Cookie,
                    _ => Slot::Header,
                };
                let Some(options) = first else { return };
                if let Some(name) = options.entry("name").and_then(|n| n.as_str()) {
                    let (schema, required) = self.option_schema(options, string_schema());
                    let required = required && slot != Slot::Header
                        || matches!(options.entry("required"), Some(Val::Bool(true)));
                    declared.read(slot, &name, schema, required);
                    let text = options.entry("description").and_then(|d| d.as_str());
                    if let Some(read) = declared.reads.last_mut() {
                        read.description = text;
                    }
                }
            }
            "ApiBearerAuth" | "ApiBasicAuth" | "ApiCookieAuth" | "ApiOAuth2" | "ApiSecurity" => {
                let name = first.and_then(Val::as_str);
                let login = match word.as_str() {
                    "ApiBasicAuth" => super::login::any(&[crate::model::Scheme::Basic], false),
                    "ApiBearerAuth" | "ApiOAuth2" => {
                        super::login::any(&[crate::model::Scheme::Bearer], false)
                    }
                    _ => match name.as_deref().and_then(|n| self.scheme_named(n)) {
                        Some(scheme) => super::login::any(&[scheme], false),
                        None => Auth::Unknown,
                    },
                };
                info.security = Some(match info.security.take() {
                    Some(known) => super::login::alternatives(vec![known, login]),
                    None => login,
                });
            }
            word if word.starts_with("Api") && word.ends_with("Response") => {
                self.api_response(word, first, *status, info);
            }
            "Returns" | "Response" if on_method && first.is_some_and(|v| v.as_int().is_some()) => {
                let options = Val::map(vec![(
                    "type".to_owned(),
                    mark.args.get(1).cloned().unwrap_or(Val::Nothing),
                )]);
                let code = first.and_then(Val::as_int);
                self.stated_reply(code, &options, info);
            }
            "get" | "post" | "put" | "patch" | "del" if mark.pkg.starts_with("@loopback/") => {
                if let Some(table) = mark.args.get(1).and_then(|s| s.entry("responses")) {
                    self.replies_by_status(&table, info);
                }
            }
            _ => {}
        }
    }

    fn api_response(&self, word: &str, options: Option<&Val>, default: i64, info: &mut Info) {
        let options = options.cloned().unwrap_or_else(|| Val::map(Vec::new()));
        let middle = word
            .trim_start_matches("Api")
            .trim_end_matches("Response")
            .to_owned();
        let code = if middle.is_empty() {
            match options.entry("status") {
                Some(status) => status.as_int(),
                None => Some(default),
            }
        } else if middle == "Default" {
            None
        } else {
            match status_word(&middle) {
                Some(code) => Some(code),
                None => return,
            }
        };
        self.stated_reply(code, &options, info);
    }

    fn stated_reply(&self, status: Option<i64>, options: &Val, info: &mut Info) {
        let schema = if let Some(content) = options.entry("content") {
            content
                .entries()
                .first()
                .and_then(|(_, e)| e.entry("schema"))
                .map(|s| self.json_schema(&s, 1))
        } else if options.entry("schema").is_some() || options.entry("type").is_some() {
            let (schema, _) = self.option_schema(options, unknown_schema());
            Some(schema).filter(|s| !is_unknown_schema(s))
        } else {
            None
        };
        // Without a type the decorator only gives the status; the method may
        // still tell what is in the reply.
        if schema.is_none() && status.is_none_or(|s| s < 300 && s != 204) {
            return;
        }
        info.replies.push(Reply {
            status,
            mime: schema.is_some().then(|| "application/json".to_owned()),
            schema,
            unknown: false,
        });
    }

    /// FileInterceptor('file') and its relatives.
    fn upload(&self, val: &Val, declared: &mut Record) {
        let Some((of, args, _)) = val.as_call() else {
            return;
        };
        let Some((_, name)) = of.ext_name() else {
            return;
        };
        let file = json!({"type": "string", "format": "binary"});
        let many = json!({"type": "array", "items": file.clone()});
        let field = args.first().and_then(Val::as_str);
        match (name.rsplit('.').next().unwrap_or(&name), field) {
            ("FileInterceptor", Some(field)) => declared.read(Slot::Form, &field, file, false),
            ("FilesInterceptor", Some(field)) => declared.read(Slot::Form, &field, many, false),
            ("FileFieldsInterceptor", _) => {
                for entry in args.first().map(Val::items).unwrap_or_default() {
                    let one = entry.entry("maxCount").and_then(|m| m.as_int()) == Some(1);
                    if let Some(name) = entry.entry("name").and_then(|n| n.as_str()) {
                        let schema = if one { file.clone() } else { many.clone() };
                        declared.read(Slot::Form, &name, schema, false);
                    }
                }
            }
            ("AnyFilesInterceptor" | "NoFilesInterceptor", _) => {
                declared.body("multipart/form-data", unknown_schema());
            }
            _ => return,
        }
        self.shared
            .borrow_mut()
            .insert("local:%multipart".to_owned(), Val::Bool(true));
    }

    // ----- Guards -----

    /// passport strategies that Nest makes from classes.
    fn learn_strategies(&self, classes: &[Rc<Class>]) {
        for class in classes {
            let found = class.bases.iter().find_map(|base| {
                let (of, args, _) = base.as_call()?;
                let (pkg, name) = of.ext_name()?;
                (pkg == "@nestjs/passport" && name.ends_with("PassportStrategy"))
                    .then(|| args.to_vec())
            });
            let Some(args) = found else { continue };
            let Some(strategy) = args.first() else {
                continue;
            };
            let made = self.stand_in(class);
            let options = made
                .entry("%base")
                .and_then(|b| b.as_call().map(|(_, a, _)| a.to_vec()))
                .unwrap_or_default();
            let whole = Val::call(strategy.clone(), options, Vec::new(), None);
            let name = args
                .get(1)
                .and_then(Val::as_str)
                .or_else(|| super::checks::strategy_name(&whole));
            if let Some(name) = name {
                self.shared
                    .borrow_mut()
                    .insert(format!("passport:{name}"), whole);
            }
        }
    }

    /// The strategies AuthGuard('jwt') stands for.
    fn auth_guard(&self, val: &Val) -> Option<Val> {
        let (of, args, _) = val.as_call()?;
        let (pkg, name) = of.ext_name()?;
        if pkg != "@nestjs/passport" || !name.ends_with("AuthGuard") {
            return None;
        }
        Some(Val::call(
            Val::ext("passport", &["authenticate"]),
            args.to_vec(),
            Vec::new(),
            None,
        ))
    }

    /// super.canActivate(context) in a guard built on AuthGuard.
    pub fn base_guard(&self, class: &Rc<Class>) -> Val {
        for owner in class.line_up() {
            for base in &owner.bases {
                if let Some(check) = self.auth_guard(base) {
                    let mut way = Way::default();
                    self.pass(&check, "express", true, &mut way);
                    let auth = way.finish();
                    self.note(|r| {
                        r.absorb(way.record);
                        match auth {
                            Auth::Schemes { any_of, .. } => {
                                r.denies = true;
                                for scheme in any_of.into_iter().flatten() {
                                    r.scheme(scheme);
                                }
                            }
                            Auth::Unknown => r.login_unknown = true,
                            Auth::None => {}
                        }
                    });
                    return Val::Bool(true);
                }
            }
        }
        Val::opaque(None)
    }

    fn guard(&self, val: &Val, way: &mut Way) {
        if let Some(check) = self.auth_guard(val) {
            self.pass(&check, "express", true, way);
            way.record.reply(Some(401), None, Some(unknown_schema()));
            return;
        }
        let class = match val {
            Val::Class(class) => Rc::clone(class),
            Val::Inst(inst) => Rc::clone(&inst.class),
            Val::Func(func) => {
                // A mixin returns the class.
                match self.call_func(func, Vec::new(), None, None) {
                    Val::Class(class) => class,
                    _ => {
                        way.add(Auth::Unknown);
                        return;
                    }
                }
            }
            other => {
                let known = other
                    .origin()
                    .is_some_and(|(pkg, _)| pkg == "@nestjs/throttler");
                if !known && !other.is_nothing() {
                    way.add(Auth::Unknown);
                }
                return;
            }
        };
        let this = match val {
            Val::Inst(_) => val.clone(),
            _ => self.stand_in(&class),
        };
        let Some(func) = class.find_method("canActivate") else {
            let mut inner = Way::default();
            let record = self.recorded(|| {
                self.base_guard(&class);
            });
            inner.follow(self, record, &class.name, true);
            let limits = class
                .outside_bases()
                .iter()
                .any(|(pkg, _)| pkg == "@nestjs/throttler");
            match inner.auth {
                Some(auth) => {
                    way.add(auth);
                    way.record.reply(Some(401), None, Some(unknown_schema()));
                }
                None if limits => {}
                None => way.add(Auth::Unknown),
            }
            return;
        };
        let mut sure = false;
        let record = self.recorded(|| {
            let context = Val::http(Http::Context("execution"));
            let done = self.call_func(&func, vec![context], Some(this), None);
            sure = match &done {
                Val::OneOf(all) => all.iter().all(|v| v.truthy() == Some(true)),
                other => other.truthy() == Some(true),
            };
            if !sure {
                // Anything but true turns the caller away.
                self.note(|r| r.denies = true);
            }
        });
        let asks = record.denies;
        let before = way.auth.clone();
        // Every guard is called one; what stands before that says more.
        let about = class.name.strip_suffix("Guard").unwrap_or(&class.name);
        let about = if record.lost {
            class.name.as_str()
        } else {
            about
        };
        way.follow(self, record, about, true);
        let changed = way.guessed || !matches!((&before, &way.auth), (None, None));
        if asks && !sure && changed {
            way.record.reply(Some(403), None, Some(unknown_schema()));
        }
    }

    // ----- Parameters -----

    fn parameter(
        &self,
        marks: &[Mark],
        param: &super::interp::ParamDecl,
        ty: Option<&Nd>,
        func: &Rc<Func>,
    ) -> Val {
        let declared = ty.map(|t| self.type_here(t, &func.scope));
        let typed = declared.as_ref().map(|t| self.type_schema(t));
        let own_name = param
            .pattern
            .text()
            .trim_matches(['{', '}', ' '])
            .to_owned();
        for mark in marks {
            let word = mark
                .word
                .rsplit('.')
                .next()
                .unwrap_or(&mark.word)
                .to_owned();
            let name = mark.args.first().and_then(Val::as_str);
            let pipes: &[Val] = if name.is_some() {
                mark.args.get(1..).unwrap_or_default()
            } else {
                &mark.args
            };
            let loopback = mark.word.contains("param.");
            let part = if loopback {
                // param.query.string('page')
                match mark.word.split('.').nth(1).unwrap_or("") {
                    "path" => Some(Http::Params),
                    "header" => Some(Http::Headers),
                    "cookie" => Some(Http::Cookies),
                    _ => Some(Http::Query),
                }
            } else {
                match word.as_str() {
                    "Param" | "Params" | "PathParams" | "Path" | "requestParam" => {
                        Some(Http::Params)
                    }
                    "Query" | "Queries" | "QueryParam" | "QueryParams" | "queryParam" => {
                        Some(Http::Query)
                    }
                    "Body" | "BodyParam" | "BodyParams" | "BodyProp" | "requestBody"
                    | "RawBody" | "RawBodyParams" => Some(Http::Body),
                    "Headers" | "Header" | "HeaderParam" | "HeaderParams" | "requestHeaders" => {
                        Some(Http::Headers)
                    }
                    "Cookies" | "Cookie" | "CookieParam" | "CookieParams" | "SignedCookies"
                    | "cookies" => Some(Http::Cookies),
                    "FormField" => Some(Http::Form),
                    _ => None,
                }
            };
            let Some(part) = part else {
                match word.as_str() {
                    "Req" | "Request" | "request" => {
                        let val = Val::http(Http::Request("express"));
                        if let Some(ty) = &declared {
                            self.declare_part(&val, ty);
                        }
                        return val;
                    }
                    "Res" | "Response" | "response" => return Val::http(Http::Response("express")),
                    "Next" | "next" => return Val::http(Http::Next),
                    "UploadedFile" | "UploadedFiles" | "MultipartFile" => {
                        if let Some(field) = name {
                            let schema = json!({"type": "string", "format": "binary"});
                            self.note(|r| r.read(Slot::Form, &field, schema, true));
                        } else {
                            // The interceptor named the fields; the method needs them.
                            // A schema of @ApiBody says so itself.
                            let needed = !param.optional && !self.has_body_schema();
                            self.note(|r| {
                                for read in &mut r.reads {
                                    if read.slot == Slot::Form {
                                        read.required |= needed;
                                    }
                                }
                            });
                        }
                        return Val::http(Http::Files);
                    }
                    "Session" | "SessionParam" | "CurrentUser" | "User" => {
                        return match &declared {
                            Some(ty) => Val::typed(ty.clone(), None),
                            None => Val::opaque(None),
                        }
                    }
                    _ => {}
                }
                // createParamDecorator((data, context) => ...)
                continue;
            };
            let (mut schema, mut required) = self.piped(pipes, typed.clone());
            required &= !param.optional && param.default.is_none();
            if let Some(default) = &param.default {
                if let Some(val) = self.eval(default, &func.scope).to_json() {
                    if schema.get("$ref").is_none() && schema.is_object() {
                        schema["default"] = val;
                    }
                }
            }
            if loopback {
                let kind = mark.word.split('.').nth(2).unwrap_or("string");
                schema = match kind {
                    "number" | "integer" | "boolean" | "string" => json!({ "type": kind }),
                    _ => schema,
                };
            }
            let slot = match part {
                Http::Params => Slot::Path,
                Http::Query => Slot::Query,
                Http::Headers => Slot::Header,
                Http::Cookies => Slot::Cookie,
                Http::Form => Slot::Form,
                _ => Slot::Body,
            };
            let single = matches!(
                word.as_str(),
                "Path" | "Query" | "Header" | "FormField" | "BodyProp"
            ) && mark.pkg != "@nestjs/common"
                && !mark.pkg.starts_with("@tsed/");
            // tsoa takes the name of the argument.
            let name = name.or_else(|| {
                (single && !matches!(slot, Slot::Body) || word == "BodyProp")
                    .then(|| own_name.clone())
            });
            if let Some(name) = name {
                let known = !is_unknown_schema(&schema);
                let start = if known {
                    schema
                } else if slot == Slot::Body {
                    unknown_schema()
                } else {
                    string_schema()
                };
                self.note(|r| {
                    r.read(slot, &name, start.clone(), required);
                    let plain = known
                        && r.reads
                            .iter()
                            .find(|x| x.slot == slot && x.name.eq_ignore_ascii_case(&name))
                            .is_some_and(|x| x.schema == string_schema());
                    if plain {
                        r.refine(slot, &name, start);
                    }
                });
                return Val::http(Http::Field(slot, name));
            }
            let val = Val::http(part.clone());
            if !is_unknown_schema(&schema) {
                self.check_part(&part, schema, !param.optional);
            } else if part == Http::Body {
                self.note(|r| r.body_whole = true);
            } else if let Some(ty) = &declared {
                self.declare_part(&val, ty);
            }
            return val;
        }
        // A decorator made in the repository runs its own function.
        for mark in marks {
            if mark.word.ends_with("createParamDecorator") {
                if let Some(run @ Val::Func(_)) = mark.args.first() {
                    let data = Val::opaque(None);
                    let context = Val::http(Http::Context("execution"));
                    let session = self.records.borrow().last().is_some_and(|r| r.session);
                    let val = self.call_val(run, vec![data, context], None);
                    self.note(|r| r.session = session);
                    let val = match (&declared, val.is_opaque() || val.as_http().is_some()) {
                        (Some(ty), true) => Val::typed(ty.clone(), None),
                        _ => val,
                    };
                    return val;
                }
            }
        }
        match declared {
            Some(ty) => Val::typed(ty, None),
            None => Val::opaque(None),
        }
    }

    fn has_body_schema(&self) -> bool {
        let records = self.records.borrow();
        records.last().is_some_and(|r| !r.bodies.is_empty())
    }

    /// The type a parameter has after its pipes, and whether it is needed.
    fn piped(&self, pipes: &[Val], typed: Option<Value>) -> (Value, bool) {
        let mut schema = typed.unwrap_or_else(unknown_schema);
        let mut required = true;
        let pipes: Vec<Val> = pipes
            .iter()
            .flat_map(|p| match p.entry("pipes").or_else(|| p.entry("schema")) {
                Some(inner) => inner.items(),
                None => vec![p.clone()],
            })
            .collect();
        for pipe in &pipes {
            let (word, args) = match pipe {
                Val::Class(class) => (class.name.clone(), Vec::new()),
                Val::Inst(inst) => {
                    // new ZodValidationPipe(schema) of the repository
                    let found = inst.props.borrow().iter().find_map(|(_, v)| match v {
                        Val::Sym(_) => self.built_schema(v),
                        _ => None,
                    });
                    if let Some((found, _)) = found {
                        schema = found;
                    }
                    continue;
                }
                other => match other.as_call() {
                    Some((of, args, _)) => match of.ext_name() {
                        Some((_, name)) => (name, args.to_vec()),
                        None => {
                            if let Some((found, needed)) = self.built_schema(other) {
                                schema = found;
                                required &= needed;
                            }
                            continue;
                        }
                    },
                    None => match other.ext_name() {
                        Some((_, name)) => (name, Vec::new()),
                        None => continue,
                    },
                },
            };
            let first = args.first();
            if args
                .iter()
                .any(|a| matches!(a.entry("optional"), Some(Val::Bool(true))))
            {
                required = false;
            }
            match word.rsplit('.').next().unwrap_or(&word) {
                "ParseIntPipe" => schema = json!({"type": "integer"}),
                "ParseFloatPipe" => schema = json!({"type": "number"}),
                "ParseBoolPipe" => schema = json!({"type": "boolean"}),
                "ParseDatePipe" => schema = json!({"type": "string", "format": "date-time"}),
                "ParseUUIDPipe" => schema = json!({"type": "string", "format": "uuid"}),
                "ParseEnumPipe" => {
                    let vals: Option<Vec<Value>> = first
                        .map(Val::entries)
                        .unwrap_or_default()
                        .iter()
                        .map(|(_, v)| v.to_json())
                        .collect();
                    if let Some(vals) = vals.filter(|v| !v.is_empty()) {
                        schema = super::types::enum_schema(vals);
                    }
                }
                "ParseArrayPipe" => {
                    let items = first
                        .and_then(|o| o.entry("items"))
                        .and_then(|i| self.type_of_val(&i));
                    if let Some(items) = items {
                        schema = json!({"type": "array", "items": items});
                    }
                }
                "DefaultValuePipe" => {
                    required = false;
                    if let Some(val) = first.and_then(Val::to_json) {
                        if is_unknown_schema(&schema) {
                            schema = super::types::enum_schema(vec![val.clone()]);
                            if let Some(map) = schema.as_object_mut() {
                                map.shift_remove("enum");
                            }
                        }
                        if schema.is_object() && schema.get("$ref").is_none() {
                            schema["default"] = val;
                        }
                    }
                }
                "ZodValidationPipe" | "ZodPipe" | "JoiValidationPipe" => {
                    if let Some((found, _)) = first.and_then(|v| self.built_schema(v)) {
                        schema = found;
                    }
                }
                _ => {}
            }
        }
        (schema, required)
    }
}

impl Consumer {
    /// Whether middleware bound with forRoutes runs for a route.
    fn covers(&self, class: &Rc<Class>, path: &str, method: &str) -> bool {
        if self.exclude.iter().any(|r| excluded_by(r, path, method)) {
            return false;
        }
        self.targets.iter().any(|target| match target {
            Val::Class(other) => Rc::ptr_eq(other, class),
            other => {
                let text = other
                    .as_str()
                    .or_else(|| other.entry("path").and_then(|p| p.as_str()));
                let right = other
                    .entry("method")
                    .and_then(|m| m.ext_name().map(|(_, n)| n))
                    .is_none_or(|m| {
                        let word = m.rsplit('.').next().unwrap_or("ALL").to_owned();
                        word == "ALL" || word == method
                    });
                let Some(text) = text else { return false };
                let rule = text.trim_matches('/');
                if matches!(
                    rule,
                    "*" | "(.*)" | "{*splat}" | "*splat" | "*path" | "{*path}"
                ) {
                    return right;
                }
                right && within(rule, path)
            }
        })
    }
}

/// Whether a rule of exclude names a path.
fn excluded_by(rule: &Val, path: &str, method: &str) -> bool {
    let (text, right) = match rule {
        Val::Map(_) => (
            rule.entry("path").and_then(|p| p.as_str()),
            rule.entry("method")
                .and_then(|m| m.ext_name().map(|(_, n)| n))
                .is_none_or(|m| {
                    let word = m.rsplit('.').next().unwrap_or("ALL").to_owned();
                    word == "ALL" || word == method
                }),
        ),
        other => (other.as_str(), true),
    };
    text.is_some_and(|t| right && same_path(&t, path))
}

/// Compare a rule with a path, segment by segment.
fn same_path(rule: &str, path: &str) -> bool {
    // docs{/*rest}: what is in braces may be missing.
    if let Some((before, rest)) = rule.split_once("{/") {
        if let Some((inner, after)) = rest.split_once('}') {
            return same_path(&format!("{before}{after}"), path)
                || same_path(&format!("{before}/{inner}{after}"), path);
        }
    }
    let want: Vec<&str> = rule.trim_matches('/').split('/').collect();
    let have: Vec<&str> = path.trim_matches('/').split('/').collect();
    let mut i = 0;
    for part in &want {
        let open = part.starts_with('*') || part.starts_with("{*") || *part == "(.*)";
        if open {
            return true;
        }
        match have.get(i) {
            Some(h) if part == h || part.starts_with(':') => i += 1,
            _ => return false,
        }
    }
    i == have.len()
}

/// A path that is a rule or lies below it.
fn within(rule: &str, path: &str) -> bool {
    let rule = rule
        .trim_end_matches("(.*)")
        .trim_end_matches("{*splat}")
        .trim_end_matches("*splat")
        .trim_end_matches("*path")
        .trim_end_matches(['*', '/']);
    let path = path.trim_matches('/');
    // The rule does not know the global prefix.
    path == rule
        || path.starts_with(&format!("{rule}/"))
        || path.ends_with(&format!("/{rule}"))
        || path.contains(&format!("/{rule}/"))
}

fn join(a: &str, b: &str) -> String {
    let a = a.trim_matches('/');
    let b = b.trim_matches('/');
    match (a.is_empty(), b.is_empty()) {
        (true, true) => "/".to_owned(),
        (true, false) => format!("/{b}"),
        (false, true) => format!("/{a}"),
        (false, false) => format!("/{a}/{b}"),
    }
}

fn is_controller(mark: &Mark) -> bool {
    matches!(
        mark.word.rsplit('.').next().unwrap_or(""),
        "Controller"
            | "JsonController"
            | "RestController"
            | "controller"
            | "Route"
            | "Prefix"
            | "api"
            | "Path"
            | "Resource"
    ) && mark.pkg != "@nestjs/graphql"
        && mark
            .args
            .first()
            .is_none_or(|a| !matches!(a, Val::Func(_) | Val::Class(_)))
}

/// The HTTP method a decorator registers, and whether it streams events.
fn route_mark(mark: &Mark) -> Option<(String, bool)> {
    let word = mark.word.rsplit('.').next().unwrap_or(&mark.word);
    if mark.word.contains('.') && mark.word.contains("param") {
        return None;
    }
    if mark.pkg == "@nestjs/common" {
        return Some(match word {
            "Get" | "Post" | "Put" | "Delete" | "Patch" | "Options" | "Head" | "Search"
            | "Propfind" | "Proppatch" | "Mkcol" | "Copy" | "Move" | "Lock" | "Unlock" => {
                (word.to_ascii_uppercase(), false)
            }
            "QueryMethod" => ("QUERY".to_owned(), false),
            "All" => ("ANY".to_owned(), false),
            "Sse" => ("GET".to_owned(), true),
            _ => return None,
        });
    }
    if mark.pkg.starts_with("@nestjs/") || mark.pkg.contains("swagger") {
        return None;
    }
    let short = word.strip_prefix("http").unwrap_or(word);
    let plain = short.strip_suffix("Mapping").unwrap_or(short);
    if matches!(
        plain,
        "Query" | "query" | "Head" | "Search" | "Copy" | "Move" | "Link" | "Report"
    ) && !matches!(plain, "Head")
    {
        return None;
    }
    // A property decorator with a getter's name takes no path.
    let has_path = mark
        .args
        .first()
        .is_none_or(|a| !matches!(a, Val::Func(_) | Val::Class(_)));
    if word == "Route" || word == "Method" {
        let method = mark.args.first().and_then(Val::as_str)?;
        return verb(&method).map(|m| (m, false));
    }
    let known = matches!(
        mark.pkg.as_str(),
        "%local"
            | "routing-controllers"
            | "tsoa"
            | "@tsoa/runtime"
            | "inversify-express-utils"
            | "@loopback/rest"
            | "@loopback/openapi-v3"
            | "@overnightjs/core"
            | "@midwayjs/core"
            | "@midwayjs/decorator"
            | "@foal/core"
            | "type-express"
            | "@decorators/express"
    ) || mark.pkg.starts_with("@tsed/");
    (known && has_path)
        .then(|| verb(plain))
        .flatten()
        .map(|m| (m, false))
}
