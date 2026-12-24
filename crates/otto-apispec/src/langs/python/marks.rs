//! Decorators that declare the request and the answers of a handler.

use std::rc::Rc;

use serde_json::{json, Value};

use super::interp::{Given, Py};
use super::login::Way;
use super::ops::Info;
use super::params::make_binary;
use super::routers::method_list;
use super::types::{called, last, named};
use crate::ast::Nd;
use crate::langs::script::record::string_schema;
use crate::langs::script::value::{Class, Func, Slot, Val};
use crate::model::{is_unknown_schema, unknown_schema, Auth, Scheme};

const JSON: &str = "application/json";

fn slot_of(place: &str) -> Option<Slot> {
    Some(match place {
        "json" | "body" | "json_or_form" => Slot::Body,
        "form" | "formData" | "files" | "file" => Slot::Form,
        "query" | "querystring" | "args" | "values" => Slot::Query,
        "path" | "view_args" | "match_info" => Slot::Path,
        "headers" | "header" => Slot::Header,
        "cookies" | "cookie" => Slot::Cookie,
        _ => return None,
    })
}

fn given_of(val: &Val) -> Given {
    val.as_call()
        .map_or_else(Given::default, |(_, args, named)| Given {
            args: args.to_vec(),
            named: named.to_vec(),
        })
}

impl Py {
    /// The schema of whatever a decorator was given: a class, an object, a
    /// table of fields or a type.
    pub fn stated_schema(&self, val: &Val) -> Value {
        match val {
            Val::Map(map) if map.get("%parser").is_none() => {
                // A schema that is written out
                let plain = val.entry("%fields").is_none() && val.entry("%list").is_none();
                if plain
                    && (val.entry("type").and_then(|t| t.as_str()).is_some()
                        || val.entry("$ref").is_some())
                {
                    if let Some(json) = val.to_json() {
                        return json;
                    }
                }
                self.table_of_fields(val)
            }
            Val::List(items) => {
                let one = items
                    .borrow()
                    .first()
                    .map_or_else(unknown_schema, |v| self.stated_schema(v));
                json!({"type": "array", "items": one})
            }
            Val::Inst(_) => self.schema_of(val),
            Val::Sym(_) if called(val).is_some_and(|(_, n)| n == "inline_serializer") => {
                // inline_serializer(name, fields, many=...)
                let given = given_of(val);
                let made = Val::map(vec![
                    (
                        "%name".to_owned(),
                        given.get(0, "name").unwrap_or(Val::Nothing),
                    ),
                    (
                        "%fields".to_owned(),
                        given.get(1, "fields").unwrap_or(Val::Nothing),
                    ),
                ]);
                let one = self.table_of_fields(&made);
                if given.flag("many") == Some(true) {
                    json!({"type": "array", "items": one})
                } else {
                    one
                }
            }
            Val::Sym(_) if called(val).is_some_and(|(p, n)| p == "drf_yasg" && n == "Schema") => {
                self.stated_schema(&self.yasg(val))
            }
            Val::Sym(_) if val.ext_name().is_some() && open_type(val).is_some() => {
                open_type(val).unwrap_or_else(unknown_schema)
            }
            Val::Class(_) | Val::Sym(_) => {
                let schema = self.type_schema(val, &self.module_at(0).scope);
                if is_unknown_schema(&schema) {
                    self.field_schema(val).map_or(schema, |(s, _)| s)
                } else {
                    schema
                }
            }
            Val::Str(name) => self
                .class_named(name, usize::MAX)
                .map_or_else(unknown_schema, |c| self.stated_schema(&Val::Class(c))),
            _ => unknown_schema(),
        }
    }

    /// Declare the values of one place of the request.
    pub fn takes(&self, place: &str, schema: Value, mime: Option<&str>, required: bool) {
        let Some(slot) = slot_of(place) else { return };
        match slot {
            Slot::Body => self.note(|r| {
                r.body(mime.unwrap_or(JSON), schema);
                r.body_optional = !required;
            }),
            Slot::Form if place.starts_with("file") => {
                let mut whole = self.settled(&schema);
                if let Some(props) = whole.get_mut("properties").and_then(Value::as_object_mut) {
                    props.values_mut().for_each(make_binary);
                }
                self.note(|r| {
                    // The other fields travel in the same form.
                    if let Some(at) = r
                        .bodies
                        .iter()
                        .position(|b| b.mime == "application/x-www-form-urlencoded")
                    {
                        let other = r.bodies.remove(at);
                        whole = merged(&other.schema, &whole);
                    }
                    r.body("multipart/form-data", whole);
                });
            }
            Slot::Form => self.note(|r| {
                if let Some(known) = r
                    .bodies
                    .iter_mut()
                    .find(|b| b.mime == "multipart/form-data")
                {
                    known.schema = merged(&known.schema, &schema);
                } else {
                    r.body(mime.unwrap_or("application/x-www-form-urlencoded"), schema);
                }
            }),
            slot => self.fields_as_reads(slot, schema),
        }
    }

    /// Values the decorators hand to the function.
    fn hand_over(&self, name: Option<&str>, val: Val) {
        let mut shared = self.shared.borrow_mut();
        let key = if name.is_some() {
            "local:%named"
        } else {
            "local:%args"
        };
        let entry = shared.entry(key.to_owned()).or_insert_with(|| {
            if name.is_some() {
                Val::map(Vec::new())
            } else {
                Val::list(Vec::new())
            }
        });
        match (entry, name) {
            (Val::Map(map), Some(name)) => map.set(name, val),
            (Val::List(list), None) => list.borrow_mut().push(val),
            _ => {}
        }
    }

