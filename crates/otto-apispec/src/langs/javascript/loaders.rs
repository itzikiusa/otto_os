//! Packages that load a folder of modules and hand them the application:
//! consign, express-load, require-dir, require-directory and require-all.

use super::interp::Js;
use super::project::Target;
use crate::ast::Nd;
use crate::langs::script::graph::Router;
use crate::langs::script::value::Val;
use crate::langs::script::{clean_path, dir_of};

const FOLDERS: [&str; 4] = [
    "require-dir",
    "require-directory",
    "require-all",
    "include-all",
];
const ENDINGS: [&str; 6] = [".js", ".ts", ".mjs", ".cjs", ".mts", ".cts"];

/// The path of a module without its ending.
pub(super) fn stem_of(rel: &str) -> Option<&str> {
    if rel.ends_with(".d.ts") {
        return None;
    }
    ENDINGS.iter().find_map(|end| rel.strip_suffix(end))
}

/// Put a value into maps by the names of its folders.
fn put(names: &[&str], val: Val, into: &mut Vec<(String, Val)>) {
    let Some((first, rest)) = names.split_first() else {
        return;
    };
    let old = into.iter().position(|(k, _)| k == first);
    let val = if rest.is_empty() {
        val
    } else {
        let mut inner = old.map(|at| into[at].1.entries()).unwrap_or_default();
        put(rest, val, &mut inner);
        Val::map(inner)
    };
    match old {
        Some(at) => into[at].1 = val,
        None => into.push(((*first).to_owned(), val)),
    }
}

impl Js {
    /// The folder of the package a call stands in.
    fn package_dir(&self, at: Option<&Nd>) -> String {
        at.and_then(|nd| self.project.package_of(&nd.f.rel))
            .map(|(dir, _)| dir.clone())
            .unwrap_or_default()
    }

    /// consign({ cwd: 'app' }).include('models').then('routes').into(app)
    pub(super) fn loader_call(
        &self,
        of: &Val,
        name: &str,
        args: &[Val],
        at: Option<&Nd>,
    ) -> Option<Val> {
        if name != "into" || self.following() {
            return None;
        }
        let mut steps: Vec<(String, Vec<Val>)> = Vec::new();
        let mut near = of.clone();
        let options = loop {
            let (callee, given, _) = near.as_call()?;
            let given = given.to_vec();
            if let Some((pkg, _)) = callee.ext_name() {
                match pkg {
                    "consign" => break given.first().cloned(),
                    // load('models', { cwd: 'app' }).then('routes')
                    "express-load" => {
                        steps.push(("include".to_owned(), given.clone()));
                        break given.get(1).cloned();
                    }
                    _ => return None,
                }
            }
            let (inner, step) = callee.as_member()?;
            steps.push((step.to_owned(), given));
            near = inner.clone();
        };
        let app = args.first()?;
        let router = self.as_router(app)?;
        let cwd = options
            .and_then(|o| o.entry("cwd"))
            .and_then(|c| c.as_str())
            .unwrap_or_default();
        let base = if cwd.starts_with('/') {
            clean_path(&cwd)?
        } else {
            clean_path(&format!("{}/{cwd}", self.package_dir(at)))?
        };
        let mut files: Vec<String> = Vec::new();
        steps.reverse();
        for (step, given) in &steps {
            let named = given.iter().filter_map(Val::as_str);
            for path in named {
                let path = clean_path(&format!("{base}/{path}"))?;
                let found: Vec<String> = if self.project.sources.contains(&path) {
                    vec![path]
                } else {
                    let below = self.project.sources.below(&path);
                    below.into_iter().filter(|f| stem_of(f).is_some()).collect()
                };
                if step == "exclude" {
                    files.retain(|f| !found.contains(f));
                } else {
                    for file in found {
                        if !files.contains(&file) {
                            files.push(file);
                        }
                    }
                }
            }
        }
        for file in files {
            self.run_module(&router, &file, &base, args, at);
        }
        Some(app.clone())
    }

    /// Run one module with the application and keep what it gives on it.
    fn run_module(&self, router: &Router, file: &str, base: &str, args: &[Val], at: Option<&Nd>) {
        let mut val = self.module_value(file);
        if matches!(val, Val::Func(_)) {
            val = self.call_val(&val, args.to_vec(), at);
        }
        let local = file.strip_prefix(&format!("{base}/")).unwrap_or(file);
        let Some(stem) = stem_of(local) else { return };
        let names: Vec<&str> = stem.split('/').collect();
        let Some((first, rest)) = names.split_first() else {
            return;
        };
        if rest.is_empty() {
            router.set_prop(first, val);
            return;
        }
        let mut inner = router.prop(first).map(|p| p.entries()).unwrap_or_default();
        put(rest, val, &mut inner);
        router.set_prop(first, Val::map(inner));
    }

