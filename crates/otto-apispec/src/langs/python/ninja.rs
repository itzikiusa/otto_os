//! Django Ninja: declared parameters, logins and answers.

use std::rc::Rc;

use serde_json::{json, Value};

use super::interp::{Given, Kind, Py};
use super::login::{alternatives, any, Way};
use super::ops::{names_of, set_option, Info};
use super::params::{make_binary, mark_word, unwrapped, BodyPart, Declared};
use super::paths::Form;
use super::types::{called, generic_of, last, FieldOf};
use crate::langs::script::graph::Flat;
use crate::langs::script::record::{string_schema, Record};
use crate::langs::script::value::{find, Class, Func, Http, Scope, Slot, Val};
use crate::model::{is_unknown_schema, object_schema, Auth, Scheme};

const JSON: &str = "application/json";

/// Ready lists of status codes of ninja.responses.
fn codes_named(word: &str) -> Vec<i64> {
    match word {
        "codes_1xx" => (100..=101).collect(),
        "codes_2xx" => (200..=206).collect(),
        "codes_3xx" => (300..=308).collect(),
        "codes_4xx" => (400..=412).chain([416, 418, 425, 429, 451]).collect(),
        "codes_5xx" => (500..=504).collect(),
        _ => Vec::new(),
    }
}

/// Statuses a key of the response table stands for: 200, a set of them or one
/// of the ready lists.
fn statuses(key: &str) -> Vec<i64> {
    key.split(['(', ')', ',', ' ', '|'])
        .filter(|p| !p.is_empty())
        .flat_map(|part| match part.parse() {
            Ok(code) => vec![code],
            Err(_) => codes_named(last(part)),
        })
        .collect()
}

/// The same schema that also takes null.
fn nullable(schema: Value) -> Value {
    let mut schema = if schema.get("$ref").is_some() {
        json!({ "allOf": [schema] })
    } else {
        schema
    };
    schema["nullable"] = json!(true);
    schema
}

fn slot_named(word: &str) -> Option<Slot> {
    Some(match word {
        "Query" => Slot::Query,
        "Path" => Slot::Path,
        "Header" => Slot::Header,
        "Cookie" => Slot::Cookie,
        "Body" => Slot::Body,
        "Form" | "File" => Slot::Form,
        _ => return None,
    })
}

impl Py {
    pub fn ninja_op(
        &self,
        flat: &Flat,
        handler: &Val,
        form: &Form,
        way: &mut Way,
        info: &mut Info,
    ) -> Record {
        let Val::Func(func) = handler else {
            return self.enter(way, Record::default(), info, || false);
        };
        let func = Rc::clone(func);
        self.name_handler(&func, info);
        let layers = Self::layers(flat);
        let route = layers.last().cloned().unwrap_or(Val::Nothing);
        // The nearest tags take the place of the others.
        if let Some(tags) = set_option(&layers, "tags") {
            info.say("tags", &tags);
        }
        for key in ["summary", "description", "operation_id", "deprecated"] {
            if let Some(val) = route.entry(key) {
                info.say(key, &val);
            }
        }
        if let Some(auth) = set_option(&layers, "auth") {
            let auth = self.ninja_login(&auth, way);
            way.add(auth);
        }
        let mut declared = Declared::default();
        let mut given = Given::default();
        let start = self.recorded(|| {
            given = self.ninja_given(&func, form, &mut declared);
            self.declared_body(&mut declared);
        });
        let pages = func.decorators.iter().find_map(|(d, _)| {
            let (_, word) = mark_word(d)?;
            (word == "paginate").then(|| {
                d.as_call()
                    .and_then(|(_, a, _)| a.first().cloned())
                    .unwrap_or(Val::Nothing)
            })
        });
        // Lists of RouterPaginated come in pages without a word.
        let pages = pages.or_else(|| {
            let listed = route.entry("%paged").is_some() && self.ninja_lists(&func, &route);
            listed.then_some(Val::Nothing)
        });
        let streams = self.as_sent(|| self.ninja_answers(&func, &route, pages.as_ref(), info));
        self.pass_decorators(&func, None, way);
        let mut start = start;
        if let Some(kind) = &pages {
            let extra = self.recorded(|| self.ninja_pages(kind));
            start.absorb(extra);
        }
        let status = info.status;
        self.enter(way, start, info, || {
            let done = self.call_func(&func, given, None, None);
            match (&pages, done.is_nothing()) {
                (Some(kind), false) => {
                    let one = self.schema_of(&done);
                    let whole = self.ninja_page(kind, one);
                    self.returned(&Val::shaped(whole), status);
                }
                // Each value it yields is a line of the stream.
                _ if streams => {}
                _ => self.returned(&done, status),
            }
            true
        })
    }

