//! What the names of the Rust web frameworks mean while routers are followed.

use std::collections::HashSet;
use std::rc::Rc;

use super::attrs::{dropshot, oai, stated, utoipa, verb, Stated};
use super::warp;
use crate::langs::tokens::eval::{host_guard, kept, packed, unpacked, Guard, Host, Interp, Route};
use crate::langs::tokens::lex::{split, Dialect, Tok};
use crate::langs::tokens::out::status_code;
use crate::langs::tokens::parse;
use crate::langs::tokens::syn::{Func, Kind, Program, Ty};
use crate::langs::tokens::value::{callee, Call, Env, Path, V};

/// Crates and the framework they mean.
const CRATES: &[(&str, &str)] = &[
    ("loco_rs", "loco"),
    ("axum", "axum"),
    ("axum_extra", "axum"),
    ("aide", "axum"),
    ("utoipa_axum", "axum"),
    ("actix_web", "actix-web"),
    ("actix_files", "actix-web"),
    ("utoipa_actix_web", "actix-web"),
    ("ntex", "ntex"),
    ("ntex_files", "ntex"),
    ("rocket", "rocket"),
    ("rocket_okapi", "rocket"),
    ("warp", "warp"),
    ("poem_openapi", "poem"),
    ("poem", "poem"),
    ("salvo", "salvo"),
    ("salvo_core", "salvo"),
    ("salvo_oapi", "salvo"),
    ("tide", "tide"),
    ("gotham", "gotham"),
    ("dropshot", "dropshot"),
];

/// Names that make code worth following, for the frameworks that have them.
const WORDS: &[(&str, &[&str])] = &[
    ("Router", &["axum", "salvo", "gotham"]),
    ("OpenApiRouter", &["axum"]),
    ("ApiRouter", &["axum"]),
    ("MethodRouter", &["axum"]),
    ("App", &["actix-web", "ntex"]),
    ("Scope", &["actix-web", "ntex"]),
    ("Resource", &["actix-web", "ntex"]),
    ("ServiceConfig", &["actix-web", "ntex"]),
    ("HttpServer", &["actix-web", "ntex", "dropshot"]),
    ("scope", &["actix-web", "ntex", "gotham"]),
    ("Rocket", &["rocket"]),
    ("rocket", &["rocket"]),
    ("routes", &["rocket", "loco", "salvo", "axum"]),
    ("RouteMethod", &["poem"]),
    ("OpenApiService", &["poem"]),
    ("Route", &["poem"]),
    ("tide", &["tide"]),
    ("Server", &["tide"]),
    ("build_simple_router", &["gotham"]),
    ("build_router", &["gotham"]),
    ("RouterBuilder", &["gotham"]),
    ("ScopeBuilder", &["gotham"]),
    ("DrawRoutes", &["gotham"]),
    ("AppRoutes", &["loco"]),
    ("Routes", &["loco"]),
    ("ApiDescription", &["dropshot"]),
    ("warp", &["warp"]),
    ("Filter", &["warp"]),
];

/// Services that hand out files.
const FILES: &[&str] = &[
    "ServeDir",
    "ServeFile",
    "StaticDir",
    "StaticFile",
    "FileServer",
    "Files",
    "StaticFilesEndpoint",
    "StaticFileEndpoint",
    "EmbeddedFilesEndpoint",
    "EmbeddedFileEndpoint",
    "static_embed",
];

pub(crate) struct RustHost {
    /// Frameworks named anywhere in the program.
    known: HashSet<&'static str>,
    words: Vec<&'static str>,
}

impl RustHost {
    pub fn new(p: &Program) -> Self {
        let mut known = HashSet::new();
        for f in &p.files {
            for (name, fw) in CRATES {
                if f.words.contains(*name) {
                    known.insert(*fw);
                }
            }
        }
        let words = WORDS
            .iter()
            .filter(|(_, of)| known.is_empty() || of.iter().any(|fw| known.contains(fw)))
            .map(|(word, _)| *word)
            .collect();
        Self { known, words }
    }

    /// Which of these frameworks a name in a file belongs to.
    pub fn fw(
        &self,
        p: &Program,
        file: u32,
        name: &str,
        of: &[&'static str],
    ) -> Option<&'static str> {
        let first = name.split('.').next().unwrap_or("");
        if let Some((_, fw)) = CRATES.iter().find(|(c, _)| *c == first) {
            return Some(*fw).filter(|fw| of.contains(fw));
        }
        CRATES
            .iter()
            .find(|(c, fw)| of.contains(fw) && p.uses(file, &[c]))
            .or_else(|| {
                CRATES
                    .iter()
                    .find(|(_, fw)| of.contains(fw) && self.known.contains(fw))
            })
            .map(|(_, fw)| *fw)
    }
}

/// Stands among the methods of a route for one that is not known.
pub(crate) const NO_METHOD: &str = "?";

/// The methods a value names. A name in small letters is a variable, unless it
/// is a method's own name.
pub(crate) fn upper(v: &V) -> Vec<String> {
    let all = v.items();
    if all.is_empty() {
        return vec![NO_METHOD.to_owned()];
    }
    all.iter()
        .map(|one| {
            let name = one.last().unwrap_or("").trim_start_matches('_');
            let told = match one {
                V::Str(_) => !name.is_empty(),
                V::Name(whole) => {
                    let constant = !name.contains(|c: char| c.is_ascii_lowercase());
                    let of_type = whole.contains("Method") && name.starts_with(char::is_uppercase);
                    verb(name).is_some() || name.len() > 1 && (constant || of_type)
                }
                _ => false,
            };
            if told {
                name.to_uppercase()
            } else {
                NO_METHOD.to_owned()
            }
        })
        .collect()
}

fn strs(all: &[String]) -> V {
    V::list(all.iter().map(|m| V::str(m)).collect())
}

pub(crate) fn texts(v: &V) -> Vec<String> {
    v.items().iter().filter_map(V::text).collect()
}

/// Add a route whose handler is one of the arguments.
pub(crate) fn add(
    it: &mut Interp<'_>,
    node: usize,
    methods: Vec<String>,
    path: Path,
    c: &Call<'_>,
    handler: (V, String),
    guards: Vec<Guard>,
) {
    let (handler, name) = handler;
    it.route(
        node,
        Route {
            methods,
            path,
            file: c.file(),
            line: c.line,
            handler,
            guards,
            extra: V::str(&name),
        },
    );
}

/// A handler argument with the name to show for it.
fn handler(c: &Call<'_>, i: usize) -> (V, String) {
    let name = c.xs.get(i).map(|a| callee(&a.v)).unwrap_or_default();
    (c.arg(i), name)
}

/// A record for what hands out files: one of a known name, or a folder.
fn files(it: &Interp<'_>, c: &Call<'_>, kind: &str) -> V {
    let mut fields = vec![("path", c.arg(0))];
    let single =
        kind.contains("File") && !matches!(kind, "Files" | "FileServer") && !kind.contains("Files");
    if let (true, V::Str(_)) = (single, c.arg(0)) {
        fields.push(("file", c.arg(0)));
    }
    it.rec("files", c, fields)
}

fn is_static(name: &str) -> bool {
    name.split('.').any(|p| FILES.contains(&p))
}

fn below(path: Path) -> Path {
    path.map(|p| format!("{}/*", p.trim_end_matches('/')))
}

