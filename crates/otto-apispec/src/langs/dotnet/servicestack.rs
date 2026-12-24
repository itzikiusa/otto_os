//! ServiceStack: routes are written on the request classes, services answer them
//! with methods named after HTTP methods.

use std::rc::Rc;

use serde_json::{json, Value};

use super::controllers::filters;
use super::http::*;
use crate::langs::oo::annotated::*;
use crate::langs::oo::answers::Style;
use crate::langs::oo::common::verb;
use crate::langs::oo::eval::{Frame, Val, Vm};
use crate::langs::oo::handler::{with_body, Reading, JSON, MULTIPART};
use crate::langs::oo::ir::*;
use crate::langs::oo::program::{Program, Scope};
use crate::langs::oo::routes::{response_status, Login, Origin, Route, Web};
use crate::langs::oo::schema::{constrained, is_file, unwrap};
use crate::model::{object_schema, Place, Scheme};

const NAME: &str = "servicestack";

/// A route of a request class; no methods stand for all of them.
#[derive(Debug, Clone, PartialEq)]
struct Way {
    path: String,
    methods: Vec<String>,
    line: u32,
    file: String,
}

/// What the setup of the host says.
#[derive(Default)]
struct Setup {
    /// Routes added in code, with the class they are for.
    routes: Vec<(String, Way)>,
    prefix: String,
    schemes: Vec<Scheme>,
    /// Classes that get a route whose path is not known.
    unclear: Vec<String>,
    /// `options.MapEndpoints()`: the routes are endpoints of ASP.NET Core, and
    /// one without a method gets a single one.
    endpoints: bool,
}

/// A method of a service, by its HTTP method.
struct Answer {
    method: String,
    class: Rc<Class>,
    action: Action,
}

pub(crate) fn read(w: &mut Web<'_>, vm: &Vm<'_>) {
    if !vm.prog.uses(&["ServiceStack"]) {
        return;
    }
    let setup = setup(w, vm);
    let services = services(vm);
    let mut node = None;
    for class in vm.prog.all_classes() {
        if class.is("abstract") || class.kind == Kind::Interface {
            continue;
        }
        let answers: Vec<&Answer> = services
            .iter()
            .filter(|(fq, _)| *fq == class.fq)
            .map(|(_, a)| a)
            .collect();
        let auto = automatic(vm, &class);
        if answers.is_empty() && auto.is_none() {
            // Another framework's `[Route]`, or a request nobody answers.
            continue;
        }
        let node = match node {
            Some(node) => node,
            None => {
                let made = w.node(NAME, Origin::Made);
                w.nodes[made].prefix.clone_from(&setup.prefix);
                errors(w);
                w.note(
                    "ServiceStack also answers every request class at /api/{name} and at \
                     /json/reply/{name}; only the routes written in the code are listed, and that \
                     address for a class without one.",
                );
                for scheme in &setup.schemes {
                    if !w.schemes.contains(scheme) {
                        w.schemes.push(scheme.clone());
                    }
                }
                node = Some(made);
                made
            }
        };
        request(w, vm, node, &class, &answers, auto.as_ref(), &setup);
    }
}

/// Exceptions the framework turns into a status of its own.
fn errors(w: &mut Web<'_>) {
    for (ty, status) in [
        ("ArgumentException", 400),
        ("ArgumentNullException", 400),
        ("ValidationException", 400),
        ("ValidationError", 400),
        ("SerializationException", 400),
        ("AuthenticationException", 401),
        ("UnauthorizedAccessException", 403),
        ("FileNotFoundException", 404),
        ("NotImplementedException", 405),
        ("NotSupportedException", 405),
        ("OptimisticConcurrencyException", 409),
    ] {
        w.catcher(ty, vec![with_body(Some(status), JSON, response_status())]);
    }
}

fn is_routes(e: &Expr) -> bool {
    match &*e.ex {
        Ex::Name(n) | Ex::Member(_, n) => n == "Routes",
        Ex::Call(c) if c.name == "Add" => c.recv.as_ref().is_some_and(is_routes),
        _ => false,
    }
}

