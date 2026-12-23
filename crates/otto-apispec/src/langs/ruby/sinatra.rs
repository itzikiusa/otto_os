//! Sinatra: routes at the top of a file and in classes, namespaces and filters.

use std::rc::Rc;

use super::body::mime_of;
use super::hooks::{handed, more};
use super::parse::{ask, labelled, plain, Class, Ruby};
use super::routes::{
    each, guard, labels, optional, parses_json, pattern, text, texts, under, verb, Mount, Route,
    Routes, RUN_TIME,
};
use crate::langs::tokens::out::{empty, Locals, Sink};
use crate::langs::tokens::syn::{Arg, Func, E, X};

pub(super) const APPS: &[&str] = &["Sinatra.Base", "Sinatra.Application"];

/// Where a line stands.
#[derive(Clone, Default)]
struct Ctx {
    prefix: String,
    l: Locals,
}

/// A filter with the paths it runs for.
struct Filter {
    pattern: Option<String>,
    f: Rc<Func>,
}

pub(super) struct App<'r, 'o> {
    r: &'r Ruby,
    out: &'o mut Routes,
    found: Vec<Route>,
    filters: Vec<Filter>,
    /// Other applications this one passes requests to.
    pub uses: Vec<String>,
    json: bool,
    /// Middleware in front of every route.
    guards: Vec<String>,
    /// `set(:login) { |on| condition { .. } }`
    conditions: Vec<(String, Rc<Func>)>,
    class: String,
    /// Modules of the program with functions for this one.
    modules: Vec<String>,
    /// Functions that are being read now.
    open: Vec<String>,
}

/// `:name?` and `/?:name?`, which may be missing, in brackets.
fn maybe(path: &str) -> String {
    let mut out = String::new();
    let mut rest = path;
    while let Some(at) = rest.find(':') {
        let (before, behind) = rest.split_at(at);
        let end = behind[1..].find(|c: char| !c.is_alphanumeric() && c != '_');
        let (name, after) = behind.split_at(end.map_or(behind.len(), |e| e + 1));
        match (after.strip_prefix('?'), before.strip_suffix("/?")) {
            (Some(after), Some(before)) => {
                out.push_str(&format!("{before}(/{name})"));
                rest = after;
            }
            (Some(after), None) => {
                out.push_str(&format!("{before}({name})"));
                rest = after;
            }
            (None, _) => {
                out.push_str(before);
                out.push_str(name);
                rest = after;
            }
        }
    }
    out + rest
}

/// `*.*` as two parts with names of their own.
fn starred(path: &str) -> String {
    if !path
        .split('/')
        .any(|part| part.contains('*') && part != "*")
    {
        return path.to_owned();
    }
    let mut out = String::new();
    let mut count = 0;
    for c in path.chars() {
        if c == '*' {
            count += 1;
            out.push_str(&if count == 1 {
                "{path}".to_owned()
            } else {
                format!("{{path{count}}}")
            });
        } else {
            out.push(c);
        }
    }
    out
}

/// A Sinatra path in the usual form: `/a/?`, `/a/:b.?:format?`.
fn tidy(path: &str) -> Vec<String> {
    let mut path = path.trim_end_matches("/?").to_owned();
    for end in [".?:format?", ".:format?", "(.:format)?", "(.:format)"] {
        path = path.replace(end, "");
    }
    let path = maybe(&path).replace(")?", ")").replace("/?", "/");
    optional(&starred(&path))
}

/// Two paths behind each other; a slash at the end stays, as it is matched.
fn below(prefix: &str, path: &str) -> String {
    match path {
        "" => prefix.to_owned(),
        _ if path.starts_with('/') => format!("{}{path}", prefix.trim_end_matches('/')),
        _ => format!("{}/{path}", prefix.trim_end_matches('/')),
    }
}

