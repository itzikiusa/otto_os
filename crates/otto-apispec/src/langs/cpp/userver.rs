//! userver: the static configuration says where each handler component listens,
//! the class with the component's name does the work.

use std::collections::HashMap;
use std::rc::Rc;

use serde_yaml::Value as Yaml;

use super::body::CppBody;
use super::decls::classes;
use crate::langs::tokens::out::{
    combine, describe, empty, file_reply, placeholders, reply, text, unread, Login, Sink, BYTES,
};
use crate::langs::tokens::parse::expr;
use crate::langs::tokens::lex::{lex_part, Dialect};
use crate::langs::tokens::scan::{called, fill, Scan};
use crate::langs::tokens::syn::{walk_all, Func, Program, E};
use crate::model::{Op, Reply, Request, Scheme};
use crate::NeedsLook;

/// Component classes that are handlers.
const BASES: &[&str] = &[
    "HttpHandlerBase", "HttpHandlerJsonBase", "HttpHandlerFlatbufBase", "WebsocketHandlerBase",
    "HttpHandlerStatic",
];

/// A static configuration and the values it takes from another file.
pub(crate) struct Config {
    pub rel: String,
    pub text: String,
    pub vars: Yaml,
}

/// The configuration files of a repository. `config_vars` often is a path of the
/// machine the program runs on, so a file of that name beside it counts too.
pub(crate) fn configs(all: &[&str], text: &dyn Fn(&str) -> Option<String>) -> Vec<Config> {
    let mut out = Vec::new();
    for rel in all {
        let Some(content) = text(rel).filter(|t| t.contains("components_manager")) else {
            continue;
        };
        let line = content.lines().find_map(|l| l.strip_prefix("config_vars:"));
        let named = line.map(|l| l.split('#').next().unwrap_or(l).trim().trim_matches(['"', '\'']));
        let dir = rel.rsplit_once('/').map_or(String::new(), |(dir, _)| format!("{dir}/"));
        let vars = named.and_then(|named| {
            let last = named.rsplit('/').next().unwrap_or(named);
            let stem = last.split('.').next().unwrap_or(last);
            let near = |r: &&&str| r.strip_prefix(&*dir).is_some_and(|n| !n.contains('/') && n.starts_with(stem));
            let exact = [named.to_owned(), format!("{dir}{named}"), format!("{dir}{last}")];
            let known = exact.iter().find(|e| all.contains(&e.as_str())).cloned();
            text(&known.or_else(|| all.iter().find(near).map(ToString::to_string))?)
        });
        out.push(Config {
            rel: (*rel).to_owned(),
            text: content,
            vars: vars.and_then(|v| serde_yaml::from_str(&v).ok()).unwrap_or_default(),
        });
    }
    out
}

/// A value of a component: `path: $path` is taken from the other file, else from
/// `path#fallback`.
fn value<'y>(c: &'y Yaml, key: &str, vars: &'y Yaml) -> Option<&'y Yaml> {
    let plain = c.get(key)?;
    let Some(name) = plain.as_str().and_then(|t| t.strip_prefix('$')) else {
        return Some(plain);
    };
    vars.get(name).or_else(|| c.get(format!("{key}#fallback").as_str()))
}

/// The handlers the program lists: `list.Append<Hello>("handler-hello")`.
fn listed(p: &Program) -> HashMap<String, Rc<str>> {
    let mut out = HashMap::new();
    for f in &p.funcs {
        walk_all(&f.body(), &mut |x| {
            let Some((_, "Append", [class], args)) = called(x) else { return };
            let named = args.first().map(|a| &a.v.e);
            let own = || {
                let all = p.globals.get("kName")?;
                all.iter().find(|g| g.owner.as_deref() == Some(&*class.name))?.value.clone()
            };
            let name = match (named, own().as_ref().map(|v| &v.e)) {
                (Some(E::Str(s)), _) | (None, Some(E::Str(s))) => s.to_string(),
                (None, _) if class.name == "HttpHandlerStatic" => "handler-static".to_owned(),
                (None, _) if class.name == "Ping" => "handler-ping".to_owned(),
                _ => return,
            };
            out.insert(name, Rc::from(class.name.as_str()));
        });
    }
    out
}

/// The class whose `kName` is that of the component.
fn class_of(p: &Program, name: &str) -> Option<Rc<str>> {
    let named = p.globals.get("kName")?.iter().find(|g| {
        matches!(g.value.as_ref().map(|v| &v.e), Some(E::Str(s)) if &**s == name)
    })?;
    named.owner.clone()
}

fn handler_of(p: &Program, class: &str) -> Option<Rc<Func>> {
    [
        "HandleRequestThrow", "HandleRequestJsonThrow", "HandleRequest", "HandleStreamRequest",
        "HandleRequestFlatbufThrow", "Handle",
    ]
    .iter()
    .find_map(|name| p.method(class, name))
    .cloned()
}

/// The line of a component's key in the text of a configuration file.
fn line_of(text: &str, name: &str, key: &str) -> u32 {
    let mut found = 0;
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        let n = i as u32 + 1;
        if found == 0 {
            if line.strip_prefix(name).is_some_and(|r| r.starts_with(':')) {
                found = n;
            }
        } else if line.strip_prefix(key).is_some_and(|r| r.starts_with(':')) {
            return n;
        }
    }
    found.max(1)
}

fn login_of(c: &Yaml) -> Vec<Login> {
    let Some(types) = c.get("auth").and_then(|a| a.get("types").or_else(|| a.get("type"))) else {
        return Vec::new();
    };
    let names: Vec<&str> = match types {
        Yaml::Sequence(all) => all.iter().filter_map(Yaml::as_str).collect(),
        one => one.as_str().into_iter().collect(),
    };
    names
        .into_iter()
        .map(|name| match name {
            "apikey" => Login::Needs(vec![Scheme::Header("X-YaTaxi-Api-Key".to_owned())]),
            n if n.contains("bearer") => Login::Needs(vec![Scheme::Bearer]),
            n if n.contains("basic") || n.contains("digest") => Login::Needs(vec![Scheme::Basic]),
            _ => Login::Unclear,
        })
        .collect()
}

