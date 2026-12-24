//! Micronaut controllers and routes added by a `RouteBuilder`.

use std::rc::Rc;

use serde_json::json;

use super::docs;
use super::Builds;
use crate::langs::oo::annotated::*;
use crate::langs::oo::answers::{answers, Style};
use crate::langs::oo::common::*;
use crate::langs::oo::eval::{CallIn, Frame, Val, Vm};
use crate::langs::oo::handler::{untold, Reading, FORM, JSON, MULTIPART};
use crate::langs::oo::ir::*;
use crate::langs::oo::program::Program;
use crate::langs::oo::room::Inside;
use crate::langs::oo::routes::{join, Dialect, Login, Origin, Rule, Web};
use crate::langs::oo::schema::{is_file, unwrap};
use crate::langs::oo::status::status_of;
use crate::langs::oo::text::header_case;
use crate::model::{Place, Scheme};

const NAME: &str = "micronaut";

const VERBS: &[(&str, &str)] = &[
    ("Get", "GET"),
    ("Post", "POST"),
    ("Put", "PUT"),
    ("Delete", "DELETE"),
    ("Patch", "PATCH"),
    ("Head", "HEAD"),
    ("Options", "OPTIONS"),
    ("Trace", "TRACE"),
    ("CustomHttpMethod", ""),
];

const GIVEN: &[&str] = &[
    "HttpHeaders",
    "HttpParameters",
    "Cookies",
    "Session",
    "Authentication",
    "Principal",
    "ServerAuthentication",
    "Locale",
    "BasicAuth",
    "HttpMethod",
    "Continuation",
    "ServerCookie",
    "PropagatedContext",
    "ConversionContext",
];

pub(crate) fn base(prog: &Program, file: &str) -> Option<String> {
    prog.config.first(
        file,
        &[
            "micronaut.server.context-path",
            "micronaut.server.contextPath",
        ],
    )
}

/// `class Routes extends DefaultRouteBuilder { GET("/x", controller, "method") }`
pub(crate) struct Builder;

const PARENTS: &[&str] = &["DefaultRouteBuilder"];

impl Dialect for Builder {
    fn packages(&self) -> &[&str] {
        &["io.micronaut.web.router"]
    }

    fn triggers(&self) -> &[&str] {
        &["GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS"]
    }

    fn call(&self, w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
        let method = verb(c.name).filter(|_| c.name == c.name.to_uppercase())?;
        let on = frame.this.iter().rev().find_map(|v| match v {
            Val::Obj(o) if vm.prog.ancestor(&o.class, PARENTS).is_some() => Some(()),
            _ => None,
        });
        on.filter(|()| c.recv.is_none())?;
        // Unlike a controller's, these paths do not get the context path.
        let node = w.node(NAME, Origin::Made);
        w.nodes[node].bare = true;
        let path = path_arg(w, frame, c, c.arg(0))?;
        let ty = c.arg(1).and_then(|v| match v {
            Val::Type(t) => Some(t.clone()),
            other => vm.type_of(other),
        });
        let found = ty.as_ref().and_then(|t| {
            let class = vm.prog.class(&t.name)?;
            let name = c.str(2)?;
            let (func, at) = vm.prog.find_method(t, name, 0)?;
            Some((Rc::clone(class), func, at))
        });
        let Some((class, func, at)) = found else {
            let spot = Spot {
                frame,
                node,
                line: c.line,
            };
            let mut reading = Reading::new();
            reading.replies.push(untold(Some(200)));
            register(w, spot, (method, &path), &Val::Unknown, reading, None);
            return Some(Val::Unknown);
        };
        let action = Action {
            told: Rc::clone(&func),
            scope: vm.prog.func_scope(&func)?,
            func,
            ty: at,
        };
        let own = action.annos(vm);
        add(w, vm, node, &class, &action, (method, &path, &own));
        Some(Val::Unknown)
    }
}

