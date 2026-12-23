//! Javalin: routes on the app, on `config.routes` and with the ApiBuilder.

use serde_json::json;

use super::servlet;
use crate::langs::oo::common::*;
use crate::langs::oo::eval::{CallIn, Frame, Target, Val, Vm};
use crate::langs::oo::handler::{mime_named, FORM, HTML, JSON, TEXT};
use crate::langs::oo::ir::Type;
use crate::langs::oo::routes::{text, Dialect, Guard, Kept, Origin, Web};
use crate::langs::oo::status::status_of;
use crate::model::{Place, Scheme};

const APP: &str = "javalin";
const CONFIG: &str = "javalin.config";
const CTX: &str = "javalin.ctx";
/// The settings of one folder of files, and a body that is being checked.
const FILES: &str = "javalin.files";
const CHECKED: &str = "javalin.checked";
const BUILDER: &str = "io.javalin.apibuilder";

pub(crate) struct Javalin;

impl Dialect for Javalin {
    fn packages(&self) -> &[&str] {
        &["io.javalin"]
    }

    fn triggers(&self) -> &[&str] {
        &[
            "get",
            "post",
            "put",
            "patch",
            "delete",
            "head",
            "options",
            "path",
            "crud",
            "routes",
            "apiBuilder",
            "addHttpHandler",
            "addHandler",
            "addEndpoint",
            "sse",
            "create",
            "before",
        ]
    }

    fn given(&self, w: &mut Web<'_>, ty: &Type, injected: bool) -> Option<Val> {
        let origin = if injected {
            Origin::Injected
        } else {
            Origin::Orphan
        };
        match ty.simple() {
            "Javalin"
            | "RoutesConfig"
            | "JavalinDefaultRoutingApi"
            | "JavalinDefaultRouting"
            | "RoutingApi" => Some(Val::Host(APP, w.node(APP, origin))),
            "JavalinConfig" => Some(Val::Host(CONFIG, w.node(APP, origin))),
            _ => None,
        }
    }

    fn member(&self, _w: &mut Web<'_>, _vm: &Vm<'_>, recv: &Val, name: &str) -> Option<Val> {
        match (recv, name) {
            (Val::Host(CONFIG, id), "routes") => Some(Val::Host(APP, *id)),
            (Val::Host(CONFIG, id), "staticFiles") => Some(Val::Host(FILES, *id)),
            (Val::Host(CONFIG, id), _) => Some(Val::Host(CONFIG, *id)),
            (Val::Host(APP, id), "cfg" | "unsafeConfig" | "unsafe") => Some(Val::Host(CONFIG, *id)),
            _ => None,
        }
    }

    fn set(
        &self,
        w: &mut Web<'_>,
        _vm: &Vm<'_>,
        frame: &Frame,
        to: &Target,
        val: &Val,
        line: u32,
    ) -> bool {
        match to {
            Target::Member(Val::Host(FILES, k), name) => {
                if let ("hostedPath", Val::Str(s)) = (name.as_str(), val) {
                    w.kept[*k].text = Some(s.clone());
                }
                true
            }
            Target::Member(Val::Host(CONFIG, id), name) => {
                match (name.as_str(), val) {
                    ("contextPath", Val::Str(s)) => w.nodes[*id].prefix.clone_from(s),
                    ("contextPath", _) => {
                        w.open_front(&frame.file(), line, "contextPath");
                    }
                    _ => {}
                }
                true
            }
            _ => false,
        }
    }

