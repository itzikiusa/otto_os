//! Litestar: declared parameters, layered settings and answers.

use std::rc::Rc;

use serde_json::{json, Value};

use super::interp::{Given, Kind, Py};
use super::login::{any, Way};
use super::ops::{names_of, Info};
use super::params::{is_binary, mark_word, unwrapped, BodyPart, Declared};
use super::paths::Form;
use super::types::{called, generic_of, last, named, FieldOf};
use crate::ast::Nd;
use crate::langs::script::graph::{Flat, Router};
use crate::langs::script::record::{string_schema, Record};
use crate::langs::script::value::{put, Func, Http, Slot, Val};
use crate::model::{is_unknown_schema, unknown_schema, Auth, Scheme};

const FORM: &str = "application/x-www-form-urlencoded";
const PARTS: &str = "multipart/form-data";

/// Types Litestar describes in a way of its own (_openapi/schema_generation/schema.py).
pub(super) fn own_type(pkg: &str, name: &str) -> Option<Value> {
    Some(match (pkg, name) {
        ("pathlib", "Path") => json!({"type": "string", "format": "uri"}),
        ("datetime", "time" | "timedelta") => json!({"type": "string", "format": "duration"}),
        ("decimal", "Decimal") | ("builtins", "bytes" | "bytearray") => string_schema(),
        _ => return None,
    })
}

/// The same for a parameter that only its path declares.
fn path_type(schema: &Value) -> Value {
    match schema.get("format").and_then(Value::as_str) {
        Some("path") => json!({"type": "string", "format": "uri"}),
        Some("time") => json!({"type": "string", "format": "duration"}),
        _ => schema.clone(),
    }
}

/// Package and name behind X(...) and X[T](...).
fn made_by(val: &Val) -> Option<(String, String)> {
    called(val).or_else(|| {
        let (of, _, _) = val.as_call()?;
        let (base, _) = generic_of(of)?;
        let (pkg, name) = base.ext_name()?;
        Some((pkg.to_owned(), last(&name).to_owned()))
    })
}

/// Whether a path is left out by a pattern. None when that is not known.
fn left_out(pattern: &str, path: &str) -> Option<bool> {
    let core = pattern.trim_start_matches('^').trim_end_matches('$');
    let core = core.trim_end_matches(".*");
    if core.contains(['(', '[', '*', '+', '?', '|', '\\']) {
        return None;
    }
    let starts = pattern.starts_with('^');
    let ends = pattern.ends_with('$');
    Some(match (starts, ends) {
        (true, true) => path == core,
        (true, false) => path.starts_with(core),
        (false, true) => path.ends_with(core),
        (false, false) => path.contains(core),
    })
}

impl Py {
    /// Settings of the application, its routers, a controller and the route.
    fn litestar_layers(&self, flat: &Flat) -> Vec<Val> {
        let mut out = Vec::new();
        for router in &flat.chain {
            if let Some(Val::Class(class)) = router.prop("%class") {
                let mut items = Vec::new();
                let mut line = class.line_up();
                line.reverse();
                for near in line {
                    for (key, val) in near.statics.borrow().iter() {
                        put(&mut items, key, val.clone());
                    }
                }
                out.push(Val::map(items));
            }
            out.extend(router.data.borrow().options.clone());
        }
        out.extend(flat.route.options.clone());
        out
    }

    pub fn litestar_op(
        &self,
        flat: &Flat,
        handler: &Val,
        method: &str,
        form: &Form,
        way: &mut Way,
        info: &mut Info,
    ) -> Record {
        // Error handlers count for the part they are given with, nearest first.
        let mut own: Vec<(Val, Val)> = Vec::new();
        for layer in self.litestar_layers(flat).iter().rev() {
            if let Some(table) = layer.entry("exception_handlers") {
                own.extend(self.failure_table(&table));
            }
        }
        let before = self.failures.borrow().clone();
        own.extend(before.iter().cloned());
        *self.failures.borrow_mut() = own;
        let record = self.litestar_run(flat, handler, method, form, way, info);
        *self.failures.borrow_mut() = before;
        record
    }

