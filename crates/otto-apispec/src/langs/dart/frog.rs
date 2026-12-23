//! Dart Frog: the files below `routes` are the routes.

use std::rc::Rc;

use crate::langs::tokens::generic::method_name;
use crate::langs::tokens::lex::{Tok, K};
use crate::langs::tokens::out::{Login, Sink};
use crate::langs::tokens::syn::{walk_all, Func, Program, E, X};
use crate::langs::tokens::value::callee;
use crate::model::Scheme;

pub(super) struct Page {
    pub path: String,
    pub f: Rc<Func>,
    pub methods: Vec<String>,
    /// Logins of the middleware around it, outermost first.
    pub logins: Vec<Login>,
}

/// A file of routes as the folder of the project and the parts below `routes`.
fn below(rel: &str) -> Option<(&str, Vec<&str>)> {
    let stem = rel.strip_suffix(".dart")?;
    if let Some(rest) = stem.strip_prefix("routes/") {
        return Some(("", rest.split('/').collect()));
    }
    let at = stem.find("/routes/")?;
    Some((&stem[..at], stem[at + 8..].split('/').collect()))
}

pub(super) fn pages(sink: &Sink<'_>) -> Vec<Page> {
    let p = sink.p;
    let mut out = Vec::new();
    for f in p.named("onRequest").filter(|f| f.owner.is_none()) {
        let rel = p.rel(f.file);
        let Some((root, parts)) = below(rel) else {
            continue;
        };
        let mut path = String::new();
        for (i, part) in parts.iter().enumerate() {
            if i + 1 == parts.len() && *part == "index" {
                break;
            }
            path.push('/');
            match part.strip_prefix('[').and_then(|x| x.strip_suffix(']')) {
                Some(name) => {
                    path.push('{');
                    path.push_str(name.trim_start_matches("..."));
                    path.push('}');
                }
                None => path.push_str(part),
            }
        }
        if path.is_empty() {
            path.push('/');
        }
        out.push(Page {
            path,
            f: Rc::clone(f),
            methods: methods_of(p, f),
            logins: around(sink, root, &parts),
        });
    }
    out
}

/// The request methods a handler tells apart; empty when it takes any.
fn methods_of(p: &Program, f: &Rc<Func>) -> Vec<String> {
    let mut found = Vec::new();
    collect(p, f, &mut found, 0);
    found
}

fn collect(p: &Program, f: &Rc<Func>, out: &mut Vec<String>, depth: u8) {
    let mut add = |m: String| {
        if !out.contains(&m) {
            out.push(m);
        }
    };
    let mut calls: Vec<Rc<Func>> = Vec::new();
    walk_all(&f.body(), &mut |x| match &x.e {
        E::Branch(head, arms) => {
            let switched = head.as_ref().is_some_and(on_method);
            // A case without code shares that of the next one.
            let mut refuses = false;
            for arm in arms.iter().rev() {
                if !arm.body.is_empty() || arm.pat.is_empty() {
                    refuses = arm.body.len() == 1
                        && arm.body.iter().all(|x| not_allowed(p, f.file, x, 0));
                }
                let about = switched || arm.pat.iter().any(|t| t.is("method"));
                if !about {
                    continue;
                }
                // `if (method != HttpMethod.post) return 405;`
                let turned = arm.pat.iter().any(|t| t.is("!="));
                if refuses != turned {
                    continue;
                }
                words(&arm.pat, &mut add);
            }
        }
        E::Call(g, _) if depth < 2 => {
            if let E::Name(parts, _) = &g.e {
                if let Some(g) = p.find(parts, f.file) {
                    calls.push(Rc::clone(g));
                }
            }
        }
        _ => {}
    });
    if !out.is_empty() {
        return;
    }
    // The choice may be made in a function that is handed the request.
    for g in calls {
        let given = g
            .params
            .iter()
            .any(|p| p.ty.is(&["RequestContext", "Request"]));
        if given && !Rc::ptr_eq(&g, f) {
            collect(p, &g, out, depth + 1);
        }
    }
}

pub(super) fn on_method(x: &X) -> bool {
    match &x.e {
        E::Dot(_, name, _) => &**name == "method",
        E::Name(parts, _) => parts.last().is_some_and(|n| &**n == "method"),
        _ => false,
    }
}

/// Whether this only answers that the method is not allowed, itself or through a
/// variable or function of the program.
fn not_allowed(p: &Program, file: u32, x: &X, depth: u8) -> bool {
    let mut found = false;
    walk_all(std::slice::from_ref(x), &mut |x| match &x.e {
        E::Num(405) => found = true,
        E::Dot(_, name, _) if &**name == "methodNotAllowed" => found = true,
        E::Name(parts, _) if !found && depth < 4 => {
            let Some(name) = parts.last() else { return };
            let owner = parts.len().checked_sub(2).map(|i| &*parts[i]);
            let kept = p.global(owner, name, file).and_then(|g| g.value.as_ref());
            let made = p.find(parts, file).map(|f| (f.file, f.body()));
            found = kept.is_some_and(|x| not_allowed(p, file, x, depth + 1))
                || made.is_some_and(|(file, body)| match &body[..] {
                    [one] => match &one.e {
                        E::Return(Some(v)) => not_allowed(p, file, v, depth + 1),
                        _ => false,
                    },
                    _ => false,
                });
        }
        _ => {}
    });
    found
}

fn words(toks: &[Tok], add: &mut dyn FnMut(String)) {
    for t in toks {
        if matches!(t.k, K::Id | K::Str) {
            if let Some(m) = method_name(&t.s) {
                add(m);
            }
        }
        words(t.kids(), add);
    }
}

/// What the `_middleware.dart` files above a route ask for.
fn around(sink: &Sink<'_>, root: &str, parts: &[&str]) -> Vec<Login> {
    let p = sink.p;
    let mut out = Vec::new();
    for depth in 0..parts.len() {
        let mut rel = if root.is_empty() {
            "routes/".to_owned()
        } else {
            format!("{root}/routes/")
        };
        for part in &parts[..depth] {
            rel.push_str(part);
            rel.push('/');
        }
        rel.push_str("_middleware.dart");
        let made = p.named("middleware").find(|f| p.rel(f.file) == rel);
        if let Some(f) = made {
            logins(sink, f, &mut out);
        }
    }
    out
}

/// The logins among the `handler.use(..)` of a middleware file.
fn logins(sink: &Sink<'_>, f: &Rc<Func>, out: &mut Vec<Login>) {
    let p = sink.p;
    walk_all(&f.body(), &mut |x| {
        let E::Call(g, args) = &x.e else { return };
        let E::Dot(Some(_), name, _) = &g.e else {
            return;
        };
        if &**name != "use" {
            return;
        }
        let Some(arg) = args.first() else { return };
        let name = callee(&arg.v);
        let last = name.rsplit('.').next().unwrap_or(&name);
        let known = match last {
            "basicAuthentication" => Some(Scheme::Basic),
            "bearerAuthentication" => Some(Scheme::Bearer),
            "cookieAuthentication" => {
                out.push(Login::Unclear);
                return;
            }
            _ => None,
        };
        out.push(match known {
            Some(scheme) => Login::Needs(vec![scheme]),
            None if last == "provider" => Login::No,
            None => {
                let own = p.func(None, last, f.file);
                let src: Vec<&[Tok]> = own.iter().map(|f| &*f.src).collect();
                sink.login_in(last, &src)
            }
        });
    });
}