    fn ninja_given(&self, func: &Rc<Func>, form: &Form, declared: &mut Declared) -> Given {
        let mut out = Given::default();
        let own = usize::from(func.owner.is_some() && func.this.is_some());
        let mut first = own == 0;
        for param in self.params_of(&func.nd).into_iter().skip(own) {
            if param.kind != Kind::Plain {
                continue;
            }
            // The request comes first, whatever it is called.
            if first || param.name == "request" {
                first = false;
                out.named
                    .push((param.name, Val::http(Http::Request("django"))));
                continue;
            }
            let ty = param
                .ty
                .as_ref()
                .map_or(Val::Nothing, |t| self.eval(t, &func.scope));
            let mut ty = self.meant(&ty, &func.scope);
            let default = param.default.as_ref().map(|d| self.eval(d, &func.scope));
            let mut mark = None;
            // Query[Filters], Form[str]
            if let Some((base, args)) = generic_of(&ty) {
                let word = base
                    .ext_name()
                    .filter(|(p, _)| p.starts_with("ninja"))
                    .map(|(_, n)| last(&n).to_owned());
                if let Some(slot) = word.as_deref().and_then(slot_named) {
                    mark = Some((slot, word.as_deref() == Some("File")));
                    // Header[str, P(alias="X-Trace")] is short for Annotated.
                    ty = match args {
                        [] => Val::Nothing,
                        [only] => only.clone(),
                        all => {
                            let of = Val::member(Val::ext("typing", &["Annotated"]), "[]", None);
                            Val::call(of, all.to_vec(), Vec::new(), None)
                        }
                    };
                }
            }
            let (inner, marks) = unwrapped(&ty);
            for one in marks.iter().chain(default.iter()) {
                if let Some((pkg, word)) = mark_word(one) {
                    if let (true, Some(slot)) = (pkg.starts_with("ninja"), slot_named(&word)) {
                        mark = Some((slot, word == "File"));
                    }
                }
            }
            let mut field = self.one_field(&param.name, &ty, default.as_ref(), &func.scope);
            let upload = self.is_upload(&ty);
            let in_path = names_of(&form.path).contains(&param.name);
            // Without a type and a default it is what the path says, or text.
            if param.ty.is_none() && default.is_none() {
                let said = form.types.iter().find(|(n, _)| in_path && *n == param.name);
                field.schema = said.map_or_else(string_schema, |(_, s)| s.clone());
                field.required = true;
            }
            let (slot, file) = match mark {
                Some((slot, file)) => (slot, file || upload),
                None if upload => (Slot::Form, true),
                None if in_path => (Slot::Path, false),
                None if self.is_single(&field.schema) => (Slot::Query, false),
                None => (Slot::Body, false),
            };
            let value = self.value_of_type(&inner, &func.scope);
            let value = match (upload, &field.schema) {
                (true, schema) if schema.get("items").is_some() => Val::list(vec![uploaded()]),
                (true, _) => uploaded(),
                _ if value.is_opaque() => Val::shaped(field.schema.clone()),
                _ => value,
            };
            match slot {
                Slot::Body => declared.bodies.push(BodyPart {
                    name: field.name,
                    schema: field.schema,
                    required: field.required,
                    embed: false,
                    mime: None,
                }),
                Slot::Form => {
                    if file {
                        declared.files = true;
                        make_binary(&mut field.schema);
                    }
                    if self.is_single(&field.schema) || field.schema.get("items").is_some() {
                        declared.fields.push(field);
                    } else {
                        self.add_fields(&field, declared);
                    }
                }
                slot => {
                    // An alias is taken as it is written.
                    if slot == Slot::Header && field.name == param.name {
                        field.name = field.name.replace('_', "-");
                    }
                    field.required |= slot == Slot::Path;
                    self.declare(slot, &field, true, None);
                }
            }
            out.named.push((param.name, value));
        }
        out
    }

