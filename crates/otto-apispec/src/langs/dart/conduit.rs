//! Conduit (once Aqueduct): controllers linked to a route.

use std::collections::BTreeSet;
use std::rc::Rc;

use serde_json::{json, Value};

use super::{details, methods_for, start, unknown};
use crate::langs::tokens::eval::{Guard, Hit};
use crate::langs::tokens::lex::{show, Tok};
use crate::langs::tokens::out::{
    add_body, add_field, add_param, add_reply, combine, empty, file_reply, param, placeholders,
    reply, template, text, unread, Login, Sink, Style, FORM, HTML, JSON,
};
use crate::langs::tokens::syn::{Func, Prm, Ty};
use crate::langs::tokens::value::V;
use crate::model::{self, Op, Place, Request, Scheme};

/// Every path a route with optional parts stands for: `/a/[:b/[:c]]`.
pub(super) fn expand(path: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut now = String::new();
    let mut parens = 0;
    for c in path.chars() {
        match c {
            '(' => parens += 1,
            ')' => parens -= 1,
            '[' if parens == 0 => {
                out.push(now.clone());
                continue;
            }
            ']' if parens == 0 => continue,
            _ => {}
        }
        now.push(c);
    }
    out.push(now);
    for path in &mut out {
        let short = path.trim_end_matches('/').len();
        path.truncate(short.max(1));
    }
    out.dedup();
    out
}

pub(super) fn operations(sink: &mut Sink<'_>, hit: &Hit, path: &str) {
    let V::Rec(links) = &hit.route.extra else {
        return;
    };
    let mut all = links.get("all").items();
    let Some(last) = all.pop() else {
        sink.look(
            hit.route.file,
            hit.route.line,
            path,
            "No controller was seen on this route.",
        );
        return;
    };
    let mut guards = hit.guards.clone();
    guards.extend(all.into_iter().map(guard));
    let paths = expand(path);
    let one = Linked { hit, guards, paths };
    match &last {
        V::Fun(f, _) => one.function(sink, f),
        V::Obj(o) if sink.p.is_a(&o.ty, &["ResourceController"]) => one.resource(sink, &o.ty),
        V::Obj(o) => match sink.p.method(&o.ty, "handle").cloned() {
            Some(f) => one.function(sink, &f),
            None => one.unread(sink, &o.ty),
        },
        V::Rec(r) => {
            let of = r.get("of").text().unwrap_or_default();
            match r.get("name").text().as_deref() {
                Some("ManagedObjectController") => one.managed(sink, &of),
                Some("FileController") => one.files(sink),
                Some("AuthController") => one.tokens(sink),
                Some("AuthRedirectController") => one.asks(sink),
                name => one.unread(sink, name.unwrap_or("")),
            }
        }
        V::Str(s) => one.unread(sink, s),
        _ => one.unread(sink, ""),
    }
}

fn guard(v: V) -> Guard {
    let name = match &v {
        V::Rec(r) => r.get("name").text().unwrap_or_default(),
        V::Obj(o) => o.ty.to_string(),
        V::Str(s) => s.to_string(),
        V::Fun(f, _) => f.name.to_string(),
        _ => String::new(),
    };
    Guard {
        name: Rc::from(name.as_str()),
        v,
    }
}

struct Linked<'h> {
    hit: &'h Hit,
    guards: Vec<Guard>,
    paths: Vec<String>,
}