    /// _.each(routes, (route, key) => ...) and what else puts tables together.
    pub(super) fn lodash_call(
        &self,
        pkg: &str,
        name: &str,
        args: &[Val],
        at: Option<&Nd>,
    ) -> Option<Val> {
        let family = pkg.split('/').next()?;
        if !matches!(family, "lodash" | "lodash-es" | "underscore") {
            return None;
        }
        let name = pkg
            .split_once('/')
            .map_or(name, |(_, inner)| inner.trim_end_matches(".js"));
        let name = name.rsplit('.').next().unwrap_or(name);
        let first = args.first()?;
        let known = match first {
            Val::List(_) => true,
            Val::Map(map) => !map.open.get() && first.place().is_some(),
            Val::Module(_) => true,
            _ => false,
        };
        if !known {
            return None;
        }
        let object = !matches!(first, Val::List(_));
        let pairs = || self.global_call("%global", "Object.entries", &args[..1], at);
        match name {
            "each" | "forEach" | "forOwn" | "forIn" | "map" | "flatMap" | "filter"
            | "forEachRight" => {
                let method = match name {
                    "map" | "flatMap" | "filter" => name,
                    _ => "forEach",
                };
                if !object {
                    return Some(self.call_method(first, method, args[1..].to_vec(), at));
                }
                let func = args.get(1)?;
                let mut out = Vec::new();
                for pair in pairs()?.items() {
                    let pair = pair.items();
                    let (key, val) = (pair.first()?.clone(), pair.get(1)?.clone());
                    let given = self.call_val(func, vec![val.clone(), key], at);
                    match name {
                        "map" | "flatMap" => out.push(given),
                        "filter" if given.truthy() != Some(false) => out.push(val),
                        _ => {}
                    }
                }
                Some(if method == "forEach" {
                    first.clone()
                } else {
                    Val::list(out)
                })
            }
            "keys" => self.global_call("%global", "Object.keys", args, at),
            "values" => self.global_call("%global", "Object.values", args, at),
            "toPairs" | "entries" | "pairs" => pairs(),
            "assign" | "extend" | "merge" | "defaults" if !self.following() => {
                let mut args = args.to_vec();
                if name == "defaults" {
                    args.reverse();
                }
                self.global_call("%global", "Object.assign", &args, at)
            }
            "flatten" | "flattenDeep" | "compact" | "concat" | "union" | "uniq"
                if !self.following() =>
            {
                Some(Val::list(super::routers::flat(args)))
            }
            _ => None,
        }
    }

    /// config.get('server.base') of node-config: what the default file says.
    pub(super) fn config_call(
        &self,
        pkg: &str,
        name: &str,
        args: &[Val],
        at: Option<&Nd>,
    ) -> Option<Val> {
        if pkg != "config" || self.following() || name.rsplit('.').next() != Some("get") {
            return None;
        }
        let key = args.first()?.as_str()?;
        let base = clean_path(&format!("{}/config/default", self.package_dir(at)))?;
        let file = [".json", ".js", ".cjs", ".mjs", ".ts"]
            .iter()
            .map(|end| format!("{base}{end}"))
            .find(|f| self.project.sources.contains(f) || self.project.json.contains_key(f))?;
        let mut val = self.module_value(&file);
        for part in key.split('.') {
            val = val.entry(part)?;
        }
        match &val {
            Val::Str(text) => {
                self.defaults
                    .borrow_mut()
                    .push((text.to_string(), format!("{key} (set in {file})")));
                Some(val)
            }
            Val::Num(_) | Val::Map(_) | Val::List(_) => Some(val),
            // A switch may be set another way.
            _ => None,
        }
    }