    // ----- Logins -----

    fn ninja_login(&self, val: &Val, way: &mut Way) -> Auth {
        match val {
            Val::Null => Auth::None,
            Val::List(items) => {
                let items = items.borrow().clone();
                alternatives(items.iter().map(|one| self.ninja_login(one, way)).collect())
            }
            Val::Inst(inst) => {
                self.ninja_user(&inst.class, val);
                self.ninja_class(&inst.class, val)
            }
            Val::Class(class) => {
                let owner = self.stand_in(class);
                self.ninja_user(class, &owner);
                self.ninja_class(class, &owner)
            }
            Val::Func(func) => {
                let mut user = Val::Nothing;
                let mut record = self.recorded(|| {
                    user = self.call_func(
                        func,
                        Given::of(vec![Val::http(Http::Request("django"))]),
                        None,
                        None,
                    );
                });
                self.let_in(&user);
                record.denies = true;
                let mut own = Way {
                    session: way.session.clone(),
                    ..Way::default()
                };
                own.follow(record, &func.name, false);
                own.auth.unwrap_or(Auth::Unknown)
            }
            Val::Sym(_) => {
                let name = val
                    .ext_name()
                    .map(|(_, n)| last(&n).to_owned())
                    .or_else(|| called(val).map(|(_, n)| n));
                match name.as_deref() {
                    Some(
                        "django_auth"
                        | "django_auth_superuser"
                        | "django_auth_is_staff"
                        | "SessionAuth"
                        | "SessionAuthSuperUser"
                        | "SessionAuthIsStaff",
                    ) => self.ninja_session(),
                    Some(
                        "JWTAuth"
                        | "AsyncJWTAuth"
                        | "JWTStatelessUserAuthentication"
                        | "JWTTokenUserAuth"
                        | "HttpBearer",
                    ) => any(&[Scheme::Bearer], false),
                    Some("HttpBasicAuth") => any(&[Scheme::Basic], false),
                    _ => Auth::Unknown,
                }
            }
            _ => Auth::Unknown,
        }
    }

    /// What authenticate() returns is request.auth.
    fn ninja_user(&self, class: &Rc<Class>, owner: &Val) {
        if class.find_method("authenticate").is_none() {
            return;
        }
        let mut user = Val::Nothing;
        self.recorded(|| {
            let text = || Val::shaped(string_schema());
            let given = Given::of(vec![Val::http(Http::Request("django")), text(), text()]);
            user = self.call_method(owner, "authenticate", given, None);
        });
        self.let_in(&user);
    }

    /// Keep who was let in for the handler; an empty value lets nobody in.
    fn let_in(&self, user: &Val) {
        let all = match user {
            Val::OneOf(all) => all.iter().cloned().collect(),
            one => vec![one.clone()],
        };
        let known = self.shared.borrow().get("local:put:auth").cloned();
        let some: Vec<Val> = known
            .into_iter()
            .chain(
                all.into_iter()
                    .filter(|v| !v.is_nothing() && !matches!(v, Val::Null | Val::Bool(false))),
            )
            .collect();
        if !some.is_empty() {
            self.shared
                .borrow_mut()
                .insert("local:put:auth".to_owned(), Val::one_of(some));
        }
    }

    fn ninja_session(&self) -> Auth {
        any(
            &[Scheme::Cookie(
                self.session_cookie("django").unwrap_or_default(),
            )],
            false,
        )
    }