/// Add the routes that a function's attributes state.
fn add_stated(it: &mut Interp<'_>, node: usize, f: &V, all: Vec<Stated>, more: &[Guard]) -> bool {
    let V::Fun(func, _) = f else { return false };
    let some = !all.is_empty();
    for s in all {
        let mut guards = more.to_vec();
        guards.extend(s.guards);
        it.route(
            node,
            Route {
                methods: s.methods,
                path: Ok(s.path),
                file: func.file,
                line: s.line,
                handler: f.clone(),
                guards,
                extra: V::str(&func.title()),
            },
        );
    }
    some
}

impl Host for RustHost {
    fn words(&self) -> &[&'static str] {
        &self.words
    }

    fn near(&self, p: &Program, file: u32) -> bool {
        CRATES.iter().any(|(name, _)| p.uses(file, &[name]))
    }

    fn join(&self, fw: &str, prefix: &str, path: &str) -> String {
        join(fw, prefix, path)
    }

    fn of_type(&self, it: &mut Interp<'_>, ty: &Ty, file: u32) -> Option<V> {
        let of: &[&'static str] = match ty.name.as_str() {
            "Router" | "OpenApiRouter" | "ApiRouter" => &["axum", "salvo", "gotham"],
            "ServiceConfig" | "App" | "Scope" | "Resource" => &["actix-web", "ntex"],
            "Rocket" => &["rocket"],
            "Route" => &["poem"],
            "Server" => &["tide"],
            "RouterBuilder" | "ScopeBuilder" | "DrawRoutes" => &["gotham"],
            "Routes" | "AppRoutes" => &["loco"],
            "ApiDescription" => &["dropshot"],
            _ => return None,
        };
        if it
            .p
            .decl(&ty.name, file)
            .is_some_and(|d| d.kind != Kind::Open)
        {
            return None;
        }
        let fw = self.fw(it.p, file, &ty.path, of)?;
        // A bare word such as `Route` needs its framework in the same file.
        let sure = ty.path.contains('.')
            || CRATES
                .iter()
                .any(|(c, f)| *f == fw && it.p.uses(file, &[c]));
        if !sure {
            return None;
        }
        let v = it.node(fw);
        it.nodes[v.node()?].app = ty.is(&["AppRoutes"]);
        Some(v)
    }

    fn call(&self, it: &mut Interp<'_>, name: &str, c: &Call<'_>) -> Option<V> {
        let mut parts = name.rsplit('.');
        let last = parts.next().unwrap_or("");
        let owner = parts.next().unwrap_or("");
        let file = c.file();
        // A type of the program with a familiar name is not the framework's.
        let first = name.split('.').next().unwrap_or("");
        let outside = CRATES.iter().any(|(n, _)| *n == first);
        if !outside && it.p.decl(owner, file).is_some_and(|d| d.kind != Kind::Open) {
            return None;
        }
        if let Some(v) = self.middleware_call(it, owner, last, c) {
            return Some(v);
        }
        if first == "warp" || (self.known.contains("warp") && owner == "warp") {
            return warp::call(it, name, c);
        }
        if let Some(v) = self.actix_call(it, name, owner, last, c) {
            return Some(v);
        }
        match (owner, last) {
            ("Router", "new" | "default") => {
                let fw = self.fw(it.p, file, name, &["axum", "salvo"])?;
                Some(it.node(fw))
            }
            ("OpenApiRouter" | "ApiRouter", "new" | "default" | "with_openapi") => {
                Some(it.node("axum"))
            }
            ("Router", with) if with.starts_with("with_") => {
                self.fw(it.p, file, name, &["salvo"])?;
                let node = it.node("salvo");
                let on = with.trim_start_matches("with_");
                salvo(it, &node, node.node()?, on, c)
            }
            ("filters", kind) => salvo_filter(it, kind, c),
            ("RouteMethod" | "MethodRouter", "new" | "default") => {
                Some(it.rec("mr", c, Vec::new()))
            }
            ("Route", "new" | "ranked") => {
                let fw = self.fw(it.p, file, name, &["poem", "rocket"])?;
                if fw == "poem" {
                    return Some(it.node(fw));
                }
                let from = usize::from(last == "ranked");
                let (h, title) = handler(c, from + 2);
                let path = c.path(from + 1);
                let node = it.node(fw);
                add(
                    it,
                    node.node()?,
                    upper(&c.arg(from)),
                    path,
                    c,
                    (h, title),
                    Vec::new(),
                );
                Some(node)
            }
            ("RouteScheme" | "RouteDomain", "new") => {
                let node = it.node("poem");
                it.nodes[node.node()?].hosts = owner == "RouteDomain";
                Some(node)
            }
            ("OpenApiService", "new") => {
                let node = it.node("poem");
                if let V::Node(n) = node {
                    for api in c.arg(0).items() {
                        openapi(it, n, &api, c);
                    }
                }
                Some(node)
            }
            ("tide", "new" | "with_state") => Some(it.node("tide")),
            ("Server", "new" | "with_state") => {
                let fw = self.fw(it.p, file, name, &["tide"])?;
                Some(it.node(fw))
            }
            (_, "build_simple_router") => {
                let node = it.node("gotham");
                it.apply(&c.arg(0), vec![node.clone()]);
                Some(node)
            }
            (_, "build_router") if self.known.contains("gotham") => {
                let node = it.node("gotham");
                let guards = it.guards(c, 0);
                if let V::Node(n) = node {
                    it.nodes[n].guards.extend(guards);
                }
                it.apply(&c.last(), vec![node.clone()]);
                Some(node)
            }
            ("Routes", "new" | "at" | "default") => {
                self.fw(it.p, file, name, &["loco"])?;
                let node = it.node("loco");
                if let (V::Node(n), "at") = (&node, last) {
                    it.nodes[*n].at = c.path(0);
                }
                Some(node)
            }
            ("AppRoutes", "with_default_routes" | "empty") => {
                let node = it.node("loco");
                it.nodes[node.node()?].app = true;
                if last == "with_default_routes" {
                    for path in ["/_ping", "/_health", "/_readiness"] {
                        let get = vec!["GET".to_owned()];
                        let of = (V::Nil, "monitoring".to_owned());
                        add(
                            it,
                            node.node()?,
                            get,
                            Ok(path.to_owned()),
                            c,
                            of,
                            Vec::new(),
                        );
                    }
                }
                Some(node)
            }
            ("rocket" | "Rocket", "build" | "custom" | "ignite" | "default") => {
                self.fw(it.p, file, name, &["rocket"])?;
                Some(it.node("rocket"))
            }
            ("AdHoc", _) => Some(it.rec("stage", c, vec![("f", c.last())])),
            ("ApiDescription", "new") => Some(it.node("dropshot")),
            // Made out of a trait, whose endpoints are read where it stands.
            (module, "api_description" | "stub_api_description") if module.ends_with("_mod") => {
                Some(it.node("dropshot"))
            }
            ("ApiEndpoint", "new" | "new_for_types") => {
                let from = usize::from(last == "new");
                let (h, title) = handler(c, 1);
                let fields = vec![
                    ("handler", if from == 1 { h } else { V::Nil }),
                    ("name", V::str(&title)),
                    ("methods", strs(&upper(&c.arg(1 + from)))),
                    ("path", path_value(&c.path(3 + from))),
                ];
                Some(it.rec("endpoint", c, fields))
            }
            ("Redirect", "new" | "permanent" | "temporary" | "see_other") if c.args.len() == 1 => {
                self.fw(it.p, file, name, &["tide"])?;
                let status = match last {
                    "permanent" => 308,
                    "temporary" => 307,
                    "see_other" => 303,
                    _ => 302,
                };
                Some(it.rec("redirect", c, vec![("status", V::Num(status))]))
            }
            // A method that is not among the usual ones: `Method::from_bytes(b"LOCK")`.
            ("Method" | "MethodFilter", "from_bytes" | "from_str" | "try_from" | "from") => {
                Some(c.arg(0))
            }
            _ if is_static(owner) => Some(files(it, c, owner)),
            _ => method_router(it, name, owner, last, c),
        }
    }