    pub fn extra_given(&self, func: &Rc<Func>, given: &mut Given) {
        let shared = self.shared.borrow();
        if let Some(args) = shared.get("local:%args") {
            given.args.extend(args.items());
        }
        let Some(named) = shared.get("local:%named") else {
            return;
        };
        let params = self.params_of(&func.nd);
        for (name, val) in named.entries() {
            if params.iter().any(|p| p.name == name) && !given.named.iter().any(|(n, _)| *n == name)
            {
                given.named.push((name, val));
            }
        }
    }

    pub fn read_marks(
        &self,
        func: &Rc<Func>,
        class: Option<(&Rc<Class>, &str)>,
        way: &mut Way,
        info: &mut Info,
    ) {
        if let Some((class, action)) = class {
            self.read_class_marks(class, action, info);
        }
        for (dec, _) in &func.decorators {
            self.read_mark(dec, func, way, info);
        }
    }

    pub fn read_class_marks(&self, class: &Rc<Class>, action: &str, info: &mut Info) {
        for near in class.line_up() {
            for (dec, _) in &near.decorators {
                if dec.entry("%mark").is_some() {
                    let mut way = Way::default();
                    self.router_mark(dec, None, &mut way, info);
                    continue;
                }
                let Some((_, word)) = called(dec) else {
                    continue;
                };
                if word == "extend_schema_view" {
                    if let Some(own) = named(dec, action) {
                        self.document(&own, info);
                    }
                } else if word == "extend_schema" {
                    self.document(dec, info);
                } else if word == "method_decorator" {
                    let of = named(dec, "name").and_then(|n| n.as_str());
                    if of.as_deref() == Some(action) {
                        if let Some(own) = given_of(dec).get(0, "decorator") {
                            self.document(&own, info);
                        }
                    }
                }
            }
        }
    }

    fn read_mark(&self, dec: &Val, func: &Rc<Func>, way: &mut Way, info: &mut Info) {
        if dec.entry("%mark").is_some() {
            self.router_mark(dec, Some(func), way, info);
            return;
        }
        let Some((pkg, word)) = called(dec) else {
            return;
        };
        let given = given_of(dec);
        match (pkg.as_str(), word.as_str()) {
            ("webargs" | "flask_apispec", "use_args" | "use_kwargs") => {
                let what = given
                    .get(0, "argmap")
                    .or_else(|| given.name("args"))
                    .unwrap_or(Val::Nothing);
                let val = self.webargs(&what, &given);
                let own = matches!(what, Val::Map(_)) && what.entry("%fields").is_none();
                if word == "use_args" {
                    let name = given.name("arg_name").and_then(|n| n.as_str());
                    self.hand_over(name.as_deref(), val);
                } else if own {
                    // The function takes the names of the table, not those sent.
                    for (name, field) in what.entries() {
                        let schema = self
                            .field_schema(&field)
                            .map_or_else(unknown_schema, |(s, _)| s);
                        self.hand_over(Some(&name), Val::shaped(schema));
                    }
                } else {
                    for (name, val) in self.fields_of(&val) {
                        self.hand_over(Some(&name), val);
                    }
                }
            }
            (
                "flask_restful" | "flask_restx" | "flask_apispec",
                "marshal_with" | "marshal_list_with",
            ) => {
                self.marshal(&word, &given, info);
            }
            ("drf_spectacular" | "drf_yasg", _) => self.document(dec, info),
            ("sanic_ext" | "sanic_openapi", "validate")
            | ("spectree", "validate")
            | ("flask_pydantic", "validate") => {
                self.checked_by_models(&pkg, &given, func, info);
            }
            ("sanic_ext" | "sanic_openapi", _) => self.sanic_mark(&word, &given, info),
            ("quart_schema", _) => {
                let Some(model) = given.args.first() else {
                    return;
                };
                let schema = self.stated_schema(model);
                match word.as_str() {
                    "validate_request" => {
                        let form = given
                            .name("source")
                            .is_some_and(|s| s.words().to_lowercase().contains("form"));
                        self.takes(if form { "form" } else { "json" }, schema, None, true);
                        self.hand_over(
                            Some("data"),
                            self.value_of_type(model, &self.module_at(0).scope),
                        );
                    }
                    "validate_querystring" => {
                        self.takes("query", schema, None, true);
                        self.hand_over(
                            Some("query_args"),
                            self.value_of_type(model, &self.module_at(0).scope),
                        );
                    }
                    "validate_headers" => {
                        self.takes("headers", dashed(&self.settled(&schema)), None, true)
                    }
                    "validate_response" | "document_response" => {
                        let status = given.args.get(1).and_then(Val::as_int).unwrap_or(200);
                        info.reply(Some(status), Some(JSON), Some(schema));
                    }
                    "tag" => info.say("tags", model),
                    "operation_id" => info.say("operation_id", model),
                    _ => {}
                }
            }
            ("aiohttp_apispec", _) => {
                let place = match word.as_str() {
                    "docs" => {
                        for key in ["tags", "summary", "description", "deprecated"] {
                            if let Some(val) = given.name(key) {
                                info.say(key, &val);
                            }
                        }
                        for one in given
                            .name("parameters")
                            .map(|p| p.items())
                            .unwrap_or_default()
                        {
                            self.written_param(&one);
                        }
                        self.answers_by_status(
                            &given.name("responses").unwrap_or(Val::Nothing),
                            info,
                        );
                        return;
                    }
                    "response_schema" => {
                        let status = given.get(1, "code").and_then(|c| c.as_int()).unwrap_or(200);
                        let schema = given.args.first().map(|s| self.stated_schema(s));
                        info.reply(Some(status), Some(JSON), schema);
                        return;
                    }
                    "request_schema" | "use_kwargs" => given
                        .get(1, "location")
                        .or_else(|| {
                            given
                                .name("locations")
                                .and_then(|l| l.items().first().cloned())
                        })
                        .and_then(|l| l.as_str())
                        .unwrap_or_else(|| "json".to_owned()),
                    "json_schema" => "json".to_owned(),
                    "querystring_schema" => "querystring".to_owned(),
                    "match_info_schema" => "match_info".to_owned(),
                    "headers_schema" => "headers".to_owned(),
                    "cookies_schema" => "cookies".to_owned(),
                    "form_schema" => "form".to_owned(),
                    _ => return,
                };
                if let Some(what) = given.args.first() {
                    self.takes(&place, self.stated_schema(what), None, true);
                }
            }
            _ => {}
        }
    }