fn setup(w: &mut Web<'_>, vm: &Vm<'_>) -> Setup {
    let mut out = Setup::default();
    let mut unclear: Vec<(Rc<str>, u32)> = Vec::new();
    for unit in &vm.prog.units {
        let mut places: Vec<(Scope, Option<&Rc<Class>>)> = vec![(
            Scope {
                unit: Rc::clone(unit),
                class: None,
            },
            None,
        )];
        places.extend(unit.classes.iter().map(|c| {
            let scope = Scope {
                unit: Rc::clone(unit),
                class: Some(Rc::clone(c)),
            };
            (scope, Some(c))
        }));
        for (scope, class) in places {
            let mut look = |e: &Expr| {
                if !line_of_setup(vm, &scope, e, &mut out) {
                    unclear.push((Rc::clone(&unit.file), e.line));
                }
            };
            match class {
                Some(class) => visit_class(class, &mut look),
                None => visit(&unit.stmts, &mut look),
            }
        }
    }
    for (file, line) in unclear {
        let reason = "The path of this route is worked out at run time.";
        w.need(&file, line, "Routes.Add(...)", reason);
    }
    out
}

/// Look at one expression of the setup; `false` when it adds a route that is not
/// in plain text.
fn line_of_setup(vm: &Vm<'_>, scope: &Scope, e: &Expr, out: &mut Setup) -> bool {
    match &*e.ex {
        Ex::Call(c) if c.name == "Add" && c.recv.as_ref().is_some_and(is_routes) => {
            // `Add<T>(path, verbs)` or `Add(typeof(T), path, verbs)`.
            let (ty, from) = match (c.types.first(), c.arg(0).map(|a| &*a.ex)) {
                (Some(ty), _) => (ty, 0),
                (None, Some(Ex::TypeOf(ty))) => (ty, 1),
                _ => return false,
            };
            let ty = vm.prog.resolve(ty, scope, &[]);
            let Some(path) = c.arg(from).and_then(|p| vm.text(p, scope)) else {
                out.unclear.push(ty.name);
                return false;
            };
            let methods = c.arg(from + 1).map(|v| vm.constant(v, scope));
            let way = Way {
                path,
                methods: methods.map(|m| verbs(&m)).unwrap_or_default(),
                line: e.line,
                file: scope.unit.file.to_string(),
            };
            out.routes.push((ty.name, way));
        }
        Ex::Call(c) if c.name == "MapEndpoints" => out.endpoints = true,
        Ex::New(new) => {
            let found = new.init.iter().find(|(n, _)| n == "HandlerFactoryPath");
            if let Some(path) = found.and_then(|(_, v)| vm.text(v, scope)) {
                out.prefix = path;
            }
            let scheme = match new.ty.simple() {
                "JwtAuthProvider"
                | "JwtAuthProviderReader"
                | "ApiKeyAuthProvider"
                | "NetCoreIdentityAuthProvider" => Scheme::Bearer,
                "BasicAuthProvider" => Scheme::Basic,
                "CredentialsAuthProvider" => Scheme::Cookie("ss-id".to_owned()),
                _ => return true,
            };
            if !out.schemes.contains(&scheme) {
                out.schemes.push(scheme);
            }
        }
        _ => {}
    }
    true
}

/// `"GET POST"`, `"GET,POST"` or `ApplyTo.Get | ApplyTo.Post`.
fn verbs(val: &Val) -> Vec<String> {
    let Val::Str(text) = val else {
        return val
            .word()
            .and_then(|w| verb(&w))
            .map(str::to_owned)
            .into_iter()
            .collect();
    };
    text.split([' ', ',', '|'])
        .filter(|v| !v.is_empty())
        .filter(|v| !matches!(v.to_ascii_uppercase().as_str(), "ANY" | "ALL" | "*"))
        .map(str::to_uppercase)
        .collect()
}

