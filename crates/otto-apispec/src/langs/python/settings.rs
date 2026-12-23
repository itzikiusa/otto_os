//! Values that come from the environment by way of a library, and addresses
//! taken apart: many settings are made of these.

use std::rc::Rc;

use super::interp::{open_map, Given, Py};
use super::project::Module;
use crate::ast::Nd;
use crate::langs::script::graph::Router;
use crate::langs::script::value::Val;

const SETTINGS: &str = "pyramid:settings";

impl Py {
    /// env("NAME"), env.str("NAME", "default") and the like of django-environ
    /// and environs.
    pub fn env_call(&self, callee: &Val, given: &Given, at: Option<&Nd>) -> Option<Val> {
        let (pkg, _) = callee.origin()?;
        if !matches!(pkg, "environ" | "environs") {
            return None;
        }
        let env = callee.as_member().map_or(callee, |(of, _)| of);
        // environ.Env(DEBUG=(bool, False)) says the defaults for all calls.
        let (_, _, stated) = env.as_call()?;
        let name = given.text(0, "var")?;
        let default = given.get(1, "default").or_else(|| {
            let (_, one) = stated.iter().find(|(n, _)| *n == name)?;
            match one {
                Val::List(pair) => pair.borrow().get(1).cloned(),
                _ => None,
            }
        });
        Some(self.setting(&name, default, at))
    }

    /// The settings all configurations of one Pyramid application share.
    pub fn pyramid_settings(&self) -> Val {
        let known = self.shared.borrow().get(SETTINGS).cloned();
        known.unwrap_or_else(|| {
            let made = open_map(self.ini_settings());
            self.shared
                .borrow_mut()
                .insert(SETTINGS.to_owned(), made.clone());
            made
        })
    }

    /// What the deployment file says for the application: `[app:main]` in
    /// production.ini. Where two files differ, the one for production counts.
    pub fn ini_settings(&self) -> Vec<(String, Val)> {
        let mut files: Vec<(&String, &String)> = self
            .project
            .sources
            .texts
            .iter()
            .filter(|(rel, text)| is_ini(rel) && text.contains("[app:"))
            .collect();
        files.sort_by_key(|(rel, _)| {
            let name = rel.rsplit('/').next().unwrap_or(rel);
            (!name.contains("prod"), name.contains("test"), rel.len())
        });
        let mut out: Vec<(String, Val)> = Vec::new();
        for (_, text) in files {
            for (key, val) in app_settings(text) {
                if out.iter().all(|(k, _)| *k != key) {
                    out.push((key, Val::str(val)));
                }
            }
        }
        out
    }

    /// The entry points a package of the repository has in a group: each has a name
    /// and load(), which gives what it leads to.
    pub fn entry_points(&self, group: &str, named: Option<&str>) -> Val {
        let mut out = Vec::new();
        for (rel, text) in &self.project.sources.texts {
            let file = rel.rsplit('/').next().unwrap_or(rel);
            if !matches!(file, "setup.py" | "setup.cfg" | "pyproject.toml") {
                continue;
            }
            for (name, target) in entries_of(text, group) {
                if named.is_some_and(|n| n != name) {
                    continue;
                }
                out.push(Val::map(vec![
                    ("%row".to_owned(), Val::Null),
                    ("%entry".to_owned(), Val::str(&target)),
                    ("name".to_owned(), Val::str(name)),
                    ("value".to_owned(), Val::str(&target)),
                ]));
            }
        }
        Val::list(out)
    }

    /// Call what the deployment file starts: `main(global_config, **settings)`.
    pub fn pyramid_mains(&self, modules: &[Rc<Module>]) {
        for module in modules {
            for name in ["main", "make_app", "app"] {
                let Some(Val::Func(func)) = module.scope.get(name) else {
                    continue;
                };
                let text = func.nd.field_text("parameters");
                let first = text.trim_start_matches('(').split([',', ')']).next();
                let starts = first.is_some_and(|f| f.contains("glob")) && text.contains("**");
                let used = self.project.sources.text(&module.rel);
                let ours = used.is_some_and(|t| t.contains("yramid") || t.contains("onfigurator"));
                if starts && ours && !self.ran.borrow().contains(&func.nd.id()) {
                    let given = Given {
                        args: vec![Val::map(Vec::new())],
                        named: self.ini_settings(),
                    };
                    self.call_func(&func, given, None, None);
                }
            }
        }
    }

