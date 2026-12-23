//! Jetzig's views: the files below `src/app/views` are the routes.

use std::rc::Rc;

use crate::langs::tokens::out::{status_code, HTML};
use crate::langs::tokens::scan::called;
use crate::langs::tokens::syn::{Func, Global, Program, E, X};

pub(super) struct View {
    pub method: &'static str,
    pub path: String,
    pub f: Rc<Func>,
    /// The formats the view is limited to, as Jetzig writes them.
    pub formats: Vec<String>,
    /// Functions that run before the view and may refuse the request.
    pub before: Vec<Rc<Func>>,
}

/// A route a middleware answers with a fixed text.
pub(super) struct Ready {
    pub method: String,
    pub path: String,
    pub mime: String,
    pub status: i64,
    pub file: u32,
    pub line: u32,
}

const ACTIONS: &[(&str, &str, &str)] = &[
    ("index", "GET", ""),
    ("new", "GET", "/new"),
    ("get", "GET", "/{id}"),
    ("edit", "GET", "/{id}/edit"),
    ("post", "POST", ""),
    ("put", "PUT", "/{id}"),
    ("patch", "PATCH", "/{id}"),
    ("delete", "DELETE", "/{id}"),
];

const FOLDER: &str = "src/app/views/";

pub(super) fn views(p: &Program) -> Vec<View> {
    let mut out = Vec::new();
    for f in &p.funcs {
        let rel = p.rel(f.file);
        let own = rel.starts_with(FOLDER) || rel.contains(&format!("/{FOLDER}"));
        let Some(view) = rel.rsplit(FOLDER).next().filter(|_| own) else {
            continue;
        };
        let Some((_, method, tail)) = ACTIONS.iter().find(|(name, ..)| *name == &*f.name) else {
            continue;
        };
        let asked = f
            .params
            .iter()
            .any(|p| p.ty.is(&["Request", "StaticRequest"]));
        if !asked {
            continue;
        }
        let view = view.strip_suffix(".zig").unwrap_or(view);
        let base = if view == "root" {
            String::new()
        } else {
            format!("/{view}")
        };
        let mut path = format!("{base}{tail}");
        if path.is_empty() {
            path.push('/');
        }
        out.push(View {
            method,
            path,
            f: Rc::clone(f),
            formats: formats(p, f),
            before: before(p, f),
        });
    }
    out
}

/// Whether there is a template for a view: `views/items/index.zmpl`.
pub(super) fn page(p: &Program, f: &Func, pages: &[&str]) -> bool {
    let rel = p.rel(f.file);
    let wanted = format!(
        "{}/{}.zmpl",
        rel.strip_suffix(".zig").unwrap_or(rel),
        f.name
    );
    pages.contains(&wanted.as_str())
}

/// The value a file gives a name at its top.
fn top<'p>(p: &'p Program, name: &str, file: u32) -> Option<&'p X> {
    let all = p.globals.get(name)?;
    all.iter().find(|g| g.file == file)?.value.as_ref()
}

fn field<'x>(x: &'x X, name: &str) -> Option<&'x X> {
    match &x.e {
        E::Make(_, fields) => fields.iter().find(|(n, _)| **n == *name).map(|(_, x)| x),
        _ => None,
    }
}

fn parts(x: &X) -> &[X] {
    match &x.e {
        E::List(all) | E::Tuple(all) => all,
        _ => &[],
    }
}

/// The file `@import("..")` names, or what a name was imported as.
fn module(p: &Program, x: &X, file: u32) -> Option<String> {
    let E::Call(f, args) = &x.e else {
        let first = Rc::from(x.path()?.as_str());
        return Some(p.expand(file, &[first]).join("."));
    };
    if f.path()? != "@import" {
        return None;
    }
    let E::Str(target) = &args.first()?.v.e else {
        return None;
    };
    let mut dirs: Vec<&str> = p.rel(file).split('/').collect();
    dirs.pop();
    for part in target.strip_suffix(".zig")?.split('/') {
        match part {
            "." | "" => {}
            ".." => {
                dirs.pop();
            }
            part => dirs.push(part),
        }
    }
    Some(dirs.join("."))
}

/// `pub const actions = .{ .before = .{ @import("../lib/Staff.zig"), check } };`
fn before(p: &Program, f: &Func) -> Vec<Rc<Func>> {
    let all = top(p, "actions", f.file).and_then(|x| field(x, "before"));
    let mut out = Vec::new();
    for x in all.map(parts).unwrap_or_default() {
        let Some(name) = module(p, x, f.file) else {
            continue;
        };
        let stem = |g: &Func| p.rel(g.file).trim_end_matches(".zig").replace('/', ".");
        let render = p
            .funcs
            .iter()
            .find(|g| &*g.name == "beforeRender" && stem(g) == name);
        let own = || {
            p.method(&name, "beforeRender")
                .or_else(|| p.func(None, name.rsplit('.').next()?, f.file))
        };
        out.extend(render.or_else(own).cloned());
    }
    out
}

/// The routes of the middleware an application lists:
/// `pub const routes = .{ jetzig.middleware.route(.GET, "/up", .{ .content = "ok" }) };`
pub(super) fn ready(p: &Program) -> Vec<Ready> {
    let mut used: Vec<String> = Vec::new();
    for g in p.globals.get("middleware").into_iter().flatten() {
        let listed = g.value.as_ref().map(parts).unwrap_or_default();
        used.extend(listed.iter().filter_map(|x| module(p, x, g.file)));
    }
    let mut out = Vec::new();
    for g in p.globals.get("routes").into_iter().flatten() {
        let stem = p.rel(g.file).trim_end_matches(".zig").replace('/', ".");
        let owned = g
            .owner
            .as_ref()
            .is_some_and(|o| used.iter().any(|u| u.ends_with(&**o)));
        if !used.contains(&stem) && !owned {
            continue;
        }
        for x in g.value.as_ref().map(parts).unwrap_or_default() {
            let Some((_, "route", _, [method, path, more, ..])) = called(x) else {
                continue;
            };
            let (E::Dot(None, method, _), E::Str(path)) = (&method.v.e, &path.v.e) else {
                continue;
            };
            let mime = match field(&more.v, "content_type").map(|x| &x.e) {
                Some(E::Str(mime)) => mime.split(';').next().unwrap_or(mime).trim().to_owned(),
                _ => HTML.to_owned(),
            };
            let status = match field(&more.v, "status").map(|x| &x.e) {
                Some(E::Dot(None, name, _)) => status_code(name),
                _ => None,
            };
            out.push(Ready {
                method: method.to_uppercase(),
                path: path.to_string(),
                mime,
                status: status.unwrap_or(200),
                file: g.file,
                line: x.line,
            });
        }
    }
    out
}

/// `pub const formats: jetzig.Route.Formats = .{ .index = &.{ .html } };`
fn formats(p: &Program, f: &Func) -> Vec<String> {
    let own = |g: &&Rc<Global>| g.file == f.file;
    let all = p.globals.get("formats").into_iter().flatten().find(own);
    let Some(E::Make(_, fields)) = all.and_then(|g| g.value.as_ref()).map(|x| &x.e) else {
        return Vec::new();
    };
    let mine = fields
        .iter()
        .find(|(name, _)| *name == f.name)
        .map(|(_, x)| &x.e);
    let Some(E::List(items)) = mine else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|x| match &x.e {
            E::Dot(None, name, _) => Some(name.to_string()),
            _ => None,
        })
        .collect()
}
