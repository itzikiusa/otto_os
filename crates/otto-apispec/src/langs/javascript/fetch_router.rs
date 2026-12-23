//! Remix 3: maps of routes and the router that ties actions to them.

use std::rc::Rc;

use super::interp::Js;
use super::login::Way;
use super::routers::method_name;
use crate::ast::Nd;
use crate::langs::script::graph::{join_slash, Entry, Router, Use};
use crate::langs::script::record::string_schema;
use crate::langs::script::value::{MapVal, Slot, Val};
use crate::model::Scheme;

const METHOD: &str = "%method";
const PATTERN: &str = "%pattern";

/// Whether a package is the router or the helpers for its routes.
fn is_router_package(pkg: &str) -> bool {
    matches!(
        pkg,
        "remix/routes"
            | "remix/router"
            | "remix/fetch-router"
            | "remix/fetch-router/routes"
            | "@remix-run/fetch-router"
            | "@remix-run/fetch-router/routes"
    )
}

/// The path of a pattern in the notation of path-to-regexp 8: without the
/// origin and the query it asks for, and with braces for optional parts.
pub(super) fn plain_pattern(raw: &str) -> String {
    let mut text = raw;
    if let Some(at) = text.find("://") {
        let rest = &text[at + 3..];
        text = rest.find('/').map_or("", |slash| &rest[slash..]);
    }
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                out.push(c);
                out.extend(chars.next());
            }
            '?' => break,
            '(' => out.push('{'),
            ')' => out.push('}'),
            _ => out.push(c),
        }
    }
    out
}

fn a_route(method: &str, pattern: &str) -> Val {
    Val::map(vec![
        (METHOD.to_owned(), Val::str(method)),
        (PATTERN.to_owned(), Val::str(pattern)),
    ])
}

/// The method and the pattern of one route.
fn parts_of(route: &Val) -> Option<(String, Val)> {
    match route {
        Val::Str(_) => Some(("ANY".to_owned(), route.clone())),
        Val::Map(map) => {
            let pattern = map.get(PATTERN).or_else(|| map.get("pattern"))?;
            let method = map
                .get(METHOD)
                .or_else(|| map.get("method"))
                .and_then(|m| m.as_str())
                .map_or_else(|| "ANY".to_owned(), |m| method_name(&m));
            Some((method, pattern))
        }
        _ => None,
    }
}

fn is_route(val: &Val) -> bool {
    matches!(val, Val::Map(map) if map.get(PATTERN).is_some())
}

/// A function, or an object with the function and its middleware.
fn is_action(val: &Val) -> bool {
    val.is_callable()
        || matches!(val, Val::Map(map)
            if map.get("handler").or_else(|| map.get("action")).is_some_and(|h| h.is_callable()))
}

impl Js {
    /// Routes below a base: every one keeps its name and its method.
    fn route_map(&self, base: &str, defs: &Val) -> Val {
        self.deeper(Val::opaque(None), || self.route_map_in(base, defs))
    }

    fn route_map_in(&self, base: &str, defs: &Val) -> Val {
        if let Some((method, pattern)) = parts_of(defs) {
            return match pattern.as_str() {
                Some(text) => a_route(&method, &join_slash_once(base, &text)),
                None => Val::map(vec![
                    (METHOD.to_owned(), Val::str(method)),
                    (PATTERN.to_owned(), pattern),
                ]),
            };
        }
        let made: Rc<MapVal> = Rc::new(MapVal::default());
        for (name, def) in defs.entries() {
            made.set(&name, self.route_map(base, &def));
        }
        *made.place.borrow_mut() = defs.place();
        Val::Map(made)
    }