/// Every service method, by the request class it takes.
fn services(vm: &Vm<'_>) -> Vec<(String, Answer)> {
    let mut out = Vec::new();
    for class in vm.prog.all_classes() {
        let parents = [
            "Service",
            "IService",
            "ServiceBase",
            "RestServiceBase",
            "AutoQueryServiceBase",
        ];
        if class.is_abstract() || vm.prog.ancestor(&class, &parents).is_none() {
            continue;
        }
        let Some(scope) = vm.prog.scope_of(&class) else {
            continue;
        };
        for func in &class.methods {
            let plain = func.name.strip_suffix("Async").unwrap_or(&func.name);
            let plain = plain.strip_prefix("On").unwrap_or(plain);
            // `GetJson` answers GET for one format.
            let plain = ["Json", "Html", "Xml", "Csv", "Jsv"]
                .iter()
                .find_map(|f| plain.strip_suffix(f))
                .unwrap_or(plain);
            let method = match verb(plain) {
                Some(m) => m.to_owned(),
                None if plain == "Any" => "ANY".to_owned(),
                None => continue,
            };
            let [param] = func.params.as_slice() else {
                continue;
            };
            let Some(ty) = &param.ty else { continue };
            if !func.is("public") || func.is("static") {
                continue;
            }
            let ty = vm.prog.resolve(ty, &scope, &[]);
            let action = Action {
                func: Rc::clone(func),
                told: Rc::clone(func),
                ty: Type::plain(&class.fq),
                scope: scope.clone(),
            };
            let answer = Answer {
                method,
                class: Rc::clone(&class),
                action,
            };
            out.push((ty.name, answer));
        }
    }
    out
}

/// A request the framework answers from the database by itself: its method and
/// the type of the response.
fn automatic(vm: &Vm<'_>, class: &Rc<Class>) -> Option<(&'static str, Option<Type>)> {
    if class.is("static") || class.is_abstract() || !class.generics.is_empty() {
        return None;
    }
    for ty in vm.prog.ancestors(class) {
        let method = match ty.simple() {
            "QueryDb" | "QueryData" => {
                return Some(("GET", ty.args.last().cloned()));
            }
            "ICreateDb" | "ISaveDb" => "POST",
            "IUpdateDb" => "PUT",
            "IPatchDb" => "PATCH",
            "IDeleteDb" => "DELETE",
            _ => continue,
        };
        return Some((method, None));
    }
    None
}

/// The routes written on a request class.
fn ways(vm: &Vm<'_>, class: &Rc<Class>, scope: &Scope, setup: &Setup) -> Result<Vec<Way>, u32> {
    let mut out = Vec::new();
    for a in &class.annos {
        if a.name != "Route" && a.name != "FallbackRoute" {
            continue;
        }
        let path = a.value().and_then(|e| vm.text(e, scope)).ok_or(a.line)?;
        let given = a.values().get(1).copied().or_else(|| a.get("Verbs"));
        out.push(Way {
            path,
            methods: given
                .map(|e| verbs(&vm.constant(e, scope)))
                .unwrap_or_default(),
            line: a.line,
            file: class.file.to_string(),
        });
    }
    let added = setup.routes.iter().filter(|(fq, _)| *fq == class.fq);
    out.extend(added.map(|(_, w)| w.clone()));
    Ok(out)
}

/// `{Name*}` takes the rest of the path.
fn plain_path(raw: &str) -> String {
    template(&raw.replace("*}", "}"))
}