pub(crate) fn read(w: &mut Web<'_>, vm: &Vm<'_>, builds: &Builds) {
    if !vm.prog.uses(&["io.micronaut"]) {
        return;
    }
    docs::schemes(w, vm);
    security(w, vm, builds);
    let node = w.node(NAME, Origin::Made);
    statics(w, vm, node);
    for class in vm.prog.all_classes() {
        if class.is_abstract() || class.fq.contains('#') || class.kind == Kind::Annotation {
            continue;
        }
        let Some(scope) = vm.prog.scope_of(&class) else {
            continue;
        };
        catchers(w, vm, &class);
        let annos = expand(vm, &class.annos, &scope);
        let Some(top) =
            anno(&annos, "Controller").filter(|_| scope.unit.imports_from("io.micronaut"))
        else {
            continue;
        };
        let prefix = match texts(vm, top.value().or_else(|| top.get("uri")), &scope) {
            Ok(p) => p.first().cloned().unwrap_or_default(),
            Err(line) => {
                w.need(
                    &class.file,
                    line,
                    &class.name,
                    "The path of this controller is worked out at run time.",
                );
                continue;
            }
        };
        for action in actions(vm, &class, &|a| verb_of(a).is_some()) {
            let own = action.annos(vm);
            let Some((a, method)) = verb_of(&own) else {
                continue;
            };
            let custom = a.get("method").and_then(|e| vm.text(e, &action.scope));
            let method = if method.is_empty() {
                custom.unwrap_or_default()
            } else {
                method.to_owned()
            };
            let given = a.first_of(&["uris", "uri"]).or_else(|| a.value());
            let Ok(mut paths) = texts(vm, given, &action.scope) else {
                let reason = "The path of this route is worked out at run time.";
                w.need(
                    &action.told.file,
                    action.told.line,
                    &action.func.name,
                    reason,
                );
                continue;
            };
            if paths.is_empty() {
                paths.push(String::new());
            }
            for path in paths {
                let root = prefix.trim_end_matches('/');
                let rest = if path == "/" && !root.is_empty() {
                    String::new()
                } else {
                    slashed(&path)
                };
                let full = format!("{root}{rest}");
                add(w, vm, node, &class, &action, (&method, &full, &own));
            }
        }
    }
}

/// Folders of files: `micronaut.router.static-resources.<name>.mapping`.
fn statics(w: &mut Web<'_>, vm: &Vm<'_>, node: usize) {
    let mapping = |key: &str| {
        key.starts_with("micronaut.router.static-resources.") && key.ends_with(".mapping")
    };
    for (file, line, pattern) in vm.prog.config.places(&mapping) {
        // Everything not mapped otherwise is not a route of its own.
        if pattern.trim_matches(['/', '*']).is_empty() {
            continue;
        }
        files_set(w, node, (&file, line), &pattern);
    }
}

/// A slash between the controller's path and the method's, unless the template
/// brings its own.
fn slashed(path: &str) -> String {
    let own = ["/", "{/", "{?", "{&", "{.", "{#"];
    if path.is_empty() || own.iter().any(|p| path.starts_with(p)) {
        path.to_owned()
    } else {
        format!("/{path}")
    }
}

fn verb_of(annos: &[Anno]) -> Option<(&Anno, &'static str)> {
    annos.iter().find_map(|a| {
        VERBS
            .iter()
            .find(|(n, _)| *n == a.name)
            .map(|(_, m)| (a, *m))
    })
}