impl Linked<'_> {
    fn op(&self, sink: &Sink<'_>, path: &str) -> Op {
        let route = &self.hit.route;
        let mut op = start(sink, "conduit", route.file, route.line, path);
        op.auth = combine(self.logins(sink));
        op
    }

    fn logins(&self, sink: &Sink<'_>) -> Vec<Login> {
        self.guards
            .iter()
            .map(|g| match &*g.name {
                "Authorizer.bearer" | "Authorizer" => Login::Needs(vec![Scheme::Bearer]),
                "Authorizer.basic" => Login::Needs(vec![Scheme::Basic]),
                _ => sink.login(g),
            })
            .collect()
    }

    fn unread(&self, sink: &mut Sink<'_>, name: &str) {
        for path in &self.paths {
            let mut op = self.op(sink, path);
            op.handler = name.to_owned();
            unknown(&mut op);
            sink.add(&op, &[]);
        }
    }

    fn function(&self, sink: &mut Sink<'_>, f: &Rc<Func>) {
        for path in &self.paths {
            let mut op = self.op(sink, path);
            op.handler = f.title();
            let logins = self.logins(sink);
            details(sink, &mut op, f, "conduit", &[], logins);
            self.refusals(&mut op);
            sink.add(&op, &methods_for(&op, &[]));
        }
    }

    fn resource(&self, sink: &mut Sink<'_>, class: &str) {
        let p = sink.p;
        let mut kinds = String::new();
        for f in p.methods(class) {
            accepted(&f.src, &mut kinds);
        }
        let bound: Vec<Prm> = p
            .types
            .get(class)
            .into_iter()
            .flatten()
            .flat_map(|d| &d.fields)
            .filter(|f| f.attrs.iter().any(|a| a.name.starts_with("Bind.")))
            .map(|f| Prm {
                names: vec![Rc::clone(&f.name)],
                ty: f.ty.clone(),
                required: f.attrs.iter().any(|a| a.last() == "requiredBinding"),
                attrs: f.attrs.clone(),
                named: true,
                ..Prm::default()
            })
            .collect();
        for f in p.methods(class) {
            let Some(a) = f.attrs.iter().find(|a| a.name.starts_with("Operation")) else {
                continue;
            };
            let mut names: Vec<&str> = a.args.iter().filter_map(Tok::text).collect();
            let method = match a.last() {
                "Operation" if !names.is_empty() => names.remove(0).to_uppercase(),
                "Operation" => continue,
                verb => verb.to_uppercase(),
            };
            let wanted: BTreeSet<&str> = names.into_iter().collect();
            let fits: Vec<&String> = self
                .paths
                .iter()
                .filter(|path| {
                    let has = variables(path);
                    has.len() == wanted.len() && has.iter().all(|n| wanted.contains(n.as_str()))
                })
                .collect();
            if fits.is_empty() {
                sink.look(
                    f.file,
                    a.line,
                    &format!("{method} {}", f.title()),
                    "No path of the route has the variables of this operation.",
                );
                continue;
            }
            let methods = [method];
            for path in fits {
                let mut op = self.op(sink, path);
                op.file = p.rel(f.file).to_owned();
                op.line = f.line;
                op.handler = f.title();
                let logins = self.logins(sink);
                details(sink, &mut op, f, "conduit", &methods, logins);
                let form = kinds.contains("urlencoded") && methods[0] != "GET";
                for prm in bound.iter().chain(&f.params) {
                    binding(sink, &mut op, prm, form, f.file);
                }
                if op.replies.is_empty() {
                    op.replies.push(unread(None));
                }
                self.refusals(&mut op);
                sink.add(&op, &methods);
            }
        }
    }

    /// What the library's `Authorizer` answers itself.
    fn refusals(&self, op: &mut Op) {
        if !self.guards.iter().any(|g| g.name.starts_with("Authorizer")) {
            return;
        }
        let error = || ("error".to_owned(), text());
        let plain = model::object_schema(vec![error()], Vec::new());
        let scope = vec![error(), ("scope".to_owned(), text())];
        add_reply(&mut op.replies, reply(400, JSON, plain.clone()));
        add_reply(&mut op.replies, reply(401, JSON, plain));
        add_reply(
            &mut op.replies,
            reply(403, JSON, model::object_schema(scope, Vec::new())),
        );
    }

    /// The routes of `ManagedObjectController<T>`.
    fn managed(&self, sink: &mut Sink<'_>, of: &str) {
        let file = self.hit.route.file;
        for path in &self.paths {
            let single = !variables(path).is_empty();
            let methods: &[&str] = if single {
                &["GET", "PUT", "DELETE"]
            } else {
                &["GET", "POST"]
            };
            for method in methods {
                let mut op = self.op(sink, path);
                op.handler = format!("ManagedObjectController<{of}>");
                let schema = sink.schema(&Ty::new(of, Vec::new()), file);
                if matches!(*method, "POST" | "PUT") {
                    add_body(&mut op.request, JSON, schema.clone());
                }
                if !single && *method == "GET" {
                    let whole = serde_json::json!({"type": "integer"});
                    add_param(
                        &mut op.params,
                        param(Place::Query, "count", whole.clone(), false),
                    );
                    add_param(&mut op.params, param(Place::Query, "offset", whole, false));
                    for name in ["pageBy", "pageAfter", "pagePrior", "sortBy"] {
                        add_param(&mut op.params, param(Place::Query, name, text(), false));
                    }
                    let list = serde_json::json!({"type": "array", "items": schema});
                    op.replies.push(reply(200, JSON, list));
                } else if *method == "DELETE" {
                    op.replies.push(empty(200));
                } else {
                    op.replies.push(reply(200, JSON, schema));
                }
                if single {
                    op.replies.push(empty(404));
                }
                sink.add(&op, &[(*method).to_owned()]);
            }
        }
    }

    fn files(&self, sink: &mut Sink<'_>) {
        for path in &self.paths {
            let mut op = self.op(sink, path);
            op.summary = Some("Static files".to_owned());
            op.replies = vec![file_reply(None)];
            sink.add(&op, &["GET".to_owned()]);
        }
    }

    /// The library's controller that shows a login page and sends back a code.
    fn asks(&self, sink: &mut Sink<'_>) {
        for path in &self.paths {
            let mut page = self.op(sink, path);
            page.handler = "AuthRedirectController".to_owned();
            for (name, required) in [
                ("client_id", true),
                ("response_type", true),
                ("state", false),
                ("scope", false),
            ] {
                add_param(
                    &mut page.params,
                    param(Place::Query, name, text(), required),
                );
            }
            page.auth = combine(Vec::new());
            let mut sent = page.clone();
            page.replies = vec![reply(200, HTML, text()), empty(400), empty(405)];
            sink.add(&page, &["GET".to_owned()]);
            for name in ["username", "password"] {
                add_field(&mut sent.request, FORM, name, text());
            }
            sent.replies = vec![empty(302), empty(400)];
            sink.add(&sent, &["POST".to_owned()]);
        }
    }

    /// The library's controller that gives tokens.
    fn tokens(&self, sink: &mut Sink<'_>) {
        for path in &self.paths {
            let mut op = self.op(sink, path);
            op.handler = "AuthController".to_owned();
            for name in [
                "username",
                "password",
                "refresh_token",
                "code",
                "grant_type",
                "scope",
            ] {
                add_field(&mut op.request, FORM, name, text());
            }
            let number = serde_json::json!({"type": "integer"});
            let token = model::object_schema(
                vec![
                    ("access_token".to_owned(), text()),
                    ("token_type".to_owned(), text()),
                    ("expires_in".to_owned(), number),
                    ("refresh_token".to_owned(), text()),
                    ("scope".to_owned(), text()),
                ],
                vec!["access_token".to_owned(), "token_type".to_owned()],
            );
            op.replies = vec![reply(200, JSON, token), empty(400)];
            op.auth = combine(vec![Login::Needs(vec![Scheme::Basic])]);
            sink.add(&op, &["POST".to_owned()]);
        }
    }
}