    fn ninja_class(&self, class: &Rc<Class>, owner: &Val) -> Auth {
        let name = || {
            owner
                .entry("param_name")
                .or_else(|| class.find_fixed("param_name"))
                .and_then(|n| n.as_str())
                .unwrap_or_else(|| "key".to_owned())
        };
        for (_, base) in class.outside_bases() {
            let scheme = match last(&base) {
                "APIKeyQuery" => Scheme::Query(name()),
                "APIKeyHeader" => Scheme::Header(name()),
                "APIKeyCookie" => Scheme::Cookie(name()),
                "HttpBearer" | "AsyncHttpBearer" | "JWTAuth" | "AsyncJWTAuth" => {
                    let header = class.find_fixed("header").and_then(|h| h.as_str());
                    match header {
                        Some(header) if !header.eq_ignore_ascii_case("authorization") => {
                            Scheme::Header(header)
                        }
                        _ => Scheme::Bearer,
                    }
                }
                "HttpBasicAuth" => Scheme::Basic,
                "SessionAuth" => return self.ninja_session(),
                _ => continue,
            };
            return any(&[scheme], false);
        }
        Auth::Unknown
    }

    // ----- Answers -----

    /// The type a route states for its good answer.
    fn ninja_stated(route: &Val) -> Option<Val> {
        route
            .entry("response")
            .filter(|r| !super::params::is_unset(r) || matches!(r, Val::Null))
    }

    /// Whether the stated answer is a list.
    fn ninja_lists(&self, func: &Rc<Func>, route: &Val) -> bool {
        let Some(stated) = Self::ninja_stated(route) else {
            return false;
        };
        if matches!(stated, Val::Map(_) | Val::Null) {
            return false;
        }
        let schema =
            self.as_sent(|| self.type_schema(&self.meant(&stated, &func.scope), &func.scope));
        schema.get("type") == Some(&json!("array"))
    }

    /// The media type and the schema of SSE[Item], JSONL[Item] and formats of
    /// one's own.
    fn ninja_stream(&self, val: &Val, scope: &Rc<Scope>) -> Option<(String, Value)> {
        let (base, args) = generic_of(val)?;
        let word = match base {
            Val::Class(class) => class
                .outside_bases()
                .iter()
                .find(|(p, n)| p == "ninja" && matches!(last(n), "StreamFormat" | "SSE" | "JSONL"))
                .map(|(_, n)| last(n).to_owned())?,
            _ => base
                .ext_name()
                .filter(|(p, _)| *p == "ninja")
                .map(|(_, n)| last(&n).to_owned())?,
        };
        let own = match base {
            Val::Class(class) => class.find_fixed("media_type").and_then(|m| m.as_str()),
            _ => None,
        };
        let item = args.first().map_or_else(crate::model::unknown_schema, |t| {
            self.type_schema(&self.meant(t, scope), scope)
        });
        Some(match word.as_str() {
            "SSE" => (
                own.unwrap_or_else(|| "text/event-stream".to_owned()),
                object_schema(vec![("data".to_owned(), item)], Vec::new()),
            ),
            "JSONL" => (own.unwrap_or_else(|| "application/jsonl".to_owned()), item),
            "StreamFormat" => (own?, item),
            _ => return None,
        })
    }

