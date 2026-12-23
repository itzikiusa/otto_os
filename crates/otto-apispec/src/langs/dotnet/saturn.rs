//! Saturn: routers, controllers, pipelines and applications written as blocks,
//! on top of Giraffe.

use super::fsharp::*;
use super::giraffe;
use super::http::added_scheme;
use super::minimal::{add_scheme, APP, NAME};
use crate::langs::oo::common::verb;
use crate::langs::oo::eval::{CallIn, Frame, Val, Vm};
use crate::langs::oo::ir::Type;
use crate::langs::oo::routes::{Dialect, Kept, Origin, Web};

/// The block that is being read.
const BLOCK: &str = "saturn.block";

pub(crate) struct Saturn;

impl Dialect for Saturn {
    fn packages(&self) -> &[&str] {
        &["Saturn"]
    }

    fn triggers(&self) -> &[&str] {
        &["router", "controller", "application"]
    }

    fn call(&self, w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
        if c.recv.is_some() || !frame.scope.unit.imports_from("Saturn") {
            return None;
        }
        if let (Some(name), Some(Val::Host(BLOCK, k))) =
            (c.name.strip_prefix('@'), frame.this.last())
        {
            return word(w, vm, frame, (c, name), *k);
        }
        let known = matches!(
            c.name,
            "router" | "controller" | "pipeline" | "application" | "scope"
        );
        let block = c.last().filter(|v| known && v.is_fn())?.clone();
        let node = if c.name == "application" {
            w.node(NAME, Origin::Made)
        } else {
            0
        };
        let k = w.keep(Kept {
            node,
            text: Some(c.name.to_owned()),
            line: c.line,
            ..Kept::default()
        });
        vm.invoke_on(w, &block, Val::Host(BLOCK, k), Vec::new());
        let words = w.kept[k].vals.clone();
        Some(match c.name {
            "router" => router(w, frame, c.line, &words),
            "controller" => controller(w, frame, &words),
            "pipeline" => joined(w, frame, c.line, words),
            _ => Val::Host(APP, node),
        })
    }
}

/// Handlers one after the other.
fn joined(w: &mut Web<'_>, frame: &Frame, line: u32, list: Vec<Val>) -> Val {
    let mut list = list.into_iter();
    let first = list.next().unwrap_or(Val::Null);
    list.fold(first, |a, b| part(w, frame, line, "compose", vec![a, b]))
}