/// A URI template split into its path and the names in its query.
fn template(raw: &str) -> (String, Vec<String>) {
    let mut path = String::new();
    let mut query = Vec::new();
    let mut rest = raw;
    while let Some(at) = rest.find('{') {
        path.push_str(&rest[..at]);
        let mut depth = 0;
        let end = rest[at..].char_indices().find_map(|(i, c)| {
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
            (depth == 0).then_some(at + i)
        });
        let Some(end) = end else { break };
        let inner = &rest[at + 1..end];
        rest = &rest[end + 1..];
        let kind = inner.chars().next().unwrap_or(' ');
        // The length or expression behind the name says nothing of the path.
        let names = |text: &str| -> Vec<String> {
            let head = text.split(':').next().unwrap_or(text);
            head.split(',')
                .map(|n| n.trim_end_matches(['*', '?']).trim().to_owned())
                .collect()
        };
        match kind {
            '?' | '&' => query.extend(names(&inner[1..])),
            '#' => {}
            '/' => {
                for name in names(&inner[1..]) {
                    path.push_str(&format!("/{{{name}}}?"));
                }
            }
            '.' => {
                for name in names(&inner[1..]) {
                    path.push_str(&format!(".{{{name}}}"));
                }
            }
            '+' => path.push_str(&format!("{{{}}}", names(&inner[1..]).join(","))),
            _ => path.push_str(&format!("{{{}}}", names(inner).join(","))),
        }
    }
    path.push_str(rest);
    (join("", &path), query)
}

fn add(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    node: usize,
    class: &Rc<Class>,
    action: &Action,
    (method, raw, own): (&str, &str, &[Anno]),
) {
    let scope = &action.scope;
    let (path, query) = template(raw);
    let class_scope = vm.prog.scope_of(class).unwrap_or_else(|| scope.clone());
    let class_annos = expand(vm, &class.annos, &class_scope);
    let verb = verb_of(own).map(|(a, _)| a);
    let media = |key: &str, anno_name: &str| {
        let on_verb = verb
            .map(|a| mimes(vm, a.get(key), scope))
            .unwrap_or_default();
        if !on_verb.is_empty() {
            return on_verb;
        }
        let a = anno(own, anno_name).or_else(|| anno(&class_annos, anno_name));
        a.map(|a| mimes(vm, a.value(), scope)).unwrap_or_default()
    };
    let consumes = media("consumes", "Consumes");
    let mut produces = media("produces", "Produces");
    if produces.is_empty() {
        // `processes` stands for both.
        let both = verb.map(|a| mimes(vm, a.get("processes"), scope));
        produces = both.unwrap_or_default();
    }
    let names = crate::langs::oo::common::path_names(&path);
    let mut reading = Reading::new();
    let at = At {
        path: &names,
        query: &query,
        consumes: &consumes,
        body: matches!(method, "POST" | "PUT" | "PATCH" | "DELETE" | "OPTIONS"),
    };
    for g in action.params(vm) {
        parameter(w, vm, &mut reading, &g, &at);
    }
    let returns = action.returns(vm);
    let void = matches!(
        unwrap(&returns).simple(),
        "void" | "Void" | "Unit" | "Completable"
    ) || (returns.simple() == "Mono"
        && returns.arg(0).is_some_and(|t| t.simple() == "Void"));
    let status = anno(own, "Status")
        .and_then(|a| status_of(&vm.constant(a.value()?, scope)))
        .unwrap_or(200);
    let style = Style {
        status,
        text: JSON,
        // A missing value is answered with 404.
        nothing: Some(if void { status } else { 404 }),
        absent: Some(404),
    };
    let (mut reading, _) = run(w, vm, class, action, reading, style);
    let maybe = unwrap(&returns).nullable || has_anno(own, &["Nullable"]);
    if maybe && !reading.replies.iter().any(|r| r.status == Some(404)) {
        reading.replies.push(untold(Some(404)));
    }
    if let Some(mime) = produces.first() {
        for r in &mut reading.replies {
            let good = r.status.is_none_or(|s| (200..300).contains(&s));
            if good && (r.schema.is_some() || r.unknown) {
                r.mime = Some(mime.clone());
            }
        }
    }
    let mut route = method_route(w, node, class, action, (method, &path));
    route.reading = reading;
    route.login =
        login_of(vm, own, scope, true).or_else(|| login_of(vm, &class_annos, scope, true));
    docs::state(w, vm, scope, (own, &class_annos), &mut route);
    w.route(node, route);
}

struct At<'a> {
    path: &'a [String],
    query: &'a [String],
    consumes: &'a [String],
    /// Whether arguments without an annotation come from the body.
    body: bool,
}

