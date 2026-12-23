//! Angel3's controllers and services, whose routes follow from their classes.

use std::rc::Rc;

use super::host::{shown, torn, DartHost, New};
use crate::langs::tokens::eval::{Guard, Interp};
use crate::langs::tokens::lex::Dialect;
use crate::langs::tokens::parse;
use crate::langs::tokens::syn::{Attr, Func, E};
use crate::langs::tokens::value::{callee, Call, V};

/// `configure(X().configureServer)`, `configure(routes)` and
/// `mountController<X>()`.
pub(super) fn configure(
    host: &DartHost,
    it: &mut Interp<'_>,
    node: usize,
    name: &str,
    c: &Call<'_>,
) {
    if name == "mountController" {
        let Some(ty) = c.gens.first() else { return };
        let v = it.instance(&Rc::from(ty.name.as_str()), c.file());
        controller(host, it, node, &v, c);
        return;
    }
    let behind = c.xs.first().and_then(|a| torn(&a.v, "configureServer"));
    if let Some(x) = behind {
        let v = it.eval(x, &c.env);
        let own = matches!(&v, V::Obj(o) if it.p.method(&o.ty, "configureServer").is_some());
        if !own {
            controller(host, it, node, &v, c);
            return;
        }
    }
    match c.arg(0) {
        f @ V::Fun(..) => {
            it.apply(&f, vec![V::Node(node)]);
        }
        v => {
            // `configure(X())` where the object can be called
            it.send(&v, "call", vec![V::Node(node)]);
        }
    }
}

/// The parts of `@Expose('/x', method: 'POST', middleware: [..])`.
struct Exposed {
    path: Option<String>,
    method: Option<String>,
    guards: Vec<Guard>,
}

fn exposed(it: &mut Interp<'_>, a: &Attr, c: &Call<'_>) -> Exposed {
    let args = parse::args(Dialect::Dart, c.file(), &a.args);
    let mut out = Exposed {
        path: None,
        method: None,
        guards: Vec::new(),
    };
    for arg in &args {
        let v = it.eval(&arg.v, &c.env);
        match arg.label.as_deref() {
            None => out.path = v.text(),
            Some("method") => out.method = v.text(),
            Some("middleware") => {
                let list = Call {
                    args: vec![(None, v)],
                    xs: std::slice::from_ref(arg),
                    gens: &[],
                    env: Rc::clone(&c.env),
                    line: a.line,
                };
                out.guards = it.guards(&list, 0);
            }
            _ => {}
        }
    }
    out
}

