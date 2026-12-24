//! Hapi servers put together from a description: `compose` of @hapi/glue with a
//! manifest, and manifests kept in a store of Confidence.

use super::interp::Js;
use crate::ast::Nd;
use crate::langs::script::value::Val;

/// Key of the document a store got after it was made.
const LOADED: &str = "confidence:loaded";

fn is_store(pkg: &str) -> bool {
    matches!(
        pkg,
        "@hapipal/confidence" | "@hapi/confidence" | "confidence"
    )
}

impl Js {
    /// The server of Glue.compose(manifest, { relativeTo }).
    pub(super) fn glue_call(
        &self,
        pkg: &str,
        name: &str,
        args: &[Val],
        at: Option<&Nd>,
    ) -> Option<Val> {
        if !matches!(pkg, "@hapi/glue" | "glue") || name.rsplit('.').next() != Some("compose") {
            return None;
        }
        let manifest = args.first()?;
        let options = args.get(1);
        let router = self.new_router("hapi", true, None, at);
        let server = Val::Router(std::rc::Rc::clone(&router));
        if let Some(run) = options.and_then(|o| o.entry("preRegister")) {
            self.call_val(&run, vec![server.clone()], at);
        }
        let from = at.map(|nd| nd.f.rel.clone()).unwrap_or_default();
        let base = options
            .and_then(|o| o.entry("relativeTo"))
            .and_then(|r| r.as_str())
            .unwrap_or_default();
        let loaded = |path: &str| {
            let path = match path.strip_prefix('.') {
                Some(_) => format!("{}/{path}", base.trim_end_matches('/')),
                None => path.to_owned(),
            };
            match self.require(&path, &from) {
                // The parts of a package are what it exports by default.
                Val::Module(id) => self.export_of(id, "default").unwrap_or(Val::Module(id)),
                other => other,
            }
        };
        let register = manifest.entry("register");
        let Some(register) = register else {
            if manifest.entry("server").is_none() {
                if let Some(nd) = at {
                    self.look(nd, "The manifest of this server could not be read.");
                }
            }
            return Some(server);
        };
        let plugins: Vec<Val> = register
            .entry("plugins")
            .map(|p| p.items())
            .unwrap_or_default()
            .iter()
            .map(|item| {
                if let Some(path) = item.as_str() {
                    return loaded(&path);
                }
                let Some(path) = item.entry("plugin").and_then(|p| p.as_str()) else {
                    return item.clone();
                };
                let mut entries = item.entries();
                for (key, val) in &mut entries {
                    if key == "plugin" {
                        *val = loaded(&path);
                    }
                }
                Val::map(entries)
            })
            .collect();
        let mut args = vec![Val::list(plugins)];
        args.extend(register.entry("options"));
        self.router_call(&router, "register", args, at);
        Some(server)
    }

    /// Methods of a store made with new Confidence.Store(document).
    pub(super) fn store_call(&self, of: &Val, name: &str, args: &[Val]) -> Option<Val> {
        let (made, given, _) = of.as_call()?;
        let (pkg, class) = made.ext_name()?;
        if !is_store(pkg) || class.rsplit('.').next() != Some("Store") {
            return None;
        }
        match name {
            "load" => {
                self.shared
                    .borrow_mut()
                    .insert(LOADED.to_owned(), args.first()?.clone());
                Some(Val::Nothing)
            }
            "get" => {
                let document = match given.first().filter(|d| !d.is_nothing()) {
                    Some(document) => document.clone(),
                    None => self.shared.borrow().get(LOADED).cloned()?,
                };
                let criteria = args.get(1);
                let mut found = document;
                for key in args.first()?.as_str()?.split('/').filter(|k| !k.is_empty()) {
                    found = chosen(&found, criteria, 0).entry(key)?;
                }
                Some(chosen(&found, criteria, 0))
            }
            _ => None,
        }
    }
}

/// A value of the document with its conditions decided: the value for the
/// criteria when they are known, otherwise the default.
fn chosen(val: &Val, criteria: Option<&Val>, depth: usize) -> Val {
    if depth > 24 {
        return val.clone();
    }
    let inner = |val: &Val| chosen(val, criteria, depth + 1);
    match val {
        Val::List(all) => Val::list(all.borrow().iter().map(inner).collect()),
        Val::Map(map) => {
            if let Some(plain) = map.get("$value") {
                return inner(&plain);
            }
            let default = map.get("$default");
            if let Some(name) = map.get("$env").and_then(|n| n.as_str()) {
                return match default {
                    Some(default) => inner(&default),
                    None => Val::ext("%global", &["process", "env", &name]),
                };
            }
            if let Some(name) = map.get("$param") {
                let given = name.as_str().and_then(|path| {
                    path.split('.')
                        .try_fold(criteria?.clone(), |at, key| at.entry(key))
                });
                return given
                    .or(default.map(|d| inner(&d)))
                    .unwrap_or(Val::opaque(None));
            }
            if let Some(filter) = map.get("$filter") {
                let asked = filter.as_str().and_then(|path| {
                    path.split('.')
                        .try_fold(criteria?.clone(), |at, key| at.entry(key))
                });
                let found = asked
                    .and_then(|a| a.display())
                    .and_then(|key| map.get(&key))
                    .or(default);
                if let Some(found) = found {
                    return inner(&found);
                }
                let all = val
                    .entries()
                    .into_iter()
                    .filter(|(k, _)| !k.starts_with('$'));
                return Val::one_of(all.map(|(_, v)| inner(&v)).collect());
            }
            let entries = val
                .entries()
                .into_iter()
                .filter(|(key, _)| !key.starts_with('$'))
                .map(|(key, val)| (key, inner(&val)))
                .collect();
            let out = Val::map(entries);
            if let (Val::Map(out), place) = (&out, map.place.borrow().clone()) {
                *out.place.borrow_mut() = place;
            }
            out
        }
        other => other.clone(),
    }
}