fn parameter(w: &mut Web<'_>, vm: &Vm<'_>, reading: &mut Reading, g: &Given, at: &At<'_>) {
    if docs::is_hidden(&g.annos) {
        return;
    }
    let needed = |a: &Anno| !g.is_optional() && a.get("defaultValue").is_none();
    for a in &g.annos {
        let stated = a
            .first_of(&["name"])
            .or_else(|| a.value())
            .and_then(Expr::as_str);
        let stated = stated.filter(|n| !n.is_empty());
        let plain = stated.clone().unwrap_or_else(|| g.name.clone());
        let (place, name) = match a.name.as_str() {
            "PathVariable" => (Place::Path, plain),
            "QueryValue" => (Place::Query, plain),
            "Header" => (
                Place::Header,
                stated.unwrap_or_else(|| header_case(&g.name)),
            ),
            "CookieValue" => (Place::Cookie, plain),
            "Body" => {
                match stated {
                    // `@Body("name")` takes one property.
                    Some(name) => field(w, reading, &name, g, at),
                    None => add_body(w, reading, &g.ty, at.consumes, needed(a)),
                }
                return;
            }
            "Part" => {
                reading.form_field(&plain, param_schema(w, g), needed(a));
                multipart(reading);
                return;
            }
            "RequestBean" => {
                request_bean(w, vm, reading, &g.ty, at);
                return;
            }
            "RequestAttribute" | "Value" | "SessionValue" => return,
            _ => continue,
        };
        add_param(w, reading, place, &name, g, needed(a));
        return;
    }
    let ty = unwrap(&g.ty);
    match ty.simple() {
        "HttpRequest" => {
            if let Some(body) = ty
                .arg(0)
                .filter(|t| !matches!(t.simple(), "*" | "Object" | "Any" | ""))
            {
                add_body(w, reading, body, at.consumes, true);
            }
            return;
        }
        "Pageable" => {
            for (name, ty) in [
                ("page", Type::plain("int")),
                ("size", Type::plain("int")),
                ("sort", list_of_text()),
            ] {
                reading.param(Place::Query, name, w.schemas.of(&ty), false);
            }
            return;
        }
        name if GIVEN.contains(&name) => return,
        _ => {}
    }
    let must = !g.is_optional();
    if at.path.contains(&g.name) {
        add_param(w, reading, Place::Path, &g.name, g, true);
    } else if at.query.contains(&g.name) || !at.body {
        add_param(w, reading, Place::Query, &g.name, g, must);
    } else {
        field(w, reading, &g.name, g, at);
    }
}