    fn method(&self, it: &mut Interp<'_>, on: &V, name: &str, c: &Call<'_>) -> Option<V> {
        match on {
            V::Node(n) => {
                let n = *n;
                match it.fw(n) {
                    "axum" => axum(it, on, n, name, c),
                    "actix-web" | "ntex" => actix(it, on, n, name, c),
                    "poem" => poem(it, on, n, name, c),
                    "salvo" => salvo(it, on, n, name, c),
                    "tide" => tide(it, on, n, name, c),
                    "gotham" => gotham(it, on, n, name, c),
                    "loco" => loco(it, on, n, name, c),
                    "rocket" => rocket(it, on, n, name, c),
                    "dropshot" => {
                        if name == "register" {
                            let f = c.arg(0);
                            if let Some(r) = f.rec("endpoint") {
                                let methods = texts(&r.get("methods"));
                                let path = path_from(&r.get("path"));
                                let title = r.get("name").text().unwrap_or_default();
                                let of = (r.get("handler"), title);
                                add(it, n, methods, path, c, of, Vec::new());
                                return Some(on.clone());
                            }
                            let all = f.fun().and_then(|f| dropshot(f)).into_iter().collect();
                            if !add_stated(it, n, &f, all, &[]) {
                                it.look(
                                    c.file(),
                                    c.line,
                                    callee(&c.xs.first()?.v),
                                    "An endpoint is registered here that could not be found.",
                                );
                            }
                        }
                        Some(on.clone())
                    }
                    _ => None,
                }
            }
            V::Rec(r) => match r.tag {
                "mr" => method_router_call(it, on, name, c),
                "actix-route" => actix_route(it, on, name, c),
                "tide-at" => tide_at(it, on, name, c),
                "gotham-at" => gotham_at(it, on, name, c),
                "salvo-filter" => {
                    let other = c.arg(0);
                    let other = other.rec("salvo-filter")?;
                    let path = match (r.get("path"), other.get("path")) {
                        (V::Str(a), V::Str(b)) => V::str(&join("salvo", &a, &b)),
                        (V::Nil, b) => b,
                        (a, _) => a,
                    };
                    let mut methods = r.get("methods").items();
                    methods.extend(other.get("methods").items());
                    let mut hosts = r.get("hosts").items();
                    hosts.extend(other.get("hosts").items());
                    let fields = vec![
                        ("path", path),
                        ("methods", V::list(methods)),
                        ("hosts", V::list(hosts)),
                    ];
                    Some(it.rec("salvo-filter", c, fields))
                }
                "many" => {
                    if matches!(name, "layer" | "add" | "option_layer" | "with") {
                        for g in it.guards(c, 0) {
                            r.push("all", packed(&g));
                        }
                    }
                    Some(on.clone())
                }
                "filter" => warp::method(it, on, name, c),
                "redirect" => {
                    let status = match name {
                        "permanent" => V::Num(308),
                        "see_other" => V::Num(303),
                        "temporary" => V::Num(307),
                        "using_status_code" => {
                            let known = c.arg(0).last().and_then(status_code);
                            known.map_or(V::Nil, V::Num)
                        }
                        _ => return Some(on.clone()),
                    };
                    Some(r.with("status", status))
                }
                "guard" if name == "and" => {
                    let mut all = vec![on.clone()];
                    all.extend(c.arg(0).items());
                    Some(V::list(all))
                }
                // One of several hosts is not one host.
                "guard" if name == "or" => Some(V::Null),
                _ => Some(on.clone()),
            },
            // `handler.layer(..)` is still the handler.
            V::Fun(..) if matches!(name, "layer" | "with_state" | "with" | "hoop" | "boxed") => {
                Some(on.clone())
            }
            V::Name(_) if name == "or" => {
                let mut all = on.items();
                all.extend(c.arg(0).items());
                Some(V::list(all))
            }
            V::List(all) if name == "and" => {
                let mut all = all.to_vec();
                all.extend(c.arg(0).items());
                Some(V::list(all))
            }
            V::List(all) if name == "or" => {
                let mut all = all.to_vec();
                all.extend(c.arg(0).items());
                Some(V::list(all))
            }
            _ => None,
        }
    }

    fn mac(
        &self,
        it: &mut Interp<'_>,
        name: &str,
        toks: &[Tok],
        env: &Env,
        line: u32,
    ) -> Option<V> {
        let last = name.rsplit('.').next().unwrap_or(name);
        let all = |it: &mut Interp<'_>| {
            let items: Vec<V> = split(toks, ",")
                .into_iter()
                .map(|part| {
                    let x = parse::expr(Dialect::Rust, env.file, part);
                    match it.eval(&x, env) {
                        V::Name(n) => {
                            it.look(
                                env.file,
                                line,
                                n.to_string(),
                                "A route is listed here whose function could not be found.",
                            );
                            V::Nil
                        }
                        v => v,
                    }
                })
                .collect();
            V::list(items)
        };
        match last {
            "routes"
            | "services"
            | "openapi_get_routes"
            | "openapi_get_routes_spec"
            | "routes_with_openapi" => Some(all(it)),
            "vec" | "array" | "smallvec" => {
                let items = split(toks, ",")
                    .into_iter()
                    .map(|part| {
                        let x = parse::expr(Dialect::Rust, env.file, part);
                        it.eval(&x, env)
                    })
                    .collect();
                Some(V::list(items))
            }
            "path" if name.contains("path") => warp::path_macro(it, toks, env, line),
            "format" | "concat" | "concatcp" | "formatcp" | "const_format" => {
                let parts = split(toks, ",");
                let x = parse::expr(Dialect::Rust, env.file, parts.first()?);
                let mut args = Vec::new();
                for part in parts.iter().skip(1) {
                    let part = match *part {
                        [_, eq, rest @ ..] if eq.is("=") => rest,
                        part => part,
                    };
                    let x = parse::expr(Dialect::Rust, env.file, part);
                    args.push(it.eval(&x, env));
                }
                let first = it.eval(&x, env);
                if last.starts_with("concat") {
                    args.insert(0, first);
                    let text: Option<String> = args.iter().map(V::text).collect();
                    return text.map(|t| V::str(&t));
                }
                filled(it, first.as_str()?, args, env)
            }
            _ => None,
        }
    }

    fn make(&self, _: &mut Interp<'_>, _: &Ty, _: &V, _: &Env, _: u32) -> Option<V> {
        None
    }

    fn result(&self, it: &mut Interp<'_>, f: &Func, v: &V) {
        warp::result(it, f, v);
    }
}