    fn litestar_run(
        &self,
        flat: &Flat,
        handler: &Val,
        method: &str,
        form: &Form,
        way: &mut Way,
        info: &mut Info,
    ) -> Record {
        let Val::Func(func) = handler else {
            return self.enter(way, Record::default(), info, || false);
        };
        let func = Rc::clone(func);
        self.name_handler(&func, info);
        let layers = self.litestar_layers(flat);
        if func
            .decorators
            .iter()
            .any(|(d, _)| called(d).is_some_and(|(_, w)| w == "asgi"))
        {
            self.litestar_logins(&layers, &form.path, way);
            return self.enter(way, Record::default(), info, || {
                self.call_func(&func, self.asgi_given(), None, None);
                true
            });
        }
        for layer in &layers {
            for key in ["tags", "deprecated"] {
                if let Some(val) = layer.entry(key) {
                    info.say(key, &val);
                }
            }
        }
        let route = layers.last().cloned().unwrap_or(Val::Nothing);
        for key in ["summary", "description", "operation_id"] {
            if let Some(val) = route.entry(key) {
                info.say(key, &val);
            }
        }
        info.status = route
            .entry("status_code")
            .and_then(|s| s.as_int())
            .unwrap_or(match method {
                "POST" => 201,
                "DELETE" => 204,
                _ => 200,
            });
        self.litestar_logins(&layers, &form.path, way);

        let mut declared = Declared::default();
        for path in route.entry("path").map(|p| p.items()).unwrap_or_default() {
            declared
                .elsewhere
                .extend(names_of(&path.as_str().unwrap_or_default()));
        }
        let mut form = form.clone();
        for (_, schema) in &mut form.types {
            *schema = path_type(schema);
        }
        let form = &form;
        let mut given = Given::default();
        let start = self.recorded(|| {
            let mut deps: Vec<(String, Val)> = Vec::new();
            for layer in &layers {
                for (name, val) in layer
                    .entry("dependencies")
                    .map(|d| d.entries())
                    .unwrap_or_default()
                {
                    put(&mut deps, &name, val);
                }
            }
            given = self.litestar_given(&func, &deps, form, &mut declared, way);
            for layer in &layers {
                for (name, param) in layer
                    .entry("parameters")
                    .map(|p| p.entries())
                    .unwrap_or_default()
                {
                    let known = given.named.iter().any(|(n, _)| *n == name);
                    if !known {
                        declared.checked = true;
                        let ty = named(&param, "annotation")
                            .or_else(|| named(&param, "value_type"))
                            .unwrap_or(Val::Nothing);
                        self.litestar_value(&name, &ty, Some(&param), None, &func, form);
                    }
                }
            }
            if let Some(part) = declared.bodies.pop() {
                let dto = layers
                    .iter()
                    .rev()
                    .find_map(|l| l.entry("dto"))
                    .filter(|d| !d.is_nothing());
                let schema = match dto {
                    Some(dto) => self.dto_schema(&part.schema, &dto, true),
                    None => part.schema,
                };
                let mime = part.mime.unwrap_or_else(|| "application/json".to_owned());
                self.note(|r| {
                    r.body(&mime, schema);
                    r.body_optional = !part.required;
                });
            }
        });
        self.pass_decorators(&func, None, way);
        self.litestar_answers(&func, &layers, &route, info);
        if declared.checked {
            let record = self.sub_record(|| {
                let error = Val::ext("litestar", &["exceptions", "ValidationException"]);
                self.raised(&Val::call(error, Vec::new(), Vec::new(), None));
            });
            for reply in record.replies {
                info.reply(
                    reply.status.or(Some(400)),
                    reply.mime.as_deref(),
                    reply.schema,
                );
            }
        }
        let status = info.status;
        self.enter(way, start, info, || {
            let done = self.call_func(&func, given, None, None);
            self.returned(&done, status);
            true
        })
    }

    /// Plugins and hooks get the settings of an application and may add to
    /// them; the application stands for its settings here.
    pub(super) fn litestar_plugins(&self, app: &Rc<Router>, given: &Given, at: Option<&Nd>) {
        let all = |key: &str| given.name(key).map(|v| v.items()).unwrap_or_default();
        let hooks = all("plugins")
            .into_iter()
            .filter(
                |p| matches!(p, Val::Inst(inst) if inst.class.find_method("on_app_init").is_some()),
            )
            .map(|p| self.get(&p, "on_app_init", at))
            .chain(
                all("on_app_init")
                    .into_iter()
                    .filter(|h| matches!(h, Val::Func(_))),
            );
        for hook in hooks {
            self.call_val(&hook, Given::of(vec![Val::Router(Rc::clone(app))]), at);
        }
    }

