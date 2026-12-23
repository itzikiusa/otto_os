//! Routes that follow from where a file lies: Next.js, Nuxt and Nitro,
//! SvelteKit, Remix, and others with the same idea.

use std::rc::Rc;

use super::interp::{names_in, Js};
use super::ops::Direct;
use super::paths::Form;
use super::project::{Module, EXTENSIONS};
use crate::ast::Nd;
use crate::langs::script::dir_of;
use crate::langs::script::graph::{Entry, PathText, Router, Use};
use crate::langs::script::record::string_schema;
use crate::langs::script::value::{Http, SymKind, Val};
use crate::model::{Op, Place};

const NEXT_METHODS: &[&str] = &["GET", "HEAD", "POST", "PUT", "DELETE", "PATCH", "OPTIONS"];
const ENDPOINT_METHODS: &[&str] = &[
    "GET", "HEAD", "POST", "PUT", "DELETE", "PATCH", "OPTIONS", "QUERY",
];

/// Most addresses a hook is tried out with.
const MOST_TRIED: usize = 1500;

/// A piece of a path a file name stands for.
struct Part {
    text: String,
    names: Vec<String>,
    optional: bool,
}

impl Part {
    fn plain(text: &str) -> Part {
        Part {
            text: text.to_owned(),
            names: Vec::new(),
            optional: false,
        }
    }

    fn param(name: &str, optional: bool) -> Part {
        Part {
            text: format!("{{{name}}}"),
            names: vec![name.to_owned()],
            optional,
        }
    }
}

/// Functions Nitro and Nuxt offer without an import.
pub(super) fn is_auto_import(name: &str) -> bool {
    matches!(
        name,
        "defineEventHandler"
            | "eventHandler"
            | "defineHandler"
            | "lazyEventHandler"
            | "defineLazyEventHandler"
            | "defineCachedEventHandler"
            | "cachedEventHandler"
            | "defineCachedHandler"
            | "defineWebSocketHandler"
            | "defineRouteMeta"
            | "defineNitroPlugin"
            | "createError"
            | "readBody"
            | "readRawBody"
            | "readValidatedBody"
            | "readFormData"
            | "readMultipartFormData"
            | "getQuery"
            | "getValidatedQuery"
            | "getRouterParam"
            | "getRouterParams"
            | "getValidatedRouterParams"
            | "getHeader"
            | "getHeaders"
            | "getRequestHeader"
            | "getRequestHeaders"
            | "getRequestURL"
            | "getRequestPath"
            | "getRequestIP"
            | "getMethod"
            | "isMethod"
            | "assertMethod"
            | "getCookie"
            | "parseCookies"
            | "setCookie"
            | "deleteCookie"
            | "setHeader"
            | "setHeaders"
            | "appendHeader"
            | "setResponseHeader"
            | "setResponseHeaders"
            | "appendResponseHeader"
            | "setResponseStatus"
            | "sendRedirect"
            | "sendNoContent"
            | "sendStream"
            | "sendError"
            | "send"
            | "sendWebResponse"
            | "proxyRequest"
            | "sendProxy"
            | "createEventStream"
            | "useSession"
            | "getSession"
            | "requireUserSession"
            | "getUserSession"
            | "useBase"
            | "createRouter"
            | "createApp"
            | "fromNodeMiddleware"
            | "handleCors"
            | "useStorage"
            | "useRuntimeConfig"
            | "useDatabase"
    )
}

/// Where handlers that modules add are kept while the modules run.
const ADDED: &str = "nuxt:handlers";
/// Routes the settings of Remix add, and the path they are nested in.
const REMIX_MADE: &str = "remix:made";
const REMIX_BELOW: &str = "remix:below";

impl Js {
    // ----- Finding the project a file belongs to -----

    /// The nearest folder above a file with this configuration file, or the
    /// folder of its package.
    fn home(&self, rel: &str, config: &str) -> String {
        let mut dir = dir_of(rel);
        loop {
            let path = in_dir(dir, config);
            if self
                .project
                .file(&path)
                .is_some_and(|f| !f.ends_with(".json"))
            {
                return dir.to_owned();
            }
            if dir.is_empty() {
                break;
            }
            dir = dir_of(dir);
        }
        self.project
            .package_of(rel)
            .map(|(dir, _)| dir.clone())
            .unwrap_or_default()
    }

    /// What a configuration file exports, looking through wrappers.
    fn config_of(&self, dir: &str, stem: &str) -> Val {
        let Some(rel) = self.project.file(&in_dir(dir, stem)) else {
            return Val::Nothing;
        };
        if rel.ends_with(".json") {
            return Val::Nothing;
        }
        let Some(module) = self.load(&rel) else {
            return Val::Nothing;
        };
        let val = self.export_of(module.id, "default").unwrap_or(Val::Nothing);
        self.settings(&val, 0).unwrap_or(Val::Nothing)
    }

    fn settings(&self, val: &Val, depth: u32) -> Option<Val> {
        if depth > 5 {
            return None;
        }
        match val {
            Val::Map(_) => Some(val.clone()),
            Val::Func(func) => {
                let made = self.call_func(func, Vec::new(), None, None);
                self.settings(&made, depth + 1)
            }
            Val::Sym(_) => {
                let (of, args, _) = val.as_call()?;
                args.iter()
                    .find_map(|a| self.settings(a, depth + 1))
                    .or_else(|| self.settings(of, depth + 1))
            }
            _ => None,
        }
    }

    /// The line an export starts on.
    fn export_line(&self, module: &Rc<Module>, name: &str) -> u32 {
        for item in module.root.kids() {
            if !item.is("export_statement") {
                continue;
            }
            if name == "default" && item.has_token("default") {
                return item.line();
            }
            if let Some(clause) = item.kid("export_clause") {
                for one in clause.kids() {
                    let shown = one.field("alias").or_else(|| one.field("name"));
                    if shown.is_some_and(|n| n.text() == name) {
                        return one.line();
                    }
                }
            }
            let Some(declaration) = item.field("declaration") else {
                continue;
            };
            if declaration.field_text("name") == name {
                return declaration.line();
            }
            for one in declaration.kids() {
                let named = one
                    .field("name")
                    .is_some_and(|n| names_in(&n).iter().any(|x| x == name));
                if named {
                    return one.line();
                }
            }
        }
        for item in module.root.kids() {
            let text = item.text();
            if text.starts_with("module.exports") || text.starts_with(&format!("exports.{name}")) {
                return item.line();
            }
        }
        1
    }

    /// Every route given by the place of a file.
    pub fn file_routes(&self) -> Vec<Op> {
        let files: Vec<String> = self
            .project
            .sources
            .texts
            .keys()
            .filter(|rel| {
                rel.rsplit_once('.')
                    .is_some_and(|(_, ext)| EXTENSIONS.contains(&ext))
                    && !rel.ends_with(".d.ts")
            })
            .cloned()
            .collect();
        let mut out = Vec::new();
        let mut homes: Vec<String> = Vec::new();
        let mut gates = Vec::new();
        let mut nexts: Vec<String> = Vec::new();
        let mut remixes: Vec<String> = Vec::new();
        let mut kits: Vec<(String, Val)> = Vec::new();
        for rel in &files {
            let uses = |name: &str| self.project.depends_on(rel, name);
            if uses("next") {
                gates.extend(self.next_gate(rel));
                let home = self.home(rel, "next.config");
                if !nexts.contains(&home) {
                    nexts.push(home);
                }
                if let Some(ops) = self.next_file(rel) {
                    out.extend(ops);
                    continue;
                }
            }
            if uses("@sveltejs/kit") {
                gates.extend(self.svelte_gate(rel));
                let kit = self.svelte_home(rel);
                if !kits.iter().any(|(home, _)| *home == kit.0) {
                    kits.push(kit);
                }
                if let Some(ops) = self.svelte_file(rel) {
                    out.extend(ops);
                    continue;
                }
            }
            if ["nuxt", "nuxt-nightly", "nitropack", "nitro"]
                .iter()
                .any(|n| uses(n))
            {
                let stem = if uses("nuxt") || uses("nuxt-nightly") {
                    "nuxt.config"
                } else {
                    "nitro.config"
                };
                let home = self.home(rel, stem);
                if !homes.contains(&home) {
                    let config = self.config_of(&home, stem);
                    for hook in self.nitro_middleware(&home, &config, stem == "nuxt.config") {
                        let label = if stem == "nuxt.config" {
                            "nuxt"
                        } else {
                            "nitro"
                        };
                        gates.extend(self.gates("nitro", label, &hook));
                    }
                    let added = self.nitro_start(&home, &config, stem == "nuxt.config");
                    out.extend(self.nitro_config(&home, stem, added));
                    homes.push(home.clone());
                }
                if let Some(ops) = self.nitro_file(rel, &home, stem) {
                    out.extend(ops);
                    continue;
                }
            }
            if [
                "@remix-run/react",
                "@remix-run/node",
                "@react-router/dev",
                "@remix-run/server-runtime",
            ]
            .iter()
            .any(|n| uses(n))
            {
                let home = self.remix_home(rel);
                if !remixes.contains(&home) {
                    out.extend(self.remix_added(&home));
                    remixes.push(home);
                }
                if let Some(ops) = self.remix_file(rel) {
                    out.extend(ops);
                    continue;
                }
            }
            if let Some(ops) = self.other_file(rel) {
                out.extend(ops);
            }
        }
        for home in nexts {
            let Some(file) = self.project.file(&in_dir(&home, "next.config")) else {
                continue;
            };
            let config = self.config_of(&home, "next.config");
            let ours = |op: &Op| below(&op.file, &home).is_some() && op.framework == "next";
            let own: Vec<Op> = out.iter().filter(|op| ours(op)).cloned().collect();
            out.extend(self.next_rewrites(&file, &config, &own));
            // Every address without the last slash is sent on to the one with it.
            let on = |key: &str| config.entry(key).and_then(|v| v.as_bool()) == Some(true);
            if on("trailingSlash") && !on("skipTrailingSlashRedirect") {
                for op in out.iter_mut().filter(|op| ours(op)) {
                    let last = op.path.rsplit('/').next().unwrap_or("");
                    let is_file = !last.starts_with('{') && last.contains('.');
                    if !last.is_empty() && !is_file {
                        op.path.push('/');
                    }
                }
            }
        }
        for (home, kit) in kits {
            let more = self.svelte_reroute(&home, &kit, &out);
            out.extend(more);
        }
        for key in ["svelte:route", "svelte:casts", "next:base"] {
            self.shared.borrow_mut().remove(key);
        }
        for gate in gates {
            let more = self.answered(&gate, &out);
            out.extend(more);
        }
        out
    }

