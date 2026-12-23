//! Parameters, bodies and dependencies declared by the signature of a handler,
//! as FastAPI, Litestar and Django Ninja read them.

use std::rc::Rc;

use serde_json::{json, Value};

use super::interp::{Given, Kind, Py};
use super::login::{any, sounds_like_login, Way};
use super::ops::{names_of, Info};
use super::types::{called, generic_of, is_ellipsis, last, named, FieldOf};
use crate::langs::script::record::Read;
use crate::langs::script::value::{Class, Func, Http, Scope, Slot, Val};
use crate::model::{is_unknown_schema, object_schema, reference, Reply, Scheme};

/// One declared part of the body.
pub(super) struct BodyPart {
    pub name: String,
    pub schema: Value,
    pub required: bool,
    /// Sent under its name also when it is the only one.
    pub embed: bool,
    pub mime: Option<String>,
}

/// What the signatures on the way to an operation declare.
#[derive(Default)]
pub(super) struct Declared {
    pub bodies: Vec<BodyPart>,
    pub fields: Vec<FieldOf>,
    pub files: bool,
    /// Something is checked before the handler runs.
    pub checked: bool,
    /// Parameters of all the paths the handler has.
    pub elsewhere: Vec<String>,
    /// Dependencies that ran already, with what they gave.
    seen: Vec<(String, Val)>,
}

/// Where a marker says a value comes from.
fn slot_named(word: &str) -> Option<Slot> {
    Some(match word {
        "Query" | "QueryEx" | "FromQuery" | "QueryParameter" => Slot::Query,
        "Path" | "PathEx" | "FromPath" | "PathParameter" => Slot::Path,
        "Header" | "HeaderEx" | "FromHeader" | "HeaderParameter" => Slot::Header,
        "Cookie" | "CookieEx" | "FromCookie" | "CookieParameter" => Slot::Cookie,
        "Body" | "BodyEx" => Slot::Body,
        "Form" | "FormEx" | "File" | "FileEx" => Slot::Form,
        _ => return None,
    })
}

/// The type below Annotated, and the marks beside it.
pub(super) fn unwrapped(ty: &Val) -> (Val, Vec<Val>) {
    let mut marks = Vec::new();
    let mut inner = ty.clone();
    while let Some((base, args)) = generic_of(&inner) {
        if base.ext_name().is_none_or(|(_, n)| last(&n) != "Annotated") {
            break;
        }
        marks.extend(args.iter().skip(1).cloned());
        let first = args.first().cloned().unwrap_or(Val::Nothing);
        inner = first;
    }
    (inner, marks)
}

/// The word of a mark, written with or without brackets.
pub(super) fn mark_word(mark: &Val) -> Option<(String, String)> {
    called(mark).or_else(|| {
        let (pkg, name) = mark.ext_name()?;
        Some((pkg.to_owned(), last(&name).to_owned()))
    })
}

impl Py {
    /// Whether a schema is a single value rather than an object or a list.
    pub fn is_single(&self, schema: &Value) -> bool {
        self.deeper(true, || self.is_single_in(schema))
    }

    fn is_single_in(&self, schema: &Value) -> bool {
        let whole = self.settled(schema);
        if is_unknown_schema(&whole) {
            return true;
        }
        for key in ["anyOf", "oneOf"] {
            if let Some(parts) = whole.get(key).and_then(Value::as_array) {
                return parts.iter().all(|p| self.is_single(p));
            }
        }
        if let (Some(parts), None) = (
            whole.get("allOf").and_then(Value::as_array),
            whole.get("type"),
        ) {
            return parts.iter().all(|p| self.is_single(p));
        }
        !matches!(
            whole.get("type").and_then(Value::as_str),
            Some("object" | "array")
        ) && whole.get("properties").is_none()
    }

    fn is_object(&self, schema: &Value) -> bool {
        let whole = self.settled(schema);
        whole
            .get("properties")
            .and_then(Value::as_object)
            .is_some_and(|p| !p.is_empty())
    }