    /// {'in': 'header', 'name': 'X-Token', 'schema': {...}, 'required': True}
    fn written_param(&self, about: &Val) {
        let text = |key: &str| about.entry(key).and_then(|v| v.as_str());
        let (Some(name), Some(place)) = (text("name"), text("in")) else {
            return;
        };
        let required = about.entry("required").and_then(|r| r.as_bool()) == Some(true);
        let schema = match about.entry("schema") {
            Some(schema) => self.stated_schema(&schema),
            None => text("type").map_or_else(string_schema, |t| json!({ "type": t })),
        };
        if place == "body" {
            self.takes("json", schema, None, required);
            return;
        }
        if let Some(slot) = slot_of(&place) {
            self.described(slot, &name, schema, required, text("description"));
        }
    }

    /// Note a value of the request together with its description.
    fn described(
        &self,
        slot: Slot,
        name: &str,
        schema: Value,
        required: bool,
        text: Option<String>,
    ) {
        self.note(|r| {
            r.read(slot, name, schema, required);
            r.describe(slot, name, text);
        });
    }

    /// use_args of webargs, and parser.parse(schema, request).
    pub fn webargs(&self, what: &Val, given: &Given) -> Val {
        let place = given
            .name("location")
            .or_else(|| {
                given
                    .name("locations")
                    .and_then(|l| l.items().first().cloned())
            })
            .and_then(|l| l.as_str())
            .unwrap_or_else(|| "json".to_owned());
        let schema = self.stated_schema(what);
        self.takes(&place, schema.clone(), None, true);
        Val::shaped(schema)
    }

    fn marshal(&self, word: &str, given: &Given, info: &mut Info) {
        let Some(what) = given
            .get(0, "fields")
            .or_else(|| given.args.first().cloned())
        else {
            return;
        };
        let mut schema = self.stated_schema(&what);
        if word == "marshal_list_with" || given.flag("as_list") == Some(true) {
            schema = json!({"type": "array", "items": schema});
        }
        if let Some(name) = given.name("envelope").and_then(|e| e.as_str()) {
            schema = json!({"type": "object", "properties": {name: schema}});
        }
        let status = given.name("code").and_then(|c| c.as_int());
        if let Some(status) = status {
            info.status = status;
        }
        info.model = Some(schema);
        info.converts = true;
        // A list is written item by item, without saying so.
        info.per_item = true;
    }