    /// The middleware of Next, when this file holds it.
    fn next_gate(&self, rel: &str) -> Vec<super::answered::Gate> {
        let home = self.home(rel, "next.config");
        let own = ["middleware", "src/middleware", "proxy", "src/proxy"]
            .iter()
            .any(|stem| self.project.file(&in_dir(&home, stem)).as_deref() == Some(rel));
        if !own {
            return Vec::new();
        }
        let base = self.config_of(&home, "next.config").entry("basePath");
        let base = base
            .and_then(|b| self.path_text(&b).ok())
            .unwrap_or_default();
        self.next_hook(&home)
            .iter()
            .flat_map(|(hook, _)| self.gates("next", "next", hook))
            .map(|mut gate| {
                gate.base.clone_from(&base);
                gate
            })
            .collect()
    }

    /// The hook of SvelteKit all requests go through, when this file holds it.
    fn svelte_gate(&self, rel: &str) -> Vec<super::answered::Gate> {
        let (home, kit) = self.svelte_home(rel);
        if self.svelte_hooks(&home, &kit).as_deref() != Some(rel) {
            return Vec::new();
        }
        self.svelte_hook(&home, &kit)
            .iter()
            .flat_map(|hook| self.gates("sveltekit", "sveltekit", hook))
            .collect()
    }

    /// Operations of a file that exports one function per method.
    #[allow(clippy::too_many_arguments)]
    fn by_export(
        &self,
        module: &Rc<Module>,
        framework: &'static str,
        label: &'static str,
        names: &[(&str, &str)],
        forms: &[Form],
        before: &[Val],
        notes: &[String],
    ) -> Vec<Op> {
        let exports = self.module_map(module.id);
        let mut out = Vec::new();
        for (name, method) in names {
            let Some((_, handler)) = exports.iter().find(|(n, _)| n == name) else {
                continue;
            };
            if self.holds_router(handler) {
                // Everything below belongs to an application of its own.
                continue;
            }
            let handler = handler.entry("handler").unwrap_or(handler.clone());
            out.extend(self.direct(Direct {
                framework,
                label,
                method,
                file: module.rel.clone(),
                line: self.export_line(module, name),
                forms,
                handler,
                before: before.to_vec(),
                options: None,
                notes: notes.to_vec(),
            }));
        }
        out
    }

    /// handle(app) and app.fetch hand all requests to a router.
    fn holds_router(&self, val: &Val) -> bool {
        if self.as_router(val).is_some() {
            return true;
        }
        match val.as_call() {
            Some((of, args, _)) => {
                args.iter().any(|a| self.as_router(a).is_some()) || self.as_router(of).is_some()
            }
            None => false,
        }
    }

    /// Operations of one handler that looks at the method itself.
    #[allow(clippy::too_many_arguments)]
    fn by_comparing(
        &self,
        module: &Rc<Module>,
        export: &str,
        framework: &'static str,
        label: &'static str,
        all: &[&str],
        forms: &[Form],
        before: &[Val],
    ) -> Vec<Op> {
        let Some(handler) = self.export_of(module.id, export) else {
            return Vec::new();
        };
        let line = self.export_line(module, export);
        let make = |method: &str| {
            self.direct(Direct {
                framework,
                label,
                method,
                file: module.rel.clone(),
                line,
                forms,
                handler: handler.clone(),
                before: before.to_vec(),
                options: None,
                notes: Vec::new(),
            })
        };
        if framework != "remix" {
            return self.per_method(&handler, framework, all, &|_| true, &make);
        }
        // Remix calls the loader for GET, HEAD and OPTIONS and the action for the
        // rest, whatever code that both of them use compares.
        let text = self.project.sources.text(&module.rel).unwrap_or("");
        let reached = |method: &str| {
            let quoted =
                || text.contains(&format!("\"{method}\"")) || text.contains(&format!("'{method}'"));
            all.contains(&method)
                || export == "loader" && matches!(method, "HEAD" | "OPTIONS") && quoted()
        };
        self.per_method(&handler, framework, all, &reached, &make)
    }

    /// One operation for every method the handler knows, and for the rest when
    /// it answers them as well.
    fn per_method(
        &self,
        handler: &Val,
        framework: &str,
        all: &[&str],
        reached: &dyn Fn(&str) -> bool,
        make: &dyn Fn(&str) -> Vec<Op>,
    ) -> Vec<Op> {
        let mut named = self.compared(handler, framework);
        named.retain(|m| reached(m));
        if named.is_empty() {
            return all.iter().flat_map(|m| make(m)).collect();
        }
        // Code further down may compare methods that this handler turns away.
        let turned_away = |op: &Op| {
            let status = |r: &crate::model::Reply| r.status.unwrap_or(200);
            op.replies.iter().any(|r| status(r) == 405)
                && op.replies.iter().all(|r| status(r) >= 400)
        };
        let mut out: Vec<Op> = Vec::new();
        for method in &named {
            let made = make(method);
            if named.len() == 1 || !made.iter().all(turned_away) {
                out.extend(made);
            }
        }
        // What any other method gets.
        let rest = make("PROBE");
        let refused = self.shared.borrow().contains_key(super::interp::THROWN);
        // switch (req.method) without a default: nobody answers the rest, unless
        // the request went on to code that is not followed.
        let handed = self.shared.borrow().contains_key(super::interp::HANDED)
            || named.iter().all(|m| m == "OPTIONS" || m == "HEAD");
        let caught = self
            .shared
            .borrow()
            .get(super::interp::CAUGHT)
            .map(|c| c.items())
            .unwrap_or_default();
        let caught: Vec<i64> = caught.iter().filter_map(Val::as_int).collect();
        let open = !refused
            && rest.first().is_some_and(|op| {
                op.replies.is_empty() && handed
                    || op
                        .replies
                        .iter()
                        .any(|r| r.status.is_some_and(|s| s < 400 && !caught.contains(&s)))
            });
        if open {
            for method in all {
                let mut more = rest.clone();
                for op in &mut more {
                    (*method).clone_into(&mut op.method);
                }
                if !named.iter().any(|n| n == method) {
                    out.extend(more);
                }
            }
        }
        out
    }

    // ----- Next.js -----

    fn next_file(&self, rel: &str) -> Option<Vec<Op>> {
        let home = self.home(rel, "next.config");
        let local = below(rel, &home)?;
        let local = local.strip_prefix("src/").unwrap_or(local);
        if !local.starts_with("app/") && !local.starts_with("pages/api") {
            return None;
        }
        let config = self.config_of(&home, "next.config");
        let endings: Vec<String> = config
            .entry("pageExtensions")
            .map(|e| e.items().iter().filter_map(Val::as_str).collect())
            .filter(|e: &Vec<String>| !e.is_empty())
            .unwrap_or_else(|| ["tsx", "ts", "jsx", "js"].map(str::to_owned).to_vec());
        let stem = endings
            .iter()
            .filter_map(|e| local.strip_suffix(&format!(".{e}")))
            .min_by_key(|s| s.len())?;
        let mut parts = Vec::new();
        let app = stem.strip_prefix("app/");
        let dir = match app {
            Some(inner) => {
                let (dir, name) = inner.rsplit_once('/').unwrap_or(("", inner));
                if name != "route" {
                    return None;
                }
                dir
            }
            None => stem.strip_prefix("pages/")?,
        };
        let count = dir.split('/').count();
        for (i, seg) in dir.split('/').filter(|s| !s.is_empty()).enumerate() {
            if app.is_some() {
                if seg.starts_with('(') && seg.ends_with(')') || seg.starts_with('@') {
                    continue;
                }
                if seg.starts_with('_') {
                    return Some(Vec::new());
                }
            } else if seg == "index" && i + 1 == count {
                continue;
            }
            parts.push(bracket(&seg.replace("%5F", "_")));
        }
        let base = self.config_path(config.entry("basePath"));
        let module = self.load(rel)?;
        let Some(forms) = self.forms_below(&base, &parts, &module) else {
            return Some(Vec::new());
        };
        let path = forms.last().map(|f| f.path.clone()).unwrap_or_default();
        let own = base.as_deref().unwrap_or("");
        self.shared
            .borrow_mut()
            .insert("next:base".to_owned(), Val::str(own));
        let inside = match path.strip_prefix(own) {
            Some("") => "/",
            Some(rest) => rest,
            None => &path,
        };
        let before = self.next_guard(&home, inside);
        if app.is_some() {
            let names: Vec<(&str, &str)> = NEXT_METHODS.iter().map(|m| (*m, *m)).collect();
            return Some(self.by_export(&module, "next", "next", &names, &forms, &before, &[]));
        }
        let handler = self.export_of(module.id, "default")?;
        if let Some(router) = self.as_router(&handler) {
            // next-connect: the methods are on a router, the path is here.
            let rules = super::ops::rules_of("express");
            let mut out = Vec::new();
            for flat in crate::langs::script::graph::flatten(&router, &rules) {
                for method in &flat.route.methods {
                    let mut all = before.clone();
                    all.extend(flat.before.iter().cloned());
                    let mut handlers = flat.route.handlers.clone();
                    let Some(last) = handlers.pop() else { continue };
                    all.extend(handlers);
                    out.extend(self.direct(Direct {
                        framework: "express",
                        label: "next",
                        method,
                        file: flat.route.file.clone(),
                        line: flat.route.line,
                        forms: &forms,
                        handler: last,
                        before: all,
                        options: None,
                        notes: Vec::new(),
                    }));
                }
            }
            return Some(out);
        }
        if self.holds_router(&handler) {
            return Some(Vec::new());
        }
        Some(self.by_comparing(
            &module,
            "default",
            "express",
            "next",
            &["ANY"],
            &forms,
            &before,
        ))
    }