    /// config.route_handlers.append(...), config.middleware.append(...)
    pub(super) fn litestar_grow(&self, app: &Rc<Router>, what: &str, items: &[Val]) {
        if what == "route_handlers" {
            for one in items {
                self.litestar_add(app, one, None);
            }
        } else if let Some(Val::Map(table)) = app.data.borrow().options.as_ref() {
            let mut all = table.get(what).map(|l| l.items()).unwrap_or_default();
            all.extend(items.iter().cloned());
            table.set(what, Val::list(all));
        }
    }

    /// Guards, middleware and the logins an application is set up with.
    fn litestar_logins(&self, layers: &[Val], path: &str, way: &mut Way) {
        let free = layers.iter().rev().find_map(|l| {
            let opt = l.entry("opt").unwrap_or(Val::Nothing);
            l.entry("exclude_from_auth")
                .or_else(|| opt.entry("exclude_from_auth"))
                .and_then(|e| e.as_bool())
        }) == Some(true);
        for layer in layers {
            for hook in layer
                .entry("on_app_init")
                .map(|h| h.items())
                .unwrap_or_default()
            {
                if let Some((owner, "on_app_init")) = hook.as_member() {
                    self.litestar_backend(owner, layers, path, way);
                }
            }
        }
        for layer in layers {
            for one in layer
                .entry("middleware")
                .map(|m| m.items())
                .unwrap_or_default()
            {
                let patterns = named(&one, "exclude")
                    .map(|e| e.items())
                    .unwrap_or_default();
                let out = patterns
                    .iter()
                    .filter_map(Val::as_str)
                    .any(|p| left_out(&p, path) == Some(true));
                if !free && !out {
                    self.pass_global(&one, way);
                }
            }
            if let Some(hook) = layer.entry("before_request") {
                self.pass(&hook, true, way);
            }
            for guard in layer.entry("guards").map(|g| g.items()).unwrap_or_default() {
                self.pass(&guard, true, way);
            }
        }
    }

    /// JWTAuth(...), SessionAuth(...) and their kin.
    fn litestar_backend(&self, made: &Val, layers: &[Val], path: &str, way: &mut Way) {
        let Some((_, word)) = made_by(made) else {
            return;
        };
        let text = |key: &str, default: &str| {
            named(made, key)
                .and_then(|v| v.as_str())
                .unwrap_or_else(|| default.to_owned())
        };
        let header = || {
            let name = text("auth_header", "Authorization");
            if name.eq_ignore_ascii_case("authorization") {
                Scheme::Bearer
            } else {
                Scheme::Header(name)
            }
        };
        let auth = match word.as_str() {
            "JWTAuth" => any(&[header()], false),
            "JWTCookieAuth" | "OAuth2PasswordBearerAuth" => {
                any(&[header(), Scheme::Cookie(text("key", "token"))], false)
            }
            "SessionAuth" => any(&[Scheme::Cookie("session".to_owned())], false),
            _ => return,
        };
        let key = text("exclude_opt_key", "exclude_from_auth");
        let free = layers.iter().any(|l| {
            l.entry(&key)
                .or_else(|| l.entry("opt")?.entry(&key))
                .and_then(|e| e.as_bool())
                == Some(true)
        });
        if free {
            return;
        }
        for pattern in named(made, "exclude")
            .map(|e| e.items())
            .unwrap_or_default()
        {
            match pattern.as_str().and_then(|p| left_out(&p, path)) {
                Some(true) => return,
                Some(false) => {}
                None => {
                    way.add(Auth::Unknown);
                    way.record
                        .remark("A pattern decides by the path who may call this.");
                    return;
                }
            }
        }
        way.add(auth);
    }