/// `format!("{base}/{}", id)`
fn filled(it: &mut Interp<'_>, form: &str, args: Vec<V>, env: &Env) -> Option<V> {
    let mut out = String::new();
    let mut args = args.into_iter();
    let mut rest = form;
    while let Some(at) = rest.find(['{', '}']) {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        if tail.starts_with("{{") || tail.starts_with("}}") {
            out.push_str(&tail[..1]);
            rest = &tail[2..];
            continue;
        }
        let end = tail.find('}')?;
        let name = tail.get(1..end)?.split(':').next()?;
        let v = if name.is_empty() {
            args.next()?
        } else {
            let x = parse::expr(
                Dialect::Rust,
                env.file,
                &crate::langs::tokens::lex::lex_part(Dialect::Rust, name, 1),
            );
            it.eval(&x, env)
        };
        out.push_str(&v.text()?);
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    Some(V::str(&out))
}

pub(crate) fn join(fw: &str, prefix: &str, path: &str) -> String {
    let left = prefix.trim_end_matches('/');
    match fw {
        // The root of a nested router is the prefix itself.
        "axum" => match path {
            "" => prefix.to_owned(),
            "/" if left.is_empty() => "/".to_owned(),
            "/" => left.to_owned(),
            // Marks the root with its slash kept.
            "//" => format!("{left}/"),
            _ => format!("{left}/{}", path.trim_start_matches('/')),
        },
        "actix-web" | "ntex" | "dropshot" => {
            if path.is_empty() {
                return prefix.to_owned();
            }
            format!("{left}/{}", path.strip_prefix('/').unwrap_or(path))
        }
        // The query is written into the path and is not part of it.
        "rocket" if path.contains('?') => {
            let (path, query) = path.split_once('?').unwrap_or((path, ""));
            format!("{}?{query}", join(fw, prefix, path))
        }
        _ => {
            let right = path.trim_start_matches('/');
            if right.is_empty() {
                if left.is_empty() {
                    return "/".to_owned();
                }
                return left.to_owned();
            }
            format!("{left}/{right}")
        }
    }
}

// ----- axum -----

/// `get(h)`, `on(MethodFilter::GET, h)` and the like.
fn method_router(
    it: &mut Interp<'_>,
    name: &str,
    owner: &str,
    last: &str,
    c: &Call<'_>,
) -> Option<V> {
    let framework = matches!(
        owner,
        "routing" | "handler" | "service" | "poem" | "method_routing"
    ) || (owner.is_empty()
        && it.p.uses(c.file(), &["axum", "poem", "loco_rs", "aide"])
        && it
            .p
            .func(None, last, c.file())
            .is_none_or(|f| f.file != c.file()));
    if !framework || c.args.is_empty() || name.starts_with("crate") {
        return None;
    }
    let mr = it.rec("mr", c, Vec::new());
    method_router_call(it, &mr, last, c)
}

fn method_router_call(it: &mut Interp<'_>, on: &V, name: &str, c: &Call<'_>) -> Option<V> {
    let r = on.rec("mr")?;
    let short = name
        .trim_end_matches("_service")
        .trim_end_matches("_with")
        .trim_start_matches("api_");
    let push = |it: &mut Interp<'_>, methods: Vec<String>, h: (V, String)| {
        let one = it.rec(
            "m",
            c,
            vec![
                ("methods", strs(&methods)),
                ("handler", h.0),
                ("name", V::str(&h.1)),
            ],
        );
        r.push("all", one);
    };
    match short {
        "on" | "method" => push(it, upper(&c.arg(0)), handler(c, 1)),
        "any" => push(it, Vec::new(), handler(c, 0)),
        "merge" => {
            if let Some(other) = c.arg(0).rec("mr") {
                for one in other.get("all").items() {
                    r.push("all", one);
                }
            }
        }
        "layer" | "route_layer" | "with" | "around" | "before" => {
            for g in it.guards(c, 0) {
                for one in r.get("all").items() {
                    if let V::Rec(one) = one {
                        one.push("guards", packed(&g));
                    }
                }
            }
        }
        _ => {
            if let Some(method) = verb(short) {
                push(it, vec![method.to_owned()], handler(c, 0));
            } else if !matches!(
                name,
                "with_state"
                    | "fallback"
                    | "fallback_service"
                    | "handle_error"
                    | "data"
                    | "boxed"
                    | "into"
                    | "clone"
                    | "after"
                    | "catch_error"
                    | "inspect_err"
            ) {
                return None;
            }
        }
    }
    Some(on.clone())
}

/// Add what a method router holds under a path.
fn add_methods(it: &mut Interp<'_>, node: usize, path: &Path, v: &V, i: usize, c: &Call<'_>) {
    match v {
        V::Rec(r) if r.tag == "mr" => {
            for one in r.get("all").items() {
                let V::Rec(m) = &one else { continue };
                let name = m.get("name").text().unwrap_or_default();
                it.route(
                    node,
                    Route {
                        methods: texts(&m.get("methods")),
                        path: path.clone(),
                        file: c.file(),
                        line: c.line,
                        handler: m.get("handler"),
                        guards: kept(m, "guards"),
                        extra: V::str(&name),
                    },
                );
            }
        }
        V::Node(n) => {
            let n = *n;
            it.mount(node, path.clone(), n, Vec::new(), c);
        }
        V::Fun(..) => add(
            it,
            node,
            Vec::new(),
            path.clone(),
            c,
            handler(c, i),
            Vec::new(),
        ),
        _ => {
            let shown = path.clone().unwrap_or_else(|e| format!("<{e}>"));
            let name = c.xs.get(i).map(|a| callee(&a.v)).unwrap_or_default();
            if is_static(&name) {
                let get = vec!["GET".to_owned()];
                add(
                    it,
                    node,
                    get,
                    path.clone(),
                    c,
                    (v.clone(), name),
                    Vec::new(),
                );
                return;
            }
            // Pages that show the API are not part of it.
            if v.rec("ui").is_some() {
                return;
            }
            it.look(
                c.file(),
                c.line,
                format!("{shown} {name}"),
                "The methods and handler of this route could not be read.",
            );
        }
    }
}

fn axum(it: &mut Interp<'_>, on: &V, n: usize, name: &str, c: &Call<'_>) -> Option<V> {
    match name {
        "route" | "api_route" | "route_with_tsr" | "api_route_with" => {
            let path = c.path(0);
            add_methods(it, n, &path, &c.arg(1), 1, c);
            // The same route with and without a slash at the end.
            if name == "route_with_tsr" {
                if let Ok(p) = path {
                    let other = match p.strip_suffix('/') {
                        Some(short) => short.to_owned(),
                        None => format!("{p}/"),
                    };
                    add_methods(it, n, &Ok(other), &c.arg(1), 1, c);
                }
            }
        }
        "nest" | "nest_service" | "nest_api_service" | "route_service" => {
            let inner = c.arg(1);
            let title = c.xs.get(1).map(|a| callee(&a.v)).unwrap_or_default();
            match inner {
                V::Node(child) => it.mount(n, c.path(0), child, Vec::new(), c),
                _ => {
                    let get = is_static(&title).then(|| "GET".to_owned());
                    let path = if name == "route_service" {
                        c.path(0)
                    } else {
                        below(c.path(0))
                    };
                    // A router from elsewhere has routes of its own; a service
                    // answers whatever comes.
                    if get.is_none() && matches!(name, "nest" | "nest_api_service") {
                        let shown = path.unwrap_or_else(|e| format!("<{e}>"));
                        it.look(
                            c.file(),
                            c.line,
                            format!("{shown} {title}"),
                            "A router is mounted here that could not be followed.",
                        );
                    } else {
                        add(
                            it,
                            n,
                            get.into_iter().collect(),
                            path,
                            c,
                            (inner, title),
                            Vec::new(),
                        );
                    }
                }
            }
        }
        "merge" | "fallback_service" => match c.arg(0) {
            V::Node(child) => it.mount(n, Ok(String::new()), child, Vec::new(), c),
            _ if name == "merge" => {
                let title = c.xs.first().map(|a| callee(&a.v)).unwrap_or_default();
                // Pages that show the API are not part of it.
                if !["SwaggerUi", "Redoc", "RapiDoc", "Scalar"]
                    .iter()
                    .any(|d| title.contains(d))
                {
                    it.look(
                        c.file(),
                        c.line,
                        title,
                        "A router is merged here that could not be followed.",
                    );
                }
            }
            _ => {}
        },
        "layer" | "route_layer" => {
            for g in it.guards(c, 0) {
                it.guard_added(n, g);
            }
        }
        "routes" => {
            let all: Vec<V> = c.arg(0).items();
            for f in all {
                let one = f.fun().and_then(|f| utoipa(f)).into_iter().collect();
                add_stated(it, n, &f, one, &[]);
            }
        }
        "without_root_route" | "add_slash_handler_to_root_route" | "route_root" => {
            let found: Vec<Rc<Route>> = it.own_routes(n);
            for r in found.into_iter().filter(|r| r.path.as_deref() == Ok("/")) {
                let mut slash = (*r).clone();
                slash.path = Ok("//".to_owned());
                if name == "add_slash_handler_to_root_route" {
                    it.route(n, slash);
                } else {
                    it.replace_route(n, &r, slash);
                }
            }
            if name == "route_root" {
                add_methods(it, n, &Ok("/".to_owned()), &c.arg(0), 0, c);
            }
        }
        "split_for_parts" => return Some(V::list(vec![on.clone(), V::Nil])),
        _ => {
            if let Some(method) = name.strip_prefix("typed_").and_then(verb) {
                let (h, title) = handler(c, 0);
                let path = h.fun().and_then(|f| typed_path(it.p, f));
                let path = path.ok_or_else(|| title.clone());
                add(
                    it,
                    n,
                    vec![method.to_owned()],
                    path,
                    c,
                    (h, title),
                    Vec::new(),
                );
            }
        }
    }
    Some(on.clone())
}