/// Whether an expression stays in one part of the path: `[^/]+`, `\d+`.
fn in_one_part(inner: &str) -> bool {
    let Some(one) = inner.strip_suffix(['+', '*']) else {
        return false;
    };
    let class = one.strip_prefix('[').and_then(|c| c.strip_suffix(']'));
    let class = class.is_some_and(|c| !c.is_empty() && !c.contains([']', '(']));
    class || matches!(one, "\\d" | "\\w" | "\\h")
}

/// The path a simple pattern stands for, and what it asks of its parts.
fn from_pattern(pattern: &str) -> Option<(String, Vec<(String, String)>)> {
    let mut rest = pattern
        .trim_start_matches("\\A")
        .trim_start_matches('^')
        .trim_end_matches("\\z")
        .trim_end_matches("\\Z")
        .trim_end_matches('$');
    let mut out = String::new();
    let mut hints = Vec::new();
    while let Some(open) = rest.find('(') {
        out.push_str(&rest[..open]);
        let mut depth = 0;
        let close = rest[open..].find(|c: char| {
            depth += i32::from(c == '(') - i32::from(c == ')');
            depth == 0
        })?;
        let inner = &rest[open + 1..open + close];
        rest = &rest[open + close + 1..];
        let (name, asked) = match inner.strip_prefix("?<") {
            Some(named) => {
                let (name, asked) = named.split_once('>')?;
                (name.to_owned(), asked)
            }
            None => {
                // All of the rest, or one part.
                let all = matches!(inner, ".+" | ".*") && rest.is_empty() && out.ends_with('/');
                if !(all || in_one_part(inner)) || out.ends_with('}') {
                    return None;
                }
                (format!("param{}", hints.len() + 1), inner)
            }
        };
        out.push_str(&format!("{{{name}}}"));
        hints.push((name, asked.to_owned()));
    }
    out.push_str(rest);
    let out = out
        .replace("\\/", "/")
        .replace("\\.", ".")
        .replace("/?", "");
    let plain = !out.contains(['\\', '[', '+', '*', '|', '?']);
    (plain && out.starts_with('/')).then_some((out, hints))
}

impl<'r, 'o> App<'r, 'o> {
    pub fn new(r: &'r Ruby, out: &'o mut Routes, class: &str) -> Self {
        Self {
            r,
            out,
            found: Vec::new(),
            filters: Vec::new(),
            uses: Vec::new(),
            json: false,
            guards: Vec::new(),
            conditions: Vec::new(),
            class: class.to_owned(),
            modules: Vec::new(),
            open: Vec::new(),
        }
    }

    /// Read statements of a file or a class.
    pub fn read(&mut self, file: u32, body: &[X]) {
        let ctx = Ctx {
            prefix: String::new(),
            l: Locals {
                file,
                ..Locals::default()
            },
        };
        self.block(body, &ctx, 0);
    }

    pub fn read_class(&mut self, c: &Class) {
        self.read(c.file, &c.body);
    }

    fn block(&mut self, body: &[X], ctx: &Ctx, depth: u8) {
        if depth > 20 {
            return;
        }
        let mut ctx = ctx.clone();
        for x in body {
            if let E::Assign(to, v) = &x.e {
                if let E::Name(parts, _) = &to.e {
                    ctx.l
                        .vars
                        .insert(Rc::clone(&parts[0]), (None, Some(Rc::clone(v))));
                }
                continue;
            }
            self.line(x, &ctx, depth);
        }
    }