    /// Decorators of blueprints, namespaces and Api objects.
    fn router_mark(&self, dec: &Val, func: Option<&Rc<Func>>, way: &mut Way, info: &mut Info) {
        let Some(word) = dec.entry("%mark").and_then(|m| m.as_str()) else {
            return;
        };
        let given = Given {
            args: dec.entry("%args").map(|a| a.items()).unwrap_or_default(),
            named: dec.entry("%given").map(|g| g.entries()).unwrap_or_default(),
        };
        let framework = dec
            .entry("%router")
            .and_then(|r| r.as_router())
            .map_or("", |r| r.framework);
        let first = given.args.first().cloned();
        match (framework, word.as_str()) {
            ("flask-smorest", "arguments") => {
                let what = given.get(0, "schema").unwrap_or(Val::Nothing);
                let place = given
                    .get(1, "location")
                    .and_then(|l| l.as_str())
                    .unwrap_or_else(|| "json".to_owned());
                let mime = given.name("content_type").and_then(|c| c.as_str());
                let schema = self.stated_schema(&what);
                self.takes(
                    &place,
                    schema.clone(),
                    mime.as_deref(),
                    given.flag("required") != Some(false),
                );
                let val = Val::shaped(schema.clone());
                if given.flag("as_kwargs") == Some(true) {
                    for (name, val) in self.fields_of(&val) {
                        self.hand_over(Some(&name), val);
                    }
                } else {
                    self.hand_over(None, val);
                }
                let (mime, body) = super::replies::error_body("smorest", None);
                info.reply(Some(422), mime.as_deref(), body);
            }
            ("flask-smorest", "response") => {
                let status = first
                    .as_ref()
                    .and_then(super::replies::status_of)
                    .unwrap_or(200);
                info.status = status;
                match given.get(1, "schema").filter(|s| !s.is_nothing()) {
                    Some(what) => {
                        info.model = Some(self.stated_schema(&what));
                        info.converts = status != 204;
                    }
                    None if status == 204 => info.reply(Some(204), None, None),
                    None => {}
                }
            }
            ("flask-smorest", "alt_response") => {
                let status = first.as_ref().and_then(super::replies::status_of);
                let schema = given
                    .name("schema")
                    .filter(|s| !s.is_nothing())
                    .map(|s| self.stated_schema(&s));
                let (mime, body) = super::replies::error_body("smorest", None);
                match schema {
                    Some(schema) => info.reply(status, Some(JSON), Some(schema)),
                    None => info.reply(status, mime.as_deref(), body),
                }
            }
            ("flask-smorest", "paginate") => {
                self.note(|r| {
                    r.read(
                        Slot::Query,
                        "page",
                        json!({"type": "integer", "minimum": 1, "default": 1}),
                        false,
                    );
                    r.read(
                        Slot::Query,
                        "page_size",
                        json!({"type": "integer", "minimum": 1, "default": 10}),
                        false,
                    );
                });
                self.hand_over(Some("pagination_parameters"), Val::opaque(None));
            }
            ("apiflask", "input") => {
                let what = first.unwrap_or(Val::Nothing);
                let place = given
                    .get(1, "location")
                    .and_then(|l| l.as_str())
                    .unwrap_or_else(|| "json".to_owned());
                let schema = self.stated_schema(&what);
                let place = if place == "form_and_files" {
                    "files".to_owned()
                } else {
                    place
                };
                self.takes(&place, schema.clone(), None, true);
                let name = given
                    .name("arg_name")
                    .and_then(|n| n.as_str())
                    .unwrap_or_else(|| format!("{place}_data"));
                self.hand_over(Some(&name), Val::shaped(schema));
                let (mime, body) = super::replies::error_body("apiflask:checked", None);
                info.reply(Some(422), mime.as_deref(), body);
            }
            ("apiflask", "output") => {
                let status = given
                    .get(1, "status_code")
                    .and_then(|s| s.as_int())
                    .unwrap_or(200);
                info.status = status;
                if let Some(what) = first {
                    info.model = Some(self.stated_schema(&what));
                    info.converts = status != 204;
                }
            }
            (_, "auth_required") => {
                let auth = first
                    .as_ref()
                    .and_then(|a| {
                        let (pkg, word) = called(a)?;
                        self.object_login(&pkg, &word, a)
                    })
                    .unwrap_or(Auth::Unknown);
                way.add(auth);
            }
            (_, "marshal_with" | "marshal_list_with") => self.marshal(&word, &given, info),
            (_, "expect") => {
                for what in &given.args {
                    if let Some(args) = what.entry("%parser") {
                        self.parsed(&args.items());
                    } else {
                        self.takes("json", self.stated_schema(what), None, true);
                    }
                }
            }
            (_, "response") => {
                let status = first.as_ref().and_then(super::replies::status_of);
                let schema = given
                    .get(2, "model")
                    .filter(|m| !m.is_nothing())
                    .map(|m| self.stated_schema(&m));
                info.reply(status, schema.as_ref().map(|_| JSON), schema);
            }
            (_, "param") => {
                let Some(name) = first.and_then(|n| n.as_str()) else {
                    return;
                };
                let place = given
                    .get(2, "_in")
                    .and_then(|p| p.as_str())
                    .unwrap_or_else(|| "query".to_owned());
                let schema = given
                    .name("type")
                    .and_then(|t| {
                        self.type_of_reader(&t)
                            .or_else(|| Some(json!({"type": t.as_str()?})))
                    })
                    .unwrap_or_else(string_schema);
                // A parameter of the class may be one of its paths.
                if let Some(slot) = slot_of(&place) {
                    let required = given.flag("required") == Some(true);
                    let text = given.get(1, "description").and_then(|d| d.as_str());
                    self.described(slot, &name, schema, required, text);
                }
            }
            (_, "deprecated") => info.deprecated = true,
            (_, "doc") => self.read_doc(&given, func, info),
            _ => {}
        }
    }

    /// The table that doc() of flask-restx, flask-smorest and APIFlask takes.
    fn read_doc(&self, given: &Given, func: Option<&Rc<Func>>, info: &mut Info) {
        let mut entries = given.named.clone();
        if let Some(Val::Str(id)) = given.args.first() {
            entries.push(("id".to_owned(), Val::Str(id.clone())));
        }
        // doc(get={...}) on a class is for one method.
        if func.is_none() {
            let low = self.method_now().unwrap_or_default().to_lowercase();
            if let Some(own) = given.name(&low) {
                entries.extend(own.entries());
            }
        }
        for (key, val) in &entries {
            match key.as_str() {
                "tags" | "summary" | "description" | "deprecated" | "operation_id"
                | "operationId" => info.say(key, val),
                "id" => info.say("operation_id", val),
                "params" => {
                    for (name, about) in val.entries() {
                        let place = about
                            .entry("in")
                            .and_then(|p| p.as_str())
                            .unwrap_or_else(|| "query".to_owned());
                        let schema = about
                            .entry("type")
                            .and_then(|t| t.as_str())
                            .map_or_else(string_schema, |t| json!({ "type": t }));
                        let required =
                            about.entry("required").and_then(|r| r.as_bool()) == Some(true);
                        let text = about
                            .as_str()
                            .or_else(|| about.entry("description")?.as_str());
                        if let Some(slot) = slot_of(&place) {
                            self.described(slot, &name, schema, required, text);
                        }
                    }
                }
                "body" => self.takes("json", self.stated_schema(val), None, true),
                "model" => {
                    if info.model.is_none() {
                        info.reply(Some(200), Some(JSON), Some(self.stated_schema(val)));
                    }
                }
                "responses" => self.answers_by_status(val, info),
                "security" => {
                    info.security = Some(self.named_logins(val));
                }
                _ => {}
            }
        }
    }