    fn call(&self, w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
        match c.recv {
            Some(Val::Host(APP, id)) => app(w, vm, frame, c, *id),
            Some(Val::Host(CONFIG, id)) => config(w, vm, frame, c, *id),
            Some(Val::Host(CTX, _)) => context(w, vm, c),
            Some(Val::Host(FILES, id)) => {
                // `staticFiles.add(files -> files.hostedPath = "/assets")`; without
                // that path the files stand beside the routes.
                let setup = c.last().filter(|v| v.is_fn() && c.name == "add")?;
                let k = w.keep(Kept::default());
                vm.invoke(w, setup, vec![(None, Val::Host(FILES, k))]);
                let below = w.kept[k].text.clone().filter(|p| p.len() > 1);
                if let Some(below) = below {
                    let spot = Spot {
                        frame,
                        node: *id,
                        line: c.line,
                    };
                    files(w, spot, &below);
                }
                Some(Val::Null)
            }
            Some(Val::Host(CHECKED, k)) => match (c.name, w.kept[*k].vals.first()) {
                ("get" | "getOrDefault" | "getOrNull" | "getOrThrow", Some(Val::Type(ty))) => {
                    Some(Val::Typed(ty.clone()))
                }
                _ => Some(Val::Host(CHECKED, *k)),
            },
            Some(_) if is_static(c, &["Javalin"]) => {
                if !c.name.starts_with("create") {
                    return None;
                }
                let node = w.node(APP, Origin::Made);
                if let Some(f) = c.args.iter().map(|(_, v)| v).find(|v| v.is_fn()) {
                    vm.invoke(w, f, vec![(None, Val::Host(CONFIG, node))]);
                }
                Some(Val::Host(APP, node))
            }
            None if frame.this.iter().any(|v| matches!(v, Val::Host(APP, _)))
                && (c.args.len() > 1 || verb(c.name).is_none())
                && !matches!(c.name, "path" | "crud") =>
            {
                // Inside `fun RoutesConfig.pages()` or `app.apply { }` its own
                // methods come before those of the builder.
                let id = frame
                    .this
                    .iter()
                    .rev()
                    .find_map(|v| host_id(Some(v), APP))?;
                app(w, vm, frame, c, id)
            }
            recv => {
                let builder = recv.is_none() && frame.scope.unit.imports_from(BUILDER)
                    || is_static(c, &["ApiBuilder"]);
                if !builder || !self.triggers().contains(&c.name) {
                    return None;
                }
                if c.name != "path" && c.name != "crud" && c.args.is_empty() {
                    return None;
                }
                let node = match w.scope.last() {
                    Some(node) => *node,
                    None => {
                        let node = w.node(APP, Origin::Orphan);
                        w.scope.push(node);
                        let out = app(w, vm, frame, c, node);
                        w.scope.pop();
                        return out;
                    }
                };
                app(w, vm, frame, c, node)
            }
        }
    }
}

fn config(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>, id: usize) -> Option<Val> {
    match c.name {
        "apiBuilder" | "accessManager" => app(w, vm, frame, c, id),
        "mount" => {
            vm.invoke(w, c.last()?, vec![(None, Val::Host(APP, id))]);
            Some(Val::Host(CONFIG, id))
        }
        "apply" | "also" | "let" | "run" => None,
        // A page with all routes: `enableRouteOverview("/routes")` or
        // `registerPlugin(new RouteOverviewPlugin("/routes"))`
        "enableRouteOverview" | "registerPlugin" | "addPlugin" => {
            let path = match c.arg(0) {
                Some(Val::Sym(s)) if s.name == "RouteOverviewPlugin" => match s.args.first() {
                    Some((_, Val::Str(path))) => Some(path.clone()),
                    None => Some("/routes".to_owned()),
                    _ => None,
                },
                Some(Val::Str(path)) if c.name == "enableRouteOverview" => Some(path.clone()),
                _ => None,
            };
            if let Some(path) = path {
                let mut page = route(w.op(id, "GET", &path, frame, c.line), &Val::Unknown);
                page.reading
                    .reply(Some(200), Some("text/html"), Some(text()));
                w.route(id, page);
            }
            Some(Val::Host(CONFIG, id))
        }
        // An extension of the program may add routes.
        _ if !vm.prog.functions(c.name, &frame.scope).is_empty() => None,
        // Settings of other parts; none of them adds a route.
        _ => Some(Val::Host(CONFIG, id)),
    }
}