/// One property of the body, taken by the name of an argument.
fn field(w: &Web<'_>, reading: &mut Reading, name: &str, g: &Given, at: &At<'_>) {
    let schema = param_schema(w, g);
    let form = at.consumes.iter().any(|m| m == FORM || m == MULTIPART) || is_file(&g.ty);
    if form {
        reading.form_field(name, schema, !g.is_optional());
        if is_file(&g.ty) || at.consumes.iter().any(|m| m == MULTIPART) {
            multipart(reading);
        }
        return;
    }
    reading.json_field(name, schema);
    if g.is_optional() {
        return;
    }
    if let Some(body) = reading.bodies.iter_mut().find(|b| b.mime == JSON) {
        let mut list = body.schema["required"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        list.push(json!(name));
        body.schema["required"] = json!(list);
    }
}

fn multipart(reading: &mut Reading) {
    if let Some(b) = reading.bodies.iter_mut().find(|b| b.mime == FORM) {
        b.mime = MULTIPART.to_owned();
    }
}

/// `@RequestBean`: every property says itself where it comes from.
fn request_bean(w: &mut Web<'_>, vm: &Vm<'_>, reading: &mut Reading, ty: &Type, at: &At<'_>) {
    for (class, of) in vm.prog.lineage(ty) {
        let Some(scope) = vm.prog.scope_of(&class) else {
            continue;
        };
        let Some(_inside) = Inside::enter(&class) else {
            continue;
        };
        let bound = Program::bind(&class, &of);
        for f in class.fields.iter().filter(|f| !f.is("static")) {
            let g = Given {
                name: f.name.clone(),
                ty: f
                    .ty
                    .as_ref()
                    .map(|t| vm.prog.resolve(t, &scope, &bound))
                    .unwrap_or_default(),
                annos: f.annos.clone(),
                has_default: class.tongue == Tongue::Kotlin && f.optional,
            };
            parameter(w, vm, reading, &g, at);
        }
    }
}

/// `@Error` methods and `ExceptionHandler` beans.
fn catchers(w: &mut Web<'_>, vm: &Vm<'_>, class: &Rc<Class>) {
    let style = Style {
        status: 200,
        text: JSON,
        nothing: None,
        absent: None,
    };
    for action in actions(vm, class, &|a| has_anno(a, &["Error"])) {
        let own = action.annos(vm);
        let Some(a) = anno(&own, "Error") else {
            continue;
        };
        let mut types = class_args(
            vm,
            a.first_of(&["exception"]).or_else(|| a.value()),
            &action.scope,
        );
        // For a status nobody threw there is no route to tell of.
        if types.is_empty() && a.get("status").is_none() {
            types = action
                .params(vm)
                .into_iter()
                .map(|g| g.ty)
                .filter(|t| t.simple().ends_with("Exception") || t.simple() == "Throwable")
                .collect();
        }
        let global = a
            .get("global")
            .is_some_and(|e| matches!(&*e.ex, Ex::Bool(true)));
        let within = if global { "" } else { class.fq.as_str() };
        let status = anno(&own, "Status")
            .and_then(|a| status_of(&vm.constant(a.value()?, &action.scope)))
            .unwrap_or(200);
        let (reading, _) = run(
            w,
            vm,
            class,
            &action,
            Reading::new(),
            Style { status, ..style },
        );
        for ty in types {
            w.catcher_in(within, &ty.name, reading.replies.clone());
        }
    }
    let Some(ty) = vm
        .prog
        .ancestor(class, &["ExceptionHandler"])
        .and_then(|t| t.arg(0).cloned())
    else {
        return;
    };
    let on = Type::plain(&class.fq);
    if let Some((func, _)) = vm.prog.find_method(&on, "handle", 2) {
        let this = Val::Obj(vm.injected(class, on));
        let args = vec![(None, Val::Unknown), (None, Val::Typed(ty.clone()))];
        let (mut reading, val) = w.handle_method(vm, &func, this, args);
        for reply in answers(&w.schemas, vm, &val, style) {
            reading.answer(reply);
        }
        w.catcher(&ty.name, reading.replies);
    }
}

/// Micronaut Security asks for a login everywhere a rule does not say otherwise.
fn security(w: &mut Web<'_>, vm: &Vm<'_>, builds: &Builds) {
    let config = &vm.prog.config;
    let mut rules: Vec<(String, Rule)> = Vec::new();
    for (module, key, value) in config.below("micronaut.security.intercept-url-map[") {
        let Some((n, field)) = key.split_once("].") else {
            continue;
        };
        let id = format!("{module} {n:0>4}");
        if !rules.iter().any(|(i, _)| *i == id) {
            let rule = Rule {
                list: usize::MAX,
                methods: Vec::new(),
                paths: Vec::new(),
                within: Vec::new(),
                login: Login::Need(Vec::new()),
            };
            rules.push((id.clone(), rule));
        }
        let Some((_, rule)) = rules.iter_mut().find(|(i, _)| *i == id) else {
            continue;
        };
        match field.split('[').next().unwrap_or(field) {
            "pattern" => rule.paths.push(value),
            "http-method" => rule.methods.push(value.to_uppercase()),
            "access" if value == "isAnonymous()" => rule.login = Login::Open,
            _ => {}
        }
    }
    rules.sort_by(|a, b| a.0.cmp(&b.0));
    rules.retain(|(_, r)| !r.paths.is_empty());
    w.rules.extend(rules.into_iter().map(|(_, r)| r));
    let present = vm.prog.uses(&["io.micronaut.security"]) || builds.any("micronaut-security");
    let off = config
        .below("micronaut.security.enabled")
        .iter()
        .any(|(_, rest, v)| rest.is_empty() && v == "false");
    if !present || off {
        return;
    }
    w.rules.push(Rule {
        list: usize::MAX,
        methods: Vec::new(),
        paths: Vec::new(),
        within: Vec::new(),
        login: Login::Need(Vec::new()),
    });
    let kind = config
        .below("micronaut.security.authentication")
        .into_iter()
        .find(|(_, rest, _)| rest.is_empty())
        .map(|(_, _, v)| v);
    let scheme = match kind.as_deref() {
        Some("bearer" | "idtoken") => Scheme::Bearer,
        Some("cookie") => Scheme::Cookie("JWT".to_owned()),
        Some("session") => Scheme::Cookie("SESSION".to_owned()),
        _ if builds.any("micronaut-security-jwt") => Scheme::Bearer,
        _ => Scheme::Basic,
    };
    if !w.schemes.contains(&scheme) {
        w.schemes.push(scheme);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::langs::oo::testing::*;

    #[test]
    fn templates_split_into_path_and_query() {
        assert_eq!(
            template("/a/{id:4}{?max,offset*}"),
            (
                "/a/{id}".to_owned(),
                vec!["max".to_owned(), "offset".to_owned()]
            )
        );
        assert_eq!(template("/a{/b}").0, "/a/{b}?");
        assert_eq!(template("/f/{+path}").0, "/f/{path}");
    }

    #[test]
    fn controllers_bind_arguments_by_name() {
        let api = java(&[(
            "src/main/java/a/Pears.java",
            r#"
package a;
import io.micronaut.core.annotation.Nullable;
import io.micronaut.http.*;
import io.micronaut.http.annotation.*;
import java.util.*;

record Pear(long id, String name) {}

@Controller("/pears")
public class Pears {
    @Get("{?max,offset}")
    List<Pear> all(@Nullable Integer max, @QueryValue(defaultValue = "0") int offset) { return List.of(); }

    @Get("/{id}")
    Optional<Pear> one(Long id) { return Optional.empty(); }

    @Post
    HttpResponse<Pear> add(@Body Pear pear) { return HttpResponse.created(pear); }

    @Put("/{id}/name")
    @Status(HttpStatus.ACCEPTED)
    void rename(Long id, String name, @Header String userAgent) {}
}
"#,
        )]);
        assert_eq!(
            api.lines(),
            [
                "GET /pears",
                "GET /pears/{id}",
                "POST /pears",
                "PUT /pears/{id}/name"
            ]
        );
        assert_eq!(
            params(api.op("GET /pears")),
            ["query max integer", "query offset integer"]
        );
        assert_eq!(
            statuses(api.op("GET /pears/{id}")),
            ["200 application/json Pear", "404 ?"]
        );
        assert_eq!(
            statuses(api.op("POST /pears")),
            ["201 application/json Pear"]
        );
        let rename = api.op("PUT /pears/{id}/name");
        assert_eq!(
            params(rename),
            ["header User-Agent string!", "path id integer!"]
        );
        assert_eq!(body(rename), "application/json object!");
        assert_eq!(statuses(rename), ["202"]);
    }

    #[test]
    fn a_route_builder_names_controller_methods() {
        let api = java(&[(
            "src/main/java/a/Routes.java",
            r#"
package a;
import io.micronaut.context.ExecutionHandleLocator;
import io.micronaut.web.router.DefaultRouteBuilder;
import jakarta.inject.*;

@Singleton
public class Routes extends DefaultRouteBuilder {
    Routes(ExecutionHandleLocator locator) { super(locator); }

    @Inject
    void quinces(Quinces quinces) { GET("/quinces/{name}", quinces, "one", String.class); }
}

@Singleton
class Quinces { String one(String name) { return name; } }
"#,
        )]);
        assert_eq!(api.lines(), ["GET /quinces/{name}"]);
        assert_eq!(params(api.op("GET /quinces/{name}")), ["path name string!"]);
    }
}