    /// middleware.ts, when its matcher covers a path.
    fn next_guard(&self, home: &str, path: &str) -> Vec<Val> {
        let Some((hook, rules)) = self.next_hook(home) else {
            return Vec::new();
        };
        if let Some(rules) = rules {
            let covered = rules.iter().any(|rule| {
                let text = rule
                    .as_str()
                    .or_else(|| rule.entry("source").and_then(|s| s.as_str()));
                text.is_none_or(|t| matcher_covers(&t, path))
            });
            if !covered {
                return Vec::new();
            }
        }
        vec![hook]
    }

    /// The middleware and the paths it is there for, when they are stated.
    fn next_hook(&self, home: &str) -> Option<(Val, Option<Vec<Val>>)> {
        for stem in ["middleware", "src/middleware", "proxy", "src/proxy"] {
            let Some(rel) = self.project.file(&in_dir(home, stem)) else {
                continue;
            };
            if in_dir(home, stem).len() + 4 < rel.len() {
                // A folder of that name with an index file is something else.
                continue;
            }
            let Some(module) = self.load(&rel) else {
                continue;
            };
            let name = stem.rsplit('/').next().unwrap_or(stem);
            let hook = self
                .export_of(module.id, name)
                .or_else(|| self.export_of(module.id, "default"));
            let Some(hook) = hook.filter(|h| !h.is_nothing()) else {
                continue;
            };
            let rules = self
                .export_of(module.id, "config")
                .and_then(|c| c.entry("matcher"))
                .map(|m| m.items());
            return Some((hook_of(hook, self.exchange("next")), rules));
        }
        None
    }

    /// The paths of a file, or none with a note when the base is not known.
    fn forms_below(
        &self,
        base: &PathText,
        parts: &[Part],
        module: &Rc<Module>,
    ) -> Option<Vec<Form>> {
        match base {
            Ok(base) => Some(forms(base, parts)),
            Err(code) => {
                let tail = forms("", parts);
                let path = tail.last().map(|f| f.path.clone()).unwrap_or_default();
                self.look_at(
                    &module.rel,
                    1,
                    &format!("{code} + {path}"),
                    "The base path is only known at run time.",
                );
                None
            }
        }
    }

    // ----- SvelteKit -----

    /// The folder of the project and the settings of the kit: in a file of
    /// their own, or since version 3 given to the plugin of Vite.
    fn svelte_home(&self, rel: &str) -> (String, Val) {
        let home = self.home(rel, "svelte.config");
        let kit = self.config_of(&home, "svelte.config").entry("kit");
        if let Some(kit) = kit {
            return (home, kit);
        }
        let home = self.home(rel, "vite.config");
        let plugins = self.config_of(&home, "vite.config").entry("plugins");
        let kit = plugins
            .map(|p| super::routers::flat(&[p]))
            .unwrap_or_default()
            .iter()
            .find_map(|plugin| {
                let (of, args, _) = plugin.as_call()?;
                let (pkg, name) = of.ext_name()?;
                (pkg == "@sveltejs/kit/vite" && name == "sveltekit").then(|| args.first().cloned())
            })
            .flatten();
        (home, kit.unwrap_or(Val::Nothing))
    }

    /// The file with the hooks of the server.
    fn svelte_hooks(&self, home: &str, kit: &Val) -> Option<String> {
        let named = kit
            .entry("files")
            .and_then(|f| f.entry("hooks"))
            .and_then(|h| h.entry("server"))
            .and_then(|s| s.as_str());
        let stem = named.unwrap_or_else(|| "src/hooks.server".to_owned());
        [stem.clone(), format!("{stem}/index")]
            .iter()
            .find_map(|stem| self.project.file(&in_dir(home, stem)))
    }

    fn svelte_hook(&self, home: &str, kit: &Val) -> Option<Val> {
        let hooks = self.load(&self.svelte_hooks(home, kit)?)?;
        let handle = self.export_of(hooks.id, "handle")?;
        let arg = Val::map(vec![
            ("event".to_owned(), Val::http(Http::Context("svelte"))),
            ("resolve".to_owned(), Val::http(Http::Next)),
        ]);
        Some(hook_of(handle, vec![arg]))
    }

    /// The hook reroute gives addresses to routes that have another path. What it
    /// does is tried out with the paths written in the hook, alone and before
    /// the ends of the paths of the routes.
    fn svelte_reroute(&self, home: &str, kit: &Val, known: &[Op]) -> Vec<Op> {
        let stem = kit
            .entry("files")
            .and_then(|f| f.entry("hooks"))
            .and_then(|h| h.entry("universal"))
            .and_then(|s| s.as_str())
            .unwrap_or_else(|| "src/hooks".to_owned());
        let file = [stem.clone(), format!("{stem}/index")]
            .iter()
            .find_map(|stem| self.project.file(&in_dir(home, stem)));
        let Some(module) = file.and_then(|f| self.load(&f)) else {
            return Vec::new();
        };
        let Some(hook) = self.export_of(module.id, "reroute") else {
            return Vec::new();
        };
        let own: Vec<&Op> = known
            .iter()
            .filter(|op| op.framework == "sveltekit" && below(&op.file, home).is_some())
            .collect();
        let mut from: Vec<String> = Vec::new();
        for given in self.words_of(&module) {
            let word = format!("/{}", given.trim_matches('/'));
            if word != "/" && !from.contains(&word) {
                from.push(word);
            }
        }
        let mut tried = from.clone();
        for word in &from {
            for op in &own {
                let mut rest = op.path.as_str();
                while let Some(at) = rest.find('/') {
                    let one = format!("{word}{}", &rest[at..]);
                    if !tried.contains(&one) {
                        tried.push(one);
                    }
                    rest = &rest[at + 1..];
                }
            }
            if tried.len() > MOST_TRIED {
                break;
            }
        }
        let mut out: Vec<Op> = Vec::new();
        let mut followed = false;
        for path in tried.iter().take(MOST_TRIED) {
            let url = Val::map(vec![
                ("pathname".to_owned(), Val::str(path.as_str())),
                (
                    "href".to_owned(),
                    Val::str(format!("http://localhost{path}")),
                ),
                ("origin".to_owned(), Val::str("http://localhost")),
                ("search".to_owned(), Val::str("")),
            ]);
            let event = Val::map(vec![("url".to_owned(), url)]);
            let Some(to) = self.call_val(&hook, vec![event], None).as_str() else {
                continue;
            };
            followed = true;
            if to == *path {
                continue;
            }
            let there = |method: &str| {
                own.iter().any(|op| op.path == *path && op.method == method)
                    || out.iter().any(|op| op.path == *path && op.method == method)
            };
            let best = own
                .iter()
                .filter(|op| leads_to(&op.path, &to))
                .map(|op| op.path.matches('{').count())
                .min();
            let more: Vec<Op> = own
                .iter()
                .filter(|op| leads_to(&op.path, &to) && Some(op.path.matches('{').count()) == best)
                .filter(|op| !there(&op.method))
                .map(|op| {
                    let mut op = (*op).clone();
                    op.notes
                        .push(format!("The hook reroute leads this path to {}.", op.path));
                    op.params.retain(|p| {
                        p.place != Place::Path || path.contains(&format!("{{{}}}", p.name))
                    });
                    op.path.clone_from(path);
                    op.operation_id = None;
                    op
                })
                .collect();
            out.extend(more);
        }
        if !followed {
            let line = self.export_line(&module, "reroute");
            self.look_at(
                &module.rel,
                line,
                "reroute",
                "Which addresses this hook leads to other routes is only known at run time.",
            );
        }
        out
    }

    /// Texts in a module and in those of the project it imports.
    fn words_of(&self, module: &Rc<Module>) -> Vec<String> {
        let mut modules = vec![Rc::clone(module)];
        for item in module.root.all("import_statement") {
            let source = item
                .field_text("source")
                .trim_matches(['"', '\'', '`'])
                .to_owned();
            if let super::project::Target::File(found) = self.project.resolve(&source, &module.rel)
            {
                modules.extend(self.load(&found));
            }
        }
        let mut out = Vec::new();
        for module in modules {
            for text in module.root.all("string") {
                let inner = text.text().trim_matches(['"', '\'', '`']);
                let fits = !inner.is_empty()
                    && inner.len() <= 120
                    && inner
                        .chars()
                        .all(|c| c.is_alphanumeric() || "/-_.~".contains(c))
                    && !inner.starts_with('.');
                if fits {
                    out.push(inner.to_owned());
                }
            }
        }
        out
    }