    /// Note the stated answers; true for one that is sent piece by piece.
    fn ninja_answers(
        &self,
        func: &Rc<Func>,
        route: &Val,
        pages: Option<&Val>,
        info: &mut Info,
    ) -> bool {
        let scope = &func.scope;
        // Only the first list is cut into pages.
        let mut pages = pages;
        let mut streams = false;
        let mut say = |statuses: Vec<i64>, val: &Val, info: &mut Info| {
            let val = self.meant(val, scope);
            let (mime, schema) = match self.ninja_stream(&val, scope) {
                Some((mime, schema)) => {
                    streams = true;
                    (mime, schema)
                }
                None => {
                    let schema = self.type_schema(&val, scope);
                    let listed = schema.get("type") == Some(&json!("array"));
                    let schema = match pages.filter(|_| listed) {
                        Some(kind) => {
                            pages = None;
                            self.ninja_page(kind, schema)
                        }
                        None => schema,
                    };
                    (JSON.to_owned(), schema)
                }
            };
            if statuses.is_empty() {
                info.reply(None, Some(&mime), Some(schema));
                return;
            }
            for status in statuses {
                info.reply(Some(status), Some(&mime), Some(schema.clone()));
            }
        };
        match Self::ninja_stated(route) {
            None => {}
            Some(table @ Val::Map(_)) => {
                let entries = table.entries();
                // One status alone is the one that is answered with.
                if let [(only, _)] = entries.as_slice() {
                    if let Ok(status) = only.parse() {
                        info.status = status;
                    }
                }
                for (key, val) in entries {
                    let codes = statuses(&key);
                    if val.is_nothing() || matches!(val, Val::Null) {
                        for status in codes {
                            info.reply(Some(status), None, None);
                        }
                        continue;
                    }
                    say(codes, &val, info);
                }
            }
            Some(Val::Null) => info.reply(Some(200), None, None),
            Some(val) => say(vec![200], &val, info),
        }
        streams
    }

    /// The class a page is made with.
    fn page_kind(&self, kind: &Val) -> Val {
        if !kind.is_nothing() {
            return kind.clone();
        }
        self.django_setting("NINJA_PAGINATION_CLASS")
            .and_then(|n| {
                self.dotted(&n.as_str()?)
                    .or_else(|| Some(super::interp::library(&n.as_str()?)))
            })
            .unwrap_or_else(|| Val::ext("ninja", &["pagination", "LimitOffsetPagination"]))
    }

    /// A page of rows in the form its class gives it.
    fn ninja_page(&self, kind: &Val, rows: Value) -> Value {
        if is_unknown_schema(&rows) {
            return rows;
        }
        let kind = self.page_kind(kind);
        let class = self.class_of(&kind);
        let listed = class
            .as_ref()
            .and_then(|c| c.find_fixed("items_attribute"))
            .and_then(|n| n.as_str());
        if let Some(output) = class.as_ref().and_then(|c| c.find_fixed("Output")) {
            let Val::Class(output) = output else {
                // Output = None leaves the list as it is.
                return rows;
            };
            let listed = listed.unwrap_or_else(|| "items".to_owned());
            // The rows get their type in the place the class gives them.
            let mut all = Vec::new();
            let mut needed = Vec::new();
            let mut rows = Some(rows);
            for field in self.fields_of_class(&output) {
                let own = if field.name == listed {
                    rows.take()
                } else {
                    None
                };
                if field.required || own.is_some() {
                    needed.push(field.name.clone());
                }
                all.push((field.name, own.unwrap_or(field.schema)));
            }
            if let Some(rows) = rows {
                needed.push(listed.clone());
                all.push((listed, rows));
            }
            return object_schema(all, needed);
        }
        let cursor = kind.words().contains("Cursor")
            || class.is_some_and(|c| {
                c.outside_bases()
                    .iter()
                    .any(|(_, n)| last(n) == "CursorPagination")
            });
        let (more, listed) = if cursor {
            let link = || nullable(string_schema());
            (
                vec![("previous", link()), ("next", link())],
                "results".to_owned(),
            )
        } else {
            (
                vec![("count", json!({"type": "integer"}))],
                listed.unwrap_or_else(|| "items".to_owned()),
            )
        };
        let mut all = vec![(listed, rows)];
        all.extend(more.into_iter().map(|(n, s)| (n.to_owned(), s)));
        let needed = all.iter().map(|(n, _)| n.clone()).collect();
        object_schema(all, needed)
    }

    // ----- Schemas made of models -----

