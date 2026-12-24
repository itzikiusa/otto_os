//! Warp: a route is what several filters add up to.

use std::rc::Rc;

use super::attrs::verb;
use super::host::{texts, upper};
use crate::langs::tokens::eval::{host_guard, packed, Interp, Route};
use crate::langs::tokens::lex::{split, Dialect, Tok};
use crate::langs::tokens::parse;
use crate::langs::tokens::syn::{walk_all, Func, Ty, E, X};
use crate::langs::tokens::types::ty;
use crate::langs::tokens::value::{callee, Call, Env, V};

// A filter is a record with `alts`, one record per alternative:
//   path     text with `{0}`, `{1}` for the places of parameters, or a name
//            when it is not known
//   methods  the methods it lets through
//   takes    what was extracted so far, each `[kind, type or name]`
//   open     positions in `takes` that the next function gets as arguments
//   handler  the last function it was mapped with
//   guards   logins on the way

fn alt(it: &Interp<'_>, c: &Call<'_>, fields: Vec<(&'static str, V)>) -> V {
    let one = it.rec("alt", c, fields);
    filter(it, c, vec![one])
}

fn filter(it: &Interp<'_>, c: &Call<'_>, alts: Vec<V>) -> V {
    it.rec("filter", c, vec![("alts", V::list(alts))])
}

/// A filter that extracts one value.
fn takes(it: &Interp<'_>, c: &Call<'_>, kind: &str, what: V) -> V {
    let one = V::list(vec![V::str(kind), what]);
    let fields = vec![
        ("takes", V::list(vec![one])),
        ("open", V::list(vec![V::Num(0)])),
    ];
    alt(it, c, fields)
}

fn type_name(t: Option<&Ty>) -> V {
    V::Name(Rc::from(t.map_or(String::new(), Ty::show).as_str()))
}

/// The functions of the crate.
pub(crate) fn call(it: &mut Interp<'_>, name: &str, c: &Call<'_>) -> Option<V> {
    let mut parts = name.rsplit('.');
    let last = parts.next().unwrap_or("");
    let owner = parts.next().unwrap_or("");
    let ty = c.gens.first();
    let nothing = |it: &Interp<'_>| Some(alt(it, c, Vec::new()));
    match (owner, last) {
        (_, "path") if c.args.len() == 1 => {
            let path = match c.path(0) {
                Ok(p) => V::str(&format!("/{}", p.trim_matches('/'))),
                Err(e) => V::Name(Rc::from(e.as_str())),
            };
            Some(alt(it, c, vec![("path", path)]))
        }
        ("path", "param") => {
            let what = V::list(vec![V::str("path"), type_name(ty)]);
            let fields = vec![
                ("path", V::str("/{0}")),
                ("takes", V::list(vec![what])),
                ("open", V::list(vec![V::Num(0)])),
            ];
            Some(alt(it, c, fields))
        }
        ("path", "tail") => {
            let what = V::list(vec![V::str("path"), V::Name(Rc::from("String"))]);
            let fields = vec![
                ("path", V::str("/{*0}")),
                ("takes", V::list(vec![what])),
                ("open", V::list(vec![V::Num(0)])),
            ];
            Some(alt(it, c, fields))
        }
        ("path", "full" | "peek") | ("addr", _) | ("ext", _) => Some(takes(it, c, "other", V::Nil)),
        ("method", "method") | ("warp", "method") => Some(takes(it, c, "method", V::Nil)),
        ("path", "end") | (_, "any" | "log") => nothing(it),
        ("body", kind) => {
            let what = match kind {
                "content_length_limit" => return nothing(it),
                kind => V::str(kind),
            };
            let entry = V::list(vec![V::str("body"), what, type_name(ty)]);
            let fields = vec![
                ("takes", V::list(vec![entry])),
                ("open", V::list(vec![V::Num(0)])),
            ];
            Some(alt(it, c, fields))
        }
        ("multipart", "form") => Some(takes(it, c, "multipart", V::Nil)),
        ("query", "query") | ("warp", "query") => Some(takes(it, c, "query", type_name(ty))),
        ("query", "raw") => Some(takes(it, c, "other", V::Nil)),
        ("header", "headers_cloned") => Some(takes(it, c, "other", V::Nil)),
        ("host", "exact") => {
            let host = host_guard(&c.arg(0)).map(|g| packed(&g));
            Some(alt(
                it,
                c,
                vec![("guards", V::list(host.into_iter().collect()))],
            ))
        }
        ("host", "optional") => Some(takes(it, c, "other", V::Nil)),
        ("header", "exact" | "exact_ignore_case") => {
            let one = V::list(vec![V::str("header"), c.arg(0), type_name(None)]);
            Some(alt(it, c, vec![("takes", V::list(vec![one]))]))
        }
        ("header" | "warp", "header" | "optional" | "value") => {
            let kind = if last == "optional" {
                "header?"
            } else {
                "header"
            };
            let entry = V::list(vec![V::str(kind), c.arg(0), type_name(ty)]);
            let fields = vec![
                ("takes", V::list(vec![entry])),
                ("open", V::list(vec![V::Num(0)])),
            ];
            Some(alt(it, c, fields))
        }
        ("cookie" | "warp", "cookie") => Some(takes(it, c, "cookie", c.arg(0))),
        ("cookie", "optional") | (_, "optional_cookie") => Some(takes(it, c, "cookie?", c.arg(0))),
        ("ws" | "warp", "ws") => {
            let what = V::list(vec![V::str("socket"), V::Nil]);
            let fields = vec![
                ("takes", V::list(vec![what])),
                ("open", V::list(vec![V::Num(0)])),
                ("methods", V::list(vec![V::str("GET")])),
            ];
            Some(alt(it, c, fields))
        }
        ("fs", kind) => {
            let path = if kind == "dir" { "/*" } else { "" };
            let fields = vec![
                ("path", V::str(path)),
                ("methods", V::list(vec![V::str("GET")])),
                ("handler", V::str("Files")),
                ("name", V::str("Files")),
            ];
            Some(alt(it, c, fields))
        }
        ("warp", "serve") => {
            let node = it.node("warp");
            let served = c.arg(0);
            if served.rec("filter").is_none() {
                it.look(
                    c.file(),
                    c.line,
                    c.xs.first().map(|a| callee(&a.v)).unwrap_or_default(),
                    "The filter served here could not be followed.",
                );
            }
            register(it, node.node()?, &served);
            Some(V::Null)
        }
        ("warp" | "method", kind) => {
            let method = verb(kind)?;
            Some(alt(it, c, vec![("methods", V::list(vec![V::str(method)]))]))
        }
        _ => None,
    }
}

/// `path!("users" / u32 / ..)`
pub(crate) fn path_macro(it: &mut Interp<'_>, toks: &[Tok], env: &Env, line: u32) -> Option<V> {
    let mut path = String::new();
    let mut all = Vec::new();
    let mut known = true;
    for part in split(toks, "/") {
        match part {
            [t] if t.text().is_some() => {
                path.push('/');
                path.push_str(t.text().unwrap_or("").trim_matches('/'));
            }
            [t] if t.is("..") => {}
            _ => {
                let x = parse::expr(Dialect::Rust, env.file, part);
                // A constant holds a piece of text; anything else is a type.
                if let V::Str(s) = it.eval(&x, env) {
                    path.push('/');
                    path.push_str(&s);
                    continue;
                }
                let of = ty(Dialect::Rust, part);
                known &= !of.name.is_empty();
                path.push_str(&format!("/{{{}}}", all.len()));
                all.push(V::list(vec![V::str("path"), type_name(Some(&of))]));
            }
        }
    }
    let open = (0..all.len()).map(|i| V::Num(i as i64)).collect();
    let c = Call {
        args: Vec::new(),
        xs: &[],
        gens: &[],
        env: Rc::clone(env),
        line,
    };
    let path = if known {
        V::str(&path)
    } else {
        V::Name(Rc::from(path.as_str()))
    };
    let fields = vec![
        ("path", path),
        ("takes", V::list(all)),
        ("open", V::list(open)),
    ];
    Some(alt(it, &c, fields))
}

/// Shift the places `{0}` in a path by what came before.
fn shifted(path: &str, by: usize) -> String {
    let mut out = String::new();
    let mut rest = path;
    while let Some(at) = rest.find('{') {
        let Some(end) = rest[at..].find('}') else {
            break;
        };
        let inner = &rest[at + 1..at + end];
        let star = if inner.starts_with('*') { "*" } else { "" };
        out.push_str(&rest[..at]);
        match inner.trim_start_matches('*').parse::<usize>() {
            Ok(n) => out.push_str(&format!("{{{star}{}}}", n + by)),
            Err(_) => out.push_str(&rest[at..=at + end]),
        }
        rest = &rest[at + end + 1..];
    }
    out.push_str(rest);
    out
}

/// Both filters, one after the other.
fn and(it: &Interp<'_>, a: &V, b: &V, c: &Call<'_>) -> V {
    let mut out = Vec::new();
    let (V::Rec(a), V::Rec(b)) = (a, b) else {
        return V::Nil;
    };
    for x in a.get("alts").items() {
        for y in b.get("alts").items() {
            let (V::Rec(x), V::Rec(y)) = (&x, &y) else {
                continue;
            };
            let mut taken = x.get("takes").items();
            let before = taken.len();
            taken.extend(y.get("takes").items());
            let mut open = x.get("open").items();
            open.extend(y.get("open").items().into_iter().map(|v| match v {
                V::Num(n) => V::Num(n + before as i64),
                v => v,
            }));
            let text = |v: V| match v {
                V::Nil => V::str(""),
                v => v,
            };
            let path = match (text(x.get("path")), text(y.get("path"))) {
                (V::Str(p), V::Str(q)) => V::str(&format!("{p}{}", shifted(&q, before))),
                (p, q) => {
                    let show = |v: &V| match v {
                        V::Str(s) => s.to_string(),
                        V::Name(n) => format!("/<{n}>"),
                        _ => String::new(),
                    };
                    V::Name(Rc::from(format!("{}{}", show(&p), show(&q)).as_str()))
                }
            };
            let mut methods = x.get("methods").items();
            methods.extend(y.get("methods").items());
            let mut guards = x.get("guards").items();
            guards.extend(y.get("guards").items());
            // What stands in front of a finished route is only added to it.
            let done = if y.get("handler").is_nil() { x } else { y };
            let fields = vec![
                ("path", path),
                ("methods", V::list(methods)),
                ("takes", V::list(taken)),
                ("open", V::list(open)),
                ("guards", V::list(guards)),
                ("handler", done.get("handler")),
                ("name", done.get("name")),
            ];
            out.push(it.rec("alt", c, fields));
        }
    }
    filter(it, c, out)
}

pub(crate) fn method(it: &mut Interp<'_>, on: &V, name: &str, c: &Call<'_>) -> Option<V> {
    let r = on.rec("filter")?;
    match name {
        "and" => {
            let other = c.arg(0);
            let title = c.xs.first().map(|a| callee(&a.v)).unwrap_or_default();
            let mut other = match other.rec("filter") {
                Some(_) => other,
                None => takes(it, c, "other", V::Nil),
            };
            // A login is often a filter of its own.
            let short = title.rsplit('.').next().unwrap_or("").to_owned();
            if crate::langs::tokens::out::authy(&short.to_ascii_lowercase()) {
                let guards = it.guards(c, 0);
                let guard = guards.into_iter().next().map(|mut g| {
                    g.name = Rc::from(short.as_str());
                    g.v = V::Name(Rc::from(short.as_str()));
                    packed(&g)
                });
                if let V::Rec(f) = &other {
                    let alts = f
                        .get("alts")
                        .items()
                        .iter()
                        .map(|a| match a {
                            V::Rec(a) => a.with("guards", V::list(guard.iter().cloned().collect())),
                            a => a.clone(),
                        })
                        .collect();
                    other = filter(it, c, alts);
                }
            }
            Some(and(it, on, &other, c))
        }
        "or" => {
            let mut alts = r.get("alts").items();
            match c.arg(0) {
                V::Rec(o) if o.tag == "filter" => alts.extend(o.get("alts").items()),
                _ => it.look(
                    c.file(),
                    c.line,
                    c.xs.first().map(|a| callee(&a.v)).unwrap_or_default(),
                    "A filter is added here that could not be followed.",
                ),
            }
            Some(filter(it, c, alts))
        }
        "map" | "and_then" | "then" | "untuple_one" => {
            // The function before gave nothing to pass on.
            if name == "untuple_one" {
                let alts = r
                    .get("alts")
                    .items()
                    .iter()
                    .map(|a| match a {
                        V::Rec(a) => {
                            let mut open = a.get("open").items();
                            open.pop();
                            a.with("open", V::list(open))
                        }
                        a => a.clone(),
                    })
                    .collect();
                return Some(filter(it, c, alts));
            }
            let f = c.arg(0);
            let title = c.xs.first().map(|a| callee(&a.v)).unwrap_or_default();
            let alts = r
                .get("alts")
                .items()
                .iter()
                .map(|a| match a {
                    V::Rec(a) => mapped(it, a, &f, &title, c),
                    a => a.clone(),
                })
                .collect();
            Some(filter(it, c, alts))
        }
        _ => Some(on.clone()),
    }
}

/// An alternative after a function got its values: they have names now, and
/// what follows gets the function's result.
fn mapped(
    it: &mut Interp<'_>,
    a: &crate::langs::tokens::value::Rec,
    f: &V,
    title: &str,
    c: &Call<'_>,
) -> V {
    let mut taken = a.get("takes").items();
    let mut methods = a.get("methods").items();
    if let V::Fun(func, env) = f {
        for (slot, prm) in a.get("open").items().iter().zip(&func.params) {
            let V::Num(i) = slot else { continue };
            let Some(V::List(entry)) = usize::try_from(*i).ok().and_then(|i| taken.get(i)) else {
                continue;
            };
            let mut entry = entry.to_vec();
            let kind = entry.first().and_then(V::as_str).unwrap_or("").to_owned();
            if kind == "method" {
                methods.extend(compared(it, func, prm.name(), env));
            }
            // The type is the parameter's when the filter names none.
            let at = usize::from(kind == "body") + 1;
            let untyped = matches!(entry.get(at), Some(V::Name(n)) if n.is_empty());
            if matches!(kind.as_str(), "path" | "body" | "query") && untyped {
                entry[at] = type_name(Some(&prm.ty));
            }
            if kind == "path" && entry.len() == 2 {
                entry.push(V::str(prm.name()));
            }
            if let Some(old) = usize::try_from(*i).ok().and_then(|i| taken.get_mut(i)) {
                *old = V::list(entry);
            }
        }
    }
    let result = taken.len() as i64;
    taken.push(V::list(vec![V::str("other"), V::Nil]));
    let fields = vec![
        ("path", a.get("path")),
        ("methods", V::list(methods)),
        ("takes", V::list(taken)),
        ("open", V::list(vec![V::Num(result)])),
        ("guards", a.get("guards")),
        ("handler", if f.is_nil() { V::Null } else { f.clone() }),
        ("name", V::str(title)),
    ];
    it.rec("alt", c, fields)
}

/// The methods a function lets through: `if method == "REPORT" { .. }`.
fn compared(it: &mut Interp<'_>, f: &Func, name: &str, env: &Env) -> Vec<V> {
    let mut with: Vec<X> = Vec::new();
    walk_all(&f.body(), &mut |x| {
        let E::Bin(op, a, b) = &x.e else { return };
        let is = |x: &X| x.path().is_some_and(|p| p == name);
        if &**op == "==" && (is(a) || is(b)) {
            with.push(Rc::clone(if is(a) { b } else { a }));
        }
    });
    let mut out = Vec::new();
    for x in with {
        let v = it.eval(&x, env);
        out.extend(upper(&v).iter().map(|m| V::str(m)));
    }
    out
}

/// Turn the alternatives of a filter into routes.
fn register(it: &mut Interp<'_>, node: usize, v: &V) {
    let Some(r) = v.rec("filter") else { return };
    if matches!(r.get("served"), V::Bool(true)) {
        return;
    }
    r.set("served", V::Bool(true));
    for a in r.get("alts").items() {
        let V::Rec(a) = a else { continue };
        if a.get("handler").is_nil() {
            continue;
        }
        let mut names: Vec<String> = Vec::new();
        for (i, entry) in a.get("takes").items().iter().enumerate() {
            let given = match entry {
                V::List(e) => e.get(2).and_then(V::text),
                _ => None,
            };
            let name = given
                .map(|n| n.trim_start_matches('_').to_owned())
                .filter(|n| !n.is_empty() && !names.contains(n))
                .unwrap_or_else(|| format!("param{}", i + 1));
            names.push(name);
        }
        let path = match a.get("path") {
            V::Str(p) => {
                let mut p = p.to_string();
                for (i, name) in names.iter().enumerate() {
                    p = p
                        .replace(&format!("{{{i}}}"), &format!("{{{name}}}"))
                        .replace(&format!("{{*{i}}}"), &format!("{{*{name}}}"));
                }
                Ok(if p.is_empty() { "/".to_owned() } else { p })
            }
            V::Nil => Ok("/".to_owned()),
            V::Name(n) => Err(n.to_string()),
            _ => Err(String::new()),
        };
        let mut methods = texts(&a.get("methods"));
        methods.dedup();
        a.set("names", V::list(names.iter().map(|n| V::str(n)).collect()));
        let guards = crate::langs::tokens::eval::kept(&a, "guards");
        it.route(
            node,
            Route {
                methods,
                path,
                file: a.file,
                line: a.line,
                handler: a.get("handler"),
                guards,
                extra: V::Rec(a),
            },
        );
    }
}

/// Filters that a function gives and nobody was seen to serve.
pub(crate) fn result(it: &mut Interp<'_>, f: &Func, v: &V) {
    let whole = f
        .ret
        .as_ref()
        .is_some_and(|t| t.find(&["Filter", "BoxedFilter"]).is_some());
    if whole && v.rec("filter").is_some() {
        if let V::Node(n) = it.node("warp") {
            register(it, n, v);
        }
    }
}