    fn svelte_file(&self, rel: &str) -> Option<Vec<Op>> {
        let name = rel.rsplit('/').next().unwrap_or(rel);
        let is_page = name.starts_with("+page.server.");
        if !name.starts_with("+server.") && !is_page {
            return None;
        }
        let (home, kit) = self.svelte_home(rel);
        let folder = kit
            .entry("files")
            .and_then(|f| f.entry("routes"))
            .and_then(|r| r.as_str())
            .unwrap_or_else(|| "src/routes".to_owned());
        let local = below(rel, &home)?;
        let inner = local.strip_prefix(&format!("{folder}/"))?;
        let module = self.load(rel)?;
        if is_page {
            if self.export_of(module.id, "actions").is_some() {
                self.notes.borrow_mut().insert(
                    "Form actions of SvelteKit pages answer the pages' own forms and are not listed."
                        .to_owned(),
                );
            }
            return Some(Vec::new());
        }
        let mut parts = Vec::new();
        for seg in dir_of(inner).split('/').filter(|s| !s.is_empty()) {
            if seg.starts_with('(') && seg.ends_with(')') {
                continue;
            }
            parts.push(bracket(seg));
        }
        self.svelte_casts(&home, &kit, dir_of(inner));
        let base = self.config_path(kit.entry("paths").and_then(|p| p.entry("base")));
        let mut forms = self.forms_below(&base, &parts, &module)?;
        let id = dir_of(inner);
        // [id=whole]: the matcher decides which values the route takes.
        for piece in id.split('[').skip(1) {
            let word = piece
                .split(']')
                .next()
                .unwrap_or("")
                .trim_start_matches("...");
            let Some((name, matcher)) = word.split_once('=') else {
                continue;
            };
            for form in &mut forms {
                if form.path.contains(&format!("{{{name}}}")) {
                    form.patterns.push((name.to_owned(), matcher.to_owned()));
                }
            }
        }
        let before: Vec<Val> = self.svelte_hook(&home, &kit).into_iter().collect();
        self.shared
            .borrow_mut()
            .insert("svelte:route".to_owned(), Val::str(format!("/{id}")));
        let mut names: Vec<(&str, &str)> = ENDPOINT_METHODS.iter().map(|m| (*m, *m)).collect();
        names.push(("fallback", "ANY"));
        Some(self.by_export(
            &module,
            "sveltekit",
            "sveltekit",
            &names,
            &forms,
            &before,
            &[],
        ))
    }

    /// Since version 3 a matcher gives a parameter its value and type:
    /// params = defineParams({ whole: (text) => ... }).
    fn svelte_casts(&self, home: &str, kit: &Val, route: &str) {
        let stem = kit
            .entry("files")
            .and_then(|f| f.entry("params"))
            .and_then(|p| p.as_str())
            .unwrap_or_else(|| "src/params".to_owned());
        let table = [stem.clone(), format!("{stem}/index")]
            .iter()
            .find_map(|s| self.project.file(&in_dir(home, s)))
            .and_then(|f| self.load(&f))
            .and_then(|m| self.export_of(m.id, "params"));
        let table = match &table {
            Some(val) => val.as_call().and_then(|(_, args, _)| args.first().cloned()),
            None => None,
        };
        let mut casts = Vec::new();
        for piece in route.split('[').skip(1) {
            let inner = piece
                .split(']')
                .next()
                .unwrap_or("")
                .trim_start_matches("...");
            let Some((name, matcher)) = inner.split_once('=') else {
                continue;
            };
            let Some(rule) = table.as_ref().and_then(|t| t.entry(matcher)) else {
                continue;
            };
            let given = match &rule {
                Val::Func(_) => self.call_val(&rule, vec![Val::shaped(string_schema())], None),
                other => match self.built_schema(other) {
                    Some((schema, _)) => Val::shaped(schema),
                    None => continue,
                },
            };
            let given = match given {
                Val::OneOf(all) => {
                    Val::one_of(all.iter().filter(|v| !v.is_nothing()).cloned().collect())
                }
                other => other,
            };
            casts.push((name.to_owned(), given));
        }
        self.shared
            .borrow_mut()
            .insert("svelte:casts".to_owned(), Val::map(casts));
    }

    // ----- Nuxt and Nitro -----

    fn nitro_file(&self, rel: &str, home: &str, stem: &str) -> Option<Vec<Op>> {
        let local = below(rel, home)?;
        let config = self.config_of(home, stem);
        let (is_api, inner) = nitro_place(local, &config, stem == "nuxt.config")?;
        let (dir, name) = inner.rsplit_once('/').unwrap_or(("", inner));
        let (name, _) = name.rsplit_once('.')?;
        let mut name = name.to_owned();
        let mut notes = Vec::new();
        for (ending, text) in [
            (".dev", "Only there during development."),
            (".prod", "Only there in production."),
            (".prerender", "Only used while pages are built."),
        ] {
            if let Some(short) = name.strip_suffix(ending) {
                notes.push(text.to_owned());
                name = short.to_owned();
            }
        }
        let mut method = "ANY".to_owned();
        if let Some((short, last)) = name.rsplit_once('.') {
            if last == "ws" {
                return Some(Vec::new());
            }
            let known = matches!(
                last,
                "get"
                    | "post"
                    | "put"
                    | "patch"
                    | "delete"
                    | "head"
                    | "options"
                    | "connect"
                    | "trace"
                    | "query"
            );
            if known {
                method = last.to_ascii_uppercase();
                name = short.to_owned();
            }
        }
        let mut parts = Vec::new();
        if is_api {
            parts.push(Part::plain("api"));
        }
        for seg in dir.split('/').filter(|s| !s.is_empty()) {
            if seg.starts_with('(') && seg.ends_with(')') {
                continue;
            }
            parts.push(bracket(seg));
        }
        if name != "index" {
            parts.push(bracket(&name));
        }
        let module = self.load(rel)?;
        let Some(handler) = self.export_of(module.id, "default") else {
            if !self.module_map(module.id).is_empty() {
                self.look_at(
                    rel,
                    1,
                    inner,
                    "This file has no default export to answer with.",
                );
            }
            return Some(Vec::new());
        };
        let base = self.nitro_base(&config);
        let forms = self.forms_below(&base, &parts, &module)?;
        let line = self.export_line(&module, "default");
        // useBase('/api/shop', router.handler)
        let router = handler.as_call().and_then(|(of, args, _)| {
            of.ext_name().filter(|(_, n)| n.ends_with("useBase"))?;
            Some((
                self.path_text(args.first()?),
                self.router_behind(args.get(1)?)?,
            ))
        });
        let router = router.or_else(|| Some((Ok(String::new()), self.router_behind(&handler)?)));
        if let Some((own, child)) = router {
            let app = self.new_router("nitro", true, None, None);
            // The path the handler sees is without the base of the application.
            let base = match (&base, own) {
                (Ok(base), Ok(own)) => Ok(format!("{}{own}", base.trim_end_matches('/'))),
                (Err(code), _) => Err(code.clone()),
                (_, own) => own,
            };
            self.mount(&app, base, child, Vec::new(), None, None);
            return Some(Vec::new());
        }
        if self.holds_router(&handler) {
            return Some(Vec::new());
        }
        let options = self.route_meta(&module);
        let before = self.nitro_middleware(home, &config, stem == "nuxt.config");
        let make = |method: &str| {
            self.direct(Direct {
                framework: "nitro",
                label: if stem == "nuxt.config" {
                    "nuxt"
                } else {
                    "nitro"
                },
                method,
                file: rel.to_owned(),
                line,
                forms: &forms,
                handler: handler.clone(),
                before: before.clone(),
                options: options.clone(),
                notes: notes.clone(),
            })
        };
        if method == "ANY" {
            return Some(self.per_method(&handler, "nitro", &["ANY"], &|_| true, &make));
        }
        Some(make(&method))
    }

    /// The router that a handler passes everything on to:
    /// defineEventHandler((event) => router.handler(event))
    fn router_behind(&self, handler: &Val) -> Option<Rc<Router>> {
        if let Some(router) = self.as_router(handler) {
            return Some(router);
        }
        let func = match handler {
            Val::Func(func) => Rc::clone(func),
            _ => {
                let (of, args, _) = handler.as_call()?;
                of.ext_name()
                    .filter(|(_, n)| n.to_lowercase().ends_with("eventhandler"))?;
                match args.first()? {
                    Val::Func(func) => Rc::clone(func),
                    _ => return None,
                }
            }
        };
        let body = func.nd.field("body")?;
        let mut calls = body.all("call_expression");
        if body.is("call_expression") {
            calls.push(body);
        }
        let [only] = calls.as_slice() else {
            return None;
        };
        let callee = only.field("function")?;
        let of = callee
            .field("object")
            .filter(|_| callee.field_text("property") == "handler")?;
        self.as_router(&self.eval(&of, &func.scope))
    }

