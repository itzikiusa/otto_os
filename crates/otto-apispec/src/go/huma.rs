//! Huma: operations described by their input and output types.

use std::rc::Rc;

use super::ctx::{tag_value, BodyUse, ParamUse, Rec, ReplyBody, ReplyUse, Style};
use super::eval::{component, Env, Interp};
use super::routes::{join, router_val, verb, Kind, Reg, Stated};
use super::types::{named, Binds, Ty};
use super::value::{RouterVal, Val, K};
use super::GoRepo;
use crate::ast::Nd;
use crate::model::{Auth, Place, Scheme};

impl Interp<'_> {
    pub fn huma_function(
        &mut self,
        env: &mut Env,
        pkg: &str,
        name: &str,
        args: &[Val],
        nodes: &[Nd],
        n: &Nd,
    ) -> Option<Val> {
        if name == "DefaultConfig" {
            let open = |ty: Ty, fields: Vec<(String, Val)>| {
                let fields = Rc::new(fields);
                Val::with(
                    ty,
                    K::Struct {
                        fields,
                        complete: false,
                    },
                )
            };
            let parts = open(named(pkg, "Components"), Vec::new());
            return Some(open(
                named(pkg, "Config"),
                vec![("Components".to_owned(), parts)],
            ));
        }
        if self.rec.is_some() {
            return None;
        }
        if pkg.ends_with("/autopatch") {
            let (api, _) = super::routes::inner_router(args.first()?, 0)?;
            self.huma_patches(api.app);
            return Some(Val::unknown());
        }
        // `humachi.New(router, config)`: operations go to that router.
        if pkg.contains("/adapters/") {
            if !name.starts_with("New") {
                return None;
            }
            let given = args.iter().rev().find_map(|a| match &a.k {
                K::Router(r) => Some(Rc::clone(r)),
                _ => super::stdlib::router_type(&a.ty).map(|f| self.log.implied_router(f)),
            });
            let mut router = match given {
                Some(router) => router.as_ref().clone(),
                None => self.log.new_router("go-huma"),
            };
            router.framework = "go-huma";
            let config = args.iter().find(|a| {
                matches!(a.k, K::Struct { .. }) || a.ty.named().is_some_and(|t| t.name == "Config")
            });
            let schemes = config.map(|c| self.huma_schemes(c)).unwrap_or_default();
            let field = |name: &str| config.and_then(|c| c.known_field(name));
            let app = &mut self.log.apps[router.app as usize];
            app.schemes.extend(schemes);
            app.security = field("Security").cloned();
            app.unlinked = field("CreateHooks").is_some_and(|h| match &h.k {
                K::List(hooks) => hooks.is_empty(),
                k => matches!(k, K::Nil),
            }) || field("SchemasPath").and_then(Val::as_str) == Some("");
            return Some(router_val(router));
        }
        // `huma.NewAPI(config, adapter)`: the adapter, also one of the
        // repository's own, holds the router.
        if name == "NewAPI" {
            let inside = args.get(1).and_then(|a| super::routes::inner_router(a, 0));
            let inside = inside.map(|(router, _)| router_val(router));
            let config = args.first().cloned().unwrap_or_else(Val::unknown);
            let given: Vec<Val> = inside.into_iter().chain([config]).collect();
            let adapters = format!("{pkg}/adapters/");
            return self.huma_function(env, &adapters, "New", &given, nodes, n);
        }
        // The API can be a group with several prefixes.
        if let Some(K::OneOf(apis)) = args.first().map(|a| &a.k) {
            let mut made = Vec::new();
            for api in apis.iter() {
                let mut args = args.to_vec();
                args[0] = api.clone();
                made.extend(self.huma_function(env, pkg, name, &args, nodes, n));
            }
            return Some(Val::one_of(made));
        }
        let api = args.first().and_then(|a| match &a.k {
            K::Router(r) => Some(Rc::clone(r)),
            // One of the repository's own around the API of the library.
            K::Struct { .. } => super::routes::inner_router(a, 0).map(|(r, _)| Rc::new(r)),
            _ => super::stdlib::router_type(&a.ty).map(|f| self.log.implied_router(f)),
        });
        if name == "NewGroup" {
            let api = api?;
            let group = self.log.inner(&api, "", Vec::new());
            let mut groups = Vec::new();
            for (prefix, _) in self.handlers(args, nodes, 1) {
                let Some(prefix) = prefix.as_str() else {
                    let why = "The prefix of this group is put together while the service runs.";
                    self.need(Some(&prefix), n, why);
                    continue;
                };
                groups.push(router_val(RouterVal {
                    prefix: join("go-huma", &api.prefix, prefix),
                    ..group.clone()
                }));
            }
            if groups.is_empty() {
                groups.push(router_val(group));
            }
            return Some(Val::one_of(groups));
        }
        if name == "AutoRegister" {
            let target = args.get(1)?.clone();
            let api = args.first()?.clone();
            let ty = target.ty.named()?.clone();
            let own = self.repo.pkg(&ty.pkg)?;
            let mut names: Vec<String> = own
                .methods
                .get(&ty.name)
                .map(|m| {
                    m.keys()
                        .filter(|k| k.starts_with("Register"))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            names.sort();
            for method in names {
                if let Some(val) = self.method_value(&target, &method) {
                    self.apply(env, &val, vec![api.clone()], n);
                }
            }
            return Some(Val::unknown());
        }
        let api = api?;
        if name == "Register" {
            let operation = args.get(1).cloned().unwrap_or_else(Val::unknown);
            self.huma_operation(&api, operation, args.get(2)?, n);
            return Some(Val::unknown());
        }
        // `huma.Get(api, "/x", handler)` makes the operation up itself.
        let method = verb(name)?;
        let path = args.get(1)?.clone();
        let handler = args.get(2)?;
        let list = self.huma_lists(handler);
        let mut fields = vec![("Method".to_owned(), Val::str(method))];
        if let Some(text) = path.as_str() {
            let whole = join("go-huma", &api.prefix, text);
            let id = operation_id(method, &whole, list);
            fields.push(("OperationID".to_owned(), Val::str(id)));
            let summary = summary(method, &whole, list);
            fields.push(("Summary".to_owned(), Val::str(summary)));
        }
        fields.push(("Path".to_owned(), path));
        let operation = Val::with(
            named(pkg, "Operation"),
            K::Struct {
                fields: Rc::new(fields),
                complete: true,
            },
        );
        let own: Vec<Val> = self
            .handlers(args, nodes, 3)
            .into_iter()
            .map(|h| h.0)
            .collect();
        let operation = self.huma_changed(operation, &own);
        self.huma_operation(&api, operation, handler, n);
        Some(Val::unknown())
    }

    /// `autopatch.AutoPatch(api)`: every path with a GET and a PUT that has no
    /// PATCH gets one, which takes a part of what PUT takes.
    fn huma_patches(&mut self, app: u32) {
        let huma = self.log.regs.iter().filter(|r| {
            matches!(r.kind, Kind::Route) && r.router.app == app && r.router.framework == "go-huma"
        });
        let mut paths: Vec<(String, Vec<Reg>)> = Vec::new();
        for reg in huma {
            match paths.iter_mut().find(|(path, _)| *path == reg.path) {
                Some((_, all)) => all.push(reg.clone()),
                None => paths.push((reg.path.clone(), vec![reg.clone()])),
            }
        }
        for (_, all) in paths {
            let with = |method: &str| all.iter().find(|r| r.methods.iter().any(|m| m == method));
            let (Some(get), Some(put), None) = (with("GET"), with("PUT"), with("PATCH")) else {
                continue;
            };
            let mut made = put.clone();
            made.methods = vec!["PATCH".to_owned()];
            let id = get.stated.operation_id.as_ref();
            made.stated.operation_id = id.map(|id| format!("patch-{id}"));
            made.stated.summary = id.map(|id| format!("Patch {id}"));
            made.stated.description = None;
            made.stated.bodies.clear();
            made.stated.notes.push(
                "Huma makes this route from GET and PUT; it takes a part of the body of PUT."
                    .to_owned(),
            );
            self.log.regs.push(made);
        }
    }

    /// An operation after the functions that may change it.
    fn huma_changed(&mut self, operation: Val, by: &[Val]) -> Val {
        let mut operation = operation;
        for change in by {
            if let Some(f) = change.func().cloned() {
                self.call_fn(&f, vec![operation.clone()], None);
                let after = self.last_param.take();
                operation = after.filter(|o| !o.is_blank()).unwrap_or(operation);
            }
        }
        operation
    }

    /// Register one operation from its description and its handler.
    fn huma_operation(&mut self, api: &RouterVal, operation: Val, handler: &Val, n: &Nd) {
        let app = &self.log.apps[api.app as usize];
        let of_groups = app
            .modifiers
            .iter()
            .filter(|(scope, _)| api.scopes.contains(scope));
        let of_groups: Vec<Val> = of_groups.map(|(_, change)| change.clone()).collect();
        let operation = self.huma_changed(operation, &of_groups);
        // One description, whichever way a condition before it went.
        let mut versions = operation.options().into_iter();
        let first = versions.next().unwrap_or_else(Val::unknown);
        let operation = versions.fold(first, |all, one| all.joined(&one));
        let text = |field: &str| {
            operation
                .known_field(field)
                .and_then(Val::as_str)
                .map(str::to_owned)
        };
        let app = &self.log.apps[api.app as usize];
        let security = operation.known_field("Security").or(app.security.as_ref());
        let mut stated = Stated {
            summary: text("Summary"),
            description: text("Description"),
            operation_id: text("OperationID"),
            deprecated: operation.known_field("Deprecated").and_then(Val::as_bool) == Some(true),
            auth: security.map(|s| self.huma_security(api, s)),
            links: !app.unlinked,
            ..Stated::default()
        };
        if let Some(K::List(tags)) = operation.known_field("Tags").map(|t| &t.k) {
            for tag in tags.iter().filter_map(Val::as_str) {
                if !stated.tags.iter().any(|t| t == tag) {
                    stated.tags.push(tag.to_owned());
                }
            }
        }
        let whole = matches!(operation.k, K::Struct { complete: true, .. });
        let method = match operation.known_field("Method") {
            Some(method) => self.methods_of(method),
            None => whole.then(|| vec!["GET".to_owned()]),
        };
        self.huma_types(handler, &operation, method.as_deref(), &mut stated);
        let mut handlers = Vec::new();
        if let Some(K::List(list)) = operation.known_field("Middlewares").map(|m| &m.k) {
            handlers.extend(list.iter().map(|m| (m.clone(), "Middlewares".to_owned())));
        }
        handlers.push((handler.clone(), String::new()));
        let path = operation.known_field("Path").cloned();
        let path = path.unwrap_or_else(|| match whole {
            true => Val::str(""),
            false => Val::of(Ty::Basic("string")),
        });
        let row = Val {
            at: path.at.clone().or(operation.at.clone()),
            ..path
        };
        self.register(api, method, &row, handlers, stated, n);
    }

    /// Methods of an API or a group.
    pub fn huma_router(
        &mut self,
        router: &Rc<RouterVal>,
        name: &str,
        args: &[Val],
        nodes: &[Nd],
    ) -> Val {
        if name == "UseMiddleware" {
            let handlers = self.handlers(args, nodes, 0);
            if let Some(at) = nodes.first() {
                self.add_use(router, "", handlers, at);
                // The group says where it counts, whatever its prefixes are.
                if let Some(added) = self.log.regs.last_mut() {
                    added.path = "/".to_owned();
                }
            }
        }
        if let ("UseModifier" | "UseSimpleModifier", Some(scope)) = (name, router.scopes.last()) {
            let app = router.app as usize;
            let changes = self.handlers(args, nodes, 0);
            let changes = changes.into_iter().map(|(change, _)| (*scope, change));
            self.log.apps[app].modifiers.extend(changes);
        }
        Val::with(Ty::Unknown, K::Router(Rc::clone(router)))
    }

    /// Input and output types of a handler `func(ctx, *In) (*Out, error)`.
    fn huma_signature(&self, handler: &Val) -> Option<(Ty, Ty)> {
        let (node, binds): (Nd, Binds) = match (&handler.k, &handler.ty) {
            (K::Func(f), _) => (f.node.clone(), Rc::clone(&f.binds)),
            (_, Ty::Func(node, binds)) => (node.clone(), Rc::clone(binds)),
            _ => return None,
        };
        let params = GoRepo::params(&node);
        let input = params.get(1).and_then(|(_, ty, _)| ty.clone())?;
        let input = self.repo.ty(&input, &binds);
        let output = match self.repo.result_type(&node, &binds) {
            Ty::Tuple(types) => types.first().cloned().unwrap_or(Ty::Unknown),
            other => other,
        };
        Some((input, output))
    }

    fn huma_lists(&self, handler: &Val) -> bool {
        self.huma_signature(handler).is_some_and(|(_, output)| {
            self.repo
                .field_type(&output, "Body")
                .is_some_and(|b| matches!(self.repo.underlying(b.base()), Ty::Slice(_)))
        })
    }

    /// Parameters, bodies and answers from the types of a handler.
    fn huma_types(
        &mut self,
        handler: &Val,
        operation: &Val,
        method: Option<&[String]>,
        stated: &mut Stated,
    ) {
        let Some((input, output)) = self.huma_signature(handler) else {
            return;
        };
        stated.complete = true;
        self.huma_input(&input, stated, 0);
        let body = self.repo.field_type(&output, "Body");
        let head = method.is_some_and(|m| m == ["HEAD"]);
        let usual = operation
            .known_field("DefaultStatus")
            .and_then(Val::as_int)
            .filter(|s| *s != 0)
            .unwrap_or(if body.is_some() || head { 200 } else { 204 });
        let reply = match body {
            // A body written by a function has no type of its own.
            Some(ty) if matches!(self.repo.underlying(&ty), Ty::Func(..) | Ty::Other) => {
                ReplyBody::Unknown
            }
            Some(ty) => ReplyBody::Value(Val::of(ty)),
            None => ReplyBody::None,
        };
        let mime = match &reply {
            ReplyBody::None => None,
            _ => Some("application/json".to_owned()),
        };
        for status in self.huma_statuses(handler, &output, usual) {
            stated.replies.push(ReplyUse {
                status: Some(status),
                mime: mime.clone(),
                body: reply.clone(),
                tentative: false,
                style: Style::Huma,
            });
        }
        let mut errors = Vec::new();
        if let Some(K::List(list)) = operation.known_field("Errors").map(|e| &e.k) {
            errors.extend(list.iter().filter_map(Val::as_int).map(Some));
        }
        if errors.is_empty() {
            errors.push(None);
        } else {
            // Named errors stand for all, next to those Huma answers with itself.
            let checks = !stated.params.is_empty() || !stated.bodies.is_empty();
            errors.extend(checks.then_some(Some(422)));
            errors.push(Some(500));
        }
        for (i, status) in errors.iter().enumerate() {
            if !errors[..i].contains(status) {
                stated.replies.push(error_reply(*status, stated.links));
            }
        }
    }

    /// An output with a `Status` field decides in the handler.
    fn huma_statuses(&mut self, handler: &Val, output: &Ty, usual: i64) -> Vec<i64> {
        let field = self.repo.field_type(output, "Status");
        let (Some(f), true) = (handler.func().cloned(), field.is_some_and(|f| f.is_int())) else {
            return vec![usual];
        };
        let rec = self.rec.replace(Rec::default());
        let st = std::mem::take(&mut self.st);
        let result = self.call_fn(&f, Vec::new(), None);
        self.rec = rec;
        self.st = st;
        let mut out = Vec::new();
        for option in result.options() {
            let sent = component(&option, 0);
            if matches!(sent.k, K::Nil) {
                continue;
            }
            let status = sent.known_field("Status").and_then(Val::as_int);
            let status = status.filter(|s| *s != 0).unwrap_or(usual);
            if !out.contains(&status) {
                out.push(status);
            }
        }
        if out.is_empty() {
            out.push(usual);
        }
        out
    }

    fn huma_input(&self, ty: &Ty, stated: &mut Stated, depth: u8) {
        let Ty::Struct(body, binds) = self.repo.underlying(ty.base()) else {
            return;
        };
        if depth > 6 {
            return;
        }
        for (field, embedded) in self.repo.struct_fields(&body, &binds).iter().cloned() {
            let tagged = [
                ("path", Place::Path),
                ("query", Place::Query),
                ("header", Place::Header),
                ("cookie", Place::Cookie),
            ]
            .into_iter()
            .find_map(|(tag, place)| tag_value(&field.tag, tag).map(|v| (place, v)));
            if let Some((place, raw)) = tagged {
                let required = tag_value(&field.tag, "required").as_deref() == Some("true");
                stated.params.push(ParamUse {
                    place,
                    name: raw.split(',').next().unwrap_or("").to_owned(),
                    ty: field.ty.clone(),
                    format: None,
                    default: tag_value(&field.tag, "default")
                        .map(|d| serde_json::from_str(&d).unwrap_or(serde_json::Value::String(d))),
                    rules: huma_rules(&field.tag, required),
                    description: tag_value(&field.tag, "doc"),
                });
            } else if field.go_name == "Body" {
                stated.bodies.push(BodyUse::Typed {
                    mime: "application/json",
                    ty: field.ty.clone(),
                    skip: Vec::new(),
                    style: Style::Huma,
                });
            } else if field.go_name == "RawBody" && self.huma_form(&field.ty, stated) {
                // Its parts are described.
            } else if field.go_name == "RawBody" {
                // Next to a typed body it is only a copy of it.
                if self.repo.field_type(ty, "Body").is_none() {
                    stated.bodies.push(BodyUse::Raw);
                }
            } else if embedded {
                self.huma_input(&field.ty, stated, depth + 1);
            }
        }
    }

    /// The parts of `huma.MultipartFormFiles[Parts]`.
    fn huma_form(&self, ty: &Ty, stated: &mut Stated) -> bool {
        let parts = ty.named().filter(|n| n.name == "MultipartFormFiles");
        let Some(parts) = parts.and_then(|n| n.args.first()) else {
            return false;
        };
        let Ty::Struct(body, binds) = self.repo.underlying(parts.base()) else {
            return false;
        };
        for (field, _) in self.repo.struct_fields(&body, &binds).iter().cloned() {
            let Some(tag) = tag_value(&field.tag, "form") else {
                continue;
            };
            let one = match &field.ty {
                Ty::Slice(inner) => inner.as_ref(),
                ty => ty,
            };
            let mut options = tag.split(',');
            let name = options.next().unwrap_or("").to_owned();
            let optional = options.any(|o| o == "omitempty");
            let said = tag_value(&field.tag, "required");
            stated.bodies.push(BodyUse::Field {
                name,
                file: one.named().is_some_and(|n| n.name == "FormFile"),
                ty: field.ty.clone(),
                required: said.map_or(!optional, |s| s == "true"),
            });
        }
        true
    }

    /// Login schemes of `config.Components.SecuritySchemes`.
    fn huma_schemes(&self, config: &Val) -> Vec<(String, Scheme)> {
        let list = config
            .known_field("Components")
            .and_then(|c| c.known_field("SecuritySchemes"));
        let Some(K::Map(entries)) = list.map(|l| &l.k) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (name, scheme) in entries.iter() {
            let Some(name) = name.as_str() else { continue };
            let text = |field: &str| {
                scheme
                    .known_field(field)
                    .and_then(Val::as_str)
                    .unwrap_or("")
                    .to_owned()
            };
            let known = match (
                text("Type").as_str(),
                text("Scheme").to_lowercase().as_str(),
            ) {
                ("http", "basic") => Some(Scheme::Basic),
                ("http", _) | ("oauth2" | "openIdConnect", _) => Some(Scheme::Bearer),
                ("apiKey", _) => {
                    let key = text("Name");
                    match text("In").as_str() {
                        "cookie" => Some(Scheme::Cookie(key)),
                        "query" => Some(Scheme::Query(key)),
                        _ => Some(Scheme::Header(key)),
                    }
                }
                _ => None,
            };
            out.extend(known.map(|k| (name.to_owned(), k)));
        }
        out
    }

    fn huma_security(&self, api: &RouterVal, security: &Val) -> Auth {
        let K::List(alternatives) = &security.k else {
            return Auth::Unknown;
        };
        let known = &self.log.apps[api.app as usize].schemes;
        let mut any_of = Vec::new();
        let mut optional = false;
        for alternative in alternatives.iter() {
            let K::Map(entries) = &alternative.k else {
                return Auth::Unknown;
            };
            let mut set = Vec::new();
            for (name, _) in entries.iter() {
                let found = name
                    .as_str()
                    .and_then(|n| known.iter().find(|(k, _)| k == n));
                match found {
                    Some((_, scheme)) => set.push(scheme.clone()),
                    None => return Auth::Unknown,
                }
            }
            if set.is_empty() {
                optional = true;
            } else {
                any_of.push(set);
            }
        }
        if any_of.is_empty() {
            Auth::None
        } else {
            Auth::Schemes { any_of, optional }
        }
    }
}

/// Huma's own limits, written as `validate` rules.
pub(crate) fn huma_rules(tag: &str, required: bool) -> String {
    let mut rules = Vec::new();
    if required {
        rules.push("required".to_owned());
    }
    for (key, rule) in [
        ("minimum", "gte"),
        ("maximum", "lte"),
        ("exclusiveMinimum", "gt"),
        ("exclusiveMaximum", "lt"),
        ("minLength", "min"),
        ("maxLength", "max"),
        ("minItems", "min"),
        ("maxItems", "max"),
    ] {
        if let Some(value) = tag_value(tag, key) {
            rules.push(format!("{rule}={value}"));
        }
    }
    if let Some(values) = tag_value(tag, "enum") {
        rules.push(format!("oneof={}", values.replace(',', " ")));
    }
    if let Some(format) = tag_value(tag, "format") {
        rules.push(format);
    }
    rules.join(",")
}

/// The error every Huma operation can answer with.
fn error_reply(status: Option<i64>, links: bool) -> ReplyUse {
    let string = || Val::of(Ty::Basic("string"));
    let address = || Val::of(named("", "uri"));
    let detail = Val::with(
        Ty::Other,
        K::Struct {
            fields: Rc::new(vec![
                ("message".to_owned(), string()),
                ("location".to_owned(), string()),
                ("value".to_owned(), Val::of(Ty::Any)),
            ]),
            complete: true,
        },
    );
    let details = Val::with(Ty::Slice(Rc::new(Ty::Any)), K::List(Rc::new(vec![detail])));
    let nothing = Val::with(Ty::Unknown, K::Nil);
    let mut fields = vec![
        ("type".to_owned(), address()),
        ("title".to_owned(), string()),
        ("status".to_owned(), Val::of(Ty::Basic("int64"))),
        ("detail".to_owned(), string()),
        ("instance".to_owned(), address()),
        ("errors".to_owned(), Val::one_of(vec![details, nothing])),
    ];
    if links {
        fields.insert(0, ("$schema".to_owned(), address()));
    }
    ReplyUse {
        status,
        mime: Some("application/problem+json".to_owned()),
        body: ReplyBody::Value(Val::with(
            Ty::Other,
            K::Struct {
                fields: Rc::new(fields),
                complete: true,
            },
        )),
        tentative: false,
        style: Style::Huma,
    }
}

fn words(method: &str, path: &str, list: bool) -> Vec<String> {
    let action = if list && method == "GET" {
        "list".to_owned()
    } else {
        method.to_lowercase()
    };
    let mut out = vec![action];
    for part in path.split(['/', '-', '_', '.']).filter(|p| !p.is_empty()) {
        match part.strip_prefix('{').map(|p| p.trim_end_matches('}')) {
            Some(name) => {
                out.push("by".to_owned());
                out.push(name.to_lowercase());
            }
            None => out.push(part.trim_matches(['{', '}']).to_lowercase()),
        }
    }
    out
}

/// The operation id Huma makes up itself.
fn operation_id(method: &str, path: &str, list: bool) -> String {
    words(method, path, list).join("-")
}

fn summary(method: &str, path: &str, list: bool) -> String {
    let text = words(method, path, list).join(" ");
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => text,
    }
}