fn request(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    node: usize,
    class: &Rc<Class>,
    answers: &[&Answer],
    auto: Option<&(&'static str, Option<Type>)>,
    setup: &Setup,
) {
    let Some(scope) = vm.prog.scope_of(class) else {
        return;
    };
    let mut list = match ways(vm, class, &scope, setup) {
        Ok(list) => list,
        Err(line) => {
            let reason = "The path of this route is worked out at run time.";
            w.need(&class.file, line, &class.name, reason);
            return;
        }
    };
    if list.is_empty() && setup.unclear.contains(&class.fq) {
        return;
    }
    // The one method an endpoint gets when nothing says which.
    let marker = marker(vm, class);
    let mut first = answers.iter().map(|a| a.method.as_str());
    let first = first
        .find(|m| *m != "ANY")
        .or((!answers.is_empty()).then_some("POST"));
    let single = marker.or(first).filter(|_| setup.endpoints);
    if list.is_empty() {
        // Only reached at the address made from its name.
        list.push(Way {
            path: format!("/api/{}", class.name),
            methods: marker.map(str::to_owned).into_iter().collect(),
            line: class.line,
            file: class.file.to_string(),
        });
    }
    for way in &list {
        let any = answers.iter().find(|a| a.method == "ANY");
        let mut methods = way.methods.clone();
        if let Some(single) = single.filter(|_| methods.is_empty()) {
            methods.push(single.to_owned());
        }
        if methods.is_empty() {
            methods = match (any, auto) {
                (Some(_), _) => vec!["ANY".to_owned()],
                (None, Some((method, _))) if answers.is_empty() => vec![(*method).to_owned()],
                _ => answers.iter().map(|a| a.method.clone()).collect(),
            };
            methods.dedup();
        }
        for method in &methods {
            let answer = answers
                .iter()
                .find(|a| a.method == *method)
                .or(any)
                .copied();
            if answer.is_none() && auto.is_none() {
                // The route names a method no service has.
                continue;
            }
            let at = (method.as_str(), way);
            one(w, vm, node, (class, &scope), at, (answer, auto));
        }
    }
}

/// The method a request class names by its interface.
fn marker(vm: &Vm<'_>, class: &Rc<Class>) -> Option<&'static str> {
    let all = [
        ("IGet", "GET"),
        ("IPost", "POST"),
        ("IPut", "PUT"),
        ("IDelete", "DELETE"),
        ("IPatch", "PATCH"),
    ];
    let found = all
        .iter()
        .find(|(m, _)| vm.prog.ancestor(class, &[*m]).is_some())?;
    Some(found.1)
}

type Source<'a> = (Option<&'a Answer>, Option<&'a (&'static str, Option<Type>)>);

fn one(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    node: usize,
    (class, scope): (&Rc<Class>, &Scope),
    (method, way): (&str, &Way),
    (answer, auto): Source<'_>,
) {
    let path = plain_path(&way.path);
    let mut reading = Reading::new();
    take(w, vm, &mut reading, class, (method, &path));
    add_constrained(w, &mut reading, &way.path);
    let promised = vm
        .prog
        .ancestor(class, &["IReturn"])
        .and_then(|t| t.arg(0).cloned());
    let void = vm.prog.ancestor(class, &["IReturnVoid"]).is_some();
    let mut route = match answer {
        Some(a) => {
            let style = Style {
                status: 200,
                text: "text/html",
                nothing: Some(204),
                absent: None,
            };
            let (ran, _) = run(w, vm, &a.class, &a.action, reading, style);
            let mut route = method_route(w, node, &a.class, &a.action, (method, &path));
            route.reading = ran;
            route
        }
        None => {
            let frame = Frame::new(scope.clone(), Vec::new());
            let mut op = w.op(node, method, &path, &frame, class.line);
            op.handler.clone_from(&class.name);
            Route {
                op,
                reading,
                class: class.fq.clone(),
                ..Route::default()
            }
        }
    };
    route.op.file.clone_from(&way.file);
    route.op.line = way.line;
    if let Some(ty) = &promised {
        let declared = unwrap(ty);
        let known = route
            .reading
            .replies
            .iter()
            .any(|r| r.status == Some(200) && r.schema.is_some() && !r.unknown);
        if !known {
            overlay(
                &mut route.reading.replies,
                vec![stated_reply(w, 200, Some(&declared), None)],
            );
        }
    } else if let (None, Some((kind, item))) = (answer, auto) {
        let reply = match item {
            Some(item) if *kind == "GET" => with_body(Some(200), JSON, page(w, item)),
            _ => stated_reply(w, if void { 204 } else { 200 }, None, None),
        };
        route.reading.replies.push(reply);
    }
    let mut annos = class.annos.clone();
    if let Some(a) = answer {
        annos.extend(a.action.annos(vm));
        annos.extend(inherited(vm.prog, &a.class));
    }
    route.login = login(&annos);
    // Filters of the program, which are attributes as well.
    route.guards.extend(filters(w, vm, &class.annos, scope));
    if let Some(a) = answer {
        let own = [a.action.annos(vm), inherited(vm.prog, &a.class)].concat();
        route.guards.extend(filters(w, vm, &own, &a.action.scope));
    }
    facts(vm, &mut route, class, scope);
    w.route(node, route);
}

