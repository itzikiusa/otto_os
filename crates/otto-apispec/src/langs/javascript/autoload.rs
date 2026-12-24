//! @fastify/autoload: plugins loaded from a folder, with prefixes made of the
//! names of the folders and of what the files say themselves.

use std::rc::Rc;

use super::interp::Js;
use crate::ast::Nd;
use crate::langs::script::graph::Router;
use crate::langs::script::pattern::found;
use crate::langs::script::value::Val;

const ENDINGS: [&str; 6] = [".js", ".ts", ".mjs", ".cjs", ".mts", ".cts"];
const DEEPEST: u32 = 12;

/// What was given to the plugin.
struct Loader<'a> {
    top: String,
    options: &'a Val,
    /// Given to every plugin.
    given: Val,
    by_folder: Option<Val>,
    at: Option<&'a Nd>,
}

fn is_code(name: &str) -> bool {
    ENDINGS.iter().any(|e| name.ends_with(e))
        && ![".d.ts", ".d.mts", ".d.cts"]
            .iter()
            .any(|e| name.ends_with(e))
}

fn is_hook(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let stem = name.strip_prefix(['_', '.']).unwrap_or(&name);
    is_code(&name)
        && ["autohooks.", "auto_hooks."]
            .iter()
            .any(|s| stem.starts_with(s))
}

fn is_index(name: &str) -> bool {
    ENDINGS.iter().any(|e| name == format!("index{e}"))
}

/// Folders named _id or __id are path parameters.
fn with_params(prefix: &str) -> String {
    if prefix.contains("__") {
        prefix.replace("__", ":")
    } else {
        prefix.replace("/_", "/:")
    }
}

impl Js {
    pub(super) fn autoload(&self, router: &Rc<Router>, options: &Val, at: Option<&Nd>) {
        let from = at.map(|n| n.f.rel.clone()).unwrap_or_default();
        let dir = options.entry("dir").and_then(|d| self.place(&d, &from));
        let Some(dir) = dir else {
            if let Some(nd) = at {
                self.look(nd, "The folder the routes are loaded from is not known.");
            }
            return;
        };
        let loader = Loader {
            top: dir.clone(),
            options,
            given: options
                .entry("options")
                .unwrap_or_else(|| Val::map(Vec::new())),
            by_folder: match options.entry("dirNameRoutePrefix") {
                Some(Val::Bool(true)) | None => None,
                Some(other) => Some(other),
            },
            at,
        };
        self.autoload_dir(router, &loader, &dir, "", &[], 0);
    }

    fn autoload_dir(
        &self,
        router: &Rc<Router>,
        loader: &Loader,
        dir: &str,
        crumbs: &str,
        hooks: &[String],
        depth: u32,
    ) {
        if depth > DEEPEST {
            return;
        }
        let set = |key: &str| {
            loader
                .options
                .entry(key)
                .is_some_and(|v| v.truthy() == Some(true))
        };
        let names = self.project.sources.names_in(dir);
        let mut own_hooks = Vec::new();
        if set("autoHooks") {
            own_hooks = hooks.to_vec();
            if let Some(name) = names.iter().find(|n| is_hook(n)) {
                if set("overwriteHooks") {
                    own_hooks.clear();
                }
                own_hooks.push(format!("{dir}/{name}"));
            }
        }
        // Hooks and what they guard have a scope of their own.
        let scope = if own_hooks.is_empty() {
            Rc::clone(router)
        } else {
            let scope = self.new_router("fastify", false, None, loader.at);
            scope.data.borrow_mut().props = router.data.borrow().props.clone();
            self.mount(
                router,
                Ok(String::new()),
                Rc::clone(&scope),
                Vec::new(),
                None,
                loader.at,
            );
            for rel in &own_hooks {
                if let Some(hook) = self.plugin_in(rel) {
                    let done = Val::ext("%global", &["%answer"]);
                    let args = vec![Val::Router(Rc::clone(&scope)), loader.given.clone(), done];
                    self.call_val(&hook, args, loader.at);
                }
            }
            scope
        };
        let index = names.iter().find(|n| is_index(n));
        if let Some(name) = index {
            self.autoload_file(&scope, loader, &format!("{dir}/{name}"), crumbs);
        }
        let deepest = loader.options.entry("maxDepth").and_then(|d| d.as_int());
        for name in &names {
            if self.left_out(loader, name) {
                continue;
            }
            let rel = format!("{dir}/{name}");
            if self.project.sources.is_dir(&rel) {
                if deepest.is_some_and(|d| d <= i64::from(depth)) || name == "node_modules" {
                    continue;
                }
                let segment = match &loader.by_folder {
                    None => name.clone(),
                    Some(Val::Bool(_)) => String::new(),
                    Some(run) => {
                        let args = vec![Val::str(dir), Val::str(name)];
                        match self.call_val(run, args, loader.at) {
                            Val::Str(text) => text.to_string(),
                            _ => String::new(),
                        }
                    }
                };
                let below = format!("{crumbs}/{segment}");
                let pass: &[String] = if set("cascadeHooks") { &own_hooks } else { &[] };
                // Folders are loaded next to each other, not inside one another.
                self.autoload_dir(router, loader, &rel, &below, pass, depth + 1);
            } else if index.is_none() && is_code(name) && !is_hook(name) {
                self.autoload_file(&scope, loader, &rel, crumbs);
            }
        }
    }