/// Every handler of the given configuration files.
pub(super) fn read(sink: &mut Sink<'_>, configs: &[Config]) {
    let p = sink.p;
    let mut done: Vec<Rc<str>> = Vec::new();
    let listed = if configs.is_empty() { HashMap::new() } else { listed(p) };
    for Config { rel, text, vars } in configs {
        let Ok(config) = serde_yaml::from_str::<Yaml>(text) else {
            continue;
        };
        let components = config
            .get("components_manager")
            .and_then(|m| m.get("components"))
            .and_then(Yaml::as_mapping);
        for (name, c) in components.into_iter().flatten() {
            let (Some(name), Some(path)) = (name.as_str(), c.get("path")) else {
                continue;
            };
            let class = listed.get(name).cloned().or_else(|| class_of(p, name));
            if class.is_none() && !name.starts_with("handler-") {
                continue;
            }
            let off = value(c, "load-enabled", vars).and_then(Yaml::as_bool) == Some(false);
            if off {
                done.extend(class);
                continue;
            }
            let known = value(c, "path", vars);
            let paths: Vec<&str> = match known.unwrap_or(path) {
                Yaml::Sequence(all) => all.iter().filter_map(Yaml::as_str).collect(),
                one => one.as_str().into_iter().collect(),
            };
            let path = paths.first().copied().unwrap_or("");
            let env = known.is_none() && c.get("path#env").is_some();
            let line = line_of(text, name, if env { "path#env" } else { "path" });
            if path.is_empty() || path.starts_with('$') {
                sink.found.needs_look.push(NeedsLook {
                    file: rel.clone(),
                    line,
                    text: name.to_owned(),
                    reason: "The path of this handler is set outside this file.".to_owned(),
                });
                done.extend(class);
                continue;
            }
            let methods: Vec<String> = value(c, "method", vars)
                .and_then(Yaml::as_str)
                .unwrap_or("")
                .split(',')
                .map(|m| m.trim().to_ascii_uppercase())
                .filter(|m| !m.is_empty())
                .collect();
            let f = class.as_ref().and_then(|c| handler_of(p, c));
            let base = Op {
                path: path.to_owned(),
                file: rel.clone(),
                line,
                framework: "userver".to_owned(),
                handler: class.as_deref().unwrap_or(name).to_owned(),
                ..Op::default()
            };
            let each: Vec<Vec<String>> = if methods.is_empty() {
                vec![Vec::new()]
            } else {
                methods.iter().map(|m| vec![m.clone()]).collect()
            };
            for methods in each {
                let mut op = base.clone();
                match &f {
                    Some(f) => {
                        let form = value(c, "parse_args_from_body", vars).and_then(Yaml::as_bool);
                        handler(sink, &mut op, f, &methods, form == Some(true));
                        let logins = login_of(c);
                        if !logins.is_empty() {
                            op.auth = combine(logins);
                        }
                    }
                    None if known_kind(class.as_deref(), name).is_some() => {
                        op.handler = String::new();
                        op.auth = combine(login_of(c));
                        op.replies = known_kind(class.as_deref(), name).unwrap_or_default();
                    }
                    None => {
                        op.request = Request::Unknown;
                        op.replies = vec![unread(None)];
                        op.auth = combine(login_of(c));
                        if class.is_none() {
                            op.notes.push("This handler comes with userver.".to_owned());
                        }
                    }
                }
                sink.add(&op, &methods);
            }
            done.extend(class);
        }
    }
    for d in classes(p) {
        if !p.is_a(&d.name, BASES) || BASES.contains(&&*d.name) || done.contains(&d.name) {
            continue;
        }
        if handler_of(p, &d.name).is_none() {
            continue;
        }
        sink.look(
            d.file,
            d.line,
            &d.name,
            "No configuration file says which path this handler serves.",
        );
    }
}

/// What the handlers that come with userver answer.
fn known_kind(class: Option<&str>, name: &str) -> Option<Vec<Reply>> {
    match (class, name) {
        (Some("HttpHandlerStatic"), _) | (None, "handler-static") => {
            Some(vec![file_reply(None), reply(404, BYTES, text())])
        }
        (Some("Ping"), _) | (None, "handler-ping") => Some(vec![empty(200), empty(500)]),
        _ => None,
    }
}

fn handler(sink: &mut Sink<'_>, op: &mut Op, f: &Rc<Func>, methods: &[String], form: bool) {
    let body = CppBody {
        names: placeholders(&op.path),
        json: &*f.name == "HandleRequestJsonThrow",
        form,
    };
    let mut s = Scan::new(sink, &body, "userver", methods, f);
    // The second parameter is the body, parsed already.
    for p in f.params.iter().filter(|p| p.ty.is(&["Value"])) {
        if let Some(name) = p.names.last() {
            let given = expr(Dialect::Cpp, f.file, &lex_part(Dialect::Cpp, "getJsonObject()", f.line));
            s.l.vars.insert(Rc::clone(name), (None, Some(given)));
            s.take("application/json", crate::model::unknown_schema());
        }
    }
    s.run(f);
    let taken = s.out;
    fill(op, taken, Vec::new());
    if &*f.name == "HandleRequestJsonThrow" {
        for r in &mut op.replies {
            if r.schema.is_some() && r.status == Some(200) {
                r.mime = Some("application/json".to_owned());
            }
        }
    }
    describe(op, f.doc.as_deref());
}