    fn line(&mut self, x: &X, ctx: &Ctx, depth: u8) {
        let r = self.r;
        match &x.e {
            E::Branch(_, arms) => {
                for arm in arms {
                    self.block(&arm.body, ctx, depth + 1);
                }
                return;
            }
            E::Block(all) => return self.block(all, ctx, depth + 1),
            _ => {}
        }
        let looped = each(r, x, &ctx.l, &mut |f, l| {
            let inner = Ctx {
                l: l.clone(),
                ..ctx.clone()
            };
            self.block(&f.body(), &inner, depth + 1);
        });
        if looped {
            return;
        }
        let Some((_, name, args)) = ask(x) else {
            return;
        };
        let handed = handed(r, args, &self.class, &ctx.l);
        let f = handed.as_ref();
        match name {
            "get" | "post" | "put" | "patch" | "delete" | "options" | "head" | "route" | "link"
            | "unlink" => {
                let mut given: Vec<&X> = plain(args).collect();
                let mut methods = Vec::new();
                if name == "route" {
                    // `route :get, :post, '/x' do`
                    let Some(path) = given.pop() else { return };
                    for x in given {
                        methods.extend(texts(r, x, &ctx.l).iter().map(|m| m.to_uppercase()));
                    }
                    given = vec![path];
                } else {
                    methods.push(verb(name).map_or_else(|| name.to_uppercase(), str::to_owned));
                }
                // A setting is read with `get` in other libraries.
                let Some(f) = f else { return };
                let path = given
                    .first()
                    .map_or(Some(Default::default()), |x| match pattern(x) {
                        Some(p) => from_pattern(&p),
                        None => text(r, x, &ctx.l).map(|path| (path, Vec::new())),
                    });
                let Some((path, hints)) = path else {
                    self.out.look(ctx.l.file, x, RUN_TIME);
                    return;
                };
                let said = |label: &str| {
                    let given = labelled(args, label);
                    given.and_then(|x| texts(r, x, &ctx.l).into_iter().next())
                };
                for path in tidy(&path) {
                    self.found.push(Route {
                        fw: "sinatra",
                        methods: methods.clone(),
                        path: below(&ctx.prefix, &path),
                        hints: hints.clone(),
                        mime: said("provides").map(|t| mime_of(&t)),
                        host: said("host_name").or_else(|| said("host")),
                        asked: labels(args)
                            .filter(|(_, x)| !matches!(x.e, E::Bool(false) | E::Null))
                            .map(|(name, _)| name.to_owned())
                            .collect(),
                        file: ctx.l.file,
                        line: x.line,
                        handler: Some(Rc::clone(f)),
                        vars: ctx.l.clone(),
                        name: self.class.clone(),
                        ..Route::default()
                    });
                }
            }
            "namespace" => {
                let at = plain(args).next().and_then(|x| text(r, x, &ctx.l));
                let (Some(at), Some(f)) = (at, f) else {
                    self.out.look(ctx.l.file, x, RUN_TIME);
                    return;
                };
                for at in tidy(&at) {
                    let inner = Ctx {
                        prefix: under(&ctx.prefix, &at),
                        l: ctx.l.clone(),
                    };
                    self.block(&f.body(), &inner, depth + 1);
                }
            }
            "before" => {
                let own = plain(args).next().and_then(|x| text(r, x, &ctx.l));
                let pattern = match (own, ctx.prefix.is_empty()) {
                    (None, true) => None,
                    (None, false) => Some(format!("{}/*", ctx.prefix)),
                    (Some(p), _) => Some(under(&ctx.prefix, &p)),
                };
                if let Some(f) = f {
                    self.filters.push(Filter {
                        pattern,
                        f: Rc::clone(f),
                    });
                }
            }
            "use" => self.middleware(args),
            "set" => {
                if let (Some(name), Some(f)) =
                    (plain(args).next().and_then(|x| text(r, x, &ctx.l)), f)
                {
                    self.conditions.push((name, Rc::clone(f)));
                }
                let all: Vec<String> = plain(args).filter_map(|x| text(r, x, &ctx.l)).collect();
                let typed =
                    matches!(&all[..], [k, v] if k == "default_content_type" && v.contains("json"));
                let named = labelled(args, "default_content_type").and_then(|x| text(r, x, &ctx.l));
                self.json |= typed || named.is_some_and(|v| v.contains("json"));
            }
            "configure" | "development" | "production" => {
                if let Some(f) = f {
                    self.block(&f.body(), ctx, depth + 1);
                }
            }
            _ => {
                // `register Pages`, `pages '/x'`
                for more in more(r, &self.class, &mut self.modules, x, &ctx.l) {
                    if self.open.contains(&more.name) {
                        continue;
                    }
                    let inner = Ctx {
                        l: more.l,
                        ..ctx.clone()
                    };
                    self.open.push(more.name);
                    self.block(&more.body, &inner, depth + 1);
                    self.open.pop();
                }
            }
        }
    }