fn app(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>, id: usize) -> Option<Val> {
    let me = Some(Val::Host(APP, id));
    let given = || vec![(None, Val::Host(CTX, 0))];
    let spot = Spot {
        frame,
        node: id,
        line: c.line,
    };
    match c.name {
        "routes" | "apiBuilder" => {
            w.scope.push(id);
            vm.invoke(w, c.last()?, Vec::new());
            w.scope.pop();
        }
        "path" => {
            let prefix = path_arg(w, frame, c, c.arg(0));
            let child = w.below(id, prefix);
            w.scope.push(child);
            vm.invoke(w, c.last()?, Vec::new());
            w.scope.pop();
        }
        "crud" => crud(w, vm, frame, c, id),
        "before" | "beforeMatched" => {
            let on = c.str(0).map(inside);
            let (reading, _) = w.handle(
                vm,
                c.args
                    .iter()
                    .map(|(_, v)| v)
                    .find(|v| !matches!(v, Val::Str(_)))?,
                None,
                given(),
            );
            if reading.words.contains("roles") {
                // It checks the roles each route states.
                w.schemes.extend(reading.login().1);
            } else {
                let guard = Guard::read(reading, on);
                if guard.matters() {
                    w.guard(id, guard);
                }
            }
        }
        "accessManager" => {
            let args = vec![
                (None, Val::Unknown),
                (None, Val::Host(CTX, 0)),
                (None, Val::Unknown),
            ];
            let (reading, _) = w.handle(vm, c.last()?, None, args);
            w.schemes.extend(reading.login().1);
        }
        "exception" => {
            let ty = type_arg(c)?;
            let args = vec![(None, Val::Typed(ty.clone())), (None, Val::Host(CTX, 0))];
            let (mut reading, _) = w.handle(vm, c.last()?, None, args);
            reading.finish(Some(200));
            w.catcher(&ty.name, reading.replies);
        }
        "sse" => {
            let path = path_arg(w, frame, c, c.arg(0));
            if let Some(path) = path {
                let mut route = route(w.op(id, "GET", &path, frame, c.line), c.arg(1)?);
                route
                    .reading
                    .reply(Some(200), Some("text/event-stream"), Some(text()));
                w.route(id, route);
            }
        }
        "addHttpHandler" | "addHandler" | "addEndpoint" => {
            // `addEndpoint(Endpoint.create(HandlerType.GET, "/x").handler(...))` is
            // read only in its plain form.
            let method = c.arg(0).and_then(method_of);
            let Some(method) = method else {
                let file = frame.file();
                w.need(
                    &file,
                    c.line,
                    c.name,
                    "The method of this route is worked out at run time.",
                );
                return me;
            };
            let path = path_arg(w, frame, c, c.arg(1))?;
            add(w, vm, spot, (&method, &path), c.arg(2)?, &rest(c, 3));
        }
        "after" | "afterMatched" | "error" | "start" | "stop" | "events" | "ws" | "wsBefore"
        | "wsAfter" | "wsException" | "updateConfig" | "attribute" | "jettyServer" | "port" => {}
        name => {
            let method = verb(name)?;
            // The ApiBuilder takes a handler without a path.
            let (path, at) = match c.arg(0) {
                Some(v)
                    if v.is_fn()
                        || matches!(v, Val::Obj(_) | Val::Sym(_))
                            && (c.args.len() == 1 || is_roles(c.arg(1))) =>
                {
                    (Some(String::new()), 0)
                }
                v => (path_arg(w, frame, c, v), 1),
            };
            if let Some(path) = path {
                add(w, vm, spot, (method, &path), c.arg(at)?, &rest(c, at + 1));
            }
        }
    }
    me
}

fn rest(c: &CallIn<'_>, from: usize) -> Vec<Val> {
    c.args
        .iter()
        .skip(from)
        .flat_map(|(_, v)| v.items())
        .collect()
}

fn add(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    spot: Spot<'_>,
    (method, path): (&str, &str),
    handler: &Val,
    given_roles: &[Val],
) {
    let (mut reading, _) = w.handle(vm, handler, None, vec![(None, Val::Host(CTX, 0))]);
    reading.finish(Some(200));
    register(
        w,
        spot,
        (method, &template(path)),
        handler,
        reading,
        roles(given_roles),
    );
}

/// `<rest>` is a parameter that may hold slashes.
fn template(path: &str) -> String {
    path.replace('<', "{").replace('>', "}")
}

/// `roles(ADMIN)` or `Set.of(ADMIN)` behind a handler that has no path.
fn is_roles(val: Option<&Val>) -> bool {
    matches!(val, Some(Val::Sym(s)) if matches!(s.name.as_str(), "roles" | "of" | "setOf" | "singleton"))
        || matches!(val, Some(Val::List(_)))
}