    /// Functions of the router package that make routes, routers and actions.
    pub fn fetch_routes(
        &self,
        pkg: &str,
        name: &str,
        args: &[Val],
        at: Option<&Nd>,
    ) -> Option<Val> {
        if !is_router_package(pkg) {
            return None;
        }
        let first = args.first();
        let one = |method: &str| {
            let text = first.and_then(Val::as_str)?;
            Some(a_route(method, &text))
        };
        match name {
            "createRouter" => {
                let router = self.new_router("remix", true, None, at);
                if let Some(chain) = first.and_then(|o| o.entry("middleware")) {
                    router.push(Entry::Use(Rc::new(Use {
                        path: None,
                        handlers: super::routers::flat(&[chain]),
                    })));
                }
                Some(Val::Router(router))
            }
            "route" | "createRoutes" => Some(match (first?, args.get(1)) {
                (Val::Str(base), Some(defs)) => self.route_map(base, defs),
                (defs, _) => self.route_map("", defs),
            }),
            "get" | "createGetRoute" => one("GET"),
            "post" | "createPostRoute" => one("POST"),
            "put" | "createPutRoute" => one("PUT"),
            "patch" | "createPatchRoute" => one("PATCH"),
            "del" | "delete" | "createDeleteRoute" => one("DELETE"),
            "head" | "createHeadRoute" => one("HEAD"),
            "options" | "createOptionsRoute" => one("OPTIONS"),
            "form" | "formAction" | "createFormRoutes" => {
                let options = args.get(1).cloned().unwrap_or(Val::Nothing);
                let method = options
                    .entry("formMethod")
                    .and_then(|m| m.as_str())
                    .unwrap_or_else(|| "POST".to_owned());
                let base = first?.as_str()?;
                Some(self.named_routes(
                    &base,
                    &options,
                    &[("index", "GET", "/"), ("action", &method, "/")],
                ))
            }
            "resource" | "createResourceRoutes" => Some(self.named_routes(
                &first?.as_str()?,
                args.get(1).unwrap_or(&Val::Nothing),
                &[
                    ("new", "GET", "/new"),
                    ("show", "GET", "/"),
                    ("create", "POST", "/"),
                    ("edit", "GET", "/edit"),
                    ("update", "PUT", "/"),
                    ("destroy", "DELETE", "/"),
                ],
            )),
            "resources" | "createResourcesRoutes" => {
                let options = args.get(1).cloned().unwrap_or(Val::Nothing);
                let param = options
                    .entry("param")
                    .and_then(|p| p.as_str())
                    .unwrap_or_else(|| "id".to_owned());
                let (one, edit) = (format!("/:{param}"), format!("/:{param}/edit"));
                Some(self.named_routes(
                    &first?.as_str()?,
                    &options,
                    &[
                        ("index", "GET", "/"),
                        ("new", "GET", "/new"),
                        ("show", "GET", &one),
                        ("create", "POST", "/"),
                        ("edit", "GET", &edit),
                        ("update", "PUT", &one),
                        ("destroy", "DELETE", &one),
                    ],
                ))
            }
            "createAction" | "createController" => args.get(1).cloned(),
            "createMiddleware" | "defineMiddleware" => first.cloned(),
            "createContextKey" | "createStorageKey" => Some(Val::call(
                Val::ext(pkg, &[name]),
                args.to_vec(),
                Vec::new(),
                at,
            )),
            _ => None,
        }
    }

    /// The routes of a form or a resource, less those left out.
    fn named_routes(&self, base: &str, options: &Val, all: &[(&str, &str, &str)]) -> Val {
        let list = |key: &str| -> Option<Vec<String>> {
            let list = options.entry(key).filter(|v| !v.is_nothing())?;
            Some(list.items().iter().filter_map(Val::as_str).collect())
        };
        let (only, exclude) = (list("only"), list("exclude"));
        let names = options.entry("names").unwrap_or(Val::Nothing);
        let mut out = Vec::new();
        for (name, method, path) in all {
            let has = |list: &Vec<String>| list.iter().any(|n| n == name);
            if only.as_ref().is_some_and(|o| !has(o)) || exclude.as_ref().is_some_and(has) {
                continue;
            }
            let shown = names.entry(name).and_then(|n| n.as_str());
            out.push((
                shown.unwrap_or_else(|| (*name).to_owned()),
                a_route(method, &join_slash_once(base, path)),
            ));
        }
        Val::map(out)
    }