    /// Values for the parameters of a handler or a dependency.
    fn litestar_given(
        &self,
        func: &Rc<Func>,
        deps: &[(String, Val)],
        form: &Form,
        declared: &mut Declared,
        way: &mut Way,
    ) -> Given {
        let mut out = Given::default();
        let own = usize::from(func.owner.is_some() && func.this.is_some());
        for param in self.params_of(&func.nd).into_iter().skip(own) {
            if param.kind != Kind::Plain {
                continue;
            }
            let ty = param
                .ty
                .as_ref()
                .map_or(Val::Nothing, |t| self.eval(t, &func.scope));
            let ty = self.meant(&ty, &func.scope);
            let default = param.default.as_ref().map(|d| self.eval(d, &func.scope));
            let request = self.value_of_type(&ty, &func.scope);
            let val = match param.name.as_str() {
                "request" | "socket" => Val::http(Http::Request("litestar")),
                "headers" => Val::http(Http::Headers),
                "cookies" => Val::http(Http::Cookies),
                "query" => Val::http(Http::Query),
                "state" | "scope" | "route_handler" | "app" => Val::opaque(None),
                "body" => {
                    self.note(|r| r.body_whole = true);
                    Val::opaque(None)
                }
                "data" => {
                    declared.checked = true;
                    self.litestar_data(&ty, default.as_ref(), func, declared)
                }
                _ if matches!(request.as_http(), Some(Http::Request(_))) => request,
                name => match deps.iter().find(|(n, _)| n == name) {
                    Some((_, dep)) => self.litestar_dependency(dep, deps, form, declared, way),
                    None => {
                        // Dependency() marks one that is provided elsewhere.
                        let marks = unwrapped(&ty).1;
                        let provided = default.iter().chain(marks.iter()).any(|m| {
                            mark_word(m).is_some_and(|(_, w)| {
                                matches!(
                                    w.as_str(),
                                    "Dependency" | "NamedDependency" | "SkipValidation"
                                )
                            })
                        });
                        if provided {
                            request
                        } else if !names_of(&form.path).iter().any(|n| n == name)
                            && declared.elsewhere.iter().any(|n| n == name)
                        {
                            // A parameter of another path of this handler.
                            default.clone().unwrap_or(Val::Null)
                        } else {
                            declared.checked = true;
                            self.litestar_value(name, &ty, None, default.as_ref(), func, form)
                        }
                    }
                },
            };
            out.named.push((param.name, val));
        }
        out
    }

    fn litestar_dependency(
        &self,
        dep: &Val,
        deps: &[(String, Val)],
        form: &Form,
        declared: &mut Declared,
        way: &mut Way,
    ) -> Val {
        let target = match called(dep) {
            Some((_, word)) if word == "Provide" => dep
                .as_call()
                .and_then(|(_, args, _)| args.first().cloned())
                .or_else(|| named(dep, "dependency"))
                .unwrap_or(Val::Nothing),
            _ => dep.clone(),
        };
        let func = match &target {
            Val::Func(func) => Rc::clone(func),
            Val::Class(class) => {
                let Some(init) = class.find_method("__init__") else {
                    return self.row(class);
                };
                let Val::Func(init) = super::interp::bound(&init, &self.row(class)) else {
                    return Val::opaque(None);
                };
                let (given, own) =
                    self.own_reads(|| self.litestar_given(&init, deps, form, declared, way));
                let mut made = Val::Nothing;
                let record = self.sub_record(|| {
                    self.note(|r| r.reads = own);
                    made = self.instance(class, given, None);
                });
                way.follow(record, &class.name, true);
                return made;
            }
            _ => return Val::opaque(None),
        };
        // A dependency that asks for itself would never end.
        let inner: Vec<(String, Val)> = deps
            .iter()
            .filter(|(_, d)| d.address() != dep.address())
            .cloned()
            .collect();
        let (given, own) =
            self.own_reads(|| self.litestar_given(&func, &inner, form, declared, way));
        let mut done = Val::Nothing;
        let record = self.sub_record(|| {
            self.note(|r| r.reads = own);
            done = self.call_func(&func, given, None, None);
        });
        way.follow(record, &func.name, true);
        if done.is_nothing() {
            Val::opaque(None)
        } else {
            done
        }
    }