/// The five routes of a `CrudHandler`.
fn crud(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>, id: usize) {
    let (path, at) = match c.arg(0) {
        Some(Val::Str(s)) => (s.clone(), 1),
        // `path("users/{id}", () -> crud(handler))`.
        _ => (String::new(), 0),
    };
    let Some(handler) = c.arg(at) else { return };
    let given_roles = rest(c, at + 1);
    let one = template(&path);
    let all = one.rsplit_once('/').map_or("", |(head, _)| head).to_owned();
    let param = one
        .rsplit('/')
        .next()
        .unwrap_or("")
        .trim_matches(['{', '}'])
        .to_owned();
    if param.is_empty() {
        let file = frame.file();
        w.need(
            &file,
            c.line,
            "crud(...)",
            "The path of these routes is on another router.",
        );
        return;
    }
    for (name, method, path, by_id) in [
        ("getAll", "GET", &all, false),
        ("create", "POST", &all, false),
        ("getOne", "GET", &one, true),
        ("update", "PATCH", &one, true),
        ("delete", "DELETE", &one, true),
    ] {
        let Some(ty) = vm.type_of(handler) else {
            return;
        };
        let Some((func, _)) = vm.prog.find_method(&ty, name, if by_id { 2 } else { 1 }) else {
            continue;
        };
        let mut args = vec![(None, Val::Host(CTX, 0))];
        if by_id {
            args.push((None, Val::Typed(text_type())));
        }
        let call = vm.method_value(handler, &func);
        let mut route = route(w.op(id, method, path, frame, c.line), &call);
        let (mut reading, _) = w.handle(vm, &call, None, args);
        if by_id {
            reading.param(Place::Path, &param, text(), true);
        }
        reading.finish(Some(200));
        route.reading = reading;
        route.login = roles(&given_roles);
        w.route(id, route);
    }
}