    /// create_schema(Model, name="...", fields=[...], custom_fields=[...])
    pub fn ninja_schema(&self, args: &[Val], given: &[(String, Val)], scope: &Rc<Scope>) -> Value {
        let model = args.first().cloned().or_else(|| find(given, "model"));
        let Some(Val::Class(model)) = model else {
            return crate::model::unknown_schema();
        };
        let list = |name: &str| find(given, name);
        let depth = list("depth").and_then(|d| d.as_int()).unwrap_or(0);
        let (only, without, optional) = (list("fields"), list("exclude"), list("optional_fields"));
        let mut fields = self.ninja_columns(
            &model,
            [only.as_ref(), without.as_ref(), optional.as_ref()],
            depth,
        );
        for one in list("custom_fields").map(|c| c.items()).unwrap_or_default() {
            let parts = one.items();
            let (Some(name), Some(ty)) = (parts.first().and_then(Val::as_str), parts.get(1)) else {
                continue;
            };
            let field = self.one_field(&name, &self.meant(ty, scope), parts.get(2), scope);
            match fields.iter_mut().find(|f| f.name == name) {
                Some(slot) => *slot = field,
                None => fields.push(field),
            }
        }
        if let Some(Val::Class(base)) = list("base_class") {
            for field in self.fields_of_class(&base) {
                if !fields.iter().any(|f| f.name == field.name) {
                    fields.push(field);
                }
            }
        }
        let needed = fields
            .iter()
            .filter(|f| f.required)
            .map(|f| f.name.clone())
            .collect();
        object_schema(
            fields.into_iter().map(|f| (f.name, f.schema)).collect(),
            needed,
        )
    }

    /// The columns of a model the way Django Ninja declares them: the lists
    /// are the chosen ones, those left out and those that may be missing.
    pub fn ninja_columns(
        &self,
        model: &Rc<Class>,
        lists: [Option<&Val>; 3],
        depth: i64,
    ) -> Vec<FieldOf> {
        let [only, without, optional] = lists;
        let names = |v: Option<&Val>| -> Vec<String> {
            match v {
                Some(Val::Str(one)) => vec![one.to_string()],
                Some(list) => list.items().iter().filter_map(Val::as_str).collect(),
                None => Vec::new(),
            }
        };
        let (only, without, optional) = (names(only), names(without), names(optional));
        let all = |list: &[String]| list.iter().any(|n| n == "__all__");
        self.django_fields(model)
            .into_iter()
            .filter(|f| only.is_empty() || all(&only) || only.contains(&f.name))
            .filter(|f| !without.contains(&f.name))
            .map(|f| {
                let free = all(&optional) || optional.contains(&f.name);
                self.ninja_column(model, f, free, depth)
            })
            .collect()
    }

    fn ninja_column(
        &self,
        model: &Rc<Class>,
        mut field: FieldOf,
        optional: bool,
        depth: i64,
    ) -> FieldOf {
        let declared = model
            .find_fixed(&field.name)
            .filter(|v| self.field_schema(v).is_some());
        let Some(val) = declared else {
            // The key Django adds, and what its own user brings along.
            let empty = optional
                || matches!(
                    field.name.as_str(),
                    "id" | "first_name" | "last_name" | "email" | "last_login"
                );
            if let Some(map) = field.schema.as_object_mut() {
                map.shift_remove("readOnly");
            }
            if empty {
                field.schema = nullable(field.schema);
                field.required = false;
            }
            return field;
        };
        let word = called(&val).map(|(_, w)| w).unwrap_or_default();
        let on = |key: &str| super::models::flag(&val, &[key]);
        let default = super::types::named(&val, "default").filter(|d| !super::params::is_unset(d));
        let to = val
            .as_call()
            .and_then(|(_, a, _)| a.first().cloned())
            .or_else(|| super::types::named(&val, "to"));
        let many = word == "ManyToManyField";
        let linked = many
            || matches!(
                word.as_str(),
                "ForeignKey" | "OneToOneField" | "ParentalKey"
            );
        let mut empty = on("null") || optional;
        if linked {
            let model = self.related(to.as_ref());
            let one = match &model {
                Some(model) if depth > 0 => {
                    let fields = self.deeper(Vec::new(), || {
                        self.ninja_columns(model, [None; 3], depth - 1)
                    });
                    let needed = fields
                        .iter()
                        .filter(|f| f.required)
                        .map(|f| f.name.clone())
                        .collect();
                    object_schema(
                        fields.into_iter().map(|f| (f.name, f.schema)).collect(),
                        needed,
                    )
                }
                Some(model) => self.key_schema(model),
                None => json!({"type": "integer"}),
            };
            field.schema = if many {
                json!({"type": "array", "items": one})
            } else {
                one
            };
            if !many && depth == 0 {
                field.name.push_str("_id");
            }
        } else {
            empty |= on("blank") || on("primary_key");
            field.schema = self.plain_column(&val, &word);
        }
        if let Some(map) = field.schema.as_object_mut() {
            map.shift_remove("readOnly");
            map.shift_remove("nullable");
        }
        field.required = !empty && default.is_none();
        if empty {
            field.schema = nullable(field.schema);
        }
        if let Some(default) = default.filter(|_| !linked) {
            self.set_default(&mut field.schema, &default);
        }
        field
    }