/// The path on the type of a handler's first parameter.
fn typed_path(p: &Program, f: &Func) -> Option<String> {
    f.params.iter().find_map(|prm| {
        let d = p.decl(&prm.ty.name, f.file)?;
        d.attr(&["typed_path"])?
            .args
            .first()?
            .text()
            .map(str::to_owned)
    })
}

// ----- actix and ntex -----

impl RustHost {
    fn middleware_call(
        &self,
        it: &mut Interp<'_>,
        owner: &str,
        last: &str,
        c: &Call<'_>,
    ) -> Option<V> {
        match (owner, last) {
            // The function behind a middleware tells what it asks for.
            (
                _,
                "from_fn"
                | "from_fn_with_state"
                | "from_extractor"
                | "from_extractor_with_state"
                | "map_request"
                | "map_request_with_state"
                | "fn_middleware",
            ) => match c.gens.first() {
                Some(ty) if last.starts_with("from_extractor") => {
                    Some(V::Name(Rc::from(ty.name.as_str())))
                }
                _ => Some(c.last()),
            },
            ("ServiceBuilder", "new") | (_, "new_pipeline") => Some(it.rec("many", c, Vec::new())),
            (_, "single_pipeline" | "single_middleware") => {
                let all: Vec<V> = it.guards(c, 0).iter().map(packed).collect();
                let one = it.rec("many", c, vec![("all", V::list(all))]);
                Some(V::list(vec![one, V::Nil]))
            }
            _ => None,
        }
    }

    fn actix_call(
        &self,
        it: &mut Interp<'_>,
        name: &str,
        owner: &str,
        last: &str,
        c: &Call<'_>,
    ) -> Option<V> {
        const FW: &[&str] = &["actix-web", "ntex"];
        let file = c.file();
        match (owner, last) {
            ("App", "new" | "with_state" | "with_config" | "default") => {
                let fw = self.fw(it.p, file, name, FW)?;
                Some(it.node(fw))
            }
            ("HttpServer" | "server" | "web", "new" | "server" | "build" | "test_server") => {
                self.fw(it.p, file, name, FW)?;
                it.apply(&c.arg(0), Vec::new());
                Some(V::Null)
            }
            ("guard", kind) => {
                self.fw(it.p, file, name, FW)?;
                let all = match kind {
                    "Method" => upper(&c.arg(0)),
                    "Any" | "All" | "fn_guard" => return Some(c.arg(0)),
                    "Host" => return Some(host_guard(&c.arg(0)).map_or(V::Null, |g| packed(&g))),
                    _ => verb(kind).map(str::to_owned).into_iter().collect(),
                };
                if all.is_empty() {
                    return Some(V::Null);
                }
                Some(strs(&all))
            }
            (_, "scope" | "resource") if c.args.len() == 1 => {
                let web = owner == "web" || owner.is_empty() || owner.contains("actix");
                let fw = self.fw(it.p, file, name, FW).filter(|_| web)?;
                let node = it.node(fw);
                if let V::Node(n) = node {
                    it.nodes[n].at = c.path(0);
                    // Several patterns for one resource.
                    if let V::List(all) = &c.arg(0) {
                        let mut all = all.iter().map(|v| v.as_str().map(str::to_owned));
                        if let Some(Some(first)) = all.next() {
                            it.nodes[n].at = Ok(first);
                            it.nodes[n].also = all.flatten().collect();
                        }
                    }
                }
                Some(node)
            }
            ("Scope" | "Resource", "new") => {
                let fw = self.fw(it.p, file, name, FW)?;
                let node = it.node(fw);
                if let V::Node(n) = node {
                    it.nodes[n].at = c.path(0);
                }
                Some(node)
            }
            ("web", "redirect") | ("Redirect", "new") if c.args.len() == 2 => {
                self.fw(it.p, file, name, FW)?;
                let fields = vec![("path", c.arg(0)), ("status", V::Num(307))];
                Some(it.rec("redirect", c, fields))
            }
            ("web" | "Route", _) if owner == "web" || (last == "new" && actix_only(it.p, file)) => {
                self.fw(it.p, file, name, FW)?;
                let methods = match last {
                    "route" | "to" | "to_async" | "new" => Vec::new(),
                    "method" => upper(&c.arg(0)),
                    _ => vec![verb(last)?.to_owned()],
                };
                let route = it.rec("actix-route", c, vec![("methods", strs(&methods))]);
                if last.starts_with("to") {
                    return actix_route(it, &route, last, c);
                }
                Some(route)
            }
            _ => None,
        }
    }
}

fn actix_only(p: &Program, file: u32) -> bool {
    p.uses(file, &["actix_web", "ntex"]) && !p.uses(file, &["poem", "rocket"])
}

/// `web::get().guard(..).to(handler)`, which adds up to a record.
fn actix_route(it: &mut Interp<'_>, on: &V, name: &str, c: &Call<'_>) -> Option<V> {
    let V::Rec(r) = on else { return None };
    match name {
        "to" | "to_async" | "to_with_state" | "f" | "h" | "a" | "with" | "with_async"
        | "service" => {
            let (h, title) = handler(c, 0);
            r.set("handler", h);
            r.set("name", V::str(&title));
            // A route opened on a resource by a closure is complete now.
            if let (V::Node(n), false) = (r.get("node"), r.get("done").text().is_some()) {
                r.set("done", V::Bool(true));
                add_actix(it, n, Ok(String::new()), on, c);
            }
        }
        "method" => r.set("methods", strs(&upper(&c.arg(0)))),
        "guard" | "filter" => {
            let mut all = texts(&r.get("methods"));
            all.extend(texts(&c.arg(0)));
            all.dedup();
            r.set("methods", strs(&all));
            for g in hosts(&c.arg(0)) {
                r.push("guards", packed(&g));
            }
        }
        "wrap" | "middleware" | "wrap_fn" => {
            for g in it.guards(c, 0) {
                r.push("guards", packed(&g));
            }
        }
        _ => {}
    }
    Some(on.clone())
}