/// `UserProfileController` as `user_profile`.
fn snake(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_uppercase() && !out.is_empty() && !out.ends_with('_') {
            out.push('_');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

/// The method and path a controller method without `@Expose` gets.
fn by_name(f: &Func) -> (String, String) {
    let words = snake(&f.name);
    let verb = ["get", "post", "put", "patch", "delete", "head"]
        .iter()
        .find(|v| words == **v || words.starts_with(&format!("{v}_")));
    let (method, rest) = match verb {
        Some(v) => (
            v.to_uppercase(),
            words[v.len()..].trim_matches('_').to_owned(),
        ),
        None => ("GET".to_owned(), words),
    };
    let mut parts = Vec::new();
    if !matches!(rest.as_str(), "" | "index" | "by_id") {
        parts.push(rest);
    }
    for p in f.params.iter().filter(|p| !p.named) {
        let name = p.name();
        match p.ty.name.as_str() {
            "String" => parts.push(format!(":{name}")),
            "int" | "double" => parts.push(format!("{}:{name}", p.ty.name)),
            _ => {}
        }
    }
    (method, format!("/{}", parts.join("/")))
}

fn controller(host: &DartHost, it: &mut Interp<'_>, node: usize, v: &V, c: &Call<'_>) {
    let V::Obj(o) = v else { return };
    let p = it.p;
    let Some(d) = p.decl(&o.ty, o.file) else {
        it.look(
            c.file(),
            c.line,
            format!("configure({})", shown(c, 0)),
            "The routes of this controller were not found.",
        );
        return;
    };
    let class = match d.attr(&["Expose"]) {
        Some(a) => exposed(it, a, c),
        None => {
            let name = snake(&d.name)
                .replace("_controller", "")
                .replace("_ctrl", "");
            Exposed {
                path: Some(name),
                method: None,
                guards: Vec::new(),
            }
        }
    };
    let mut around = class.guards;
    // `List<RequestHandler> middleware = [..]`
    let own = d.fields.iter().find(|f| &*f.name == "middleware");
    if let Some(x) = own.and_then(|f| f.default.as_ref()) {
        let v = it.eval(x, &c.env);
        around.extend(v.items().into_iter().map(|v| Guard {
            name: v.fun().map_or_else(|| Rc::from(""), |f| Rc::clone(&f.name)),
            v,
        }));
    }
    let V::Node(child) = it.child(node, Ok(class.path.unwrap_or_default()), around, c) else {
        return;
    };
    if p.method(&o.ty, "configureRoutes").is_some() {
        it.send(v, "configureRoutes", vec![V::Node(child)]);
    }
    let owner = Rc::clone(&d.name);
    for f in p.methods(&owner) {
        let skipped = f.name.starts_with('_')
            || !f.has("self")
            || f.has("get")
            || f.has("ctor")
            || matches!(
                &*f.name,
                "configureRoutes" | "configureServer" | "toString" | "call"
            )
            || f.attrs
                .iter()
                .any(|a| a.last().eq_ignore_ascii_case("noExpose"));
        if skipped {
            continue;
        }
        let mut guards = Vec::new();
        let (method, path) = match f.attr(&["Expose"]) {
            Some(a) => {
                let e = exposed(it, a, c);
                guards = e.guards;
                let method = e.method.unwrap_or_else(|| "GET".to_owned());
                (method.to_uppercase(), e.path.unwrap_or_default())
            }
            None => by_name(f),
        };
        let handler = it.fun(f);
        let mut new = New::of(&method, Ok(path), handler);
        new.guards = guards;
        new.at = Some((f.file, f.line));
        host.add(it, child, new, c);
    }
}

/// `use('/api/x', XService())`: the seven routes of a service.
pub(super) fn service(host: &DartHost, it: &mut Interp<'_>, node: usize, c: &Call<'_>) {
    let v = c.arg(1);
    if let V::Node(child) = v {
        it.mount(node, c.path(0), child, Vec::new(), c);
        return;
    }
    // `HookedService(XService())` and services of the library
    let mut name = shown(c, 1);
    let mut kind = v.clone();
    if let Some(E::Call(_, args)) = c.xs.get(1).map(|a| &a.v.e) {
        if name.ends_with("HookedService") {
            if let Some(a) = args.first() {
                kind = it.eval(&a.v, &c.env);
                name = callee(&a.v);
            }
        }
    }
    let V::Node(child) = it.child(node, c.path(0), Vec::new(), c) else {
        return;
    };
    let rows = [
        ("index", "GET", "/"),
        ("create", "POST", "/"),
        ("read", "GET", "/:id"),
        ("modify", "PATCH", "/:id"),
        ("update", "POST", "/:id"),
        ("update", "PUT", "/:id"),
        ("remove", "DELETE", "/"),
        ("remove", "DELETE", "/:id"),
    ];
    for (action, method, path) in rows {
        let own = match &kind {
            V::Obj(o) => it.p.method(&o.ty, action),
            _ => None,
        };
        let handler = own.map(|f| it.fun(f)).unwrap_or_default();
        let fields = vec![("action", V::str(action)), ("name", V::str(&name))];
        let mut new = New::of(method, Ok(path.to_owned()), handler);
        new.extra = it.rec("service", c, fields);
        host.add(it, child, new, c);
    }
}