    /// `pyramid.includes` in the settings, which a new configuration takes first.
    pub fn pyramid_included(&self, router: &Rc<Router>, at: Option<&Nd>) {
        let named = self.pyramid_settings().entry("pyramid.includes");
        let list = named.as_ref().and_then(as_list);
        for one in list.map(|l| l.items()).unwrap_or_default() {
            self.pyramid_call(router, "include", &Given::of(vec![one]), at);
        }
    }

    /// Settings a configuration is made with or gets later.
    pub fn pyramid_settings_add(&self, given: &Given) {
        let all = self.pyramid_settings();
        let Val::Map(map) = &all else { return };
        for (key, val) in given
            .args
            .iter()
            .flat_map(Val::entries)
            .chain(given.named.iter().cloned())
        {
            map.set(&key, val);
        }
    }

    /// config.registry of Pyramid, which the application keeps its things in.
    pub fn pyramid_registry(&self, router: &Rc<Router>) -> Val {
        let made = open_map(vec![
            ("%row".to_owned(), Val::Null),
            ("settings".to_owned(), self.pyramid_settings()),
        ]);
        router.set_prop("registry", made.clone());
        made
    }
}

/// The `name = package.module:object` lines that follow the name of a group in
/// setup.py, setup.cfg or pyproject.toml.
fn entries_of(text: &str, group: &str) -> Vec<(String, String)> {
    let ends = |c: char| !(c.is_ascii_alphanumeric() || "._-".contains(c));
    let begins = text.match_indices(group).find(|(i, _)| {
        text[..*i].chars().next_back().is_none_or(ends)
            && text[i + group.len()..].chars().next().is_none_or(ends)
    });
    let Some((begin, _)) = begins else {
        return Vec::new();
    };
    // What closes the name itself comes first: `"group": [`, `[group]`.
    let rest = text[begin + group.len()..].trim_start_matches(['"', '\'', ']', ' ', ':', '=']);
    let rest = rest.trim_start().trim_start_matches(['[', '(']);
    let mut out = Vec::new();
    for line in rest.split(['\n', ',']) {
        let words = line.trim().trim_matches(['"', '\'', ' ', ']', ')', '}']);
        let Some((name, target)) = words.split_once('=') else {
            if line.contains([']', ')', '[', '}']) {
                break;
            }
            continue;
        };
        let name = name.trim().trim_matches(['"', '\'']);
        let target = target.trim().trim_matches(['"', '\'']);
        let target = target.split_whitespace().next().unwrap_or("");
        let dotted = |t: &str| !t.is_empty() && !t.chars().any(|c| ends(c) && c != ':');
        if !dotted(name) || !dotted(target) || !target.contains(['.', ':']) {
            break;
        }
        out.push((name.to_owned(), target.to_owned()));
        if line.contains([']', ')']) {
            break;
        }
    }
    out
}

/// production.ini, and the example a repository keeps of it.
pub(super) fn is_ini(rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    name.ends_with(".ini") || name.contains(".ini.") || name.contains(".ini-")
}

/// The settings of every `[app:...]` part of a deployment file.
fn app_settings(text: &str) -> Vec<(String, String)> {
    let mut common: Vec<(String, String)> = Vec::new();
    let mut out: Vec<(String, String)> = Vec::new();
    let mut part = "";
    for line in text.lines() {
        let words = line.trim();
        if words.starts_with(['#', ';']) {
            continue;
        }
        if let Some(name) = words.strip_prefix('[').and_then(|w| w.strip_suffix(']')) {
            part = name.trim();
            continue;
        }
        let list = match part {
            "DEFAULT" => &mut common,
            app if app.starts_with("app:") => &mut out,
            _ => continue,
        };
        if line.starts_with([' ', '\t']) {
            if let (false, Some((_, val))) = (words.is_empty(), list.last_mut()) {
                val.push('\n');
                val.push_str(words);
            }
            continue;
        }
        let Some(cut) = words.find(['=', ':']) else {
            continue;
        };
        let key = words[..cut].trim();
        let key = key.strip_prefix("set ").unwrap_or(key).trim();
        list.push((key.to_owned(), words[cut + 1..].trim().to_owned()));
    }
    for (key, val) in &common {
        if out.iter().all(|(k, _)| k != key) {
            out.push((key.clone(), val.clone()));
        }
    }
    for (_, val) in &mut out {
        for (key, more) in &common {
            *val = val.replace(&format!("%({key})s"), more);
        }
    }
    // What is filled in at the start is not known.
    out.retain(|(_, val)| !["%(", "${", "{{", "<%"].iter().any(|w| val.contains(w)));
    out
}