/// The hosts among the conditions of a route.
fn hosts(v: &V) -> Vec<Guard> {
    v.items()
        .iter()
        .filter(|v| v.rec("guard").is_some())
        .map(unpacked)
        .collect()
}

fn add_actix(it: &mut Interp<'_>, n: usize, path: Path, route: &V, c: &Call<'_>) {
    let Some(r) = route.rec("actix-route") else {
        it.look(
            c.file(),
            c.line,
            path.unwrap_or_else(|e| e),
            "The method and handler of this route could not be read.",
        );
        return;
    };
    it.route(
        n,
        Route {
            methods: texts(&r.get("methods")),
            path,
            file: c.file(),
            line: c.line,
            handler: r.get("handler"),
            guards: kept(r, "guards"),
            extra: r.get("name"),
        },
    );
}

fn actix(it: &mut Interp<'_>, on: &V, n: usize, name: &str, c: &Call<'_>) -> Option<V> {
    match name {
        "route" => {
            // A resource takes the route alone.
            if c.args.len() == 1 {
                add_actix(it, n, Ok(String::new()), &c.arg(0), c);
            } else if c.args.len() == 3 {
                // `.route("/x", http::Method::GET, handler)` of the first versions.
                let methods = upper(&c.arg(1));
                add(it, n, methods, c.path(0), c, handler(c, 2), Vec::new());
            } else {
                add_actix(it, n, c.path(0), &c.arg(1), c);
            }
        }
        "to" | "to_async" | "to_with_state" => add(
            it,
            n,
            Vec::new(),
            Ok(String::new()),
            c,
            handler(c, 0),
            Vec::new(),
        ),
        "service" | "register" => {
            for (i, one) in c.arg(0).items().into_iter().enumerate() {
                service(it, n, &one, i, c);
            }
            if c.arg(0).is_nil() {
                service(it, n, &V::Nil, 0, c);
            }
        }
        "configure" => {
            let f = c.arg(0);
            if f.fun().is_some() {
                it.apply(&f, vec![on.clone()]);
            } else if let V::Fun(..) = c.last() {
                it.apply(&c.last(), vec![on.clone()]);
            } else {
                it.look(
                    c.file(),
                    c.line,
                    c.xs.first().map(|a| callee(&a.v)).unwrap_or_default(),
                    "Routes are added here by a function that could not be found.",
                );
            }
        }
        "wrap" | "wrap_fn" | "middleware" => {
            for g in it.guards(c, 0) {
                it.nodes[n].guards.push(g);
            }
        }
        "guard" => {
            let methods = texts(&c.arg(0));
            it.nodes[n].only.extend(methods);
            it.nodes[n].guards.extend(hosts(&c.arg(0)));
        }
        // `.scope("/x", |s| ..)` and `.resource("/x", |r| ..)` of version 0.7.
        "scope" | "resource" | "nested" if c.args.len() == 2 => {
            let inner = it.child(n, c.path(0), Vec::new(), c);
            it.apply(&c.arg(1), vec![inner]);
        }
        "method" => {
            let route = it.rec(
                "actix-route",
                c,
                vec![("methods", strs(&upper(&c.arg(0)))), ("node", on.clone())],
            );
            return Some(route);
        }
        _ => {
            if let Some(method) = verb(name) {
                if c.args.is_empty() {
                    let fields = vec![
                        ("methods", strs(&[method.to_owned()])),
                        ("node", on.clone()),
                    ];
                    return Some(it.rec("actix-route", c, fields));
                }
                let one = vec![method.to_owned()];
                add(it, n, one, Ok(String::new()), c, handler(c, 0), Vec::new());
            }
        }
    }
    Some(on.clone())
}

/// What `.service(..)` takes: a scope, a function with a route on it, files or
/// a module with a prefix.
fn service(it: &mut Interp<'_>, n: usize, v: &V, i: usize, c: &Call<'_>) {
    match v {
        V::Node(child) => {
            let child = *child;
            it.mount(n, Ok(String::new()), child, Vec::new(), c);
            return;
        }
        V::Fun(f, _) => {
            let mut all = stated(f);
            // The module it stands in may give every route a prefix.
            let module = f.owner.as_deref().and_then(|o| it.p.types.get(o));
            let module = module
                .into_iter()
                .flatten()
                .find(|d| d.file == f.file && d.mods.iter().any(|m| &**m == "module"));
            if let Some(at) = module.and_then(|d| d.attr(&["scope"])?.args.first()?.text()) {
                for one in &mut all {
                    one.path = join("actix-web", at, &one.path);
                }
            }
            if add_stated(it, n, v, all, &[]) {
                return;
            }
        }
        V::Rec(r) if r.tag == "files" => {
            let path = match r.get("path") {
                V::Str(s) => Ok(s.to_string()),
                _ => Err("files".to_owned()),
            };
            let get = vec!["GET".to_owned()];
            let of = (v.clone(), "Files".to_owned());
            add(it, n, get, below(path), c, of, Vec::new());
            return;
        }
        // It answers whatever the method.
        V::Rec(r) if r.tag == "redirect" => {
            let path = match r.get("path") {
                V::Str(s) => Ok(s.to_string()),
                _ => Err("redirect".to_owned()),
            };
            let of = (v.clone(), "redirect".to_owned());
            add(it, n, Vec::new(), path, c, of, Vec::new());
            return;
        }
        _ => {}
    }
    let name = match v {
        V::Name(name) => name.to_string(),
        _ => {
            c.xs.get(i)
                .or(c.xs.first())
                .map(|a| callee(&a.v))
                .unwrap_or_default()
        }
    };
    let p = it.p;
    let last = name.rsplit('.').next().unwrap_or("");
    let module = p
        .types
        .get(last)
        .and_then(|all| all.iter().find(|t| t.mods.iter().any(|m| &**m == "module")));
    if let Some(prefix) = module.and_then(|d| d.attr(&["scope"])) {
        let at = prefix.args.first().and_then(Tok::text).unwrap_or("");
        let inner = it.child(n, Ok(at.to_owned()), Vec::new(), c);
        if let V::Node(inner) = inner {
            let funcs: Vec<Rc<Func>> = p.methods(last).cloned().collect();
            for f in funcs {
                let all = stated(&f);
                let f = it.fun(&f);
                add_stated(it, inner, &f, all, &[]);
            }
        }
        return;
    }
    if name.contains("Swagger") || name.contains("Redoc") || name.contains("RapiDoc") {
        return;
    }
    it.look(
        c.file(),
        c.line,
        name,
        "A service is added here that could not be followed.",
    );
}

// ----- poem -----

