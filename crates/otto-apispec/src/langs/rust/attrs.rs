//! Routes written as attributes on functions, traits and implementations.

use std::rc::Rc;

use super::schema::{pairs, Settings};
use crate::langs::tokens::eval::Guard;
use crate::langs::tokens::lex::{split, Tok};
use crate::langs::tokens::syn::{Attr, Func};
use crate::langs::tokens::value::V;

/// A route as one attribute states it.
pub(crate) struct Stated {
    pub methods: Vec<String>,
    pub path: String,
    pub line: u32,
    pub guards: Vec<Guard>,
    /// Attribute settings such as `data` and `format`.
    pub set: Vec<(String, Rc<[Tok]>)>,
}

pub(crate) fn verb(name: &str) -> Option<&'static str> {
    Some(match name.to_ascii_lowercase().as_str() {
        "get" => "GET",
        "post" => "POST",
        "put" => "PUT",
        "delete" => "DELETE",
        "patch" => "PATCH",
        "head" => "HEAD",
        "options" => "OPTIONS",
        "trace" => "TRACE",
        "connect" => "CONNECT",
        "query" => "QUERY",
        _ => return None,
    })
}

/// Every route the attributes of a function state.
pub(crate) fn stated(f: &Func) -> Vec<Stated> {
    f.attrs.iter().filter_map(one).collect()
}

fn one(a: &Attr) -> Option<Stated> {
    // `#[utoipa::path(..)]` describes a route that is added elsewhere.
    let last = a.last();
    let mut methods: Vec<String> = verb(last).map(str::to_owned).into_iter().collect();
    if methods.is_empty() && last != "route" {
        return None;
    }
    let mut path = None;
    let mut set = Vec::new();
    let mut guards = Vec::new();
    for (i, part) in split(&a.args, ",").into_iter().enumerate() {
        match part {
            [t] if t.text().is_some() && path.is_none() => path = t.text().map(str::to_owned),
            [t] if i == 0 && last == "route" && t.id().is_some() => {
                methods.push(t.s.to_uppercase());
            }
            [key, eq, value, ..] if eq.is("=") => match key.id() {
                Some("method") => {
                    let name = value.text().map_or(&*value.s, |s| s);
                    methods.push(name.to_uppercase());
                }
                Some("uri" | "path") => path = value.text().map(str::to_owned),
                Some("wrap") => guards.push(Guard {
                    name: Rc::from(value.text().unwrap_or("").replace("::", ".").as_str()),
                    v: V::Nil,
                }),
                _ => {}
            },
            _ => {}
        }
    }
    pairs(&a.args, &mut set);
    Some(Stated {
        methods,
        path: path?,
        line: a.line,
        guards,
        set,
    })
}

/// `#[endpoint { method = GET, path = "/x" }]` of dropshot.
pub(crate) fn dropshot(f: &Func) -> Option<Stated> {
    let a = f.attr(&["endpoint", "channel"])?;
    let set = Settings::from(std::slice::from_ref(a), &["endpoint", "channel"]);
    let path = set.text("path")?.to_owned();
    let methods = set
        .toks("method")
        .and_then(|t| t.first())
        .map(|t| vec![t.s.to_uppercase()])
        .unwrap_or_else(|| vec!["GET".to_owned()]);
    let mut all = Vec::new();
    pairs(&a.args, &mut all);
    Some(Stated {
        methods,
        path,
        line: a.line,
        guards: Vec::new(),
        set: all,
    })
}

/// `#[oai(path = "/x", method = "get")]` of poem-openapi.
pub(crate) fn oai(f: &Func) -> Option<Stated> {
    let a = f.attr(&["oai"])?;
    let set = Settings::from(std::slice::from_ref(a), &["oai"]);
    if set.has("hidden") {
        return None;
    }
    let path = set.text("path")?.to_owned();
    let mut methods = Vec::new();
    let mut all = Vec::new();
    pairs(&a.args, &mut all);
    for (key, value) in &all {
        if key == "method" {
            methods.extend(value.first().map(|t| t.s.to_uppercase()));
        }
    }
    Some(Stated {
        methods,
        path,
        line: a.line,
        guards: Vec::new(),
        set: all,
    })
}

/// `#[utoipa::path(get, path = "/x", ..)]`
pub(crate) fn utoipa(f: &Func) -> Option<Stated> {
    let a = f.attrs.iter().find(|a| a.name == "utoipa.path")?;
    let set = Settings::from(std::slice::from_ref(a), &["path"]);
    let mut methods = Vec::new();
    for part in split(&a.args, ",") {
        match part {
            [t] => methods.extend(t.id().and_then(verb).map(str::to_owned)),
            [key, eq, value] if key.is("method") && eq.is("=") => {
                methods.extend(value.id().and_then(verb).map(str::to_owned));
            }
            [key, group] if key.is("method") => {
                methods.extend(
                    group
                        .kids()
                        .iter()
                        .filter_map(|t| t.id().and_then(verb))
                        .map(str::to_owned),
                );
            }
            _ => {}
        }
    }
    let mut all = Vec::new();
    pairs(&a.args, &mut all);
    Some(Stated {
        methods,
        path: set.text("path").unwrap_or("").to_owned(),
        line: a.line,
        guards: Vec::new(),
        set: all,
    })
}