/// Whether a value has an attribute, where that is sure.
pub(super) fn has(val: &Val, name: &str) -> Option<bool> {
    let class = match val {
        Val::Class(class) => class,
        Val::Inst(inst) => {
            if val.entry(name).is_some() {
                return Some(true);
            }
            &inst.class
        }
        _ => return None,
    };
    if class.find_method(name).is_some() || class.find_fixed(name).is_some() {
        return Some(true);
    }
    // A library may give it.
    class.outside_bases().is_empty().then_some(false)
}

/// asbool() of pyramid.settings
pub(super) fn as_bool(val: &Val) -> Option<Val> {
    Some(Val::Bool(match val {
        Val::Bool(is) => *is,
        Val::Null => false,
        Val::Int(i) => *i == 1,
        other => {
            let text = other.as_str()?.trim().to_lowercase();
            matches!(text.as_str(), "t" | "true" | "y" | "yes" | "on" | "1")
        }
    }))
}

/// aslist() of pyramid.settings: the words of a text, or of each text of a list
pub(super) fn as_list(val: &Val) -> Option<Val> {
    let texts = match val {
        Val::List(_) => val.items(),
        Val::Str(_) => vec![val.clone()],
        _ => return None,
    };
    let mut out = Vec::new();
    for one in texts {
        match one.as_str() {
            Some(text) => out.extend(text.split_whitespace().map(Val::str)),
            None => out.push(one),
        }
    }
    Some(Val::list(out))
}

/// The parts of urlparse("http://host:80/path?query").
pub(super) fn url_parts(text: &str) -> Val {
    let (rest, fragment) = text.split_once('#').unwrap_or((text, ""));
    let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (scheme, rest) = match rest.split_once(':') {
        Some((scheme, rest))
            if !scheme.is_empty() && scheme.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            (scheme, rest)
        }
        _ => ("", rest),
    };
    let (netloc, path) = match rest.strip_prefix("//") {
        Some(rest) => rest.split_at(rest.find('/').unwrap_or(rest.len())),
        None => ("", rest),
    };
    let host = netloc.rsplit('@').next().unwrap_or(netloc);
    let host = host.split(':').next().unwrap_or(host);
    let parts = [
        ("scheme", scheme),
        ("netloc", netloc),
        ("path", path),
        ("query", query),
        ("fragment", fragment),
        ("hostname", host),
    ];
    let mut parts: Vec<(String, Val)> = parts
        .iter()
        .map(|(name, text)| ((*name).to_owned(), Val::str(text)))
        .collect();
    // Its parts are read as attributes.
    parts.push(("%row".to_owned(), Val::Null));
    Val::map(parts)
}

/// json.loads() of a text that is known. One that is no JSON goes to the
/// "except ValueError" of the caller, which mostly takes it as it is.
pub(super) fn from_json(text: &str) -> Val {
    match serde_json::from_str(text) {
        Ok(serde_json::Value::String(text)) => Val::str(text),
        Ok(serde_json::Value::Bool(is)) => Val::Bool(is),
        Ok(serde_json::Value::Number(n)) if n.is_i64() => Val::Int(n.as_i64().unwrap_or_default()),
        Ok(serde_json::Value::Number(n)) if n.is_f64() => Val::Num(n.as_f64().unwrap_or_default()),
        Ok(serde_json::Value::Null) => Val::Null,
        Ok(_) => Val::opaque(None),
        Err(_) => Val::str(text),
    }
}

/// What two sets of texts have in common, or one of them more.
pub(super) fn of_sets(how: &str, own: &[Val], other: &[Val]) -> Option<Val> {
    let words = |all: &[Val]| {
        all.iter()
            .map(Val::display)
            .collect::<Option<Vec<String>>>()
    };
    let (a, b) = (words(own)?, words(other)?);
    let pick = |all: &[Val], names: &[String], seen: &[String], there: bool| -> Vec<Val> {
        all.iter()
            .zip(names)
            .filter(|(_, n)| seen.contains(n) == there)
            .map(|(v, _)| v.clone())
            .collect()
    };
    Some(Val::list(match how {
        "intersection" => pick(own, &a, &b, true),
        "difference" => pick(own, &a, &b, false),
        _ => own
            .iter()
            .cloned()
            .chain(pick(other, &b, &a, false))
            .collect(),
    }))
}