fn poem(it: &mut Interp<'_>, on: &V, n: usize, name: &str, c: &Call<'_>) -> Option<V> {
    let kind = name.strip_prefix("try_").unwrap_or(name);
    match kind {
        "at" | "add" if it.nodes[n].hosts => {
            let guards = host_guard(&c.arg(0)).into_iter().collect();
            let inner = it.child(n, Ok(String::new()), guards, c);
            add_methods(it, inner.node()?, &Ok(String::new()), &c.arg(1), 1, c);
        }
        "at" | "just_at" => add_methods(it, n, &c.path(0), &c.arg(1), 1, c),
        "nest" | "nest_no_strip" => match c.arg(1) {
            // The inner paths already have the prefix.
            V::Node(child) if kind == "nest_no_strip" => {
                it.mount(n, Ok(String::new()), child, Vec::new(), c);
            }
            V::Node(child) => it.mount(n, c.path(0), child, Vec::new(), c),
            V::Rec(r) if r.tag == "ui" => {}
            _ => {
                let title = c.xs.get(1).map(|a| callee(&a.v)).unwrap_or_default();
                let get = is_static(&title).then(|| "GET".to_owned());
                let get = get.into_iter().collect();
                add(
                    it,
                    n,
                    get,
                    below(c.path(0)),
                    c,
                    (c.arg(1), title),
                    Vec::new(),
                );
            }
        },
        "http" | "https" | "ws" | "wss" => add_methods(it, n, &Ok(String::new()), &c.arg(0), 0, c),
        "with" | "with_if" | "around" | "before" => {
            let at = usize::from(kind == "with_if");
            for g in it.guards(c, at) {
                it.guard_added(n, g);
            }
        }
        "swagger_ui" | "rapidoc" | "redoc" | "scalar" | "stoplight_elements"
        | "openapi_explorer" | "spec_endpoint" | "spec_endpoint_yaml" | "spec" | "spec_yaml"
        | "swagger_ui_html" => return Some(it.rec("ui", c, Vec::new())),
        _ => {}
    }
    Some(on.clone())
}

/// The operations of a type with `#[OpenApi]`.
fn openapi(it: &mut Interp<'_>, node: usize, api: &V, c: &Call<'_>) {
    let ty: Rc<str> = match api {
        V::Obj(o) => Rc::clone(&o.ty),
        V::Name(n) => Rc::from(n.rsplit('.').next().unwrap_or(n)),
        V::List(all) => {
            for one in all.iter() {
                openapi(it, node, one, c);
            }
            return;
        }
        _ => {
            it.look(
                c.file(),
                c.line,
                c.xs.first().map(|a| callee(&a.v)).unwrap_or_default(),
                "The type with the operations of this API could not be found.",
            );
            return;
        }
    };
    let p = it.p;
    let attr = p.types.get(&ty).and_then(|all| {
        all.iter()
            .find_map(|t| t.attrs.iter().find(|a| a.last() == "OpenApi"))
    });
    let mut set = Vec::new();
    if let Some(a) = attr {
        super::schema::pairs(&a.args, &mut set);
    }
    let prefix = set
        .iter()
        .find(|(k, _)| k == "prefix_path")
        .and_then(|(_, v)| v.first()?.text())
        .unwrap_or("");
    let V::Node(inner) = it.child(node, Ok(prefix.to_owned()), Vec::new(), c) else {
        return;
    };
    let funcs: Vec<Rc<Func>> = p.methods(&ty).cloned().collect();
    for f in funcs {
        let all: Vec<Stated> = oai(&f).into_iter().collect();
        let f = it.fun(&f);
        add_stated(it, inner, &f, all, &[]);
    }
}

// ----- salvo -----

fn salvo_filter(it: &mut Interp<'_>, kind: &str, c: &Call<'_>) -> Option<V> {
    let fields = match kind {
        "path" => vec![("path", c.arg(0))],
        "method" => vec![("methods", strs(&upper(&c.arg(0))))],
        "host" => {
            let host = host_guard(&c.arg(0)).map(|g| packed(&g));
            vec![("hosts", V::list(host.into_iter().collect()))]
        }
        _ => match verb(kind) {
            Some(m) => vec![("methods", strs(&[m.to_owned()]))],
            None => Vec::new(),
        },
    };
    it.p.uses(c.file(), &["salvo"])
        .then(|| it.rec("salvo-filter", c, fields))
}

fn salvo(it: &mut Interp<'_>, on: &V, n: usize, name: &str, c: &Call<'_>) -> Option<V> {
    let mount = |it: &mut Interp<'_>, v: V| {
        for one in v.items() {
            if let V::Node(child) = one {
                it.mount(n, Ok(String::new()), child, Vec::new(), c);
            }
        }
    };
    match name {
        "path" => {
            let at = it.nodes[n].at.clone();
            it.nodes[n].at = it.both("salvo", &at, &c.path(0));
        }
        "filter" | "filter_fn" => {
            if let Some(f) = c.arg(0).rec("salvo-filter") {
                if let V::Str(path) = f.get("path") {
                    let at = it.nodes[n].at.clone();
                    it.nodes[n].at = it.both("salvo", &at, &Ok(path.to_string()));
                }
                let methods = texts(&f.get("methods"));
                it.nodes[n].only.extend(methods);
                it.nodes[n].guards.extend(kept(f, "hosts"));
            }
        }
        "host" => {
            it.nodes[n].guards.extend(host_guard(&c.arg(0)));
        }
        "push" | "unshift" | "append" => {
            let inner = c.arg(0);
            if inner.is_nil() {
                let title = c.xs.first().map(|a| callee(&a.v)).unwrap_or_default();
                // Pages that show the API are not part of it.
                if !title.contains("into_router") && !title.contains("Ui") {
                    it.look(
                        c.file(),
                        c.line,
                        title,
                        "A router is added here that could not be followed.",
                    );
                }
            }
            mount(it, inner);
        }
        "insert" => mount(it, c.arg(1)),
        "then" => {
            let v = it.apply(&c.arg(0), vec![on.clone()]);
            return Some(if v.is_nil() { on.clone() } else { v });
        }
        "hoop" | "hoop_when" | "with_hoop" => {
            for g in it.guards(c, 0) {
                it.nodes[n].guards.push(g);
            }
        }
        "handle" | "goal" => {
            add(
                it,
                n,
                Vec::new(),
                Ok(String::new()),
                c,
                handler(c, 0),
                Vec::new(),
            );
        }
        _ => {
            if let Some(method) = verb(name) {
                let one = vec![method.to_owned()];
                add(it, n, one, Ok(String::new()), c, handler(c, 0), Vec::new());
            }
        }
    }
    Some(on.clone())
}

// ----- tide -----

fn tide(it: &mut Interp<'_>, on: &V, n: usize, name: &str, c: &Call<'_>) -> Option<V> {
    match name {
        "at" => {
            let path = c.path(0);
            let fields = vec![("node", on.clone()), ("path", path_value(&path))];
            Some(it.rec("tide-at", c, fields))
        }
        "with" | "middleware" => {
            for g in it.guards(c, 0) {
                it.nodes[n].guards.push(g);
            }
            Some(on.clone())
        }
        _ => {
            // `app.get(h)` stands for the root.
            let root = vec![("node", on.clone()), ("path", V::str("/"))];
            let at = it.rec("tide-at", c, root);
            if verb(name).is_some() || name == "all" {
                return tide_at(it, &at, name, c).map(|_| on.clone());
            }
            Some(on.clone())
        }
    }
}

/// A path as a value; one that is not known keeps its text.
fn path_value(path: &Path) -> V {
    match path {
        Ok(p) => V::str(p),
        Err(e) => V::Name(Rc::from(e.as_str())),
    }
}

fn path_from(v: &V) -> Path {
    match v {
        V::Str(s) => Ok(s.to_string()),
        V::Name(n) => Err(n.to_string()),
        _ => Err(String::new()),
    }
}