    /// The base path of an application by its configuration. One that is only
    /// set for some builds or by the environment is left out, with a note.
    fn config_path(&self, base: Option<Val>) -> PathText {
        let Some(base) = base.filter(|b| !b.is_nothing()) else {
            return Ok(String::new());
        };
        let open = match &base {
            Val::OneOf(ways) => ways
                .iter()
                .any(|w| w.is_nothing() || w.as_str().as_deref() == Some("")),
            Val::Sym(sym) => matches!(sym.kind, SymKind::Env(_)),
            _ => false,
        };
        if open {
            self.notes.borrow_mut().insert(
                "The base path of the application is only set in some environments; paths are listed without it."
                    .to_owned(),
            );
            return Ok(String::new());
        }
        self.path_text(&base)
    }

    fn nitro_base(&self, config: &Val) -> PathText {
        let base = config
            .entry("app")
            .and_then(|a| a.entry("baseURL"))
            .or_else(|| config.entry("baseURL"))
            .or_else(|| config.entry("nitro").and_then(|n| n.entry("baseURL")));
        self.config_path(base)
    }

    /// The object given to defineRouteMeta, which describes the operation.
    fn route_meta(&self, module: &Rc<Module>) -> Option<Val> {
        for item in module.root.kids() {
            if !item.is("expression_statement") {
                continue;
            }
            let Some(call) = item.kid("call_expression") else {
                continue;
            };
            if call.field_text("function") != "defineRouteMeta" {
                continue;
            }
            let args = self.arguments(&call.field("arguments")?, &module.scope);
            return args
                .first()?
                .entry("openAPI")
                .map(|doc| Val::map(vec![("%openapi".to_owned(), doc)]));
        }
        None
    }

    /// The function a plugin or a module of Nuxt and Nitro is made of.
    fn setup_of(val: &Val, depth: u32) -> Option<Val> {
        match val {
            Val::Func(_) => Some(val.clone()),
            Val::Map(_) => Self::setup_of(&val.entry("setup")?, depth + 1),
            Val::Sym(_) if depth < 4 => {
                let (_, args, _) = val.as_call()?;
                args.iter().find_map(|a| Self::setup_of(a, depth + 1))
            }
            _ => None,
        }
    }

    /// Source files directly in a folder, and index files one folder below.
    fn files_in(&self, dir: &str) -> Vec<String> {
        let below = format!("{dir}/");
        self.project
            .sources
            .texts
            .keys()
            .filter(|p| {
                let Some((stem, ext)) = p.strip_prefix(&below).and_then(|r| r.rsplit_once('.'))
                else {
                    return false;
                };
                EXTENSIONS.contains(&ext)
                    && !stem.ends_with(".d")
                    && (!stem.contains('/')
                        || stem.ends_with("/index") && stem.matches('/').count() == 1)
            })
            .cloned()
            .collect()
    }

    /// Run the modules of Nuxt and the plugins of Nitro that are part of the
    /// project: both can add routes. Gives the handlers the modules add.
    fn nitro_start(&self, home: &str, config: &Val, nuxt: bool) -> Vec<Val> {
        let run = |rel: &str, args: Vec<Val>| {
            let setup = self
                .load(rel)
                .and_then(|m| self.export_of(m.id, "default"))
                .and_then(|v| Self::setup_of(&v, 0));
            if let Some(setup) = setup {
                self.call_val(&setup, args, None);
            }
        };
        if nuxt {
            self.shared
                .borrow_mut()
                .insert(ADDED.to_owned(), Val::list(Vec::new()));
            let mut modules = self.files_in(&in_dir(home, "modules"));
            for listed in config
                .entry("modules")
                .map(|m| m.items())
                .unwrap_or_default()
            {
                let listed = match &listed {
                    Val::List(parts) => parts.borrow().first().cloned().unwrap_or(Val::Nothing),
                    other => other.clone(),
                };
                if let Some(setup) = Self::setup_of(&listed, 0) {
                    self.call_val(&setup, vec![Val::opaque(None), Val::opaque(None)], None);
                }
                let Some(name) = listed.as_str() else {
                    continue;
                };
                let local = ["~~/", "@@/", "~/", "@/", "./"]
                    .iter()
                    .find_map(|p| name.strip_prefix(p));
                let found = local.and_then(|n| self.project.file(&in_dir(home, n)));
                modules.extend(found.filter(|f| !modules.contains(f)));
            }
            for rel in modules {
                run(&rel, vec![Val::map(Vec::new()), Val::opaque(None)]);
            }
        }
        let mut plugins: Vec<String> = Vec::new();
        for folder in nitro_folders(config, nuxt) {
            plugins.extend(self.files_in(&in_dir(home, &in_dir(&folder, "plugins"))));
        }
        if !plugins.is_empty() {
            let router = self.new_router("nitro", true, None, None);
            let hooks = self.nitro_middleware(home, config, nuxt);
            if !hooks.is_empty() {
                router.push(Entry::Use(Rc::new(Use {
                    path: None,
                    handlers: hooks,
                })));
            }
            for rel in plugins {
                let app = Val::map(vec![
                    ("router".to_owned(), Val::Router(Rc::clone(&router))),
                    ("h3App".to_owned(), Val::Router(Rc::clone(&router))),
                    ("h3".to_owned(), Val::Router(Rc::clone(&router))),
                ]);
                run(&rel, vec![app]);
            }
        }
        let added = self.shared.borrow_mut().remove(ADDED);
        added.map(|a| a.items()).unwrap_or_default()
    }

    /// addServerHandler of @nuxt/kit.
    pub fn handler_added(&self, handler: &Val) {
        if let Some(Val::List(list)) = self.shared.borrow().get(ADDED) {
            list.borrow_mut().push(handler.clone());
        }
    }

    /// Files of the middleware folder run before every handler, by name.
    fn nitro_middleware(&self, home: &str, config: &Val, nuxt: bool) -> Vec<Val> {
        let mut out = Vec::new();
        for folder in nitro_folders(config, nuxt) {
            let dir = in_dir(home, &in_dir(&folder, "middleware"));
            let files: Vec<String> = self
                .project
                .sources
                .texts
                .keys()
                .filter(|p| p.starts_with(&format!("{dir}/")))
                .cloned()
                .collect();
            for rel in files {
                let hook = self
                    .load(&rel)
                    .and_then(|m| self.export_of(m.id, "default"));
                if let Some(hook) = hook {
                    out.push(hook_of(hook, self.exchange("nitro")));
                }
            }
        }
        out
    }

    /// Handlers a configuration lists with their routes.
    fn nitro_config(&self, home: &str, stem: &str, added: Vec<Val>) -> Vec<Op> {
        let config = self.config_of(home, stem);
        let mut entries: Vec<(Val, Val)> = added
            .into_iter()
            .filter_map(|item| Some((item.entry("route")?, item)))
            .collect();
        let nitro = config.entry("nitro").unwrap_or(Val::Nothing);
        for (table, key) in [
            (&config, "serverHandlers"),
            (&config, "handlers"),
            (&nitro, "handlers"),
        ] {
            for item in table.entry(key).map(|h| h.items()).unwrap_or_default() {
                if let Some(route) = item.entry("route") {
                    entries.push((route, item));
                }
            }
        }
        for table in [config.entry("routes"), nitro.entry("routes")] {
            for (route, item) in table.map(|t| t.entries()).unwrap_or_default() {
                let item = match &item {
                    Val::Str(_) => Val::map(vec![("handler".to_owned(), item)]),
                    other => other.clone(),
                };
                entries.push((Val::str(route), item));
            }
        }
        let Some(file) = self.project.file(&in_dir(home, stem)) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (route, item) in entries {
            if item.entry("middleware").and_then(|m| m.as_bool()) == Some(true) {
                continue;
            }
            let (from, line) = item.place().unwrap_or_else(|| (file.clone(), 1));
            let base = self.nitro_base(&config);
            let path = match base.and_then(|base| Ok((base, self.path_text(&route)?))) {
                Ok((base, path)) => format!(
                    "{}/{}",
                    base.trim_end_matches('/'),
                    path.trim_start_matches('/')
                ),
                Err(code) => {
                    self.look_at(&from, line, &code, "The path is only known at run time.");
                    continue;
                }
            };
            let method = item
                .entry("method")
                .and_then(|m| m.as_str())
                .map_or_else(|| "ANY".to_owned(), |m| m.to_ascii_uppercase());
            let forms = match self.forms_of("nitro", &from, &path) {
                Ok(forms) => forms,
                Err(reason) => {
                    self.look_at(&from, line, &path, &reason);
                    continue;
                }
            };
            let handler = item
                .entry("handler")
                .and_then(|h| {
                    let text = h.as_str()?;
                    let place = match self.project.resolve(&text, &file) {
                        super::project::Target::File(found) => Some(found),
                        super::project::Target::Library(_) => {
                            self.place(&h, &file).and_then(|p| self.project.file(&p))
                        }
                    };
                    let module = self.load(&place?)?;
                    self.export_of(module.id, "default")
                })
                .unwrap_or(Val::Nothing);
            out.extend(self.direct(Direct {
                framework: "nitro",
                label: if stem == "nuxt.config" {
                    "nuxt"
                } else {
                    "nitro"
                },
                method: &method,
                file: from,
                line,
                forms: &forms,
                handler,
                before: self.nitro_middleware(home, &config, stem == "nuxt.config"),
                options: None,
                notes: Vec::new(),
            }));
        }
        out
    }