    /// security='apikey', ['apikey', {'oauth2': 'read'}] or None: names out of
    /// the authorizations of an Api or a Namespace.
    pub fn named_logins(&self, val: &Val) -> Auth {
        if val.is_nothing() || val.items().is_empty() && !matches!(val, Val::Str(_) | Val::Map(_)) {
            return Auth::None;
        }
        let names: Vec<String> = val
            .items()
            .iter()
            .flat_map(|one| match one {
                Val::Map(_) => one.entries().into_iter().map(|(n, _)| n).collect(),
                other => other.as_str().into_iter().collect::<Vec<_>>(),
            })
            .collect();
        let routers = self.routers.borrow();
        let mut any_of = Vec::new();
        for name in names {
            let about = routers.iter().find_map(|r| {
                r.option("authorizations")
                    .or_else(|| r.prop("authorizations"))
                    .and_then(|a| a.entry(&name))
            });
            let text = |key: &str| {
                let val = about.as_ref()?.entry(key)?;
                val.as_str()
            };
            let scheme = match (text("type").as_deref(), text("in").as_deref(), text("name")) {
                (Some("basic"), ..) => Scheme::Basic,
                (Some("oauth2"), ..) => Scheme::Bearer,
                (Some("http"), ..) if text("scheme").as_deref() == Some("basic") => Scheme::Basic,
                (Some("http"), ..) => Scheme::Bearer,
                (Some("apiKey"), Some("query"), Some(key)) => Scheme::Query(key),
                (Some("apiKey"), Some("cookie"), Some(key)) => Scheme::Cookie(key),
                (Some("apiKey"), _, Some(key)) => Scheme::Header(key),
                _ => return Auth::Unknown,
            };
            any_of.push(vec![scheme]);
        }
        if any_of.is_empty() {
            return Auth::Unknown;
        }
        Auth::Schemes {
            any_of,
            optional: false,
        }
    }

    /// {200: Schema, 404: 'text', 201: ('text', model)}, or only the numbers.
    fn answers_by_status(&self, table: &Val, info: &mut Info) {
        if let Val::List(codes) = table {
            for status in codes.borrow().iter().filter_map(Val::as_int) {
                info.reply(Some(status), None, None);
            }
        }
        for (key, val) in table.entries() {
            // (200, 'application/pdf') of drf-spectacular
            let status = key
                .trim_matches(['(', '['])
                .get(..3)
                .and_then(|s| s.parse::<i64>().ok());
            let said = key
                .trim_end_matches([')', ']'])
                .split_once(',')
                .map(|(_, m)| m.trim().trim_matches(['"', '\'']).to_owned())
                .filter(|m| m.contains('/'));
            let mut mime = said.as_deref().unwrap_or(JSON);
            let schema = match &val {
                Val::Null | Val::Nothing | Val::Str(_) => None,
                Val::List(items) => items
                    .borrow()
                    .get(1)
                    .filter(|m| !m.is_nothing())
                    .map(|m| self.stated_schema(m)),
                Val::Map(_) if val.entry("schema").is_some() => {
                    val.entry("schema").map(|s| self.stated_schema(&s))
                }
                Val::Map(_) if val.entry("content").is_some() => val
                    .entry("content")
                    .and_then(|c| c.entries().first().map(|(_, e)| e.clone()))
                    .and_then(|e| e.entry("schema"))
                    .map(|s| self.stated_schema(&s)),
                Val::Map(_) if val.entry("description").is_some() && val.entries().len() == 1 => {
                    None
                }
                Val::Sym(_)
                    if called(&val).is_some_and(|(_, n)| {
                        matches!(n.as_str(), "OpenApiResponse" | "Response")
                    }) =>
                {
                    let given = given_of(&val);
                    // OpenApiResponse(response, description), openapi.Response(description, schema)
                    let inner = given
                        .name("response")
                        .or_else(|| given.name("schema"))
                        .or_else(|| {
                            given
                                .args
                                .iter()
                                .take(2)
                                .find(|a| !matches!(a, Val::Str(_)))
                                .cloned()
                        });
                    inner
                        .filter(|i| !i.is_nothing())
                        .map(|i| self.stated_schema(&i))
                }
                other if other.words().contains("BINARY") => {
                    mime = said.as_deref().unwrap_or("application/octet-stream");
                    Some(json!({"type": "string", "format": "binary"}))
                }
                other => Some(self.stated_schema(other)),
            };
            info.reply(status, schema.as_ref().map(|_| mime), schema);
        }
    }