/// A page of results, as queries answered by the framework give it.
fn page(w: &Web<'_>, item: &Type) -> Value {
    json!({
        "type": "object",
        "properties": {
            "offset": {"type": "integer", "format": "int32"},
            "total": {"type": "integer", "format": "int32"},
            "results": {"type": "array", "items": w.schemas.of(item)},
        },
    })
}

/// The login asked for on the request, the service or the method.
fn login(annos: &[Anno]) -> Option<Login> {
    if has_anno(annos, &["AllowAnonymous"]) {
        return Some(Login::Open);
    }
    let asks = annos.iter().any(|a| {
        matches!(
            a.name.as_str(),
            "Authenticate"
                | "RequiredRole"
                | "RequiresAnyRole"
                | "RequiredPermission"
                | "RequiresAnyPermission"
                | "RequiredClaim"
                | "ValidateIsAuthenticated"
                | "ValidateIsAdmin"
                | "ValidateHasRole"
                | "ValidateHasRoles"
                | "ValidateHasPermission"
                | "ValidateHasClaim"
                | "ValidateApiKey"
                | "Authorize"
        )
    });
    asks.then(|| Login::Need(Vec::new()))
}

/// Summary, notes and tags of the request class.
fn facts(vm: &Vm<'_>, route: &mut Route, class: &Rc<Class>, scope: &Scope) {
    let text = |e: Option<&Expr>| e.and_then(|e| vm.text(e, scope));
    let op = &mut route.op;
    let doc = class.doc.clone().or_else(|| op.description.take());
    op.summary = op.summary.take().or(doc);
    for a in &class.annos {
        match a.name.as_str() {
            "Route" if a.line == op.line => {
                op.summary = text(a.get("Summary")).or(op.summary.take());
                op.description = text(a.get("Notes")).or(op.description.take());
            }
            "Api" => op.summary = op.summary.take().or_else(|| text(a.value())),
            "Description" => op.summary = op.summary.take().or_else(|| text(a.value())),
            "Tag" => op.tags.extend(text(a.value())),
            "Obsolete" => op.deprecated = true,
            "ApiResponse" => {
                let status = a.value().map(|e| vm.constant(e, scope));
                let status = status
                    .as_ref()
                    .and_then(crate::langs::oo::status::status_of);
                let known = |s: i64| route.reading.replies.iter().any(|r| r.status == Some(s));
                if let Some(s) = status.filter(|s| !known(*s)) {
                    route.reading.reply(Some(s), None, None);
                }
            }
            _ => {}
        }
    }
}