fn tide_at(it: &mut Interp<'_>, on: &V, name: &str, c: &Call<'_>) -> Option<V> {
    let r = on.rec("tide-at")?;
    let n = r.get("node").node()?;
    let path = path_from(&r.get("path"));
    let guards = kept(r, "guards");
    match name {
        "at" => {
            let path = it.both("tide", &path, &c.path(0));
            return Some(r.with("path", path_value(&path)));
        }
        "nest" => {
            if let V::Node(child) = c.arg(0) {
                it.mount(n, path, child, guards, c);
            } else {
                it.look(
                    c.file(),
                    c.line,
                    path.unwrap_or_else(|e| e),
                    "A server is nested here that could not be followed.",
                );
            }
        }
        "with" | "middleware" => {
            for g in it.guards(c, 0) {
                r.push("guards", packed(&g));
            }
        }
        "reset_middleware" => r.set("guards", V::Nil),
        "serve_dir" => {
            let get = vec!["GET".to_owned()];
            add(
                it,
                n,
                get,
                below(path),
                c,
                (V::Nil, "Files".to_owned()),
                guards,
            );
        }
        "serve_file" => {
            let get = vec!["GET".to_owned()];
            let of = (
                it.rec("files", c, vec![("file", c.arg(0))]),
                "Files".to_owned(),
            );
            add(it, n, get, path, c, of, guards);
        }
        "all" => add(it, n, Vec::new(), path, c, handler(c, 0), guards),
        "method" => add(it, n, upper(&c.arg(0)), path, c, handler(c, 1), guards),
        _ => {
            if let Some(method) = verb(name) {
                add(
                    it,
                    n,
                    vec![method.to_owned()],
                    path,
                    c,
                    handler(c, 0),
                    guards,
                );
            }
        }
    }
    Some(on.clone())
}

// ----- gotham -----

fn gotham(it: &mut Interp<'_>, on: &V, n: usize, name: &str, c: &Call<'_>) -> Option<V> {
    let at = |it: &mut Interp<'_>, methods: Vec<String>, path: Path| {
        let fields = vec![
            ("node", on.clone()),
            ("methods", strs(&methods)),
            ("path", path_value(&path)),
        ];
        Some(it.rec("gotham-at", c, fields))
    };
    match name {
        "scope" | "associate" => {
            let inner = it.child(n, c.path(0), Vec::new(), c);
            it.apply(&c.last(), vec![inner]);
        }
        "with_pipeline_chain" => {
            let guards = it.guards(c, 0);
            let inner = it.child(n, Ok(String::new()), guards, c);
            it.apply(&c.last(), vec![inner]);
        }
        "delegate" | "delegate_without_pipelines" => return at(it, Vec::new(), c.path(0)),
        "request" => {
            let methods = upper(&c.arg(0));
            return at(it, methods, c.path(1));
        }
        "get_or_head" => {
            return at(it, vec!["GET".to_owned(), "HEAD".to_owned()], c.path(0));
        }
        "any" => return at(it, Vec::new(), c.path(0)),
        // For every route of an `associate`.
        "with_path_extractor" | "with_query_string_extractor" => {}
        _ => {
            if let Some(method) = verb(name) {
                return at(it, vec![method.to_owned()], c.path(0));
            }
        }
    }
    Some(on.clone())
}

fn gotham_at(it: &mut Interp<'_>, on: &V, name: &str, c: &Call<'_>) -> Option<V> {
    let r = on.rec("gotham-at")?;
    let n = r.get("node").node()?;
    let path = path_from(&r.get("path"));
    let methods = texts(&r.get("methods"));
    let ty = |c: &Call<'_>| V::Name(Rc::from(c.gens.first().map_or("", |t| t.name.as_str())));
    match name {
        "with_path_extractor" => r.set("path_type", ty(c)),
        "with_query_string_extractor" => r.set("query_type", ty(c)),
        "to" | "to_async" | "to_async_borrowing" | "to_new_handler" => {
            let (h, title) = handler(c, 0);
            let extra = it.rec(
                "gotham",
                c,
                vec![
                    ("name", V::str(&title)),
                    ("path", r.get("path_type")),
                    ("query", r.get("query_type")),
                ],
            );
            it.route(
                n,
                Route {
                    methods,
                    path,
                    file: c.file(),
                    line: c.line,
                    handler: h,
                    guards: Vec::new(),
                    extra,
                },
            );
        }
        "to_dir" | "to_file" => {
            let single = if name == "to_file" { c.arg(0) } else { V::Nil };
            let of = (
                it.rec("files", c, vec![("file", single)]),
                "Files".to_owned(),
            );
            add(it, n, methods, path, c, of, Vec::new());
        }
        "to_router" => {
            if let V::Node(child) = c.arg(0) {
                it.mount(n, path, child, Vec::new(), c);
            }
        }
        _ => {}
    }
    Some(on.clone())
}

// ----- loco -----

fn loco(it: &mut Interp<'_>, on: &V, n: usize, name: &str, c: &Call<'_>) -> Option<V> {
    let mount = |it: &mut Interp<'_>, at: &Path, v: V, i: usize| {
        if v.is_nil() {
            it.look(
                c.file(),
                c.line,
                c.xs.get(i).map(|a| callee(&a.v)).unwrap_or_default(),
                "Routes are added here that could not be followed.",
            );
        }
        for one in v.items() {
            if let V::Node(child) = one {
                it.mount(n, at.clone(), child, Vec::new(), c);
            }
        }
    };
    let next = it.nodes[n].next.clone();
    match name {
        // On the application the prefix is for what comes after; it has no
        // routes of its own beside the default ones.
        "prefix" => {
            if it.nodes[n].app {
                it.nodes[n].next = c.path(0);
            } else {
                it.nodes[n].at = c.path(0);
            }
        }
        "nest_prefix" => it.nodes[n].next = it.both("loco", &next, &c.path(0)),
        "nest_route" | "nest_routes" => {
            let at = it.both("loco", &next, &c.path(0));
            mount(it, &at, c.arg(1), 1);
        }
        "add_route" | "add_routes" => mount(it, &next, c.arg(0), 0),
        "merge" | "merge_all" => mount(it, &Ok(String::new()), c.arg(0), 0),
        "nest" => mount(it, &c.path(0), c.arg(1), 1),
        "add" => add_methods(it, n, &c.path(0), &c.arg(1), 1, c),
        "layer" => {
            for g in it.guards(c, 0) {
                it.guard_added(n, g);
            }
        }
        _ => {
            if let (Some(method), true) = (verb(name), c.args.len() == 2) {
                let one = vec![method.to_owned()];
                add(it, n, one, c.path(0), c, handler(c, 1), Vec::new());
            }
        }
    }
    Some(on.clone())
}

// ----- rocket -----

fn rocket(it: &mut Interp<'_>, on: &V, n: usize, name: &str, c: &Call<'_>) -> Option<V> {
    match name {
        "mount" => {
            let at = c.path(0);
            let all = c.arg(1);
            if all.is_nil() {
                it.look(
                    c.file(),
                    c.line,
                    c.xs.get(1).map(|a| callee(&a.v)).unwrap_or_default(),
                    "Routes are mounted here that could not be followed.",
                );
            }
            let V::Node(inner) = it.child(n, at, Vec::new(), c) else {
                return None;
            };
            for one in all.items() {
                match &one {
                    V::Node(child) => it.mount(inner, Ok(String::new()), *child, Vec::new(), c),
                    V::Fun(f, _) => {
                        add_stated(it, inner, &one, stated(f), &[]);
                    }
                    V::Rec(r) if r.tag == "files" => {
                        let get = vec!["GET".to_owned()];
                        let of = (V::Nil, "FileServer".to_owned());
                        add(it, inner, get, Ok("/*".to_owned()), c, of, Vec::new());
                    }
                    _ => {}
                }
            }
        }
        "attach" => {
            if let Some(stage) = c.arg(0).rec("stage") {
                let made = it.apply(&stage.get("f"), vec![on.clone()]);
                return Some(if made.node().is_some() {
                    made
                } else {
                    on.clone()
                });
            }
        }
        _ => {}
    }
    Some(on.clone())
}