    /// Calls on a router of Remix 3.
    pub fn fetch_call(
        &self,
        router: &Rc<Router>,
        name: &str,
        args: Vec<Val>,
        at: Option<&Nd>,
    ) -> Val {
        let me = Val::Router(Rc::clone(router));
        match name {
            "map" => {
                if let (Some(target), Some(action)) = (args.first(), args.get(1)) {
                    self.registered(at);
                    self.map_routes(router, target, action, &[], at);
                }
                me
            }
            "route" => {
                if let (Some(method), Some(target), Some(action)) =
                    (args.first(), args.get(1), args.get(2))
                {
                    let method = method.as_str().map(|m| method_name(&m));
                    self.map_one(router, method, target, action, &[], at);
                }
                me
            }
            "get" | "head" | "post" | "put" | "patch" | "delete" | "options" => {
                if let (Some(target), Some(action)) = (args.first(), args.get(1)) {
                    self.map_one(router, Some(method_name(name)), target, action, &[], at);
                }
                me
            }
            "mount" => {
                let (path, inner) = match args.as_slice() {
                    [inner] => (Val::str(""), inner.clone()),
                    [path, inner, ..] => (path.clone(), inner.clone()),
                    [] => return me,
                };
                let path = self.path_text(&path);
                if let Some(child) = self.as_router(&inner) {
                    self.mount(router, path, child, Vec::new(), None, at);
                } else if inner.is_callable() {
                    let child = self.new_router("remix", false, None, at);
                    self.mount(router, path, Rc::clone(&child), Vec::new(), None, at);
                    self.call_val(&inner, vec![Val::Router(child)], at);
                } else if let Some(nd) = at {
                    self.registered(at);
                    self.look(nd, "The routes mounted here could not be read.");
                }
                me
            }
            "use" => {
                self.registered(at);
                router.push(Entry::Use(Rc::new(Use {
                    path: None,
                    handlers: super::routers::flat(&args),
                })));
                me
            }
            _ => {
                self.outside(&args);
                Val::opaque(at)
            }
        }
    }

    /// router.map(routes, controller)
    fn map_routes(
        &self,
        router: &Rc<Router>,
        target: &Val,
        action: &Val,
        before: &[Val],
        at: Option<&Nd>,
    ) {
        let read = self.deeper(false, || {
            self.map_routes_in(router, target, action, before, at);
            true
        });
        if !read {
            self.look_at(
                &router.file,
                router.line,
                router.framework,
                crate::langs::script::INSIDE_ITSELF,
            );
        }
    }

    fn map_routes_in(
        &self,
        router: &Rc<Router>,
        target: &Val,
        action: &Val,
        before: &[Val],
        at: Option<&Nd>,
    ) {
        if matches!(target, Val::Str(_)) || is_route(target) {
            self.map_one(router, None, target, action, before, at);
            return;
        }
        let known = matches!(target, Val::Map(_)) && !target.entries().is_empty();
        let action = match action {
            Val::Module(id) => self.export_of(*id, "default").unwrap_or(action.clone()),
            other => other.clone(),
        };
        if !known {
            if let Some(nd) = at {
                self.look(nd, "The routes mapped here are only known at run time.");
            }
            return;
        }
        let mut chain = before.to_vec();
        let mut actions = action.clone();
        for key in ["actions", "handlers"] {
            // A route may have that name itself.
            if target.entry(key).is_some() {
                continue;
            }
            if let Some(inner) = action.entry(key) {
                let more = action.entry("middleware").or_else(|| action.entry("use"));
                chain.extend(more.map(|m| super::routers::flat(&[m])).unwrap_or_default());
                actions = inner;
                break;
            }
        }
        for (name, route) in target.entries() {
            match actions.entry(&name).filter(|a| !a.is_nothing()) {
                Some(action) => self.map_routes(router, &route, &action, &chain, at),
                // Nested maps have a controller of their own.
                None if is_route(&route) => {
                    if let (Some((method, pattern)), Some(nd)) = (parts_of(&route), at) {
                        let shown = pattern.as_str().unwrap_or_default();
                        self.look_at(
                            &nd.f.rel,
                            nd.line(),
                            &format!("{method} {shown}"),
                            "No action was found for this route.",
                        );
                    }
                }
                None => {}
            }
        }
    }

    fn map_one(
        &self,
        router: &Rc<Router>,
        method: Option<String>,
        target: &Val,
        action: &Val,
        before: &[Val],
        at: Option<&Nd>,
    ) {
        let (own, pattern) = parts_of(target).unwrap_or(("ANY".to_owned(), target.clone()));
        let action = match action {
            Val::Module(id) => self.export_of(*id, "default").unwrap_or(action.clone()),
            other => other.clone(),
        };
        let mut handlers = before.to_vec();
        if is_action(&action) && !action.is_callable() {
            let chain = action.entry("middleware").or_else(|| action.entry("use"));
            handlers.extend(
                chain
                    .map(|m| super::routers::flat(&[m]))
                    .unwrap_or_default(),
            );
            let run = action.entry("handler").or_else(|| action.entry("action"));
            handlers.extend(run);
        } else {
            handlers.push(action);
        }
        // Where the action is written says more than where all are mapped.
        let place = match handlers.last() {
            Some(Val::Func(func)) if is_route(target) => {
                Some((func.nd.f.rel.clone(), func.nd.line()))
            }
            _ => None,
        };
        let paths = vec![self.path_text(&pattern)];
        let methods = vec![method.unwrap_or(own)];
        self.add_route_at(router, methods, paths, handlers, None, at, place);
    }