/// The properties of a request: from the path, else from the query, or from the
/// body for the methods that have one.
fn take(
    w: &Web<'_>,
    vm: &Vm<'_>,
    reading: &mut Reading,
    class: &Rc<Class>,
    (method, path): (&str, &str),
) {
    let names = crate::langs::oo::common::path_names(path);
    let in_body = matches!(method, "POST" | "PUT" | "PATCH");
    let mut rest: Vec<(String, Value)> = Vec::new();
    let mut must = Vec::new();
    let mut files = false;
    let mut from_path = false;
    for (at, of) in vm.prog.lineage(&Type::plain(&class.fq)) {
        let Some(scope) = vm.prog.scope_of(&at) else {
            continue;
        };
        let bound = Program::bind(&at, &of);
        for f in &at.fields {
            let open = f.is("public") || f.param;
            if !open || f.is("static") || f.is("const") || f.is("getter") && !f.param {
                continue;
            }
            if has_anno(&f.annos, &["IgnoreDataMember", "JsonIgnore", "Ignore"]) {
                continue;
            }
            let member = anno(&f.annos, "ApiMember");
            let text = |key: &str| {
                member
                    .and_then(|a| a.get(key))
                    .and_then(|e| vm.text(e, &scope))
            };
            let renamed = anno(&f.annos, "DataMember").and_then(|a| a.get("Name"));
            let name = renamed
                .and_then(|e| vm.text(e, &scope))
                .unwrap_or_else(|| w.schemas.json_name(&f.name));
            let mut ty =
                f.ty.as_ref()
                    .map(|t| vm.prog.resolve(t, &scope, &bound))
                    .unwrap_or_default();
            ty.nullable = false;
            let annos: Vec<&Anno> = f.annos.iter().collect();
            let doc = text("Description").or_else(|| f.doc.clone());
            let schema = constrained(w.schemas.of(&ty), &annos, doc.as_deref());
            let required = has_anno(
                &f.annos,
                &["Required", "ValidateNotEmpty", "ValidateNotNull"],
            ) || member
                .and_then(|a| a.get("IsRequired"))
                .is_some_and(|e| matches!(&*e.ex, Ex::Bool(true)));
            if let Some(n) = names.iter().find(|n| n.eq_ignore_ascii_case(&name)) {
                from_path = true;
                reading.param(Place::Path, n, schema, true);
                continue;
            }
            match text("ParameterType").as_deref() {
                Some("header") => {
                    reading.param(Place::Header, &name, schema, required);
                    continue;
                }
                Some("query") => {
                    reading.param(Place::Query, &name, schema, required);
                    continue;
                }
                _ => {}
            }
            if !in_body {
                reading.param(Place::Query, &name, schema, required);
                continue;
            }
            files |= is_file(&ty);
            if required {
                must.push(name.clone());
            }
            rest.push((name, schema));
        }
    }
    if rest.is_empty() {
        return;
    }
    let schema = if from_path || files {
        object_schema(rest, must)
    } else {
        w.schemas.of(&Type::plain(&class.fq))
    };
    reading.body(if files { MULTIPART } else { JSON }, schema, true);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::langs::oo::testing::*;

    #[test]
    fn verbs_and_wildcards() {
        assert_eq!(verbs(&Val::str("GET, POST")), ["GET", "POST"]);
        assert_eq!(plain_path("/files/{Path*}"), "/files/{Path}");
    }

    #[test]
    fn requests_with_routes_and_their_services() {
        let api = dotnet(&[(
            "Services.cs",
            r#"
using ServiceStack;
namespace Berth;

[Route("/berths", "GET")]
[Route("/berths/{Id}", "GET")]
public class FindBerth : IReturn<BerthResponse> { public int Id { get; set; } public string Quay { get; set; } }

[Route("/berths", "POST"), Authenticate]
public class AddBerth : IReturn<BerthResponse> { public string Quay { get; set; } }

public class Ping : IReturnVoid { }

public class BerthResponse { public int Id { get; set; } }

public class AppHost : AppHostBase
{
    public override void Configure(Container container)
    {
        Plugins.Add(new AuthFeature(() => new AuthUserSession(), new IAuthProvider[] { new JwtAuthProvider(AppSettings) }));
        Routes.Add<Ping>("/ping", "POST");
    }
}

public class BerthService : Service
{
    public object Get(FindBerth request)
    {
        if (request.Id == 9) throw HttpError.NotFound("no berth");
        return new BerthResponse { Id = request.Id };
    }
    public object Post(AddBerth request) => new BerthResponse();
    public void Any(Ping request) { }
}
"#,
        )]);
        assert_eq!(
            api.lines(),
            [
                "GET /berths",
                "GET /berths/{Id}",
                "POST /berths",
                "POST /ping"
            ]
        );
        let one = api.op("GET /berths/{Id}");
        assert_eq!(params(one), ["path Id integer!", "query quay string"]);
        assert_eq!(
            statuses(one),
            [
                "200 application/json BerthResponse",
                "404 application/json object"
            ]
        );
        let add = api.op("POST /berths");
        assert_eq!(body(add), "application/json AddBerth!");
        assert_eq!(auth(add), "bearer");
        assert_eq!(statuses(api.op("POST /ping")), ["204"]);
    }
}