    /// Functions of server/utils are there without an import.
    pub fn shared_util(&self, name: &str, rel: &str) -> Option<Val> {
        let home = match rel.find("server/") {
            Some(at) if at == 0 || rel[..at].ends_with('/') => &rel[..at],
            _ => dir_of(rel),
        };
        let home = home.trim_end_matches('/');
        for folder in ["server/utils", "utils", "shared/utils", "src/utils"] {
            let dir = format!("{}/", in_dir(home, folder));
            let files: Vec<String> = self
                .project
                .sources
                .texts
                .range(dir.clone()..)
                .take_while(|(p, _)| p.starts_with(&dir))
                .filter(|(_, text)| text.contains(name) && text.contains("export"))
                .map(|(p, _)| p.clone())
                .collect();
            for file in files {
                if file == rel {
                    continue;
                }
                let Some(module) = self.load(&file) else {
                    continue;
                };
                let found = self.module_map(module.id);
                if let Some((_, val)) = found.into_iter().find(|(n, _)| n == name) {
                    return Some(val);
                }
            }
        }
        None
    }

    // ----- Remix and React Router -----

    fn remix_home(&self, rel: &str) -> String {
        ["react-router.config", "remix.config", "vite.config"]
            .iter()
            .map(|stem| self.home(rel, stem))
            .max_by_key(String::len)
            .unwrap_or_default()
    }

    /// The settings of Remix: a file of their own, or what the plugin of Vite
    /// is given.
    fn remix_settings(&self, home: &str) -> Val {
        for stem in ["react-router.config", "remix.config"] {
            let own = self.config_of(home, stem);
            if !own.is_nothing() {
                return own;
            }
        }
        let plugins = self.config_of(home, "vite.config").entry("plugins");
        plugins
            .map(|p| super::routers::flat(&[p]))
            .unwrap_or_default()
            .iter()
            .find_map(|plugin| {
                let (of, args, _) = plugin.as_call()?;
                let (pkg, _) = of.ext_name()?;
                pkg.starts_with("@remix-run/dev")
                    .then(|| args.first().cloned())
            })
            .flatten()
            .unwrap_or(Val::Nothing)
    }

    /// The folder of the application, below the project.
    fn remix_app(settings: &Val) -> String {
        settings
            .entry("appDirectory")
            .and_then(|d| d.as_str())
            .and_then(|d| crate::langs::script::clean_path(&d))
            .unwrap_or_else(|| "app".to_owned())
    }

    fn remix_base(&self, settings: &Val) -> String {
        settings
            .entry("basename")
            .and_then(|b| self.path_text(&b).ok())
            .unwrap_or_default()
    }

    /// Routes the settings add: routes(defineRoutes) { ... }.
    fn remix_added(&self, home: &str) -> Vec<Op> {
        let settings = self.remix_settings(home);
        let Some(routes) = settings.entry("routes").filter(Val::is_callable) else {
            return Vec::new();
        };
        self.shared.borrow_mut().extend([
            (REMIX_MADE.to_owned(), Val::list(Vec::new())),
            (REMIX_BELOW.to_owned(), Val::str("")),
        ]);
        self.call_val(&routes, vec![Val::ext("%remix", &["defineRoutes"])], None);
        self.shared.borrow_mut().remove(REMIX_BELOW);
        let made = self.shared.borrow_mut().remove(REMIX_MADE);
        let base = self.remix_base(&settings);
        let app = in_dir(home, &Self::remix_app(&settings));
        let mut out = Vec::new();
        for entry in made.map(|m| m.items()).unwrap_or_default() {
            let text = |key: &str| entry.entry(key).and_then(|v| v.as_str());
            let (Some(path), Some(file)) = (text("path"), text("file")) else {
                continue;
            };
            let found = crate::langs::script::clean_path(&in_dir(&app, &file))
                .and_then(|f| self.project.file(&f));
            match found {
                Some(found) => {
                    out.extend(self.resource_route(&found, &base, &path_parts(&[path])));
                }
                None => {
                    let (at, line) = entry
                        .entry("line")
                        .and_then(|l| Some((text("at")?, l.as_int()? as u32)))
                        .unwrap_or_default();
                    self.look_at(&at, line, &path, "The file of this route was not found.");
                }
            }
        }
        out
    }

    /// defineRoutes((route) => ...) and route(path, file, options, children).
    pub fn remix_config_call(&self, name: &str, args: &[Val], at: Option<&Nd>) {
        if name == "defineRoutes" {
            if let Some(run) = args.first() {
                self.call_val(run, vec![Val::ext("%remix", &["route"])], at);
            }
            return;
        }
        let below = self.shared.borrow().get(REMIX_BELOW).and_then(Val::as_str);
        let (Some(below), Some(path)) = (below, args.first()) else {
            return;
        };
        let full = if path.is_nothing() {
            below.clone()
        } else {
            match self.path_text(path) {
                Ok(path) => format!("{below}/{}", path.trim_start_matches('/')),
                Err(code) => {
                    if let Some(nd) = at {
                        let (file, line) = Js::place_of(Some(nd));
                        self.look_at(&file, line, &code, "The path is only known at run time.");
                    }
                    return;
                }
            }
        };
        let (from, line) = Js::place_of(at);
        if let (Some(file), Some(Val::List(made))) =
            (args.get(1), self.shared.borrow().get(REMIX_MADE))
        {
            made.borrow_mut().push(Val::map(vec![
                ("path".to_owned(), Val::str(&full)),
                ("file".to_owned(), file.clone()),
                ("at".to_owned(), Val::str(&from)),
                ("line".to_owned(), Val::Num(f64::from(line))),
            ]));
        }
        if let Some(children) = args.iter().skip(2).find(|a| a.is_callable()) {
            let set = |to: &str| {
                self.shared
                    .borrow_mut()
                    .insert(REMIX_BELOW.to_owned(), Val::str(to));
            };
            set(&full);
            self.call_val(children, Vec::new(), at);
            set(&below);
        }
    }

    fn remix_file(&self, rel: &str) -> Option<Vec<Op>> {
        let home = self.remix_home(rel);
        let settings = self.remix_settings(&home);
        let app = Self::remix_app(&settings);
        let base = self.remix_base(&settings);
        let local = below(rel, &home)?;
        let inner = local.strip_prefix(&format!("{app}/"))?;
        let table = self.project.file(&in_dir(&home, &format!("{app}/routes")));
        let table = table.filter(|t| !t.contains("/routes/"));
        if Some(rel) == table.as_deref() {
            let module = self.load(rel)?;
            let list = self.export_of(module.id, "default")?;
            let mut out = Vec::new();
            self.route_table(&list, &[base], &in_dir(&home, &app), &mut out);
            return Some(out);
        }
        // With a table of routes the folder only counts when it is asked to.
        if let Some(table) = &table {
            let text = self.project.sources.text(table).unwrap_or("");
            if !text.contains("flatRoutes") {
                return None;
            }
        }
        let file = inner.strip_prefix("routes/")?;
        let (stem, _) = file.rsplit_once('.')?;
        let parts = remix_parts(stem, self.remix_nests(rel, &home))?;
        Some(self.resource_route(rel, &base, &parts))
    }

    /// Whether the folders of version 1 of Remix name the routes.
    fn remix_nests(&self, rel: &str, home: &str) -> bool {
        let config = ["js", "mjs", "cjs", "ts"]
            .iter()
            .find_map(|ext| {
                self.project
                    .sources
                    .text(&in_dir(home, &format!("remix.config.{ext}")))
            })
            .unwrap_or("");
        let plain: String = config.split_whitespace().collect();
        if plain.contains("createRoutesFromFolders(") {
            return true;
        }
        [
            "@remix-run/dev",
            "@remix-run/node",
            "@remix-run/server-runtime",
            "@remix-run/react",
        ]
        .iter()
        .find_map(|library| self.major(rel, library))
        .is_some_and(|major| major == 1)
            && !plain.contains("v2_routeConvention:true")
    }

    /// A route module without a page: its loader and action are the API.
    fn resource_route(&self, rel: &str, base: &str, parts: &[Part]) -> Vec<Op> {
        let Some(module) = self.load(rel) else {
            return Vec::new();
        };
        let exports = self.module_map(module.id);
        let has = |name: &str| exports.iter().any(|(n, _)| n == name);
        if has("default") {
            if has("action") {
                self.notes.borrow_mut().insert(
                    "Loaders and actions of pages serve the pages themselves and are not listed."
                        .to_owned(),
                );
            }
            return Vec::new();
        }
        let forms = forms(base, parts);
        let mut out = Vec::new();
        if has("loader") {
            out.extend(self.by_comparing(
                &module,
                "loader",
                "remix",
                "remix",
                &["GET"],
                &forms,
                &[],
            ));
        }
        if has("action") {
            out.extend(self.by_comparing(
                &module,
                "action",
                "remix",
                "remix",
                &["POST", "PUT", "PATCH", "DELETE"],
                &forms,
                &[],
            ));
        }
        out
    }

    /// route('path', 'file', [children]) of routes.ts.
    fn route_table(&self, list: &Val, base: &[String], dir: &str, out: &mut Vec<Op>) {
        self.deeper((), || self.route_table_in(list, base, dir, out))
    }