/// A word inside a block.
fn word(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    frame: &Frame,
    (c, name): (&CallIn<'_>, &str),
    k: usize,
) -> Option<Val> {
    let block = w.kept[k].text.clone()?;
    let name = name.trim_end_matches("_di");
    let given: Vec<Val> = c.args.iter().map(|(_, v)| v.clone()).collect();
    let made = match block.as_str() {
        "router" | "scope" => {
            let method = name.trim_end_matches('f');
            let is_verb = verb(method).is_some();
            if !(is_verb
                || matches!(
                    name,
                    "forward"
                        | "forwardf"
                        | "pipe_through"
                        | "not_found_handler"
                        | "case_insensitive"
                ))
            {
                return None;
            }
            part(w, frame, c.line, &format!("saturn:{name}"), given)
        }
        "controller" => {
            let ours = ACTIONS.iter().any(|a| a.0 == name)
                || matches!(
                    name,
                    "subController"
                        | "plug"
                        | "not_found_handler"
                        | "error_handler"
                        | "version"
                        | "case_insensitive"
                );
            if !ours {
                return None;
            }
            part(w, frame, c.line, &format!("saturn:{name}"), given)
        }
        "pipeline" => {
            let name = match name {
                "plug" => return remember(w, k, given.first()?.clone()),
                "requires_authentication" => "requiresAuthentication",
                "requires_role" => "requiresRole",
                "requires_role_of" => "requiresRoleOf",
                "set_header" => "setHttpHeader",
                "set_status_code" => "setStatusCode",
                "set_body" => "setBody",
                "challenge" => "challenge",
                "text" | "json" | "xml" => name,
                "render_html" => "htmlView",
                "must_accept" => "mustAccept",
                _ => return None,
            };
            part(w, frame, c.line, name, given)
        }
        _ => {
            let app = w.kept[k].node;
            setting(w, vm, frame, (c, name), app);
            return Some(Val::Null);
        }
    };
    remember(w, k, made)
}

fn remember(w: &mut Web<'_>, k: usize, val: Val) -> Option<Val> {
    w.kept[k].vals.push(val);
    Some(Val::Null)
}

/// A setting of the whole application.
fn setting(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    frame: &Frame,
    (c, name): (&CallIn<'_>, &str),
    app: usize,
) {
    match name {
        "use_router" | "use_endpoint_router" => {
            if let Some(routes) = c.arg(0) {
                let endpoints = name == "use_endpoint_router";
                giraffe::mount(w, vm, frame, (app, endpoints), routes);
            }
        }
        "app_config" => {
            if let Some(f) = c.arg(0) {
                vm.give(w, frame, f, plain(vec![Val::Host(APP, app)]));
            }
        }
        "service_config" => {
            if let Some(f) = c.arg(0) {
                let services = vm.instance(w, &Type::plain("IServiceCollection"));
                vm.give(w, frame, f, plain(vec![services]));
            }
        }
        name if name.starts_with("use_jwt_authentication") => login(w, "AddJwtBearer"),
        name if name.starts_with("use_cookies_authentication") => login(w, "AddCookie"),
        _ => {}
    }
}

fn login(w: &mut Web<'_>, call: &str) {
    if let Some((name, scheme)) = added_scheme(call) {
        add_scheme(w, name, scheme);
    }
}

/// The words of a block as they were written.
fn words(w: &Web<'_>, list: &[Val]) -> Vec<Part> {
    let own = |_: &str, name: &str| Some(name.to_owned());
    list.iter()
        .filter_map(|v| view(w, v, own))
        .map(|p| Part {
            name: p.name.trim_start_matches("saturn:").to_owned(),
            ..p
        })
        .collect()
}

fn router(w: &mut Web<'_>, frame: &Frame, line: u32, list: &[Val]) -> Val {
    let mut before = Vec::new();
    let mut routes = Vec::new();
    for p in words(w, list) {
        let at = p.line;
        let mut args = p.args.clone();
        match p.name.as_str() {
            "pipe_through" => before.push(p.arg(0)),
            "forward" => routes.push(part(w, frame, at, "subRoute", args)),
            "forwardf" => routes.push(part(w, frame, at, "subRoutef", args)),
            "not_found_handler" | "case_insensitive" => {}
            name => {
                let Some(method) = verb(name.trim_end_matches('f')) else {
                    continue;
                };
                let method = part(w, frame, at, method, Vec::new());
                let route = if name.ends_with('f') {
                    part(w, frame, at, "routef", args)
                } else {
                    let handler = args.pop().unwrap_or(Val::Unknown);
                    let path = part(w, frame, at, "route", args);
                    part(w, frame, at, "compose", vec![path, handler])
                };
                routes.push(part(w, frame, at, "compose", vec![method, route]));
            }
        }
    }
    before.push(part(w, frame, line, "choose", vec![Val::List(routes)]));
    joined(w, frame, line, before)
}

/// Actions of a controller, their methods and paths; `%` stands for the key.
const ACTIONS: &[(&str, &[&str], &str)] = &[
    ("index", &["GET"], ""),
    ("show", &["GET"], "/%"),
    ("add", &["GET"], "/add"),
    ("edit", &["GET"], "/%/edit"),
    ("create", &["POST"], ""),
    ("update", &["POST", "PUT"], "/%"),
    ("patch", &["PATCH"], "/%"),
    ("delete", &["DELETE"], "/%"),
    ("delete_all", &["DELETE"], ""),
];

/// The format of a key, from the type of the action's second parameter.
fn key_format(f: &Val, at: usize) -> Option<&'static str> {
    let Val::Fn(f) = f else { return None };
    Some(match f.params().get(at)?.ty.as_ref()?.simple() {
        "int" | "int32" => "%i",
        "int64" => "%d",
        "bool" => "%b",
        "double" => "%f",
        "Guid" => "%O",
        "uint64" => "%u",
        "string" => "%s",
        _ => return None,
    })
}

fn controller(w: &mut Web<'_>, frame: &Frame, list: &[Val]) -> Val {
    let list = words(w, list);
    let key = list.iter().find_map(|p| match p.name.as_str() {
        "subController" => key_format(&p.arg(1), 0),
        _ => key_format(&p.arg(0), 1),
    });
    let key = key.unwrap_or("%s");
    let mut routes = Vec::new();
    for p in &list {
        let at = p.line;
        if p.name == "subController" {
            if let Val::Str(path) = p.arg(0) {
                let path = Val::Str(format!("/{key}{path}"));
                routes.push(part(w, frame, at, "subRoutef", vec![path, p.arg(1)]));
            }
            continue;
        }
        let Some((name, methods, path)) = ACTIONS.iter().find(|a| a.0 == p.name) else {
            continue;
        };
        for method in *methods {
            let action = part(w, frame, at, "action", vec![p.arg(0)]);
            let full = Val::Str(path.replace('%', key));
            let route = if path.contains('%') {
                part(w, frame, at, "routef", vec![full, action])
            } else {
                let route = part(w, frame, at, "route", vec![full]);
                part(w, frame, at, "compose", vec![route, action])
            };
            let mut chain = vec![part(w, frame, at, method, Vec::new())];
            chain.extend(plugs(&list, name));
            chain.push(route);
            routes.push(joined(w, frame, at, chain));
        }
    }
    part(w, frame, 0, "choose", vec![Val::List(routes)])
}

/// Handlers that run before an action: `plug [All] requireLogin`.
fn plugs(list: &[Part], action: &str) -> Vec<Val> {
    let plain = action.replace('_', "");
    list.iter()
        .filter(|p| p.name == "plug")
        .filter(|p| {
            let named: Vec<String> = p.arg(0).items().iter().filter_map(Val::word).collect();
            let all = named.is_empty() || named.iter().any(|n| n == "All");
            all || named.iter().any(|n| n.eq_ignore_ascii_case(&plain))
        })
        .map(|p| p.arg(1))
        .collect()
}

#[cfg(test)]
mod tests {
    use crate::langs::oo::testing::*;

    #[test]
    fn routers_controllers_and_the_application() {
        let api = dotnet(&[(
            "src/Program.fs",
            r#"module Shop
open Saturn
open Giraffe

type Order = { Id: int }

let index ctx = task { return [ { Id = 1 } ] }

let orders = controller {
    index index
    show (fun ctx (id: int) -> task { return { Id = id } })
    delete (fun ctx (id: int) -> Controller.text ctx "gone")
}

let secured = pipeline {
    requires_authentication (challenge "Bearer")
}

let api = router {
    pipe_through secured
    get "/ping" (text "pong")
    getf "/hello/%s" (fun name -> text name)
    forward "/orders" orders
}

let web = router {
    get "/" (htmlString "hi")
    forward "/api" api
}

let app = application {
    use_router web
    url "http://0.0.0.0:8085"
}

run app
"#,
        )]);
        assert_eq!(
            api.lines(),
            [
                "DELETE /api/orders/{id}",
                "GET /",
                "GET /api/hello/{name}",
                "GET /api/orders",
                "GET /api/orders/{id}",
                "GET /api/ping",
            ]
        );
        assert_eq!(
            statuses(api.op("GET /api/orders/{id}")),
            ["200 application/json Order", "401"]
        );
        assert_eq!(auth(api.op("GET /api/ping")), "unknown");
        assert_eq!(auth(api.op("GET /")), "none");
    }
}