    /// One parameter out of the path, the query, a header or a cookie.
    fn litestar_value(
        &self,
        name: &str,
        ty: &Val,
        mark: Option<&Val>,
        default: Option<&Val>,
        func: &Rc<Func>,
        form: &Form,
    ) -> Val {
        let scope = &func.scope;
        let mut ty = ty.clone();
        let mut slot = None;
        // FromHeader[str], FromQuery[int]
        if let Some((base, args)) = generic_of(&ty) {
            let word = base
                .ext_name()
                .map(|(_, n)| last(&n).to_owned())
                .unwrap_or_default();
            let from = match word.as_str() {
                "FromPath" => Some(Slot::Path),
                "FromQuery" => Some(Slot::Query),
                "FromHeader" => Some(Slot::Header),
                "FromCookie" => Some(Slot::Cookie),
                _ => None,
            };
            if from.is_some() {
                slot = from;
                let inner = args.first().cloned().unwrap_or(Val::Nothing);
                ty = inner;
            }
        }
        let (_, marks) = unwrapped(&ty);
        let mark = mark
            .cloned()
            .or_else(|| {
                default
                    .filter(|d| called(d).is_some_and(|(_, w)| w.ends_with("Parameter")))
                    .cloned()
            })
            .or_else(|| {
                marks
                    .iter()
                    .find(|m| called(m).is_some_and(|(_, w)| w.ends_with("Parameter")))
                    .cloned()
            });
        let mut field = self.one_field(name, &ty, default, scope);
        field.name = name.to_owned();
        if let Some(mark) = &mark {
            self.constrain(&mut field.schema, mark);
            let word = called(mark).map(|(_, w)| w).unwrap_or_default();
            let alias = |key: &str| named(mark, key).and_then(|a| a.as_str());
            for (key, place) in [
                ("header", Slot::Header),
                ("cookie", Slot::Cookie),
                ("query", Slot::Query),
            ] {
                if let Some(text) = alias(key) {
                    slot = Some(place);
                    field.name = text;
                }
            }
            let place = match word.as_str() {
                "HeaderParameter" => Some(Slot::Header),
                "CookieParameter" => Some(Slot::Cookie),
                "QueryParameter" => Some(Slot::Query),
                "PathParameter" => Some(Slot::Path),
                _ => None,
            };
            if place.is_some() {
                slot = place;
                if let Some(text) = alias("name") {
                    field.name = text;
                }
            }
            if let Some(required) = named(mark, "required").and_then(|r| r.as_bool()) {
                field.required = required;
            }
            if let Some(val) = named(mark, "default").filter(|d| !d.is_nothing()) {
                field.required = false;
                self.set_default(&mut field.schema, &val);
            }
        }
        // None among the types makes it optional here.
        if field.schema.get("nullable") == Some(&json!(true)) {
            field.required = false;
        }
        let in_path = names_of(&form.path).iter().any(|n| n == name);
        let slot = slot.unwrap_or(if in_path { Slot::Path } else { Slot::Query });
        if slot == Slot::Path {
            field.required = true;
            if let Some((_, schema)) = form.types.iter().find(|(n, _)| n == name) {
                if is_unknown_schema(&field.schema) {
                    field.schema = schema.clone();
                }
            }
        }
        let schema = field.schema.clone();
        self.declare(slot, &field, false, mark.as_ref());
        let (inner, _) = unwrapped(&ty);
        match self.value_of_type(&inner, scope) {
            val if val.is_opaque() => Val::shaped(schema),
            val => val,
        }
    }

    /// The data parameter is the body.
    fn litestar_data(
        &self,
        ty: &Val,
        default: Option<&Val>,
        func: &Rc<Func>,
        declared: &mut Declared,
    ) -> Val {
        let scope = &func.scope;
        let mut mime = None;
        let mut ty = ty.clone();
        if let Some((base, args)) = generic_of(&ty) {
            let word = base
                .ext_name()
                .map(|(_, n)| last(&n).to_owned())
                .unwrap_or_default();
            mime = match word.as_str() {
                "JSONBody" => Some("application/json"),
                "URLEncodedBody" => Some(FORM),
                "MultipartBody" => Some(PARTS),
                "MsgPackBody" => Some("application/vnd.msgpack"),
                _ => None,
            }
            .map(str::to_owned);
            if mime.is_some() || word == "DTOData" {
                let inner = args.first().cloned().unwrap_or(Val::Nothing);
                ty = inner;
            }
        }
        let (inner, marks) = unwrapped(&ty);
        for mark in marks.iter().chain(default) {
            let Some(kind) = named(mark, "media_type") else {
                continue;
            };
            let words = kind.as_str().unwrap_or_else(|| kind.words()).to_lowercase();
            mime = Some(
                if words.contains("url_encoded") || words.contains("urlencoded") {
                    FORM
                } else if words.contains("multi") {
                    PARTS
                } else if words.contains("messagepack") || words.contains("msgpack") {
                    "application/vnd.msgpack"
                } else {
                    "application/json"
                }
                .to_owned(),
            );
        }
        let field: FieldOf = self.one_field("data", &ty, default, scope);
        let upload = self.is_upload(&inner);
        let whole = self.settled(&field.schema);
        let files = upload
            || whole
                .get("properties")
                .and_then(Value::as_object)
                .is_some_and(|p| p.values().any(is_binary));
        let mime = mime.or_else(|| files.then(|| PARTS.to_owned()));
        declared.bodies.push(BodyPart {
            name: "data".to_owned(),
            schema: if ty.is_nothing() {
                unknown_schema()
            } else {
                field.schema
            },
            required: field.required,
            embed: false,
            mime,
        });
        self.value_of_type(&inner, scope)
    }

