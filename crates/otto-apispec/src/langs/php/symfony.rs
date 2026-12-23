//! Symfony: routes in attributes, in comments and in YAML files.

use std::collections::HashMap;
use std::rc::Rc;

use serde_yaml::Value as Yaml;

use super::host::Import;
use crate::langs::tokens::lex::{lex_part, Dialect};
use crate::langs::tokens::out::{text_of, Locals, Login};
use crate::langs::tokens::parse;
use crate::langs::tokens::syn::{Arg, Attr, Func, Program, TypeDecl, E, X};
use crate::langs::tokens::value::{source, V};
use crate::model::Scheme;

const D: Dialect = Dialect::Php;

/// Paths, each with its language when there is one per language.
pub(super) type Paths = Vec<(Option<String>, String)>;

/// What one `Route` says.
#[derive(Clone, Default)]
struct Stated {
    paths: Paths,
    methods: Vec<String>,
    /// Parameters with a pattern.
    hints: Vec<(String, String)>,
    /// Parameters with a default.
    free: Vec<String>,
    /// The hosts it answers on; none for all.
    hosts: Paths,
    /// A path that is only known at run time.
    unread: Option<String>,
    line: u32,
}

pub(super) struct Page {
    pub path: String,
    pub host: Option<String>,
    pub methods: Vec<String>,
    pub f: Rc<Func>,
    pub line: u32,
}

/// An attribute with its arguments, also when it stands in a comment.
struct Note {
    name: String,
    args: Vec<Arg>,
    line: u32,
}

/// Comments write `name={"a"}` where attributes write `name: ['a']`.
fn as_code(text: &str) -> String {
    let mut out = String::new();
    let mut quoted = false;
    let mut depth = 0;
    for c in text.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                out.push('\'');
            }
            _ if quoted => out.push(c),
            '{' => {
                depth += 1;
                out.push('[');
            }
            '}' => {
                depth -= 1;
                out.push(']');
            }
            '=' if depth > 0 => out.push_str("=>"),
            '=' => out.push(':'),
            '*' => {}
            _ => out.push(c),
        }
    }
    out
}

/// `@Route("/x", methods={"GET"})` in a comment above line `line`.
fn in_comment(file: u32, doc: Option<&str>, line: u32) -> Vec<Note> {
    let mut out = Vec::new();
    let doc = doc.unwrap_or("");
    for (at, _) in doc.match_indices('@') {
        let rest = &doc[at + 1..];
        let end = rest
            .find(|c: char| !(c.is_alphanumeric() || c == '\\' || c == '_'))
            .unwrap_or(rest.len());
        let name = rest[..end].rsplit('\\').next().unwrap_or("");
        let Some(inner) = rest[end..].strip_prefix('(') else {
            continue;
        };
        let mut depth = 1;
        let mut quoted = false;
        let close = inner.find(|c: char| {
            match c {
                '"' => quoted = !quoted,
                '(' if !quoted => depth += 1,
                ')' if !quoted => depth -= 1,
                _ => {}
            }
            depth == 0
        });
        let Some(close) = close else { continue };
        let toks = lex_part(D, &as_code(&inner[..close]), line);
        out.push(Note {
            name: name.to_owned(),
            args: parse::args(D, file, &toks),
            line,
        });
    }
    out
}

fn notes(file: u32, attrs: &[Attr], doc: Option<&str>, line: u32) -> Vec<Note> {
    let mut out: Vec<Note> = attrs
        .iter()
        .map(|a| Note {
            name: a.last().to_owned(),
            args: parse::args(D, file, &a.args),
            line: a.line,
        })
        .collect();
    out.extend(in_comment(file, doc, line));
    out
}

fn values(x: &X) -> Vec<X> {
    match &x.e {
        E::List(all) => all.clone(),
        E::Map(all) => all.iter().map(|(_, v)| Rc::clone(v)).collect(),
        _ => vec![Rc::clone(x)],
    }
}