    fn left_out(&self, loader: &Loader, name: &str) -> bool {
        match loader.options.entry("ignorePattern") {
            Some(Val::Regex(rule) | Val::Str(rule)) => found(&rule, name) == Some(true),
            _ => false,
        }
    }

    /// matchFilter and ignoreFilter look at the path below the folder.
    fn filtered(&self, loader: &Loader, rel: &str) -> bool {
        let local = rel.strip_prefix(&loader.top).unwrap_or(rel);
        let fits = |filter: &Val| match filter {
            Val::Str(text) => Some(local.contains(&**text)),
            Val::Regex(rule) => found(rule, local),
            run if run.is_callable() => self
                .call_val(run, vec![Val::str(local)], loader.at)
                .truthy(),
            _ => None,
        };
        let wanted = loader.options.entry("matchFilter").and_then(|f| fits(&f));
        let ignored = loader.options.entry("ignoreFilter").and_then(|f| fits(&f));
        wanted == Some(false) || ignored == Some(true)
    }

    /// The function a file exports, whichever way it does.
    fn plugin_in(&self, rel: &str) -> Option<Val> {
        let module = self.load(rel)?;
        self.export_of(module.id, "default")
            .filter(|v| v.is_callable() || v.entry("method").is_some())
            .or_else(|| module.whole.borrow().clone())
    }

    fn autoload_file(&self, router: &Rc<Router>, loader: &Loader, rel: &str, crumbs: &str) {
        if self.filtered(loader, rel) {
            return;
        }
        let Some(plugin) = self.plugin_in(rel) else {
            return;
        };
        let said = |key: &str| {
            let own = match &plugin {
                Val::Func(f) => f.prop(key),
                other => other.entry(key),
            };
            own.or_else(|| self.export_of(self.load(rel)?.id, key))
                .filter(|v| !v.is_nothing() && v.as_member().is_none())
        };
        if matches!(said("autoload"), Some(Val::Bool(false))) {
            return;
        }
        let mut config = said("autoConfig").unwrap_or(Val::Nothing);
        if config.is_callable() {
            let args = vec![Val::Router(Rc::clone(router))];
            config = self.call_val(&config, args, loader.at);
        }
        let mut items = config.entries();
        for (key, val) in loader.given.entries() {
            items.retain(|(k, _)| *k != key);
            items.push((key, val));
        }
        let base = items
            .iter()
            .find(|(k, _)| k == "prefix")
            .map(|(_, v)| self.path_text(v));
        items.retain(|(k, _)| k != "prefix");
        let written = |val: Val| self.path_text(&val);
        let prefix = match (said("prefixOverride"), said("autoPrefix")) {
            (Some(whole), _) => written(whole),
            (None, own) => {
                let own = own.map_or_else(|| Ok(crumbs.to_owned()), written);
                match (base.unwrap_or_else(|| Ok(String::new())), own) {
                    (Ok(base), Ok(own)) => {
                        let mut own = own;
                        while own.contains("//") {
                            own = own.replace("//", "/");
                        }
                        Ok(format!("{}{own}", base.strip_suffix('/').unwrap_or(&base)))
                    }
                    (Err(code), _) | (_, Err(code)) => Err(code),
                }
            }
        };
        let params = matches!(loader.options.entry("routeParams"), Some(Val::Bool(true)));
        let prefix = prefix.map(|p| if params { with_params(&p) } else { p });
        match prefix {
            Ok(prefix) => items.push(("prefix".to_owned(), Val::str(prefix))),
            Err(_) => items.push(("prefix".to_owned(), Val::opaque(loader.at))),
        }
        let options = Val::map(items);
        if plugin.entry("method").is_some() && !plugin.is_callable() {
            // One route, written as an object.
            let scope = self.new_router("fastify", false, None, loader.at);
            let path = match options.entry("prefix") {
                Some(prefix) => self.path_text(&prefix),
                None => Ok(String::new()),
            };
            self.mount(router, path, Rc::clone(&scope), Vec::new(), None, loader.at);
            self.router_call(&scope, "route", vec![plugin], loader.at);
            return;
        }
        if plugin.is_callable() {
            self.fastify_register(router, &[plugin, options], loader.at);
        }
    }
}