    fn route_table_in(&self, list: &Val, base: &[String], dir: &str, out: &mut Vec<Op>) {
        for item in super::routers::flat(std::slice::from_ref(list)) {
            let Some((of, args, _)) = item.as_call() else {
                continue;
            };
            let Some((_, name)) = of.ext_name() else {
                continue;
            };
            let children = args.iter().rev().find(|a| matches!(a, Val::List(_)));
            let (path, file) = match name.rsplit('.').next().unwrap_or("") {
                "route" => (args.first(), args.get(1)),
                "index" | "layout" => (None, args.first()),
                "prefix" => (args.first(), None),
                _ => continue,
            };
            let mut below = base.to_vec();
            match path.map(|p| self.path_text(p)) {
                Some(Ok(path)) => below.push(path),
                Some(Err(_)) if path.is_some_and(Val::is_nothing) => {}
                Some(Err(code)) => {
                    let (at, line) = item
                        .as_sym()
                        .and_then(|s| s.at.as_ref())
                        .map(|n| (n.f.rel.clone(), n.line()))
                        .unwrap_or_default();
                    self.look_at(&at, line, &code, "The path is only known at run time.");
                    continue;
                }
                None => {}
            }
            let file = file
                .and_then(Val::as_str)
                .and_then(|f| crate::langs::script::clean_path(&in_dir(dir, &f)))
                .and_then(|f| self.project.file(&f));
            if let Some(file) = file {
                out.extend(self.resource_route(&file, "", &path_parts(&below)));
            }
            if let Some(children) = children {
                self.route_table(children, &below, dir, out);
            }
        }
    }

    // ----- Others with routes in files -----

    fn other_file(&self, rel: &str) -> Option<Vec<Op>> {
        let text = self.project.sources.text(rel)?;
        let package = self
            .project
            .package_of(rel)
            .map(|(dir, _)| dir.clone())
            .unwrap_or_default();
        let local = below(rel, &package)?;
        let (stem, _) = local.rsplit_once('.')?;
        // Cloudflare Pages: functions/api/items.ts with onRequestGet
        if let Some(at) = position(stem, "functions") {
            if text.contains("onRequest") {
                let module = self.load(rel)?;
                let names = [
                    ("onRequestGet", "GET"),
                    ("onRequestPost", "POST"),
                    ("onRequestPut", "PUT"),
                    ("onRequestPatch", "PATCH"),
                    ("onRequestDelete", "DELETE"),
                    ("onRequestHead", "HEAD"),
                    ("onRequestOptions", "OPTIONS"),
                    ("onRequest", "ANY"),
                ];
                let forms = forms("", &bracket_parts(&stem[at..]));
                if stem.ends_with("_middleware") {
                    return Some(Vec::new());
                }
                return Some(self.by_export(
                    &module,
                    "worker",
                    "generic",
                    &names,
                    &forms,
                    &[],
                    &[],
                ));
            }
        }
        let exports_verb = ENDPOINT_METHODS.iter().any(|m| {
            text.contains(&format!("function {m}"))
                || text.contains(&format!("const {m} "))
                || text.contains(&format!("const {m}:"))
                || text.contains(&format!("as {m}"))
                || text.contains(&format!("{m},"))
        }) && text.contains("export");
        let names: Vec<(&str, &str)> = ENDPOINT_METHODS
            .iter()
            .map(|m| (*m, *m))
            .chain([("ALL", "ANY")])
            .collect();
        // Expo Router: app/items+api.ts
        if let (Some(stem), Some(at)) = (stem.strip_suffix("+api"), position(stem, "app")) {
            let module = self.load(rel)?;
            let forms = forms("", &bracket_parts(&stem[at..]));
            return Some(self.by_export(&module, "next", "generic", &names, &forms, &[], &[]));
        }
        // These have their own files for routes; others only help them.
        let elsewhere = [
            "next",
            "@sveltejs/kit",
            "nuxt",
            "nitropack",
            "@remix-run/node",
            "@react-router/node",
        ];
        if elsewhere
            .iter()
            .any(|name| self.project.depends_on(rel, name))
        {
            return None;
        }
        // Astro, SolidStart and the like: a file per path, a function per method.
        if exports_verb {
            let at = ["pages", "routes", "app"]
                .iter()
                .find_map(|folder| position(stem, folder));
            // Without such a folder "api" itself is part of the path.
            let at = at.or_else(|| position(stem, "api").map(|at| at.saturating_sub(4)))?;
            let module = self.load(rel)?;
            let exports = self.module_map(module.id);
            let any = names.iter().any(|(n, _)| {
                exports
                    .iter()
                    .any(|(e, v)| e == n && super::routers::holds_function(v, 1))
            });
            if !any {
                return None;
            }
            let inner = stem[at..]
                .trim_end_matches("/route")
                .trim_end_matches("/+server");
            let forms = forms("", &bracket_parts(inner));
            return Some(self.by_export(&module, "sveltekit", "generic", &names, &forms, &[], &[]));
        }
        // Vercel functions: api/items.ts with one handler
        let vercel = self.project.depends_on(rel, "@vercel/node")
            || self
                .project
                .sources
                .contains(&in_dir(&package, "vercel.json"));
        if vercel && stem.starts_with("api/") && !stem.contains("/_") {
            let module = self.load(rel)?;
            let handler = self.export_of(module.id, "default")?;
            if self.holds_router(&handler) || !super::routers::holds_function(&handler, 1) {
                return None;
            }
            let forms = forms("", &bracket_parts(stem));
            return Some(self.by_comparing(
                &module,
                "default",
                "express",
                "generic",
                &["ANY"],
                &forms,
                &[],
            ));
        }
        None
    }
}

/// Middleware with the arguments it is called with.
pub(super) fn hook_of(hook: Val, args: Vec<Val>) -> Val {
    Val::map(vec![
        ("%hook".to_owned(), hook),
        ("%args".to_owned(), Val::list(args)),
    ])
}

fn in_dir(dir: &str, name: &str) -> String {
    match (dir.is_empty(), name.is_empty()) {
        (true, _) => name.to_owned(),
        (_, true) => dir.to_owned(),
        _ => format!("{dir}/{name}"),
    }
}

fn below<'a>(rel: &'a str, dir: &str) -> Option<&'a str> {
    if dir.is_empty() {
        return Some(rel);
    }
    rel.strip_prefix(dir)?.strip_prefix('/')
}

/// Where the path after a folder of this name starts.
fn position(stem: &str, folder: &str) -> Option<usize> {
    let mut at = 0;
    for seg in stem.split('/') {
        let next = at + seg.len() + 1;
        if seg == folder && next < stem.len() {
            return Some(next);
        }
        at = next;
    }
    None
}

/// The folders Nitro looks into, relative to the project.
fn nitro_folders(config: &Val, nuxt: bool) -> Vec<String> {
    let named = |key: &str| {
        config.entry(key).and_then(|d| d.as_str()).and_then(|d| {
            let d = d.trim_start_matches("~/").trim_start_matches("~~/");
            crate::langs::script::clean_path(d)
        })
    };
    let mut out = Vec::new();
    out.extend(named("serverDir"));
    if nuxt {
        out.push("server".to_owned());
    } else {
        out.extend(named("srcDir"));
        for scan in config
            .entry("scanDirs")
            .map(|s| s.items())
            .unwrap_or_default()
        {
            out.extend(
                scan.as_str()
                    .and_then(|s| crate::langs::script::clean_path(&s)),
            );
        }
        if out.is_empty() {
            out.extend(["server", "", "src"].map(str::to_owned));
        }
    }
    out.dedup();
    out
}

/// Whether a file is a Nitro route: below api/ or not, and the rest of its path.
fn nitro_place<'a>(local: &'a str, config: &Val, nuxt: bool) -> Option<(bool, &'a str)> {
    // A layer of Nuxt has the same folders as the application.
    let local = match local.strip_prefix("layers/") {
        Some(rest) if nuxt => rest.split_once('/')?.1,
        _ => local,
    };
    for folder in nitro_folders(config, nuxt) {
        let Some(inner) = below(local, &folder) else {
            continue;
        };
        if let Some(rest) = inner.strip_prefix("api/") {
            return Some((true, rest));
        }
        if let Some(rest) = inner.strip_prefix("routes/") {
            return Some((false, rest));
        }
    }
    None
}

/// [id], [id=matcher], [[id]], [...rest] and [[...rest]] in one segment.
fn bracket(seg: &str) -> Part {
    let mut text = String::new();
    let mut names = Vec::new();
    let mut optional = false;
    let mut rest = seg;
    while let Some(start) = rest.find('[') {
        let after = &rest[start + 1..];
        let double = after.starts_with('[');
        let found = if double {
            after[1..]
                .find("]]")
                .map(|e| (&after[1..=e], &after[e + 3..]))
        } else {
            after.find(']').map(|e| (&after[..e], &after[e + 1..]))
        };
        let Some((inner, next)) = found else { break };
        text.push_str(&rest[..start]);
        rest = next;
        // [x+3a] and [u+00e9] stand for a character.
        if let Some(code) = inner
            .strip_prefix("x+")
            .or_else(|| inner.strip_prefix("u+"))
        {
            for part in code.split('-') {
                if let Some(c) = u32::from_str_radix(part, 16).ok().and_then(char::from_u32) {
                    text.push(c);
                }
            }
            continue;
        }
        let name = inner.trim_start_matches("...");
        let name = name.split('=').next().unwrap_or(name);
        let name = if name.is_empty() { "path" } else { name };
        optional |= double;
        text.push_str(&format!("{{{name}}}"));
        names.push(name.to_owned());
    }
    text.push_str(rest);
    Part {
        text,
        names,
        optional,
    }
}

/// Segments of a path below a folder; a last index stands for the folder.
fn bracket_parts(path: &str) -> Vec<Part> {
    let mut segs: Vec<&str> = path
        .split('/')
        .filter(|s| !s.is_empty() && !(s.starts_with('(') && s.ends_with(')')))
        .collect();
    if segs.last() == Some(&"index") {
        segs.pop();
    }
    segs.iter().map(|s| bracket(s)).collect()
}