    fn middleware(&mut self, args: &[Arg]) {
        let Some(path) = plain(args).next().and_then(|x| x.path()) else {
            return;
        };
        match self.r.class(&path, &self.class) {
            Some(c) if self.r.is_a(c, APPS) => self.uses.push(c.name.clone()),
            Some(c) => self.guards.push(c.name.clone()),
            None => self.guards.push(path),
        }
    }

    /// The routes of the application below a path.
    pub fn finish(mut self, sink: &Sink<'_>, at: &Mount) {
        let r = self.r;
        let guards: Vec<String> = at.guards.iter().chain(&self.guards).cloned().collect();
        let parsed = guards.iter().any(|g| parses_json(g));
        for mut route in std::mem::take(&mut self.found) {
            for filter in &self.filters {
                let runs = filter.pattern.as_ref().is_none_or(|p| fits(p, &route.path));
                if runs {
                    route.logins.push(sink.login_in("", &[&filter.f.src]));
                    route.before.push(Rc::clone(&filter.f));
                }
            }
            for (name, f) in &self.conditions {
                if route.asked.contains(name) {
                    route.logins.push(sink.login_in("", &[&f.src]));
                    route.before.push(Rc::clone(f));
                }
            }
            route
                .logins
                .extend(guards.iter().map(|g| guard(r, sink, g)));
            route.json = self.json;
            route.parsed = parsed;
            // An application answers `/` at the very path it is mounted at.
            let inner = if route.path == "/" { "" } else { &route.path };
            route.path = below(&at.at, inner);
            if route.path.is_empty() {
                route.path.push('/');
            }
            if route.handler.is_none() {
                route.replies.push(empty(200));
            }
            self.out.all.push(route);
        }
    }
}

/// Whether a filter for `/admin/*` or `/admin*` runs for a path.
fn fits(pattern: &str, path: &str) -> bool {
    if let Some(front) = pattern
        .strip_suffix('*')
        .filter(|p| !p.contains([':', '*']))
    {
        return path.starts_with(front) || path == front.trim_end_matches('/') && front.len() < 2;
    }
    let mut a = pattern.trim_matches('/').split('/');
    let mut b = path.trim_matches('/').split('/');
    loop {
        match (a.next(), b.next()) {
            (Some("*"), _) | (None, None) => return true,
            (Some(p), Some(q)) if p == q || p.starts_with(':') || p.starts_with('*') => {}
            _ => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_and_patterns() {
        assert_eq!(tidy("/a/?"), ["/a"]);
        assert_eq!(tidy("/a/:id.?:format?"), ["/a/:id"]);
        assert_eq!(tidy("/a/:id?"), ["/a/", "/a/:id"]);
        assert_eq!(tidy("/a/?:id?"), ["/a", "/a/:id"]);
        assert_eq!(tidy("/a/*.*"), ["/a/{path}.{path2}"]);
        let path = |p: &str| from_pattern(p).map(|(path, _)| path);
        let one = from_pattern("^/a/(\\d+)$").expect("a path");
        assert_eq!(one.0, "/a/{param1}");
        assert_eq!(one.1, [("param1".to_owned(), "\\d+".to_owned())]);
        assert_eq!(path("/a/(?<id>[^/]+)").as_deref(), Some("/a/{id}"));
        assert_eq!(path("/a/(x|y)"), None);
        assert_eq!(path("/a/(\\d+)?"), None);
        assert_eq!(from_pattern("/a.*"), None);
        assert!(fits("/admin/*", "/admin/users/:id"));
        assert!(!fits("/admin", "/admin/users"));
        assert!(fits("/admin*", "/admin/users"));
        assert!(fits("/admin*", "/admin"));
    }
}