fn context(w: &mut Web<'_>, vm: &Vm<'_>, c: &CallIn<'_>) -> Option<Val> {
    let first = c.arg(0);
    let ty = type_arg(c);
    let me = Some(Val::Host(CTX, 0));
    Some(match c.name {
        "pathParam" => w.value(Place::Path, first, None, true),
        "pathParamAsClass" => w.value(Place::Path, first, ty.as_ref(), true),
        "queryParam" => w.value(Place::Query, first, None, false),
        "queryParams" => w.value(Place::Query, first, Some(&list_of_text()), false),
        "queryParamAsClass" => w.value(Place::Query, first, ty.as_ref(), false),
        "queryParamsAsClass" => {
            let list = Type::array(ty.unwrap_or_else(text_type));
            w.value(Place::Query, first, Some(&list), false)
        }
        "header" if c.args.len() == 1 => w.value(Place::Header, first, None, false),
        "headerAsClass" => w.value(Place::Header, first, ty.as_ref(), false),
        "cookie" if c.args.len() == 1 && matches!(first, Some(Val::Str(_))) => {
            w.value(Place::Cookie, first, None, false)
        }
        "formParam" | "formParamAsClass" => w.form_value(first, ty.as_ref()),
        "formParams" => w.form_value(first, Some(&list_of_text())),
        "uploadedFile" | "uploadedFiles" => {
            if let (Some(name), Some(now)) = (c.str(0), w.now()) {
                now.form_field(name, json!({"type": "string", "format": "binary"}), false);
            }
            Val::Typed(Type::plain("UploadedFile"))
        }
        "formParamMap" => {
            if let Some(now) = w.now() {
                now.body(FORM, json!({"type": "object"}), true);
            }
            Val::Unknown
        }
        "bodyValidator" => {
            let ty = ty?;
            w.typed_body(JSON, &ty, true);
            Val::Host(
                CHECKED,
                w.keep(Kept {
                    vals: vec![Val::Type(ty)],
                    ..Kept::default()
                }),
            )
        }
        "bodyAsClass" | "bodyStreamAsClass" => match ty {
            Some(ty) => w.typed_body(JSON, &ty, true),
            None => w.raw_body(),
        },
        "body" | "bodyAsBytes" | "bodyInputStream" => w.raw_body(),
        "basicAuthCredentials" => {
            let now = w.now()?;
            now.keys.push(Scheme::Header("Authorization".to_owned()));
            now.words.insert("basic".to_owned());
            Val::Unknown
        }
        "routeRoles" => {
            w.now()?.words.insert("roles".to_owned());
            Val::Unknown
        }
        "sessionAttribute" | "consumeSessionAttribute" => {
            servlet::session_read(w);
            Val::Unknown
        }
        "req" => Val::Host(servlet::REQUEST, 0),
        "res" => Val::Host(servlet::RESPONSE, 0),
        "status" if first.is_some() => {
            w.now()?.status_from(first);
            return me;
        }
        "contentType" if first.is_some() => {
            if let Some(m) = first.and_then(Val::word).and_then(|m| mime_named(&m)) {
                w.now()?.mime(&m);
            }
            return me;
        }
        "json" | "jsonStream" | "writeJsonStream" => {
            w.send_value(vm, first?, 200, Some(JSON));
            return me;
        }
        "result" | "writeSeekableStream" => {
            let (schema, mime) = crate::langs::oo::answers::body_schema(&w.schemas, vm, first?);
            let mime = if mime == JSON { TEXT.to_owned() } else { mime };
            w.now()?.send(200, &mime, schema);
            return me;
        }
        "html" | "render" => {
            w.now()?.send(200, HTML, text());
            return me;
        }
        "redirect" => {
            let status = c.arg(1).and_then(status_of).unwrap_or(302);
            let now = w.now()?;
            now.status(Some(status));
            // Its body is the word "Redirected".
            now.send(status, TEXT, text());
            return me;
        }
        "future" | "async" => {
            let val = vm.invoke(w, c.last()?, Vec::new());
            // A supplier may only give the future of a call.
            if let Val::Fn(_) = &val {
                vm.invoke(w, &val, Vec::new());
            }
            return me;
        }
        "header" | "cookie" | "removeCookie" | "attribute" | "skipRemainingHandlers" => return me,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::langs::oo::routes::Login;
    use crate::langs::oo::testing::*;

    #[test]
    fn routes_on_the_app_and_in_groups() {
        let api = java(&[(
            "src/main/java/a/App.java",
            r#"
package a;
import io.javalin.Javalin;
import static io.javalin.apibuilder.ApiBuilder.*;

public class App {
    record Order(long id, String note) {}
    static final String BASE = "/orders";
    public static void main(String[] args) {
        Javalin app = Javalin.create(config -> {
            config.router.contextPath = "/shop";
            config.router.apiBuilder(() -> {
                path(BASE, () -> {
                    get(App::list);
                    post(App::create, Role.CLERK);
                    path("{id}", () -> delete(ctx -> ctx.status(204)));
                });
            });
        }).start(7070);
        app.get("/files/<path>", ctx -> ctx.result("x"));
    }
    static void list(io.javalin.http.Context ctx) {
        int page = Integer.parseInt(ctx.queryParam("page"));
        ctx.json(java.util.List.of(new Order(1, "a")));
    }
    static void create(io.javalin.http.Context ctx) {
        Order order = ctx.bodyAsClass(Order.class);
        if (order.note() == null) {
            throw new BadRequestResponse("note");
        }
        ctx.status(201).json(order);
    }
}
"#,
        )]);
        assert_eq!(
            api.lines(),
            [
                "DELETE /shop/orders/{id}",
                "GET /shop/files/{path}",
                "GET /shop/orders",
                "POST /shop/orders",
            ]
        );
        let list = api.op("GET /shop/orders");
        assert_eq!(params(list), ["query page integer"]);
        assert_eq!(statuses(list), ["200 application/json array"]);
        let create = api.op("POST /shop/orders");
        assert_eq!(body(create), "application/json Order!");
        assert_eq!(
            statuses(create),
            [
                "201 application/json Order",
                "400 text/plain string",
                "400 application/json object"
            ]
        );
        assert!(matches!(create.auth, crate::model::Auth::Unknown));
        assert_eq!(statuses(api.op("DELETE /shop/orders/{id}")), ["204"]);
    }

    #[test]
    fn a_filter_that_turns_people_away_is_a_login() {
        let api = java(&[(
            "src/main/java/a/App.java",
            r#"
package a;
import io.javalin.Javalin;

public class App {
    public static void main(String[] args) {
        var app = Javalin.create();
        app.before("/admin/*", ctx -> {
            String header = ctx.header("Authorization");
            if (header == null || !header.startsWith("Bearer ")) {
                throw new UnauthorizedResponse();
            }
        });
        app.get("/admin/users", ctx -> ctx.json("x"));
        app.get("/open", ctx -> ctx.result("x"));
        app.exception(IllegalStateException.class, (e, ctx) -> ctx.status(409));
        app.post("/open", ctx -> { throw new IllegalStateException("x"); });
    }
}
"#,
        )]);
        assert_eq!(auth(api.op("GET /admin/users")), "bearer");
        assert_eq!(auth(api.op("GET /open")), "none");
        assert_eq!(statuses(api.op("POST /open")), ["409"]);
    }

    #[test]
    fn a_router_nobody_mounts_is_reported() {
        let api = java(&[(
            "src/main/java/a/Lost.java",
            r#"
package a;
import io.javalin.Javalin;

public class Lost {
    public void routes(Javalin app) {
        app.get("/lost", ctx -> ctx.result("x"));
    }
}
"#,
        )]);
        assert!(api.lines().is_empty());
        assert_eq!(api.needs(), ["src/main/java/a/Lost.java:7"]);
    }

    #[test]
    fn roles_for_everybody_are_no_login() {
        assert_eq!(roles(&[Val::Str("ANYONE".to_owned())]), Some(Login::Open));
        assert_eq!(roles(&[]), None);
    }
}