/// Every path some pieces stand for, the shorter ones first.
fn forms(base: &str, parts: &[Part]) -> Vec<Form> {
    let base = base.trim_end_matches('/');
    let mut out: Vec<(String, Vec<String>)> = vec![(base.to_owned(), Vec::new())];
    for part in parts {
        let mut next = Vec::new();
        for (path, names) in &out {
            if part.optional && out.len() < 16 {
                next.push((path.clone(), names.clone()));
            }
            let mut all = names.clone();
            all.extend(part.names.iter().cloned());
            next.push((format!("{path}/{}", part.text), all));
        }
        out = next;
    }
    let mut done: Vec<Form> = Vec::new();
    for (path, names) in out {
        let path = if path.is_empty() {
            "/".to_owned()
        } else {
            path
        };
        if done.iter().any(|f| f.path == path) {
            continue;
        }
        done.push(Form {
            path,
            types: names.into_iter().map(|n| (n, string_schema())).collect(),
            patterns: Vec::new(),
        });
    }
    done
}

/// Whether a path with parameters is the one for an address.
fn leads_to(path: &str, address: &str) -> bool {
    let own: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let given: Vec<&str> = address.split('/').filter(|s| !s.is_empty()).collect();
    own.len() == given.len()
        && own
            .iter()
            .zip(&given)
            .all(|(a, b)| a == b || a.starts_with('{') && a.ends_with('}'))
}

/// Path patterns of React Router: :id, :id?, * and text.
fn path_parts(below: &[String]) -> Vec<Part> {
    let mut parts = Vec::new();
    for seg in below
        .iter()
        .flat_map(|p| p.split('/'))
        .filter(|s| !s.is_empty())
    {
        let optional = seg.ends_with('?');
        let seg = seg.trim_end_matches('?');
        parts.push(match seg.strip_prefix(':') {
            // :id.json keeps its ending
            Some(name) => match name.split_once('.') {
                Some((name, rest)) => Part {
                    text: format!("{{{name}}}.{rest}"),
                    names: vec![name.to_owned()],
                    optional,
                },
                None => Part::param(name, optional),
            },
            None if seg == "*" => Part::param("splat", false),
            None => Part {
                optional,
                ..Part::plain(seg)
            },
        });
    }
    parts
}

/// The path of a file in app/routes. None for files that are no route.
fn remix_parts(stem: &str, first: bool) -> Option<Vec<Part>> {
    if first {
        return Some(remix_folders(stem));
    }
    // Only files in the folder itself and one module per folder below it.
    let name = match stem.split('/').collect::<Vec<_>>().as_slice() {
        [one] => *one,
        [folder, "route" | "index"] => *folder,
        _ => return None,
    };
    let mut parts = Vec::new();
    for (seg, raw, optional) in remix_segments(name) {
        if raw.starts_with('_') {
            continue;
        }
        let seg = if raw.ends_with('_') {
            seg.trim_end_matches('_')
        } else {
            &seg
        };
        parts.push(remix_part(seg, raw.trim_start_matches('('), optional));
    }
    Some(parts)
}

/// The convention of version 1: folders nest, two underscores hide a segment
/// and an index stands for its folder.
fn remix_folders(stem: &str) -> Vec<Part> {
    let segs = stem.replace('/', ".");
    remix_segments(&segs)
        .into_iter()
        .filter(|(seg, raw, _)| !raw.starts_with("__") && !(raw == "index" && seg == "index"))
        .map(|(seg, raw, optional)| remix_part(&seg, raw.trim_start_matches('('), optional))
        .collect()
}

/// A name cut at its dots: text without marks, as written, and whether it is
/// optional. Nothing inside [ ] is a mark.
fn remix_segments(name: &str) -> Vec<(String, String, bool)> {
    let mut out = Vec::new();
    let (mut seg, mut raw, mut optional) = (String::new(), String::new(), false);
    let mut open = false;
    for c in name.chars() {
        match c {
            '.' if !open => {
                out.push((std::mem::take(&mut seg), std::mem::take(&mut raw), optional));
                optional = false;
                continue;
            }
            '[' if !open => open = true,
            ']' if open => open = false,
            '(' if !open && raw.is_empty() => optional = true,
            ')' if !open && optional => {}
            _ => seg.push(c),
        }
        raw.push(c);
    }
    out.push((seg, raw, optional));
    out.retain(|(seg, _, _)| !seg.is_empty());
    out
}

fn remix_part(seg: &str, raw: &str, optional: bool) -> Part {
    match seg.strip_prefix('$').filter(|_| raw.starts_with('$')) {
        Some("") => Part::param("splat", false),
        Some(name) => {
            let end = name
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
                .unwrap_or(name.len());
            Part {
                text: format!("{{{}}}{}", &name[..end], &name[end..]),
                names: vec![name[..end].to_owned()],
                optional,
            }
        }
        None => Part {
            optional,
            ..Part::plain(seg)
        },
    }
}

/// Whether a matcher of a Next.js middleware covers a path.
fn matcher_covers(rule: &str, path: &str) -> bool {
    // /((?!api|_next/static).*)
    if let Some(inner) = rule.strip_prefix("/((?!") {
        if let Some(end) = inner.find(')') {
            let own = path.trim_start_matches('/');
            return !inner[..end].split('|').any(|w| {
                !w.is_empty() && !w.contains('*') && own.starts_with(w.trim_start_matches('/'))
            });
        }
    }
    let mut have = path.split('/').filter(|s| !s.is_empty());
    for seg in rule.split('/').filter(|s| !s.is_empty()) {
        if seg == "(.*)" || seg.starts_with(':') && seg.ends_with('*') {
            return true;
        }
        let Some(own) = have.next() else { return false };
        if let Some(name) = seg.strip_prefix(':') {
            if name.ends_with('+') {
                return true;
            }
            continue;
        }
        // (api|trpc)(.*)
        if let Some(inner) = seg.strip_prefix('(') {
            let Some((choices, rest)) = inner.split_once(')') else {
                return true;
            };
            if choices
                .split('|')
                .any(|c| c == own || !rest.is_empty() && own.starts_with(c))
            {
                if rest == "(.*)" {
                    return true;
                }
                continue;
            }
            return false;
        }
        if let Some(start) = seg.strip_suffix("(.*)") {
            return own.starts_with(start);
        }
        if own != seg {
            return false;
        }
    }
    have.next().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(parts: &[Part]) -> Vec<String> {
        forms("", parts).into_iter().map(|f| f.path).collect()
    }

    #[test]
    fn brackets_give_parameters_and_choices() {
        assert_eq!(
            paths(&bracket_parts("shelves/[shelfId]/labels/index")),
            ["/shelves/{shelfId}/labels"]
        );
        assert_eq!(
            paths(&bracket_parts("(shop)/items/[[lang]]/list")),
            ["/items/list", "/items/{lang}/list"]
        );
        assert_eq!(paths(&bracket_parts("files/[...rest]")), ["/files/{rest}"]);
        assert_eq!(
            paths(&bracket_parts("report-[id].csv")),
            ["/report-{id}.csv"]
        );
        assert_eq!(paths(&bracket_parts("a/[x+3a]b")), ["/a/:b"]);
        assert_eq!(paths(&bracket_parts("n/[id=integer]")), ["/n/{id}"]);
    }

    #[test]
    fn remix_names_give_paths() {
        let path = |stem: &str| paths(&remix_parts(stem, false).unwrap_or_default());
        assert_eq!(path("api.crates.$crateId"), ["/api/crates/{crateId}"]);
        assert_eq!(path("_auth.token"), ["/token"]);
        assert_eq!(path("crates_.$id.labels"), ["/crates/{id}/labels"]);
        assert_eq!(path("sitemap[.]xml"), ["/sitemap.xml"]);
        assert_eq!(path("($lang).feed"), ["/feed", "/{lang}/feed"]);
        assert_eq!(path("files.$"), ["/files/{splat}"]);
        assert_eq!(path("api.crates/route"), ["/api/crates"]);
        assert_eq!(path("crates/index"), ["/crates"]);
        assert_eq!(path("index"), ["/index"]);
        assert_eq!(path("crates.$crate-id[.]csv"), ["/crates/{crate-id}.csv"]);
        assert_eq!(path("[_]hidden.[__x]"), ["/_hidden/__x"]);
        assert!(remix_parts("crates/parts/table", false).is_none());
    }

    #[test]
    fn remix_folders_of_version_1() {
        let path = |stem: &str| paths(&remix_parts(stem, true).unwrap_or_default());
        assert_eq!(path("__layout/old/$id"), ["/old/{id}"]);
        assert_eq!(
            path("crates/$crateId/labels.$labelId"),
            ["/crates/{crateId}/labels/{labelId}"]
        );
        assert_eq!(path("crates/index"), ["/crates"]);
        assert_eq!(path("index"), ["/"]);
        assert_eq!(path("files/$"), ["/files/{splat}"]);
        assert_eq!(path("feed[.]xml"), ["/feed.xml"]);
        assert_eq!(path("api/($lang)/list"), ["/api/list", "/api/{lang}/list"]);
        assert_eq!(path("_kept/[index]"), ["/_kept/index"]);
    }

    #[test]
    fn matchers_of_middleware() {
        assert!(matcher_covers("/api/:path*", "/api/crates/{id}"));
        assert!(!matcher_covers("/dashboard/:path*", "/api/crates"));
        assert!(!matcher_covers("/((?!api|_next/static).*)", "/api/crates"));
        assert!(matcher_covers("/((?!login).*)", "/api/crates"));
        assert!(matcher_covers("/(api|trpc)(.*)", "/api/crates"));
        assert!(!matcher_covers("/api/admin", "/api/crates"));
    }
}