    /// Applications without code that makes one: fastify-cli starts a plugin.
    pub(super) fn start_plugins(&self) {
        let mut found: Vec<(String, Option<String>)> = Vec::new();
        for (dir, package) in &self.project.packages {
            let scripts = package.get("scripts").and_then(|s| s.as_object());
            let commands = scripts
                .into_iter()
                .flat_map(|s| s.values())
                .filter_map(|v| v.as_str());
            let mut here = Vec::new();
            for command in commands {
                let Some(at) = command.find("fastify start") else {
                    continue;
                };
                let words = command[at..]
                    .split_whitespace()
                    .skip(2)
                    .map(|w| w.trim_matches(['"', '\'']));
                let mut prefix = None;
                let mut before = "";
                for word in words.take_while(|w| !matches!(*w, "&&" | "||" | ";" | "|")) {
                    if matches!(before, "-r" | "--prefix") {
                        prefix = Some(word.to_owned());
                    } else if let Some(path) = word.strip_prefix("--prefix=") {
                        prefix = Some(path.to_owned());
                    } else if let Some(file) =
                        stem_of(word).and_then(|stem| self.source_of(dir, stem))
                    {
                        here.push((file, prefix.clone()));
                        break;
                    }
                    before = word;
                }
            }
            // A plugin that loads folders is the start when nothing makes an application.
            if here.is_empty() && self.project.depends_on(&format!("{dir}/x"), "fastify-cli") {
                here.extend(self.source_of(dir, "app").map(|file| (file, None)));
            }
            found.extend(here);
        }
        found.sort();
        found.dedup_by(|a, b| a.0 == b.0);
        for (file, prefix) in found {
            let plugin = self.module_value(&file);
            if !super::routers::holds_function(&plugin, 1) {
                continue;
            }
            let app = self.new_router("fastify", true, None, None);
            let options = prefix.map(|p| ("prefix".to_owned(), Val::str(p)));
            self.router_call(
                &app,
                "register",
                vec![plugin, Val::map(options.into_iter().collect())],
                None,
            );
        }
    }

    /// The source of a file that is started, which may be a built one.
    fn source_of(&self, dir: &str, stem: &str) -> Option<String> {
        let stem = stem.trim_start_matches("./");
        let inner = stem.split_once('/').map_or(stem, |(_, rest)| rest);
        [
            stem.to_owned(),
            format!("src/{stem}"),
            format!("src/{inner}"),
            inner.to_owned(),
        ]
        .iter()
        .flat_map(|s| ENDINGS.iter().map(move |end| format!("{s}{end}")))
        .filter_map(|local| clean_path(&format!("{dir}/{local}")))
        .find(|path| self.project.sources.contains(path))
    }

    pub(super) fn module_value(&self, file: &str) -> Val {
        match self.required(&Target::File(file.to_owned())) {
            Val::Module(id) => self.export_of(id, "default").unwrap_or(Val::Module(id)),
            other => other,
        }
    }

    /// requireDir('./routes') and requireAll({ dirname: __dirname + '/routes' })
    pub(super) fn folder_call(&self, pkg: &str, args: &[Val], at: Option<&Nd>) -> Option<Val> {
        if self.following() || !FOLDERS.contains(&pkg) {
            return None;
        }
        // requireDirectory(module, './routes', { recurse: false })
        let args = match args.first().and_then(Val::ext_name) {
            Some(("%module", _)) => &args[1..],
            _ => args,
        };
        let first = args.first();
        let options = if matches!(pkg, "require-dir" | "require-directory") {
            args.get(1)
        } else {
            first
        };
        let set = |key: &str| options.and_then(|o| o.entry(key));
        let from = at.map(|nd| nd.f.rel.clone()).unwrap_or_default();
        let dir = match first {
            Some(Val::Map(_)) => set("dirname")?.as_str()?,
            Some(val) => val.as_str()?,
            None => ".".to_owned(),
        };
        let dir = if dir.starts_with('/') {
            clean_path(&dir)?
        } else {
            clean_path(&format!("{}/{dir}", dir_of(&from)))?
        };
        let deep = if pkg == "require-dir" {
            set("recurse").is_some_and(|r| r.truthy() == Some(true))
        } else {
            let word = if pkg == "require-directory" {
                "recurse"
            } else {
                "recursive"
            };
            set(word).is_none_or(|r| r.truthy() != Some(false))
        };
        let mut out: Vec<(String, Val)> = Vec::new();
        for file in self.project.sources.below(&dir) {
            let local = file.strip_prefix(&format!("{dir}/")).unwrap_or(&file);
            let Some(stem) = stem_of(local).filter(|_| file != from) else {
                continue;
            };
            if !deep && stem.contains('/') {
                continue;
            }
            let names: Vec<&str> = stem.split('/').collect();
            let mut val = self.module_value(&file);
            if let Some(resolve) = set("resolve") {
                val = self.call_val(&resolve, vec![val], at);
            }
            put(&names, val, &mut out);
        }
        Some(Val::map(out))
    }
}