    /// extend_schema of drf-spectacular and swagger_auto_schema of drf-yasg.
    fn document(&self, dec: &Val, info: &mut Info) {
        let Some((_, word)) = called(dec) else { return };
        if !matches!(word.as_str(), "extend_schema" | "swagger_auto_schema") {
            return;
        }
        let given = given_of(dec);
        let only = given.name("methods").or_else(|| given.name("method"));
        if let (Some(only), Some(now)) = (only.filter(|o| !o.is_nothing()), self.method_now()) {
            if !method_list(&only).contains(&now) {
                return;
            }
        }
        for (key, to) in [
            ("tags", "tags"),
            ("summary", "summary"),
            ("description", "description"),
            ("operation_id", "operation_id"),
            ("deprecated", "deprecated"),
            ("operation_summary", "summary"),
            ("operation_description", "description"),
        ] {
            if let Some(val) = given.name(key) {
                info.say(to, &val);
            }
        }
        if let Some(what) = given.name("request").or_else(|| given.name("request_body")) {
            match &what {
                Val::Null | Val::Nothing => {}
                Val::Map(_) if what.entries().iter().all(|(k, _)| k.contains('/')) => {
                    for (mime, inner) in what.entries() {
                        let schema = self.as_taken(|| self.stated_schema(&inner));
                        self.note(|r| r.body(&mime, schema));
                    }
                }
                _ => {
                    let schema = self.as_taken(|| self.stated_schema(&self.yasg(&what)));
                    self.takes("json", schema, None, true);
                }
            }
        }
        if let Some(what) = given.name("query_serializer") {
            self.takes(
                "query",
                self.as_taken(|| self.stated_schema(&what)),
                None,
                true,
            );
        }
        let params = given
            .name("parameters")
            .or_else(|| given.name("manual_parameters"));
        for param in params.map(|p| p.items()).unwrap_or_default() {
            if matches!(param, Val::Class(_) | Val::Inst(_)) {
                self.takes(
                    "query",
                    self.as_taken(|| self.stated_schema(&param)),
                    None,
                    true,
                );
                continue;
            }
            let about = given_of(&param);
            let Some(name) = about.text(0, "name") else {
                continue;
            };
            // OpenApiParameter(name, type, location, required, description, enum)
            // openapi.Parameter(name, in_, description, required, schema, type)
            let old = called(&param).is_some_and(|(_, n)| n == "Parameter");
            let part = |key: &str, new_at: usize, old_at: usize| {
                about.get(if old { old_at } else { new_at }, key)
            };
            // OpenApiParameter.QUERY, openapi.IN_QUERY
            let place = part(if old { "in_" } else { "location" }, 2, 1)
                .map(|p| {
                    p.as_str().unwrap_or_else(|| {
                        last(&p.ext_name().map(|(_, n)| n).unwrap_or_default())
                            .trim_start_matches("IN_")
                            .to_lowercase()
                    })
                })
                .unwrap_or_else(|| "query".to_owned());
            let mut schema = part("type", 1, 5)
                .or_else(|| about.name("schema"))
                .map(|t| if old { self.yasg(&t) } else { t })
                .map(|t| match open_type(&t) {
                    Some(schema) => schema,
                    None => self.stated_schema(&t),
                })
                .filter(|s| !is_unknown_schema(s))
                .unwrap_or_else(string_schema);
            if let Some(list) = part("enum", 5, 6).and_then(|e| e.to_json()) {
                schema["enum"] = list;
            }
            if let Some(items) = about.name("items").filter(|_| old) {
                schema["items"] = self.stated_schema(&self.yasg(&items));
            }
            for key in ["pattern", "default"] {
                if let Some(json) = about
                    .name(key)
                    .and_then(|v| v.to_json())
                    .filter(|v| !v.is_null())
                {
                    schema[key] = json;
                }
            }
            if about.flag("many") == Some(true) {
                schema = json!({"type": "array", "items": schema});
            }
            let Some(slot) = slot_of(&place) else {
                continue;
            };
            let required = part("required", 3, 3).and_then(|r| r.as_bool()) == Some(true);
            let text = part("description", 4, 2)
                .and_then(|d| d.as_str())
                .filter(|t| !t.is_empty());
            self.described(slot, &name, schema, required, text);
        }
        match given.name("responses") {
            Some(table @ Val::Map(_)) => self.answers_by_status(&table, info),
            Some(one) if !one.is_nothing() => {
                let status = match self
                    .shared
                    .borrow()
                    .get("local:%action")
                    .and_then(Val::as_str)
                    .as_deref()
                {
                    Some("create") => 201,
                    _ => 200,
                };
                info.reply(Some(status), Some(JSON), Some(self.stated_schema(&one)));
            }
            _ => {}
        }
    }

    /// openapi.Schema(type=..., properties=...) as a plain table.
    fn yasg(&self, val: &Val) -> Val {
        if called(val).is_none_or(|(_, n)| n != "Schema") {
            return val.clone();
        }
        let given = given_of(val);
        let mut out = json!({});
        if let Some(Value::Object(kind)) = given.get(0, "type").and_then(|t| open_type(&t)) {
            out = Value::Object(kind);
        }
        if let Some(props) = given.name("properties") {
            let mut made = serde_json::Map::new();
            for (name, inner) in props.entries() {
                made.insert(name, self.stated_schema(&self.yasg(&inner)));
            }
            out["properties"] = Value::Object(made);
        }
        if let Some(items) = given.name("items") {
            out["items"] = self.stated_schema(&self.yasg(&items));
        }
        for key in ["required", "description", "format", "enum"] {
            if let Some(json) = given.name(key).and_then(|v| v.to_json()) {
                out[key] = json;
            }
        }
        Val::shaped(out)
    }

    /// Decorators that check the request with models given by place.
    fn checked_by_models(&self, pkg: &str, given: &Given, func: &Rc<Func>, info: &mut Info) {
        let scope = Rc::clone(&func.scope);
        let mut found: Vec<(String, Val, String)> = Vec::new();
        for (key, place) in [
            ("json", "json"),
            ("body", "json"),
            ("query", "query"),
            ("form", "form"),
            ("headers", "headers"),
            ("cookies", "cookies"),
        ] {
            if let Some(model) = given
                .name(key)
                .filter(|m| !m.is_nothing() && m.as_bool().is_none())
            {
                let hand = given
                    .name(&format!("{key}_argument"))
                    .and_then(|n| n.as_str());
                found.push((
                    place.to_owned(),
                    model,
                    hand.unwrap_or_else(|| default_name(pkg, key)),
                ));
            }
        }
        if pkg != "sanic_ext" {
            // The annotations of body, query and the like say the same.
            for param in self.params_of(&func.nd) {
                let place = match param.name.as_str() {
                    "body" | "json" => "json",
                    "query" => "query",
                    "form" => "form",
                    "headers" => "headers",
                    "cookies" => "cookies",
                    _ => continue,
                };
                if found.iter().any(|(p, _, _)| p == place) {
                    continue;
                }
                if let Some(ty) = &param.ty {
                    found.push((place.to_owned(), self.eval(ty, &scope), param.name.clone()));
                }
            }
        }
        for (place, model, name) in found {
            let mut schema = self.stated_schema(&model);
            if place == "headers" {
                schema = dashed(&self.settled(&schema));
            }
            self.takes(&place, schema, None, true);
            self.hand_over(Some(&name), self.value_of_type(&model, &scope));
        }
        // resp=Response(HTTP_200=Model, HTTP_404=None)
        if let Some(resp) = given.name("resp") {
            for (key, model) in given_of(&resp).named {
                let status = key.trim_start_matches("HTTP_").parse::<i64>().ok();
                let schema = (!model.is_nothing()).then(|| self.stated_schema(&model));
                info.reply(status, Some(JSON), schema);
            }
        }
        for key in ["tags", "deprecated"] {
            if let Some(val) = given.name(key) {
                info.say(key, &val);
            }
        }
    }

