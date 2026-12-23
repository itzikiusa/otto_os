//! Serverpod's endpoints: every method of an endpoint class can be called.

use std::collections::HashSet;
use std::rc::Rc;

use serde_json::json;

use super::schema::LATER;
use super::start;
use crate::langs::tokens::out::{combine, describe, reply, Login, Sink, JSON};
use crate::langs::tokens::syn::{Func, Program, TypeDecl, E};
use crate::model::{self, Request, Scheme};

const BASE: &[&str] = &["Endpoint", "FutureCallEndpoint"];

/// Methods of the base class itself.
const OWN: &[&str] = &[
    "initialize",
    "streamOpened",
    "streamClosed",
    "handleStreamMessage",
    "sendStreamMessage",
    "getUserObject",
    "setUserObject",
    "toString",
];

/// The methods of a class and of those it extends, its own first.
fn all_methods(p: &Program, d: &TypeDecl) -> Vec<Rc<Func>> {
    let mut out: Vec<Rc<Func>> = Vec::new();
    let mut names = HashSet::new();
    let mut next = vec![Rc::clone(&d.name)];
    let mut done = HashSet::new();
    while let Some(name) = next.pop() {
        if !done.insert(Rc::clone(&name)) || done.len() > 12 {
            continue;
        }
        for f in p.methods(&name) {
            if names.insert(Rc::clone(&f.name)) {
                out.push(Rc::clone(f));
            }
        }
        for d in p.types.get(&name).into_iter().flatten() {
            next.extend(d.supers.iter().map(|s| Rc::from(s.name.as_str())));
        }
    }
    out
}

/// `UserProfileEndpoint` answers below `userProfile`.
fn path_of(class: &str) -> String {
    let short = class.strip_suffix("Endpoint").unwrap_or(class);
    let mut chars = short.chars();
    let first = chars.next().map(|c| c.to_ascii_lowercase());
    first.into_iter().chain(chars).collect()
}

/// Whether a getter such as `requireLogin` gives true, or anything but nothing.
fn getter(p: &Program, class: &str, name: &str) -> bool {
    p.method(class, name).is_some_and(|f| {
        f.body().iter().any(|x| {
            let x = match &x.e {
                E::Return(Some(v)) => v,
                _ => x,
            };
            match &x.e {
                E::Bool(b) => *b,
                E::List(all) => !all.is_empty(),
                E::Map(all) => !all.is_empty(),
                _ => true,
            }
        })
    })
}

pub(super) fn endpoints(sink: &mut Sink<'_>) {
    let p = sink.p;
    let hidden = ["doNotGenerate", "ignoreEndpoint"];
    let mut classes: Vec<&Rc<TypeDecl>> = p
        .types
        .values()
        .flatten()
        .filter(|d| {
            p.is_a(&d.name, BASE)
                && !BASE.contains(&&*d.name)
                && !d.mods.iter().any(|m| &**m == "abstract")
                && !d.attrs.iter().any(|a| hidden.contains(&a.last()))
                && !p.rel(d.file).contains("/generated/")
        })
        .collect();
    classes.sort_by_key(|d| (d.file, d.line));
    for d in classes {
        let login = getter(p, &d.name, "requireLogin") || getter(p, &d.name, "requiredScopes");
        for f in all_methods(p, d) {
            let session = f.params.first().is_some_and(|x| x.ty.is(&["Session"]));
            let skipped = f.name.starts_with('_')
                || !session
                || f.has("get")
                || f.has("static")
                || OWN.contains(&&*f.name)
                || f.attrs.iter().any(|a| hidden.contains(&a.last()));
            if !skipped {
                method(sink, d, &f, login);
            }
        }
    }
}

fn method(sink: &mut Sink<'_>, d: &TypeDecl, f: &Rc<Func>, login: bool) {
    let title = format!("{}.{}", d.name, f.name);
    let ret = f.ret.clone().unwrap_or_default();
    let streams = ret.is(&["Stream"]) || f.params.iter().any(|x| x.ty.is(&["Stream"]));
    // These run over Serverpod's own WebSocket and have no route.
    if streams {
        return;
    }
    let path = format!("/{}/{}", path_of(&d.name), f.name);
    let mut op = start(sink, "serverpod", f.file, f.line, &path);
    op.handler = title;
    let mut props = Vec::new();
    let mut required = Vec::new();
    for x in f.params.iter().skip(1) {
        let schema = sink.schema(&x.ty, f.file);
        // Positional ones in brackets may be left out, as named ones may.
        let sure = x.default.is_none() && !x.ty.is(&["?"]) && (x.required || !x.named);
        if sure {
            required.push(x.name().to_owned());
        }
        props.push((x.name().to_owned(), schema));
    }
    if !props.is_empty() {
        let must = !required.is_empty();
        op.request = Request::Bodies {
            bodies: vec![model::Body {
                mime: JSON.to_owned(),
                schema: model::object_schema(props, required),
            }],
            required: must,
        };
    }
    let given = ret.inside(LATER);
    op.replies = vec![if given.is(&["void", ""]) {
        reply(200, JSON, json!({"nullable": true}))
    } else {
        let schema = sink.schema(given, f.file);
        reply(200, JSON, schema)
    }];
    let open = f
        .attrs
        .iter()
        .any(|a| a.last() == "unauthenticatedClientCall");
    op.auth = combine(vec![if login && !open {
        Login::Needs(vec![Scheme::Bearer])
    } else {
        Login::No
    }]);
    describe(&mut op, f.doc.as_deref());
    sink.add(&op, &["POST".to_owned()]);
}