fn read(p: &Program, note: &Note, owner: Option<&str>, file: u32) -> Stated {
    let l = Locals {
        file,
        ..Locals::default()
    };
    // `self::PATH . '/x'`
    let text = |x: &X| -> Option<String> {
        let one = |x: &X| match &x.e {
            E::Name(parts, _) if parts.len() == 2 && matches!(&*parts[0], "self" | "static") => {
                match &p.global(owner, &parts[1], file)?.value.as_ref()?.e {
                    E::Str(s) => Some(s.to_string()),
                    _ => None,
                }
            }
            _ => text_of(p, x, &l),
        };
        match &x.e {
            E::Cat(all) => all.iter().map(one).collect(),
            _ => one(x),
        }
    };
    let mut out = Stated {
        line: note.line,
        ..Stated::default()
    };
    let own = match note.name.as_str() {
        "Get" | "Post" | "Put" | "Patch" | "Delete" | "Head" | "Options" => note.name.to_uppercase(),
        _ => String::new(),
    };
    if !own.is_empty() {
        out.methods.push(own);
    }
    for (i, a) in note.args.iter().enumerate() {
        match a.label.as_deref() {
            Some("path" | "value") | None if i == 0 || a.label.is_some() => {
                let all = match &a.v.e {
                    E::Map(all) => all.iter().map(|(k, v)| (text(k), Rc::clone(v))).collect(),
                    _ => values(&a.v).into_iter().map(|x| (None, x)).collect::<Vec<_>>(),
                };
                for (lang, x) in all {
                    match text(&x) {
                        Some(path) => out.paths.push((lang, path)),
                        None => out.unread = Some(source(&x)),
                    }
                }
            }
            Some("methods") => {
                for x in values(&a.v) {
                    let said = text(&x).or_else(|| {
                        let path = x.path()?;
                        Some(path.rsplit('.').next()?.trim_start_matches("METHOD_").to_owned())
                    });
                    let said = said.unwrap_or_default().to_uppercase();
                    out.methods.extend(said.split('|').map(|m| m.trim().to_owned()));
                }
            }
            Some("host") => match &a.v.e {
                E::Map(all) => {
                    let one = |(k, v): &(X, X)| Some((text(k), text(v)?));
                    out.hosts.extend(all.iter().filter_map(one));
                }
                _ => out.hosts.extend(text(&a.v).map(|t| (None, t))),
            },
            Some("format") => out.free.push("_format".to_owned()),
            Some("locale") => out.free.push("_locale".to_owned()),
            Some("defaults") => {
                if let E::Map(all) = &a.v.e {
                    out.free.extend(all.iter().filter_map(|(k, _)| text(k)));
                }
            }
            Some("requirements") => {
                if let E::Map(all) = &a.v.e {
                    for (k, v) in all {
                        // `Requirement::DIGITS`
                        let hint = text(v).or_else(|| v.path());
                        if let (Some(k), Some(v)) = (text(k), hint) {
                            out.hints.push((k, v));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// `{page<\d+>?1}`, `{!page}` and `{slug:post}` with the pattern in the usual
/// place; what is known from elsewhere is added. `free` are parameters with a
/// default: they may be left out when nothing but such parameters follows.
pub(super) fn tidy(path: &str, hints: &[(String, String)], free: &[String]) -> String {
    let mut out = String::new();
    let mut rest = path;
    while let Some(at) = rest.find('{') {
        out.push_str(&rest[..=at]);
        let inner = &rest[at + 1..];
        let mut depth = 1;
        let end = inner.find(|c: char| {
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
            depth == 0
        });
        let Some(end) = end else {
            rest = inner;
            break;
        };
        // `{!page}` is always written, also with a default.
        let must = inner.starts_with('!');
        let one = inner[..end].trim_start_matches('!');
        let len = one
            .find(|c: char| !(c.is_alphanumeric() || c == '_'))
            .unwrap_or(one.len());
        let name = &one[..len];
        out.push_str(name);
        let behind = &inner[end + 1..];
        let optional = one.contains('?') && !one.contains("(?") || free.iter().any(|f| f == name);
        // Later ones are marked by themselves.
        let ends = behind
            .split('/')
            .filter(|s| !s.is_empty())
            .all(|s| s.starts_with('{') && (s.contains('?') || free.iter().any(|f| s.contains(f.as_str()))));
        if optional && ends && !must {
            out.push('?');
        }
        let own = one.split_once('<').and_then(|(_, p)| p.rsplit_once('>')).map(|(p, _)| p);
        let known = own.or_else(|| hints.iter().find(|(n, _)| n == name).map(|(_, h)| h.as_str()));
        if let Some(pattern) = known {
            let pattern = match pattern.rsplit('.').next().unwrap_or(pattern) {
                "DIGITS" | "POSITIVE_INT" => "\\d+",
                "UUID" | "UUID_V4" | "UUID_V7" => "uuid",
                "DATE_YMD" => "date",
                _ => pattern,
            };
            out.push(':');
            out.push_str(pattern);
        }
        out.push('}');
        rest = &inner[end + 1..];
    }
    out.push_str(rest);
    out
}

/// What may stand between two values and is left out with the second one.
const BETWEEN: &[char] = &[',', ';', '.', ':', '-', '_', '~', '*', '+', '=', '@', '|'];

/// The paths a path stands for. A last value that may be left out takes the sign
/// before it along: `/pages/{name}.{_format?}` is also `/pages/{name}`.
pub(super) fn forms(path: String) -> Vec<String> {
    let Some(open) = path.rfind('{').filter(|_| path.ends_with('}')) else {
        return vec![path];
    };
    let last = &path[open + 1..path.len() - 1];
    let name = last.split(':').next().unwrap_or("");
    let short = path[..open].strip_suffix(BETWEEN);
    match (short, name.strip_suffix('?')) {
        (Some(short), Some(name)) if !short.ends_with('/') => {
            let rest = last.split_once(':').map_or(String::new(), |(_, p)| format!(":{p}"));
            vec![format!("{}{{{name}{rest}}}", &path[..open]), short.to_owned()]
        }
        _ => vec![path],
    }
}

/// What a configuration puts around the routes it takes in.
#[derive(Clone, Default, Debug, PartialEq)]
pub(super) struct Front {
    /// The folder, which ends in a slash, or the file with the routes.
    pub at: String,
    pub prefixes: Paths,
    pub hosts: Paths,
    pub hints: Vec<(String, String)>,
    /// `trailing_slash_on_root: false`
    pub bare_root: bool,
}

impl Front {
    /// The paths of a route behind the prefixes.
    fn around(&self, paths: &Paths) -> Paths {
        if self.prefixes.is_empty() {
            return paths.clone();
        }
        joined(&self.prefixes, paths, self.bare_root)
    }

    /// The hosts of a route that names none itself.
    fn hosts<'h>(&'h self, own: &'h Paths, lang: Option<&str>) -> Vec<Option<String>> {
        let all = if own.is_empty() { &self.hosts } else { own };
        if all.is_empty() {
            return vec![None];
        }
        let fits = |of: &Option<String>| of.is_none() || lang.is_none() || of.as_deref() == lang;
        all.iter().filter(|(of, _)| fits(of)).map(|(_, host)| Some(host.clone())).collect()
    }

    /// Whether the routes of a file are behind this one.
    fn covers(&self, rel: &str) -> bool {
        if self.at.ends_with('/') || self.at.is_empty() {
            rel.starts_with(&self.at)
        } else {
            rel == self.at
        }
    }

    /// The same with another one around it.
    fn inside(mut self, outer: &Self) -> Self {
        if self.prefixes.is_empty() {
            self.prefixes.clone_from(&outer.prefixes);
        } else {
            self.prefixes = outer.around(&self.prefixes);
        }
        if self.hosts.is_empty() {
            self.hosts.clone_from(&outer.hosts);
        }
        self.hints.extend(outer.hints.iter().cloned());
        self
    }
}

/// Every pair of the same language.
fn joined(before: &Paths, after: &Paths, bare_root: bool) -> Paths {
    let mut out = Vec::new();
    for (a_lang, a) in before {
        for (b_lang, b) in after {
            if a_lang.is_some() && b_lang.is_some() && a_lang != b_lang {
                continue;
            }
            let b = if bare_root && b == "/" { "" } else { b };
            let whole = format!("{}{}", prefixed(a), slashed(b));
            out.push((a_lang.clone().or_else(|| b_lang.clone()), whole));
        }
    }
    out
}

/// A name in a configuration file as a path in the program:
/// `../src/Club/` in `config/routes.yaml` is `src/Club/`.
pub(super) fn leads_to(from: &str, name: &str) -> String {
    let (mut parts, name): (Vec<&str>, &str) = match name.strip_prefix("%kernel.project_dir%") {
        Some(rest) => {
            let root = from.split_once("config/").map_or("", |(root, _)| root);
            (root.split('/').filter(|s| !s.is_empty()).collect(), rest)
        }
        None => {
            let dir = from.rsplit_once('/').map_or("", |(dir, _)| dir);
            (dir.split('/').filter(|s| !s.is_empty()).collect(), name)
        }
    };
    for part in name.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            // `../src/*/Controller`: everything below.
            part if part.contains('*') => break,
            part => parts.push(part),
        }
    }
    let mut out = parts.join("/");
    let one_file = [".php", ".yaml", ".yml", ".xml"].iter().any(|end| out.ends_with(end));
    if !one_file && !out.is_empty() {
        out.push('/');
    }
    out
}

fn routes(name: &str) -> bool {
    matches!(
        name,
        "Route" | "Get" | "Post" | "Put" | "Patch" | "Delete" | "Head" | "Options"
    )
}

/// Every route of the controllers, with what the configuration puts around
/// their folders. What could not be read is handed to `unread`.
pub(super) fn pages(
    p: &Program,
    fronts: &[Front],
    names: &Names,
    unread: &mut dyn FnMut(u32, u32, String),
) -> Vec<Page> {
    let mut out = Vec::new();
    for f in &p.funcs {
        let Some(owner) = f.owner.as_deref() else { continue };
        if !p.uses(f.file, &["Routing", "Symfony", "Rest", "Sensio"]) {
            continue;
        }
        let d = p.types.get(owner).into_iter().flatten().find(|d| d.file == f.file);
        let class: Option<&Rc<TypeDecl>> = d;
        let above: Vec<Stated> = class
            .map(|d| notes(d.file, &d.attrs, d.doc.as_deref(), d.line))
            .unwrap_or_default()
            .iter()
            .filter(|n| n.name == "Route")
            .map(|n| read(p, n, Some(owner), f.file))
            .collect();
        let mut own: Vec<Stated> = notes(f.file, &f.attrs, f.doc.as_deref(), f.line)
            .iter()
            .filter(|n| routes(&n.name))
            .map(|n| read(p, n, Some(owner), f.file))
            .collect();
        let around: Vec<Stated> = if own.is_empty() && &*f.name == "__invoke" {
            // The route of the class is that of its only action.
            own = above;
            Vec::new()
        } else {
            above
        };
        let rel = p.rel(f.file);
        let mut around_file: Vec<Front> = fronts.iter().filter(|i| i.covers(rel)).cloned().collect();
        if around_file.is_empty() {
            around_file.push(Front::default());
        }
        for one in &own {
            let outer = around.first().cloned().unwrap_or_default();
            if let Some(text) = one.unread.as_ref().or(outer.unread.as_ref()) {
                unread(f.file, one.line, text.clone());
                continue;
            }
            let none = vec![(None, String::new())];
            let or_none = |all: &Paths| if all.is_empty() { none.clone() } else { all.clone() };
            // Methods of the class count when the action states none.
            let methods = if one.methods.is_empty() { &outer.methods } else { &one.methods };
            let free: Vec<String> = f
                .params
                .iter()
                .filter(|p| p.default.is_some())
                .map(|p| p.name().trim_start_matches('$').to_owned())
                .chain(one.free.iter().chain(&outer.free).cloned())
                .collect();
            let own = joined(&or_none(&outer.paths), &or_none(&one.paths), false);
            for front in &around_file {
                let mut hints = one.hints.clone();
                hints.extend(outer.hints.iter().chain(&front.hints).cloned());
                let stated = if one.hosts.is_empty() { &outer.hosts } else { &one.hosts };
                for (lang, whole) in front.around(&own) {
                    let hosts = front.hosts(stated, lang.as_deref());
                    for path in names.finished(&whole, &hints, &free) {
                        out.extend(hosts.iter().map(|host| Page {
                            path: path.clone(),
                            host: host.clone(),
                            methods: methods.clone(),
                            f: Rc::clone(f),
                            line: one.line,
                        }));
                    }
                }
            }
        }
    }
    out
}

/// The parameters of the configuration: `%app.kinds%`.
#[derive(Default)]
pub(super) struct Names(HashMap<String, String>);

impl Names {
    /// Add the `parameters` of a file.
    pub fn read(&mut self, text: &str) {
        let Ok(all) = serde_yaml::from_str::<Yaml>(text) else { return };
        for (k, v) in all.get("parameters").and_then(Yaml::as_mapping).into_iter().flatten() {
            let v = match v {
                Yaml::String(s) => s.clone(),
                Yaml::Number(n) => n.to_string(),
                _ => continue,
            };
            if let Some(k) = k.as_str() {
                self.0.insert(k.to_owned(), v);
            }
        }
    }

    /// Text with the parameters filled in, or nothing when one is not known.
    pub fn filled(&self, text: &str) -> Option<String> {
        let mut out = String::new();
        let mut rest = text;
        while let Some(at) = rest.find('%') {
            out.push_str(&rest[..at]);
            let inner = &rest[at + 1..];
            let end = inner.find('%')?;
            match &inner[..end] {
                "" => out.push('%'),
                name => out.push_str(self.0.get(name)?),
            }
            rest = &inner[end + 1..];
        }
        out.push_str(rest);
        Some(out)
    }

    /// The paths a stated path stands for, with the patterns of its values.
    pub fn finished(&self, path: &str, hints: &[(String, String)], free: &[String]) -> Vec<String> {
        let path = self.filled(path).unwrap_or_else(|| path.to_owned());
        let hints: Vec<(String, String)> = hints
            .iter()
            .filter_map(|(name, hint)| Some((name.clone(), self.filled(hint)?)))
            .collect();
        forms(tidy(&slashed_or_root(&path), &hints, free))
    }
}

fn slashed(path: &str) -> String {
    if path.is_empty() || path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    }
}

fn slashed_or_root(path: &str) -> String {
    if path.is_empty() {
        "/".to_owned()
    } else {
        slashed(path)
    }
}

/// What the PHP configuration says about routes elsewhere.
pub(super) fn imported(p: &Program, all: &[Import]) -> Vec<Front> {
    let front = |i: &Import| {
        let texts = |name: &str| -> Vec<(String, String)> {
            match i.rec.get(name) {
                V::Map(all) => all.iter().filter_map(|(k, v)| Some((k.text()?, v.text()?))).collect(),
                _ => Vec::new(),
            }
        };
        let per_language = |name: &str| -> Paths {
            match i.rec.get(name) {
                V::Map(all) => all.iter().filter_map(|(k, v)| Some((k.text(), v.text()?))).collect(),
                v => v.text().map(|t| (None, t)).into_iter().collect(),
            }
        };
        Front {
            at: leads_to(p.rel(i.rec.file), &i.dir),
            prefixes: per_language("prefix"),
            hosts: per_language("host"),
            hints: texts("requirements"),
            bare_root: matches!(i.rec.get("bare_root"), V::Bool(false)),
        }
    };
    let packages = |i: &&Import| !i.dir.is_empty() && !i.dir.starts_with('@') && i.dir != CONTROLLERS;
    all.iter().filter(packages).map(front).collect()
}

/// The routes of all controllers, as newer versions name them.
const CONTROLLERS: &str = "routing.controllers";

fn prefixed(prefix: &str) -> String {
    let short = prefix.trim_matches('/');
    if short.is_empty() {
        String::new()
    } else {
        format!("/{short}")
    }
}

/// A route of a YAML file.
pub(super) struct Listed {
    pub file: String,
    pub path: String,
    pub host: Option<String>,
    pub methods: Vec<String>,
    pub controller: String,
    /// The answer of a controller that comes with the framework.
    pub ready: Option<i64>,
    pub line: u32,
}

/// What the YAML files say.
#[derive(Default)]
pub(super) struct Listing {
    pub routes: Vec<Listed>,
    /// Folders and PHP files with what is put around them.
    pub fronts: Vec<Front>,
    /// Routes of packages, with the file and the line.
    pub looks: Vec<(String, u32, String)>,
}

fn texts(v: Option<&Yaml>) -> Vec<String> {
    match v {
        Some(Yaml::String(s)) => vec![s.clone()],
        Some(Yaml::Sequence(all)) => all.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect(),
        Some(Yaml::Mapping(all)) => all.values().filter_map(|v| v.as_str().map(str::to_owned)).collect(),
        _ => Vec::new(),
    }
}

fn paths(v: Option<&Yaml>) -> Paths {
    match v {
        Some(Yaml::Mapping(all)) => all
            .iter()
            .filter_map(|(k, v)| Some((k.as_str().map(str::to_owned), v.as_str()?.to_owned())))
            .collect(),
        v => texts(v).into_iter().map(|t| (None, t)).collect(),
    }
}

fn pairs(v: Option<&Yaml>) -> Vec<(String, String)> {
    let all = v.and_then(Yaml::as_mapping).into_iter().flatten();
    all.filter_map(|(k, v)| Some((k.as_str()?.to_owned(), v.as_str()?.to_owned()))).collect()
}

/// Read one file of routes and the files it leads to.
pub(super) fn configured(files: &[(String, String)], names: &Names, front: &Front, out: &mut Listing, depth: u8) {
    let Some((rel, text)) = files.iter().find(|(rel, _)| *rel == front.at) else {
        return;
    };
    if let Ok(Yaml::Mapping(all)) = serde_yaml::from_str::<Yaml>(text) {
        entries(files, names, front, (rel, text, &all), out, depth);
    }
}

fn entries(
    files: &[(String, String)],
    names: &Names,
    front: &Front,
    (rel, text, all): (&str, &str, &serde_yaml::Mapping),
    out: &mut Listing,
    depth: u8,
) {
    for (name, v) in all {
        let name = name.as_str().unwrap_or("");
        if let (true, Some(inner)) = (name.starts_with("when@"), v.as_mapping()) {
            entries(files, names, front, (rel, text, inner), out, depth);
            continue;
        }
        let line = text
            .lines()
            .position(|l| l.trim().trim_end_matches(':').trim_matches(['\'', '"']) == name)
            .map_or(1, |i| i as u32 + 1);
        let hints = pairs(v.get("requirements"));
        if let Some(resource) = v.get("resource") {
            let Some(dir) = resource.as_str().or_else(|| resource.get("path")?.as_str()) else {
                continue;
            };
            if dir.starts_with('@') {
                out.looks.push((rel.to_owned(), line, dir.to_owned()));
                continue;
            }
            if dir == CONTROLLERS || depth > 8 {
                continue;
            }
            let inner = Front {
                at: leads_to(rel, dir),
                prefixes: paths(v.get("prefix")),
                hosts: paths(v.get("host")),
                hints,
                bare_root: v.get("trailing_slash_on_root").and_then(Yaml::as_bool) == Some(false),
            };
            let inner = inner.inside(front);
            if files.iter().any(|(rel, _)| *rel == inner.at) {
                configured(files, names, &inner, out, depth + 1);
            } else {
                out.fronts.push(inner);
            }
            continue;
        }
        let defaults = v.get("defaults").and_then(Yaml::as_mapping).into_iter().flatten();
        let mut free: Vec<String> = defaults.filter_map(|(k, _)| k.as_str().map(str::to_owned)).collect();
        for (option, name) in [("format", "_format"), ("locale", "_locale")] {
            free.extend(v.get(option).map(|_| name.to_owned()));
        }
        let said = |name: &str| v.get("defaults").and_then(|d| d.get(name));
        let controller = v.get("controller").or_else(|| said("_controller"));
        let controller = controller.and_then(Yaml::as_str).unwrap_or("");
        let yes = |name: &str| said(name).and_then(Yaml::as_bool) == Some(true);
        let ready = if controller.contains("FrameworkBundle\\Controller\\TemplateController") {
            Some(said("statusCode").and_then(Yaml::as_i64).unwrap_or(200))
        } else if controller.contains("FrameworkBundle\\Controller\\RedirectController") {
            Some(match (yes("permanent"), yes("keepRequestMethod")) {
                (true, false) => 301,
                (false, false) => 302,
                (false, true) => 307,
                (true, true) => 308,
            })
        } else {
            None
        };
        let methods: Vec<String> = texts(v.get("methods"))
            .iter()
            .flat_map(|m| m.split('|').map(|m| m.trim().to_uppercase()).collect::<Vec<_>>())
            .collect();
        let mut hints = hints;
        hints.extend(front.hints.iter().cloned());
        let own_hosts = paths(v.get("host"));
        for (lang, whole) in front.around(&paths(v.get("path"))) {
            let hosts = front.hosts(&own_hosts, lang.as_deref());
            for path in names.finished(&whole, &hints, &free) {
                out.routes.extend(hosts.iter().map(|host| Listed {
                    file: rel.to_owned(),
                    path: path.clone(),
                    host: host.clone(),
                    methods: methods.clone(),
                    controller: controller.to_owned(),
                    ready,
                    line,
                }));
            }
        }
    }
}

/// What `config/packages/security.yaml` asks of a path.
#[derive(Default)]
pub(super) struct Security {
    /// Patterns of paths with the scheme that is used there.
    firewalls: Vec<(String, Option<Scheme>, bool)>,
    /// Patterns of paths and whether a login is needed.
    access: Vec<(String, bool)>,
}

impl Security {
    pub fn read(text: &str) -> Self {
        let mut out = Self::default();
        let Ok(all) = serde_yaml::from_str::<Yaml>(text) else {
            return out;
        };
        let Some(own) = all.get("security") else {
            return out;
        };
        let walls = own.get("firewalls").and_then(Yaml::as_mapping);
        for (_, wall) in walls.into_iter().flatten() {
            let has = |k: &str| wall.get(k).is_some();
            let scheme = if has("jwt") || has("access_token") || has("oauth2") {
                Some(Scheme::Bearer)
            } else if has("http_basic") {
                Some(Scheme::Basic)
            } else {
                None
            };
            let off = wall.get("security").and_then(Yaml::as_bool) == Some(false);
            let pattern = wall.get("pattern").and_then(Yaml::as_str).unwrap_or("^/");
            out.firewalls.push((pattern.to_owned(), scheme, off));
        }
        let rules = own.get("access_control").and_then(Yaml::as_sequence);
        for one in rules.into_iter().flatten() {
            let roles = texts(one.get("roles").or_else(|| one.get("role")));
            let open = roles.is_empty()
                || roles.iter().any(|r| r == "PUBLIC_ACCESS" || r == "IS_AUTHENTICATED_ANONYMOUSLY");
            if let Some(path) = one.get("path").and_then(Yaml::as_str) {
                out.access.push((path.to_owned(), !open));
            }
        }
        out
    }

    /// `stated` when the code of the action already asks for a login.
    pub fn login(&self, path: &str, stated: bool) -> Login {
        let ruled = self.access.iter().find(|(p, _)| fits(p, path)).map(|(_, needs)| *needs);
        if !stated && ruled != Some(true) {
            return Login::No;
        }
        match self.firewalls.iter().find(|(p, ..)| fits(p, path)) {
            Some((_, _, true)) if !stated => Login::No,
            Some((_, Some(scheme), _)) => Login::Needs(vec![scheme.clone()]),
            _ => Login::Unclear,
        }
    }
}

/// Whether a simple pattern such as `^/api/(login|docs)` covers a path.
fn fits(pattern: &str, path: &str) -> bool {
    let anchored = pattern.starts_with('^');
    let rest = pattern.trim_start_matches('^');
    if let (Some(open), Some(close)) = (rest.find('('), rest.find(')')) {
        if open < close {
            let (head, tail) = (&rest[..open], &rest[close + 1..]);
            let inner = rest[open + 1..close].trim_start_matches("?:");
            let sign = if anchored { "^" } else { "" };
            return inner.split('|').any(|one| fits(&format!("{sign}{head}{one}{tail}"), path));
        }
    }
    let whole = rest.ends_with('$');
    let plain = rest.trim_end_matches('$').replace('\\', "");
    let end = plain.find(['[', '.', '*', '+', '?']).unwrap_or(plain.len());
    let plain = &plain[..end];
    if whole {
        path == plain
    } else if anchored {
        path.starts_with(plain)
    } else {
        path.contains(plain)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_are_written_the_usual_way() {
        for (path, want) in [
            ("/a/{page<\\d+>?1}", "/a/{page?:\\d+}"),
            ("/a/{b?}/c", "/a/{b}/c"),
            ("/a/{!page}/b", "/a/{page}/b"),
            ("/a/{slug:post}", "/a/{slug}"),
            ("/a/{id}", "/a/{id:uuid}"),
        ] {
            let hints = [("id".to_owned(), "Requirement.UUID".to_owned())];
            assert_eq!(tidy(path, &hints, &[]), want);
        }
    }

    #[test]
    fn yaml_routes_and_folders() {
        let files = [
            (
                "config/routes.yaml".to_owned(),
                "controllers:\n  resource: ../src/Controller/\n  type: attribute\n  prefix: /api\n\
                 blog:\n  path: /blog/{page}\n  controller: App\\Controller\\Blog::list\n  methods: GET|HEAD\n\
                 more:\n  resource: more/desk.yaml\n  prefix: {en: /desk, nl: /balie}\n\
                 when@dev:\n  errors:\n    resource: '@SomeBundle/routes.xml'\n"
                    .to_owned(),
            ),
            (
                "config/more/desk.yaml".to_owned(),
                "home:\n  path: /\n  defaults: {_controller: 'Desk::home'}\nday:\n  path: '/{kind}.{_format}'\n  \
                 requirements: {kind: '%kinds%'}\n  format: json\n"
                    .to_owned(),
            ),
        ];
        let mut names = Names::default();
        names.read("parameters:\n  kinds: open|shut\n");
        let mut out = Listing::default();
        let root = Front { at: "config/routes.yaml".to_owned(), ..Front::default() };
        configured(&files, &names, &root, &mut out, 0);
        assert_eq!(out.fronts[0].at, "src/Controller/");
        assert_eq!(out.fronts[0].prefixes, [(None, "/api".to_owned())]);
        assert_eq!(out.routes[0].path, "/blog/{page}");
        assert_eq!(out.routes[0].methods, ["GET", "HEAD"]);
        assert_eq!(out.routes[0].line, 5);
        let rest: Vec<&str> = out.routes[1..].iter().map(|r| r.path.as_str()).collect();
        assert_eq!(
            rest,
            [
                "/desk/",
                "/balie/",
                "/desk/{kind:open|shut}.{_format}",
                "/desk/{kind:open|shut}",
                "/balie/{kind:open|shut}.{_format}",
                "/balie/{kind:open|shut}",
            ]
        );
        assert_eq!(out.looks, [("config/routes.yaml".to_owned(), 13, "@SomeBundle/routes.xml".to_owned())]);
    }

    #[test]
    fn logins_of_the_configuration() {
        let all = Security::read(
            "security:\n  firewalls:\n    api:\n      pattern: ^/api\n      jwt: ~\n  access_control:\n    - { path: ^/api/(login|docs), roles: PUBLIC_ACCESS }\n    - { path: ^/api, roles: ROLE_USER }\n",
        );
        assert_eq!(all.login("/api/login", false), Login::No);
        assert_eq!(all.login("/api/users", false), Login::Needs(vec![Scheme::Bearer]));
        assert_eq!(all.login("/", false), Login::No);
        assert_eq!(all.login("/", true), Login::Unclear);
    }
}