    /// Choices, validators and the checks of an address stay with Django.
    fn plain_column(&self, val: &Val, word: &str) -> Value {
        let Some((of, args, given)) = val.as_call() else {
            return crate::model::unknown_schema();
        };
        let kept = given
            .iter()
            .filter(|(k, _)| !matches!(k.as_str(), "choices" | "validators"))
            .cloned()
            .collect();
        let bare = Val::call(of.clone(), args.to_vec(), kept, None);
        let mut schema = self
            .field_schema(&bare)
            .map_or_else(crate::model::unknown_schema, |f| f.0);
        match word {
            "JSONField" => return json!({"type": "object"}),
            "DecimalField" => {
                let digits = Val::ext("decimal", &["Decimal"]);
                return self.type_schema(&digits, &self.module_at(0).scope);
            }
            "EmailField" | "URLField" | "SlugField" | "FileField" | "ImageField"
            | "FilePathField" => {
                if let Some(map) = schema.as_object_mut() {
                    map.shift_remove("format");
                    map.shift_remove("pattern");
                }
            }
            _ => {}
        }
        schema
    }

    /// Query parameters of a pagination class.
    fn ninja_pages(&self, kind: &Val) {
        let kind = self.page_kind(kind);
        let read = |name: &str, default: i64| {
            let schema = json!({"type": "integer", "minimum": i64::from(name != "offset"), "default": default});
            self.note(|r| r.read(Slot::Query, name, schema, false));
        };
        if let Some(class) = self.class_of(&kind) {
            if let Some(Val::Class(input)) = class.find_fixed("Input") {
                self.fields_as_reads(Slot::Query, self.class_schema(&input));
                return;
            }
        }
        let mut words = kind.words();
        for (_, base) in self
            .class_of(&kind)
            .map(|c| c.outside_bases())
            .unwrap_or_default()
        {
            words.push(' ');
            words.push_str(&base);
        }
        if words.contains("PageNumber") {
            read("page", 1);
            self.note(|r| {
                r.read(
                    Slot::Query,
                    "page_size",
                    json!({"type": "integer", "minimum": 1}),
                    false,
                )
            });
        } else if words.contains("Cursor") {
            self.note(|r| {
                r.read(Slot::Query, "page_size", json!({"type": "integer"}), false);
                r.read(Slot::Query, "cursor", string_schema(), false);
            });
        } else {
            read("limit", 100);
            read("offset", 0);
        }
    }
}

/// What can be read from an uploaded file.
fn uploaded() -> Val {
    let mut fields: Vec<(String, Value)> = ["name", "content_type", "charset"]
        .iter()
        .map(|n| ((*n).to_owned(), string_schema()))
        .collect();
    fields.push(("size".to_owned(), json!({"type": "integer"})));
    Val::shaped(object_schema(fields, Vec::new()))
}