    /// auth({ schemes }) and requireAuth() of Remix 3.
    pub(super) fn fetch_login(&self, last: &str, args: &[Val], way: &mut Way) -> bool {
        match last {
            "auth" => {
                let schemes = args.first().and_then(|o| o.entry("schemes"));
                for scheme in schemes.map(|s| s.items()).unwrap_or_default() {
                    let made = scheme
                        .as_call()
                        .and_then(|(of, args, _)| Some((of.ext_name()?.1, args.first().cloned())));
                    let Some((name, options)) = made else {
                        self.pass_custom(&scheme, way);
                        continue;
                    };
                    let word = |key: &str| {
                        options
                            .as_ref()
                            .and_then(|o| o.entry(key))
                            .and_then(|v| v.as_str())
                    };
                    let header = word("headerName");
                    let found = match name.rsplit('.').next().unwrap_or(&name) {
                        "createBearerTokenAuthScheme" => match (word("scheme"), header) {
                            (None, None) => Scheme::Bearer,
                            (_, header) => {
                                Scheme::Header(header.unwrap_or_else(|| "Authorization".to_owned()))
                            }
                        },
                        "createAPIAuthScheme" => {
                            Scheme::Header(header.unwrap_or_else(|| "X-Api-Key".to_owned()))
                        }
                        "createSessionAuthScheme" => match &way.session {
                            Some(cookie) => Scheme::Cookie(cookie.clone()),
                            None => continue,
                        },
                        _ => continue,
                    };
                    way.offer(&[found]);
                }
                true
            }
            "requireAuth" => {
                let own = args.first().and_then(|o| o.entry("onFailure"));
                let text = Some("text/plain".to_owned());
                match own.filter(Val::is_callable) {
                    Some(run) => {
                        let record = self.recorded(|| {
                            let done = self.call_val(&run, self.exchange("remix"), None);
                            self.reply_value(&done, 200);
                        });
                        way.record.replies.extend(record.replies);
                    }
                    None => way.record.reply(Some(401), text, Some(string_schema())),
                }
                let offered = std::mem::take(&mut way.offered);
                way.add(if offered.is_empty() {
                    crate::model::Auth::Unknown
                } else {
                    super::login::any(&offered, false)
                });
                true
            }
            _ => false,
        }
    }

    /// A scheme written by hand: what its authenticate function reads.
    fn pass_custom(&self, scheme: &Val, way: &mut Way) {
        let Some(run) = scheme.entry("authenticate").filter(Val::is_callable) else {
            return;
        };
        let record = self.recorded(|| {
            self.call_val(&run, self.exchange("remix"), None);
        });
        for read in &record.reads {
            let found = match read.slot {
                Slot::Header if read.name.eq_ignore_ascii_case("authorization") => {
                    record.schemes.first().cloned().unwrap_or(Scheme::Bearer)
                }
                Slot::Header => Scheme::Header(read.name.clone()),
                Slot::Cookie => Scheme::Cookie(read.name.clone()),
                Slot::Query => Scheme::Query(read.name.clone()),
                _ => continue,
            };
            way.offer(&[found]);
        }
    }
}

/// The slash alone adds nothing below a base.
fn join_slash_once(base: &str, path: &str) -> String {
    let base = base.trim_end_matches('/');
    if path.is_empty() || path == "/" {
        return if base.is_empty() {
            "/".to_owned()
        } else {
            base.to_owned()
        };
    }
    // An optional start brings its own slash.
    if path.starts_with('(') || path.contains("://") {
        return format!("{base}{path}");
    }
    join_slash(base, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_lose_what_is_not_the_path() {
        assert_eq!(plain_pattern("https://:shop.example.com/a/:b"), "/a/:b");
        assert_eq!(plain_pattern("/find?q"), "/find");
        assert_eq!(plain_pattern("/a(/:page)/*rest"), "/a{/:page}/*rest");
        assert_eq!(join_slash_once("/pets/", "/"), "/pets");
        assert_eq!(join_slash_once("/pets", ":id"), "/pets/:id");
        assert_eq!(join_slash_once("", "/"), "/");
    }
}