/// The media types a controller says it takes.
fn accepted(toks: &[Tok], out: &mut String) {
    let Some(at) = toks.iter().position(|t| t.is("acceptedContentTypes")) else {
        return;
    };
    out.push_str(&show(&toks[at..(at + 6).min(toks.len())]));
}

/// The variables of a path.
fn variables(path: &str) -> Vec<String> {
    let style = Style {
        colon: true,
        types: false,
    };
    placeholders(&template(path, style).0)
}

/// `@Bind.query('page') int page` and its other forms.
fn binding(sink: &mut Sink<'_>, op: &mut Op, prm: &Prm, form: bool, file: u32) {
    let Some(a) = prm.attrs.iter().find(|a| a.name.starts_with("Bind.")) else {
        return;
    };
    let name = a
        .args
        .iter()
        .find_map(Tok::text)
        .unwrap_or_else(|| prm.name());
    let required = prm.required || (!prm.named && prm.default.is_none() && !prm.ty.is(&["?"]));
    let schema = sink.schema(&prm.ty, file);
    let place = match a.last() {
        "path" => Place::Path,
        "header" => Place::Header,
        "query" if form => {
            add_field(&mut op.request, FORM, name, schema);
            return;
        }
        "query" => Place::Query,
        "body" => {
            let schema = bound(sink, &prm.ty, file, 0);
            add_body(&mut op.request, JSON, schema);
            if let Request::Bodies { required: must, .. } = &mut op.request {
                *must = required;
            }
            return;
        }
        _ => return,
    };
    add_param(&mut op.params, param(place, name, schema, required));
}

/// What a `Serializable` is read from: its fields, of which none has to be
/// there unless the binding asks for it.
fn bound(sink: &mut Sink<'_>, ty: &Ty, file: u32, depth: u8) -> Value {
    let p = sink.p;
    let plain = ty.inside(&["?"]);
    if let (true, Some(of)) = (plain.is(&["List"]), plain.args.first()) {
        return json!({"type": "array", "items": bound(sink, of, file, depth)});
    }
    let own = p
        .decl(&plain.name, file)
        .filter(|d| p.is_a(&d.name, &["Serializable"]));
    match own {
        Some(d) if depth < 8 && !d.fields.is_empty() => {
            let public = d.fields.iter().filter(|f| !f.name.starts_with('_'));
            let props = public.map(|f| (f.name.to_string(), bound(sink, &f.ty, d.file, depth + 1)));
            model::object_schema(props.collect(), Vec::new())
        }
        _ => sink.schema(ty, file),
    }
}

#[cfg(test)]
mod tests {
    use super::expand;

    #[test]
    fn optional_parts() {
        for (path, want) in [
            ("/users/[:id]", vec!["/users", "/users/:id"]),
            ("/users[/:id]", vec!["/users", "/users/:id"]),
            ("/a/[b/[c]]", vec!["/a", "/a/b", "/a/b/c"]),
            ("/x/:id([0-9]+)", vec!["/x/:id([0-9]+)"]),
            ("/", vec!["/"]),
        ] {
            assert_eq!(expand(path), want);
        }
    }
}