    /// The openapi decorators of Sanic Extensions.
    fn sanic_mark(&self, word: &str, given: &Given, info: &mut Info) {
        let first = given.args.first().cloned();
        match word {
            "definition" => {
                for (key, val) in &given.named {
                    match key.as_str() {
                        "body" => self.sanic_body(val),
                        "response" => {
                            for one in val.items() {
                                match called(&one) {
                                    Some(_) => self.sanic_answer(&given_of(&one), info),
                                    None => info.reply(
                                        Some(200),
                                        Some(JSON),
                                        Some(self.stated_schema(&one)),
                                    ),
                                }
                            }
                        }
                        "parameter" => {
                            for one in val.items() {
                                match called(&one) {
                                    Some(_) => self.sanic_param(&given_of(&one)),
                                    None => self.sanic_param(&Given::of(vec![one])),
                                }
                            }
                        }
                        "tag" => info.say("tags", val),
                        "operation" => info.say("operation_id", val),
                        "secured" => self.sanic_secured(&val.items(), info),
                        other => info.say(other, val),
                    }
                }
            }
            "body" | "consumes" => {
                if let Some(what) = given.get(0, "content") {
                    self.sanic_body(&what);
                }
            }
            "response" => self.sanic_answer(given, info),
            "produces" => {
                if let Some(what) = first {
                    info.reply(Some(200), Some(JSON), Some(self.stated_schema(&what)));
                }
            }
            "parameter" => self.sanic_param(given),
            "tag" => {
                for one in &given.args {
                    info.say("tags", one);
                }
            }
            "summary" | "description" => {
                if let Some(text) = first {
                    info.say(word, &text);
                }
            }
            "operation" => {
                if let Some(text) = first {
                    info.say("operation_id", &text);
                }
            }
            "deprecated" => info.deprecated = true,
            "secured" => self.sanic_secured(&given.args, info),
            _ => {}
        }
    }

    fn sanic_body(&self, what: &Val) {
        match what {
            Val::Map(_) if what.entries().iter().all(|(k, _)| k.contains('/')) => {
                for (mime, inner) in what.entries() {
                    let schema = self.stated_schema(&inner);
                    self.note(|r| r.body(&mime, schema));
                }
            }
            _ => {
                // RequestBody(content=...)
                let inner = named(what, "content").unwrap_or_else(|| what.clone());
                self.takes("json", self.stated_schema(&inner), None, true);
            }
        }
    }

    fn sanic_answer(&self, given: &Given, info: &mut Info) {
        let status = given
            .name("status")
            .or_else(|| given.args.iter().find(|a| a.as_int().is_some()).cloned());
        let status = status.and_then(|s| s.as_int()).unwrap_or(200);
        let content = given.name("content").or_else(|| {
            given
                .args
                .iter()
                .find(|a| !matches!(a, Val::Int(_) | Val::Str(_)))
                .cloned()
        });
        match content {
            Some(map @ Val::Map(_)) if map.entries().iter().all(|(k, _)| k.contains('/')) => {
                if let Some((mime, inner)) = map.entries().first() {
                    info.reply(Some(status), Some(mime), Some(self.stated_schema(inner)));
                }
            }
            Some(what) => info.reply(Some(status), Some(JSON), Some(self.stated_schema(&what))),
            None => info.reply(Some(status), None, None),
        }
    }

    fn sanic_param(&self, given: &Given) {
        let Some(name) = given.text(0, "name") else {
            return;
        };
        let schema = given
            .get(1, "schema")
            .map(|t| self.stated_schema(&t))
            .filter(|s| !is_unknown_schema(s))
            .unwrap_or_else(string_schema);
        let place = given
            .get(2, "location")
            .and_then(|l| l.as_str())
            .unwrap_or_else(|| "query".to_owned());
        if let Some(slot) = slot_of(&place) {
            let required = given.flag("required") == Some(true);
            self.note(|r| r.read(slot, &name, schema, required));
        }
    }

    fn sanic_secured(&self, names: &[Val], info: &mut Info) {
        let mut schemes = Vec::new();
        for name in names.iter().filter_map(Val::as_str) {
            match name.to_ascii_lowercase().as_str() {
                "token" | "bearer" | "jwt" => schemes.push(vec![Scheme::Bearer]),
                "basic" => schemes.push(vec![Scheme::Basic]),
                _ => {
                    info.security = Some(Auth::Unknown);
                    return;
                }
            }
        }
        info.security = Some(if schemes.is_empty() {
            Auth::Unknown
        } else {
            Auth::Schemes {
                any_of: schemes,
                optional: false,
            }
        });
    }

    // ----- RequestParser -----