    fn litestar_answers(&self, func: &Rc<Func>, layers: &[Val], route: &Val, info: &mut Info) {
        let scope = &func.scope;
        let ty = func
            .nd
            .field("return_type")
            .map(|t| self.eval(&t, scope))
            .map_or(Val::Nothing, |t| self.meant(&t, scope));
        let known = func.nd.field("return_type").is_some();
        let media = layers
            .iter()
            .rev()
            .find_map(|l| l.entry("media_type"))
            .map(|m| {
                m.as_str().unwrap_or_else(|| {
                    last(&m.ext_name().map(|(_, n)| n).unwrap_or_default()).to_lowercase()
                })
            });
        let mut inner = ty.clone();
        let mut own = false;
        if let Some((base, args)) = generic_of(&ty) {
            if base.ext_name().is_some_and(|(p, n)| {
                matches!(p, "litestar" | "starlite") && last(&n) == "Response"
            }) {
                inner = args.first().cloned().unwrap_or(Val::Nothing);
            }
        } else if let Some((pkg, name)) = ty.ext_name() {
            own = matches!(pkg, "litestar" | "starlite")
                && matches!(
                    last(&name),
                    "Response" | "Redirect" | "Template" | "File" | "Stream" | "ServerSentEvent"
                );
            if last(&name) == "Redirect" {
                if route.entry("status_code").is_none() {
                    info.status = 302;
                } else {
                    // Its document says so; Redirect() has a status of its own.
                    info.reply(Some(info.status), None, None);
                }
            }
        }
        if known && !own {
            if inner.is_nothing() {
                info.reply(Some(info.status), None, None);
            } else {
                let mut schema = self.type_schema(&inner, scope);
                let dto = layers
                    .iter()
                    .rev()
                    .find_map(|l| l.entry("return_dto"))
                    .or_else(|| layers.iter().rev().find_map(|l| l.entry("dto")))
                    .filter(|d| !d.is_nothing());
                if let Some(dto) = dto {
                    schema = self.dto_schema(&schema, &dto, false);
                }
                let text =
                    schema.get("type") == Some(&json!("string")) && schema.get("format").is_none();
                let mime = match media.as_deref() {
                    Some("text") => "text/plain".to_owned(),
                    Some("html") => "text/html".to_owned(),
                    Some("json") => "application/json".to_owned(),
                    Some(other) if other.contains('/') => other.to_owned(),
                    _ if text => "text/plain".to_owned(),
                    _ => "application/json".to_owned(),
                };
                if !is_unknown_schema(&schema) {
                    info.reply(Some(info.status), Some(&mime), Some(schema));
                }
            }
        } else if matches!(media.as_deref(), Some("html" | "text/html")) && !own {
            info.reply(Some(info.status), Some("text/html"), Some(string_schema()));
        }
        // responses={404: ResponseSpec(data_container=Problem)}
        for layer in layers.iter().rev() {
            for (key, spec) in layer
                .entry("responses")
                .map(|r| r.entries())
                .unwrap_or_default()
            {
                let schema = named(&spec, "data_container")
                    .or_else(|| spec.as_call()?.1.first().cloned())
                    .filter(|m| !m.is_nothing())
                    .map(|m| self.type_schema(&m, scope));
                info.reply(key.parse().ok(), Some("application/json"), schema);
            }
            // The document shows the library's own answer for these, whatever
            // handler the application has for them.
            for what in layer.entry("raises").map(|r| r.items()).unwrap_or_default() {
                let handlers = self.failures.replace(Vec::new());
                let record = self.sub_record(|| self.raised(&what));
                self.failures.replace(handlers);
                for reply in record.replies {
                    if !info.replies.iter().any(|r| r.status == reply.status) {
                        info.replies.push(reply);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::left_out;

    #[test]
    fn patterns_leave_paths_out() {
        assert_eq!(left_out("/login", "/login"), Some(true));
        assert_eq!(left_out("^/schema", "/api/schema"), Some(false));
        assert_eq!(left_out("^/pub$", "/public"), Some(false));
        assert_eq!(left_out("/v[0-9]/open", "/v1/open"), None);
    }
}