    pub fn is_upload(&self, ty: &Val) -> bool {
        self.deeper(false, || self.is_upload_in(ty))
    }

    fn is_upload_in(&self, ty: &Val) -> bool {
        let (inner, _) = unwrapped(ty);
        if let Some((_, args)) = generic_of(&inner) {
            return args.iter().any(|a| self.is_upload(a));
        }
        inner
            .ext_name()
            .is_some_and(|(_, n)| matches!(last(&n), "UploadFile" | "UploadedFile" | "FileStorage"))
            || matches!(&inner, Val::Class(class) if class.outside_bases().iter().any(|(_, n)| matches!(last(n), "UploadFile" | "UploadedFile")))
    }

    /// Note a declared parameter; an object gives one for each of its fields.
    pub fn declare(&self, slot: Slot, field: &FieldOf, dashes: bool, mark: Option<&Val>) {
        let spell = |name: &str| {
            if slot == Slot::Header && dashes {
                name.replace('_', "-")
            } else {
                name.to_owned()
            }
        };
        if self.is_object(&field.schema) {
            let whole = self.settled(&field.schema);
            let needed: Vec<&str> = whole
                .get("required")
                .and_then(Value::as_array)
                .map(|l| l.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            for (name, schema) in whole["properties"].as_object().into_iter().flatten() {
                let required = needed.contains(&name.as_str()) && field.required;
                self.read_with_text(slot, &spell(name), schema.clone(), required, None);
            }
            return;
        }
        let text = mark
            .and_then(|m| named(m, "description"))
            .and_then(|d| d.as_str());
        self.read_with_text(
            slot,
            &field.name,
            field.schema.clone(),
            field.required,
            text,
        );
    }

    fn read_with_text(
        &self,
        slot: Slot,
        name: &str,
        mut schema: Value,
        required: bool,
        text: Option<String>,
    ) {
        let own = schema
            .get("description")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if let (Some(_), Some(map)) = (&own, schema.as_object_mut()) {
            if !map.contains_key("$ref") {
                map.shift_remove("description");
            }
        }
        self.note(|r| {
            r.read(slot, name, schema, required);
            if let Some(read) = r
                .reads
                .iter_mut()
                .find(|x| x.slot == slot && x.name == *name)
            {
                read.description = read.description.take().or(text).or(own);
            }
        });
    }

    // ----- FastAPI -----

    /// Read the signature of a function and give the values to call it with.
    pub fn fastapi_given(
        &self,
        func: &Rc<Func>,
        path: &str,
        declared: &mut Declared,
        way: &mut Way,
        info: &mut Info,
    ) -> Given {
        let mut out = Given::default();
        let mut params = self.params_of(&func.nd);
        if func.owner.is_some() && func.this.is_some() && !params.is_empty() {
            params.remove(0);
        }
        let mut scope = Rc::clone(&func.scope);
        if let Some(owner) = &func.owner {
            scope = self.class_scope(owner);
        }
        for param in params {
            if param.kind != Kind::Plain {
                continue;
            }
            let ty = param
                .ty
                .as_ref()
                .map_or(Val::Nothing, |t| self.eval(t, &scope));
            let ty = self.meant(&ty, &scope);
            let default = param.default.as_ref().map(|d| self.eval(d, &scope));
            let val =
                self.fastapi_param(&param.name, &ty, default, &scope, path, declared, way, info);
            out.named.push((param.name, val));
        }
        out
    }

    /// A type written as text is the type itself.
    pub fn meant(&self, ty: &Val, scope: &Rc<Scope>) -> Val {
        match ty {
            Val::Str(text) => {
                let val = self.eval_text(text, scope);
                if val.is_opaque() || matches!(val, Val::Str(_)) {
                    self.class_named(text, scope.module).map_or(val, Val::Class)
                } else {
                    val
                }
            }
            other => other.clone(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn fastapi_param(
        &self,
        name: &str,
        ty: &Val,
        default: Option<Val>,
        scope: &Rc<Scope>,
        path: &str,
        declared: &mut Declared,
        way: &mut Way,
        info: &mut Info,
    ) -> Val {
        let (inner, mut marks) = unwrapped(ty);
        let inner = self.meant(&inner, scope);
        if let Some(default) = &default {
            marks.push(default.clone());
        }
        let is = |mark: &Val, words: &[&str]| {
            mark_word(mark).is_some_and(|(p, n)| {
                matches!(p.as_str(), "fastapi" | "fastapi_utils" | "fastapi_injector")
                    && words.contains(&n.as_str())
            })
        };
        // The last one counts.
        if let Some(dep) = marks
            .iter()
            .rev()
            .find(|m| is(m, &["Depends", "Security", "Injected"]))
        {
            let target = dep
                .as_call()
                .and_then(|(_, args, _)| args.first().cloned())
                .or_else(|| named(dep, "dependency"))
                .filter(|t| !t.is_nothing())
                .unwrap_or_else(|| inner.clone());
            return self.depend(&target, path, declared, way, info);
        }
        if let Val::Class(_) | Val::Sym(_) = &inner {
            let val = self.value_of_type(&inner, scope);
            if matches!(val.as_http(), Some(Http::Request(_) | Http::Response(_))) {
                return val;
            }
            let special = inner.ext_name().is_some_and(|(_, n)| {
                matches!(
                    last(&n),
                    "BackgroundTasks" | "SecurityScopes" | "WebSocket" | "HTTPConnection"
                )
            });
            if special {
                return Val::opaque(None);
            }
        }
        declared.checked = true;
        let words = ["Query", "Path", "Header", "Cookie", "Body", "Form", "File"];
        let mark = marks.iter().rev().find(|m| is(m, &words)).cloned();
        let mut field = self.one_field(name, ty, default.as_ref(), scope);
        if field.name.is_empty() {
            field.name = name.to_owned();
        }
        let upload = self.is_upload(ty);
        let in_path = names_of(path).iter().any(|n| *n == field.name || n == name);
        let slot = match &mark {
            Some(mark) => mark_word(mark)
                .and_then(|(_, w)| slot_named(&w))
                .unwrap_or(Slot::Query),
            None if in_path => Slot::Path,
            None if upload => Slot::Form,
            None if self.is_single(&field.schema) => Slot::Query,
            None => Slot::Body,
        };
        let value = if slot == Slot::Header && field.name.eq_ignore_ascii_case("authorization") {
            // What the code does with it tells which login it is.
            Val::http(Http::Field(Slot::Header, field.name.clone()))
        } else if inner.is_nothing() || inner.is_opaque() {
            Val::shaped(field.schema.clone())
        } else {
            self.value_of_type(&inner, scope)
        };
        let file = upload
            || mark
                .as_ref()
                .and_then(mark_word)
                .is_some_and(|(_, w)| w == "File");
        match slot {
            Slot::Body => {
                let mark = mark.as_ref();
                declared.bodies.push(BodyPart {
                    embed: mark
                        .and_then(|m| named(m, "embed"))
                        .and_then(|e| e.as_bool())
                        == Some(true),
                    mime: mark
                        .and_then(|m| named(m, "media_type"))
                        .and_then(|m| m.as_str()),
                    name: field.name,
                    schema: field.schema,
                    required: field.required,
                });
            }
            Slot::Form => {
                if file {
                    declared.files = true;
                    // bytes and UploadFile are both sent as a file.
                    make_binary(&mut field.schema);
                }
                if self.is_object(&field.schema) {
                    self.add_fields(&field, declared);
                } else {
                    declared.fields.push(field);
                }
            }
            slot => {
                if slot == Slot::Path {
                    field.required = true;
                }
                let dashes = mark
                    .as_ref()
                    .and_then(|m| named(m, "convert_underscores"))
                    .and_then(|c| c.as_bool())
                    != Some(false);
                if slot == Slot::Header && dashes && field.name == name {
                    field.name = name.replace('_', "-");
                }
                self.declare(slot, &field, dashes, mark.as_ref());
            }
        }
        value
    }

    /// The fields of a model that is sent as a form.
    pub fn add_fields(&self, field: &FieldOf, declared: &mut Declared) {
        let whole = self.settled(&field.schema);
        let needed: Vec<&str> = whole
            .get("required")
            .and_then(Value::as_array)
            .map(|l| l.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        for (name, schema) in whole["properties"].as_object().into_iter().flatten() {
            declared.files |= is_binary(schema);
            declared.fields.push(FieldOf {
                name: name.clone(),
                schema: schema.clone(),
                required: field.required && needed.contains(&name.as_str()),
            });
        }
    }

    /// Run a dependency: its own parameters belong to the operation as well.
    pub fn depend(
        &self,
        target: &Val,
        path: &str,
        declared: &mut Declared,
        way: &mut Way,
        info: &mut Info,
    ) -> Val {
        let key = match target {
            Val::Func(func) => format!(
                "{:?}:{}",
                func.nd.id(),
                func.this.as_ref().map_or(0, Val::address)
            ),
            other => other.address().to_string(),
        };
        if let Some((_, known)) = declared.seen.iter().find(|(k, _)| *k == key) {
            return known.clone();
        }
        let val = self.run_dependency(target, path, declared, way, info);
        declared.seen.push((key, val.clone()));
        val
    }

    /// Remember a value that is None for a caller without credentials.
    fn may_lack(&self, val: &Val) {
        let mut shared = self.shared.borrow_mut();
        let list = shared
            .entry("local:%maybe".to_owned())
            .or_insert_with(|| Val::list(Vec::new()));
        if let Val::List(items) = list {
            items.borrow_mut().push(val.clone());
        }
    }

    /// The same arguments as they are for a caller without credentials.
    fn without_login(&self, given: &Given) -> Option<Given> {
        let maybe = self
            .shared
            .borrow()
            .get("local:%maybe")
            .map(|m| m.items())?;
        let lacks = |v: &Val| maybe.iter().any(|m| same_value(m, v));
        if !given
            .args
            .iter()
            .chain(given.named.iter().map(|(_, v)| v))
            .any(lacks)
        {
            return None;
        }
        let swap = |v: &Val| if lacks(v) { Val::Null } else { v.clone() };
        Some(Given {
            args: given.args.iter().map(swap).collect(),
            named: given
                .named
                .iter()
                .map(|(n, v)| (n.clone(), swap(v)))
                .collect(),
        })
    }

    /// Call a dependency, and see whether it turns away who has no credentials.
    fn dependency_called(
        &self,
        func: &Rc<Func>,
        path: &str,
        declared: &mut Declared,
        way: &mut Way,
        info: &mut Info,
    ) -> (crate::langs::script::record::Record, Val) {
        let (given, own) = self.own_reads(|| self.fastapi_given(func, path, declared, way, info));
        let mut done = Val::Nothing;
        let without = self.without_login(&given);
        let mut record = self.sub_record(|| {
            self.note(|r| r.reads = own);
            done = self.call_func(func, given, None, None);
        });
        if let Some(without) = without.filter(|_| record.denies) {
            // Only wrong credentials are refused, none at all are not.
            let bare = self.sub_record(|| {
                let sure = || "local:%bare".to_owned();
                self.shared.borrow_mut().insert(sure(), Val::Bool(true));
                self.call_func(func, without, None, None);
                self.shared.borrow_mut().remove(&sure());
            });
            if !bare.denies {
                record.denies = false;
                self.may_lack(&done);
            }
        }
        (record, done)
    }

    fn run_dependency(
        &self,
        target: &Val,
        path: &str,
        declared: &mut Declared,
        way: &mut Way,
        info: &mut Info,
    ) -> Val {
        match target {
            Val::Func(func) => {
                let (record, done) = self.dependency_called(func, path, declared, way, info);
                way.follow(record, &func.name, true);
                // One value out of a function that yields it
                match &done {
                    Val::Nothing => Val::opaque(None),
                    _ => done,
                }
            }
            Val::Class(class) => {
                if let Some(init) = class.find_method("__init__") {
                    let bound = super::interp::bound(&init, &self.row(class));
                    let Val::Func(init) = bound else {
                        return Val::opaque(None);
                    };
                    let (given, own) =
                        self.own_reads(|| self.fastapi_given(&init, path, declared, way, info));
                    let mut made = Val::Nothing;
                    let record = self.sub_record(|| {
                        self.note(|r| r.reads = own);
                        made = self.instance(class, given, None);
                    });
                    way.follow(record, &class.name, true);
                    return made;
                }
                self.class_params(class, path, declared, way, info)
            }
            Val::Inst(inst) => {
                let mut value = Val::opaque(None);
                let base = target.entry("%base");
                let security = base.as_ref().and_then(|b| self.fastapi_security(b, way));
                if let Some(func) = inst.class.find_method("__call__") {
                    if let Val::Func(func) = super::interp::bound(&func, target) {
                        let (record, done) =
                            self.dependency_called(&func, path, declared, way, info);
                        value = done;
                        way.follow(record, &inst.class.name, true);
                    }
                } else if security.is_none() && sounds_like_login(&inst.class.name) {
                    way.add(crate::model::Auth::Unknown);
                }
                value
            }
            Val::Sym(_) => {
                if let Some(val) = oauth_form(target, declared) {
                    return val;
                }
                if let Some(val) = self.fastapi_security(target, way) {
                    return val;
                }
                if let Some((pkg, word)) = called(target) {
                    if let Some(auth) = self.object_login(&pkg, &word, target) {
                        way.add(auth);
                        return Val::http(Http::User);
                    }
                }
                if sounds_like_login(&target.words()) {
                    way.add(crate::model::Auth::Unknown);
                }
                match self.class_of(target) {
                    Some(class) => self.row(&class),
                    None => Val::opaque(None),
                }
            }
            _ => Val::opaque(None),
        }
    }

    /// The parameters a dependency declares itself are followed with its code,
    /// where they may turn out to be a login.
    pub fn own_reads<T>(&self, work: impl FnOnce() -> T) -> (T, Vec<Read>) {
        let count = |py: &Self| py.records.borrow().last().map_or(0, |r| r.reads.len());
        let before = count(self);
        let out = work();
        let mut own = Vec::new();
        self.note(|r| own = r.reads.split_off(before.min(r.reads.len())));
        (out, own)
    }

    /// A class as a dependency takes its fields as parameters.
    fn class_params(
        &self,
        class: &Rc<Class>,
        path: &str,
        declared: &mut Declared,
        way: &mut Way,
        info: &mut Info,
    ) -> Val {
        let mut line = class.line_up();
        line.reverse();
        let mut props = Vec::new();
        for near in line {
            let scope = self.class_scope(&near);
            for (name, ty, default, _) in self.annotated(&near) {
                if name.starts_with('_') {
                    continue;
                }
                let ty = self.eval(&ty, &scope);
                let ty = self.meant(&ty, &scope);
                let default = default.map(|d| self.eval(&d, &scope));
                // Field(...) says the same here as Query(...).
                let val =
                    self.fastapi_param(&name, &ty, default, &scope, path, declared, way, info);
                props.push((name, val));
            }
        }
        Val::Inst(Rc::new(crate::langs::script::value::Inst {
            class: Rc::clone(class),
            props: std::cell::RefCell::new(props),
        }))
    }

    /// The objects of fastapi.security.
    fn fastapi_security(&self, val: &Val, way: &mut Way) -> Option<Val> {
        let (pkg, word) = called(val)?;
        if pkg != "fastapi" {
            return None;
        }

        let name = || {
            named(val, "name")
                .or_else(|| val.as_call()?.1.first().cloned())
                .and_then(|n| n.as_str())
        };
        let scheme = match word.as_str() {
            "HTTPBasic" => Scheme::Basic,
            "HTTPBearer"
            | "OAuth2"
            | "OAuth2PasswordBearer"
            | "OAuth2AuthorizationCodeBearer"
            | "OpenIdConnect" => Scheme::Bearer,
            "HTTPDigest" => Scheme::Header("Authorization".to_owned()),
            "APIKeyHeader" => Scheme::Header(name()?),
            "APIKeyCookie" => Scheme::Cookie(name()?),
            "APIKeyQuery" => Scheme::Query(name()?),
            _ => return None,
        };
        if named(val, "auto_error").and_then(|a| a.as_bool()) == Some(false) {
            way.offer(&[scheme]);
        } else {
            way.add(any(&[scheme], false));
        }
        let given = match word.as_str() {
            "HTTPBasic" | "HTTPBearer" | "HTTPDigest" => Val::opaque(None),
            _ => Val::shaped(json!({"type": "string"})),
        };
        if named(val, "auto_error").and_then(|a| a.as_bool()) == Some(false) {
            self.may_lack(&given);
        }
        Some(given)
    }

    /// An object of fastapi.security that the code calls with the request.
    pub fn security_by_hand(&self, val: &Val) -> Option<Val> {
        let mut way = Way::default();
        let given = self.fastapi_security(val, &mut way)?;
        let needed = way.auth.is_some();
        let schemes: Vec<Scheme> = match way.auth {
            Some(crate::model::Auth::Schemes { any_of, .. }) => {
                any_of.into_iter().flatten().collect()
            }
            _ => way.offered,
        };
        self.note(|r| {
            for scheme in schemes {
                r.scheme(scheme);
            }
            r.denies |= needed;
        });
        Some(given)
    }

    /// Put the declared parts of the body together.
    pub fn declared_body(&self, declared: &mut Declared) {
        let bodies = std::mem::take(&mut declared.bodies);
        let fields = std::mem::take(&mut declared.fields);
        if !fields.is_empty() {
            let mime = if declared.files {
                "multipart/form-data"
            } else {
                "application/x-www-form-urlencoded"
            };
            let needed: Vec<String> = fields
                .iter()
                .filter(|f| f.required)
                .map(|f| f.name.clone())
                .collect();
            let some = !needed.is_empty();
            let mut props: Vec<(String, Value)> =
                fields.into_iter().map(|f| (f.name, f.schema)).collect();
            props.extend(bodies.into_iter().map(|b| (b.name, b.schema)));
            let schema = object_schema(props, needed);
            self.note(|r| {
                r.body(mime, schema);
                r.body_optional = !some;
            });
            return;
        }
        if bodies.is_empty() {
            return;
        }
        let some = bodies.iter().any(|b| b.required);
        let mime = bodies
            .iter()
            .find_map(|b| b.mime.clone())
            .unwrap_or_else(|| "application/json".to_owned());
        let schema = if bodies.len() == 1 && !bodies[0].embed {
            bodies[0].schema.clone()
        } else {
            let needed = bodies
                .iter()
                .filter(|b| b.required)
                .map(|b| b.name.clone())
                .collect();
            object_schema(
                bodies.into_iter().map(|b| (b.name, b.schema)).collect(),
                needed,
            )
        };
        self.note(|r| {
            r.body(&mime, schema);
            r.body_optional = !some;
        });
    }

    /// The answer FastAPI gives when the request does not fit.
    pub fn validation_reply(&self) -> Reply {
        let mut components = self.components.borrow_mut();
        let (inner, new) = components.claim(
            "python:fastapi:ValidationError",
            "ValidationError",
            "fastapi",
        );
        if new {
            let schema = json!({
                "type": "object",
                "properties": {
                    "loc": {
                        "type": "array",
                        "items": {"anyOf": [{"type": "string"}, {"type": "integer"}]}
                    },
                    "msg": {"type": "string"},
                    "type": {"type": "string"}
                },
                "required": ["loc", "msg", "type"]
            });
            let mut schema = schema;
            if !self.is_before("fastapi", &[0, 128, 1]) {
                schema["properties"]["input"] = json!({});
                schema["properties"]["ctx"] = json!({"type": "object"});
            }
            components.fill(&inner, schema);
        }
        let (outer, new) = components.claim(
            "python:fastapi:HTTPValidationError",
            "HTTPValidationError",
            "fastapi",
        );
        if new {
            let schema = json!({
                "type": "object",
                "properties": {"detail": {"type": "array", "items": reference(&inner)}}
            });
            components.fill(&outer, schema);
        }
        Reply {
            status: Some(422),
            mime: Some("application/json".to_owned()),
            schema: Some(reference(&outer)),
            unknown: false,
        }
    }
}

/// Depends(OAuth2PasswordRequestForm): the fields of a login form, which are the
/// body and not themselves a login.
fn oauth_form(target: &Val, declared: &mut Declared) -> Option<Val> {
    let (pkg, name) = target.ext_name()?;
    let strict = match last(&name) {
        "OAuth2PasswordRequestForm" => false,
        "OAuth2PasswordRequestFormStrict" => true,
        _ => return None,
    };
    if pkg != "fastapi" {
        return None;
    }
    let text = json!({"type": "string"});
    let secret = json!({"type": "string", "format": "password"});
    let maybe = |mut schema: Value| {
        schema["nullable"] = json!(true);
        schema
    };
    let grant = json!({"type": "string", "pattern": "^password$"});
    let fields = [
        (
            "grant_type",
            if strict { grant } else { maybe(grant) },
            strict,
        ),
        ("username", text.clone(), true),
        // The strict form does not say that these two are passwords.
        (
            "password",
            if strict { text.clone() } else { secret.clone() },
            true,
        ),
        ("scope", json!({"type": "string", "default": ""}), false),
        ("client_id", maybe(text.clone()), false),
        (
            "client_secret",
            maybe(if strict { text.clone() } else { secret }),
            false,
        ),
    ];
    declared.checked = true;
    let mut props = vec![
        ("%row".to_owned(), Val::Bool(true)),
        (
            "scopes".to_owned(),
            Val::shaped(json!({"type": "array", "items": {"type": "string"}})),
        ),
    ];
    for (name, schema, required) in fields {
        props.push((name.to_owned(), Val::shaped(schema.clone())));
        declared.fields.push(FieldOf {
            name: name.to_owned(),
            schema,
            required,
        });
    }
    Some(Val::map(props))
}

pub(super) fn is_binary(schema: &Value) -> bool {
    schema.get("format") == Some(&json!("binary"))
        || schema.get("items").is_some_and(is_binary)
        || schema
            .get("anyOf")
            .and_then(Value::as_array)
            .is_some_and(|l| l.iter().any(is_binary))
}

/// Turn text into a file, also inside a list.
pub(super) fn make_binary(schema: &mut Value) {
    if is_binary(schema) {
        return;
    }
    if let Some(items) = schema.get_mut("items") {
        make_binary(items);
        return;
    }
    if let Some(parts) = schema.get_mut("anyOf").and_then(Value::as_array_mut) {
        parts.iter_mut().for_each(make_binary);
        return;
    }
    if schema.get("type") == Some(&json!("string")) || is_unknown_schema(schema) {
        let mut made = json!({"type": "string", "format": "binary"});
        if schema.get("nullable").is_some() {
            made["nullable"] = json!(true);
        }
        *schema = made;
    }
}

/// Whether a value stands for "nothing was given".
pub(super) fn is_unset(val: &Val) -> bool {
    val.is_nothing()
        || is_ellipsis(val)
        || val.ext_name().is_some_and(|(_, n)| last(&n) == "NOT_SET")
}

/// Whether two values are the one a dependency gave.
fn same_value(one: &Val, other: &Val) -> bool {
    match (one, other) {
        (Val::OneOf(all), Val::OneOf(others)) => {
            all.len() == others.len()
                && all
                    .iter()
                    .zip(others.iter())
                    .all(|(a, b)| same_value(a, b) || a.display() == b.display())
        }
        _ if one.address() != 0 => one.address() == other.address(),
        _ => one.as_http().is_some() && one.as_http() == other.as_http(),
    }
}