    /// Methods of the parser of Flask-RESTful and Flask-RESTX.
    pub fn parser_call(&self, owner: &Val, name: &str, given: Given, at: Option<&Nd>) -> Val {
        let Some(Val::List(list)) = owner.entry("%parser") else {
            return Val::opaque(at);
        };
        match name {
            "add_argument" => {
                list.borrow_mut().push(Val::list(vec![
                    given
                        .args
                        .first()
                        .cloned()
                        .or_else(|| given.name("name"))
                        .unwrap_or(Val::Nothing),
                    given.table(),
                ]));
                owner.clone()
            }
            "replace_argument" | "remove_argument" => {
                let gone = given.text(0, "name");
                list.borrow_mut()
                    .retain(|a| a.items().first().and_then(Val::as_str) != gone);
                if name == "replace_argument" {
                    return self.parser_call(owner, "add_argument", given, at);
                }
                owner.clone()
            }
            "copy" => Val::map(vec![(
                "%parser".to_owned(),
                Val::list(list.borrow().clone()),
            )]),
            "parse_args" => {
                let args = list.borrow().clone();
                self.parsed(&args)
            }
            _ => Val::opaque(at),
        }
    }

    /// Note the arguments of a parser as parts of the request.
    fn parsed(&self, args: &[Val]) -> Val {
        let mut out = Vec::new();
        for arg in args {
            let parts = arg.items();
            let (Some(name), Some(about)) = (parts.first().and_then(Val::as_str), parts.get(1))
            else {
                continue;
            };
            let places: Vec<String> = about
                .entry("location")
                .map(|l| l.items().iter().filter_map(Val::as_str).collect())
                .unwrap_or_default();
            let bodyless = matches!(
                self.method_now().as_deref(),
                Some("GET" | "HEAD" | "OPTIONS" | "DELETE")
            );
            let slot = places
                .first()
                .and_then(|p| slot_of(p))
                .unwrap_or(if bodyless { Slot::Query } else { Slot::Body });
            let mut schema = about
                .entry("type")
                .and_then(|t| self.type_of_reader(&t))
                .unwrap_or_else(string_schema);
            if places.iter().any(|p| p == "files") {
                schema = json!({"type": "string", "format": "binary"});
            }
            if let Some(list) = about.entry("choices").and_then(|c| c.to_json()) {
                schema["enum"] = list;
            }
            if matches!(
                about.entry("action").and_then(|a| a.as_str()).as_deref(),
                Some("append" | "split")
            ) {
                schema = json!({"type": "array", "items": schema});
            }
            let required = about.entry("required").and_then(|r| r.as_bool()) == Some(true);
            let text = about.entry("help").and_then(|h| h.as_str());
            self.note(|r| {
                r.read(slot, &name, schema.clone(), required);
                if let Some(read) = r
                    .reads
                    .iter_mut()
                    .find(|x| x.slot == slot && x.name == name)
                {
                    read.description = text;
                }
            });
            if let Some(default) = about.entry("default") {
                self.field_default(slot, &name, &default);
            }
            let key = about.entry("dest").and_then(|d| d.as_str()).unwrap_or(name);
            out.push((key, Val::shaped(schema)));
        }
        Val::map(out)
    }
}

fn default_name(pkg: &str, key: &str) -> String {
    match (pkg, key) {
        ("sanic_ext", "json" | "form") => "body".to_owned(),
        _ => key.to_owned(),
    }
}

/// OpenApiTypes.INT, openapi.TYPE_INTEGER
fn open_type(val: &Val) -> Option<Value> {
    let name = match val.as_str() {
        Some(text) => text,
        None => {
            let (pkg, name) = val.ext_name()?;
            if !matches!(pkg, "drf_spectacular" | "drf_yasg") {
                return None;
            }
            last(&name).to_owned()
        }
    };
    let word = name.trim_start_matches("TYPE_").to_ascii_lowercase();
    Some(match word.as_str() {
        "int" | "int32" | "int64" | "integer" => json!({"type": "integer"}),
        "number" | "float" | "double" | "decimal" => json!({"type": "number"}),
        "bool" | "boolean" => json!({"type": "boolean"}),
        "str" | "string" => json!({"type": "string"}),
        "date" => json!({"type": "string", "format": "date"}),
        "datetime" => json!({"type": "string", "format": "date-time"}),
        "time" => json!({"type": "string", "format": "time"}),
        "uuid" => json!({"type": "string", "format": "uuid"}),
        "email" => json!({"type": "string", "format": "email"}),
        "uri" | "uri_ref" => json!({"type": "string", "format": "uri"}),
        "binary" | "byte" | "file" => json!({"type": "string", "format": "binary"}),
        "object" => json!({"type": "object", "additionalProperties": true}),
        "array" => json!({"type": "array"}),
        _ => return None,
    })
}

/// Header names of a model are written with dashes.
fn dashed(schema: &Value) -> Value {
    let mut out = schema.clone();
    if let Some(props) = schema.get("properties").and_then(Value::as_object) {
        let made: serde_json::Map<String, Value> = props
            .iter()
            .map(|(k, v)| (k.replace('_', "-"), v.clone()))
            .collect();
        out["properties"] = Value::Object(made);
    }
    if let Some(list) = schema.get("required").and_then(Value::as_array) {
        out["required"] = list
            .iter()
            .filter_map(Value::as_str)
            .map(|n| json!(n.replace('_', "-")))
            .collect();
    }
    out
}

/// The fields of two objects together.
fn merged(a: &Value, b: &Value) -> Value {
    let mut props = Vec::new();
    let mut needed = Vec::new();
    for part in [a, b] {
        for (name, schema) in part
            .get("properties")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            props.push((name.clone(), schema.clone()));
        }
        for name in part
            .get("required")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            needed.extend(name.as_str().map(str::to_owned));
        }
    }
    crate::model::object_schema(props, needed)
}
