//! The two sides of a serializer of REST framework, the media types its views
//! take, and what Django and REST framework bring along ready-made.

use std::collections::BTreeMap;
use std::rc::Rc;

use serde_json::{json, Value};

use super::interp::{Given, Py};
use super::types::{called, last, named, DataKind, FieldOf};
use crate::langs::script::record::string_schema;
use crate::langs::script::value::{Class, Func, Val};
use crate::model::{
    is_unknown_schema, object_schema, reference, unknown_schema, Body, Op, Request,
};

/// Where the models of Django itself are written down for the reader. No path of
/// a repository starts like this.
const OWN_MODELS: &str = "%django/models.py";

/// The columns of Django's own models as its documentation lists them.
const OWN_MODELS_TEXT: &str = r#"
from django.db import models


class ContentType(models.Model):
    app_label = models.CharField(max_length=100)
    model = models.CharField(max_length=100)


class Permission(models.Model):
    name = models.CharField(max_length=255)
    content_type = models.ForeignKey(ContentType, models.CASCADE)
    codename = models.CharField(max_length=100)


class Group(models.Model):
    name = models.CharField(max_length=150, unique=True)
    permissions = models.ManyToManyField(Permission, blank=True)


class User(models.Model):
    password = models.CharField(max_length=128)
    last_login = models.DateTimeField(blank=True, null=True)
    is_superuser = models.BooleanField(default=False)
    username = models.CharField(max_length=150, unique=True)
    first_name = models.CharField(max_length=150, blank=True)
    last_name = models.CharField(max_length=150, blank=True)
    email = models.EmailField(blank=True)
    is_staff = models.BooleanField(default=False)
    is_active = models.BooleanField(default=True)
    date_joined = models.DateTimeField(default=now)
    groups = models.ManyToManyField(Group, blank=True, related_name="user_set")
    user_permissions = models.ManyToManyField(Permission, blank=True, related_name="user_set")

    def get_username(self) -> str: ...
    def get_full_name(self) -> str: ...
    def get_short_name(self) -> str: ...
"#;

/// The URLs a library brings when its list is included, with their views.
fn library_list(name: &str) -> Option<&'static [(&'static str, &'static str)]> {
    Some(match name {
        "rest_framework.urls" => &[("login/", "LoginView"), ("logout/", "LogoutView")],
        "django.contrib.auth.urls" => &[
            ("login/", "LoginView"),
            ("logout/", "LogoutView"),
            ("password_change/", "PasswordChangeView"),
            ("password_change/done/", "PasswordChangeDoneView"),
            ("password_reset/", "PasswordResetView"),
            ("password_reset/done/", "PasswordResetDoneView"),
            ("reset/<uidb64>/<token>/", "PasswordResetConfirmView"),
            ("reset/done/", "PasswordResetCompleteView"),
        ],
        _ => return None,
    })
}

/// The media type a parser of REST framework reads.
fn parser_type(name: &str) -> Option<&'static str> {
    Some(match name {
        n if n.ends_with("JSONParser") => "application/json",
        n if n.contains("MultiPart") => "multipart/form-data",
        n if n.ends_with("FormParser") => "application/x-www-form-urlencoded",
        n if n.ends_with("XMLParser") => "application/xml",
        n if n.ends_with("YAMLParser") => "application/yaml",
        "PlainTextParser" => "text/plain",
        _ => return None,
    })
}

fn has_mark(schema: &Value, mark: &str) -> bool {
    schema.get(mark) == Some(&json!(true))
}

/// Names of components in a schema replaced by others.
fn renamed(schema: &Value, names: &BTreeMap<String, String>) -> Value {
    match schema {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, val)| {
                    let to = (key == "$ref")
                        .then(|| names.get(last_part(val.as_str()?)))
                        .flatten();
                    let val = match to {
                        Some(name) => reference(name)["$ref"].clone(),
                        None => renamed(val, names),
                    };
                    (key.clone(), val)
                })
                .collect(),
        ),
        Value::Array(list) => Value::Array(list.iter().map(|v| renamed(v, names)).collect()),
        other => other.clone(),
    }
}

fn last_part(text: &str) -> &str {
    text.rsplit('/').next().unwrap_or(text)
}

/// The fields of two objects in one.
fn joined(a: &Value, b: &Value) -> Value {
    let mut out = a.clone();
    for (name, schema) in b
        .get("properties")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        out["properties"][name] = schema.clone();
    }
    let needed = b
        .get("required")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if !needed.is_empty() {
        let mut list = out
            .get("required")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for name in needed {
            if !list.contains(&name) {
                list.push(name);
            }
        }
        out["required"] = Value::Array(list);
    }
    out
}

/// What REST framework answers with 400: messages under the names of fields.
pub(super) fn invalid(many: bool) -> Value {
    let one = json!({"type": "object", "additionalProperties": true});
    if many {
        json!({"type": "array", "items": one})
    } else {
        one
    }
}

impl Py {
    // ----- Two sides -----

    /// Schemas of what a serializer takes from a request.
    pub fn as_taken<T>(&self, work: impl FnOnce() -> T) -> T {
        self.on_side(true, work)
    }

    /// Schemas of what a serializer gives.
    pub fn as_given<T>(&self, work: impl FnOnce() -> T) -> T {
        self.on_side(false, work)
    }

    fn on_side<T>(&self, taking: bool, work: impl FnOnce() -> T) -> T {
        let before = self.taking.replace(taking);
        let out = work();
        self.taking.set(before);
        out
    }

    pub fn is_serializer(&self, class: &Rc<Class>) -> bool {
        self.data_kind(class) == Some(DataKind::Serializer)
    }

    /// The fields that are there on the side that is asked for.
    pub fn one_sided(&self, fields: Vec<FieldOf>) -> Vec<FieldOf> {
        let taking = self.taking.get();
        let absent = if taking { "readOnly" } else { "writeOnly" };
        fields
            .into_iter()
            .filter(|f| !has_mark(&f.schema, absent))
            .map(|mut f| {
                if !taking {
                    // Whatever only comes from the server is always there.
                    f.required |= has_mark(&f.schema, "readOnly");
                    // A file goes in as such and comes out as its address.
                    if f.schema.get("format") == Some(&json!("binary")) {
                        f.schema["format"] = json!("uri");
                    }
                }
                f
            })
            .collect()
    }

    /// One name for the two sides of a serializer when both are the same.
    pub fn join_sides(&self, ops: &mut [Op]) {
        let mut comps = self.components.borrow_mut();
        let mut names: BTreeMap<String, String> = self
            .sides
            .borrow()
            .iter()
            .map(|(taken, given)| {
                (
                    taken.clone(),
                    last_part(given["$ref"].as_str().unwrap_or_default()).to_owned(),
                )
            })
            .collect();
        loop {
            let other = names.iter().find(|(taken, given)| {
                let same = |n: &str| comps.schemas.get(n).map(|s| renamed(s, &names));
                same(taken) != same(given)
            });
            let Some(name) = other.map(|(taken, _)| taken.clone()) else {
                break;
            };
            names.remove(&name);
        }
        if names.is_empty() {
            return;
        }
        for name in names.keys() {
            comps.schemas.remove(name);
        }
        for schema in comps.schemas.values_mut() {
            *schema = renamed(schema, &names);
        }
        for op in ops {
            if let Request::Bodies { bodies, .. } = &mut op.request {
                bodies
                    .iter_mut()
                    .for_each(|b| b.schema = renamed(&b.schema, &names));
            }
            op.params
                .iter_mut()
                .for_each(|p| p.schema = renamed(&p.schema, &names));
            for schema in op.replies.iter_mut().filter_map(|r| r.schema.as_mut()) {
                *schema = renamed(schema, &names);
            }
        }
    }

    // ----- Fields -----

    /// The type a method gives: as it is documented, as it is declared, or else
    /// what its code returns.
    pub fn method_type(
        &self,
        class: &Rc<Class>,
        func: &Rc<Func>,
        model: Option<&Rc<Class>>,
    ) -> Value {
        for (dec, _) in &func.decorators {
            if called(dec).is_some_and(|(_, n)| n == "extend_schema_field") {
                if let Some(ty) = dec.as_call().and_then(|(_, args, _)| args.first().cloned()) {
                    return self.stated_schema(&ty);
                }
            }
        }
        if let Some(ty) = func.nd.field("return_type") {
            let ty = self.eval(&ty, &func.scope);
            return self.type_schema(&ty, &func.scope);
        }
        let row = model.map_or_else(|| Val::opaque(None), |m| self.row(m));
        self.deeper(unknown_schema(), || {
            let given = Given::of(
                if func
                    .owner
                    .as_ref()
                    .is_some_and(|o| self.data_kind(o) == Some(DataKind::Serializer))
                {
                    vec![row]
                } else {
                    Vec::new()
                },
            );
            let owner = match model {
                Some(model) if given.args.is_empty() => self.row(model),
                _ => self.stand_in(class),
            };
            let made = self.apart(|| self.call_func(func, given, Some(owner), None));
            if made.is_nothing() {
                unknown_schema()
            } else {
                self.as_given(|| self.schema_of(&made))
            }
        })
    }

    /// What a serializer accepts, for data that came with the request.
    pub fn takes_serializer(&self, made: &Val, data: &Val) {
        let mut schema = self.as_taken(|| self.schema_of(made));
        if made.entry("partial").and_then(|p| p.as_bool()) == Some(true) {
            schema = self.optional(&schema);
        }
        // Nothing at all is fine when no field has to be there.
        let whole = self.settled(&schema);
        let needed = whole.get("required").is_some() || whole.get("properties").is_none();
        self.checks(data, schema);
        if data.as_http().is_some() {
            self.note(|r| r.body_optional = !needed);
        }
    }

    /// The type of what source="author.name" leads to.
    pub fn source_type(&self, model: &Rc<Class>, source: &str) -> Option<Value> {
        let (first, rest) = source
            .split_once('.')
            .map_or((source, None), |(a, b)| (a, Some(b)));
        if let Some(rest) = rest {
            let val = model.find_fixed(first)?;
            let to = named(&val, "to").or_else(|| val.as_call()?.1.first().cloned());
            return self.source_type(&self.related(to.as_ref())?, rest);
        }
        if let Some(func) = model.find_method(first) {
            return Some(self.method_type(model, &func, Some(model)));
        }
        if matches!(first, "id" | "pk") {
            return Some(self.key_schema(model));
        }
        let found = self
            .django_fields(model)
            .into_iter()
            .find(|f| f.name == first)?;
        Some(found.schema)
    }

    /// What other models hold of rows of this one, by the name it has here.
    pub fn reverse_relation(&self, model: &Rc<Class>, name: &str) -> Option<(Rc<Class>, bool)> {
        let classes = self.classes.borrow().clone();
        for other in classes {
            if self.data_kind(&other) != Some(DataKind::DjangoModel) {
                continue;
            }
            let fields = other.statics.borrow().clone();
            for (_, val) in fields {
                let Some((_, word)) = called(&val) else {
                    continue;
                };
                let single = word == "OneToOneField";
                if !single && !matches!(word.as_str(), "ForeignKey" | "ManyToManyField") {
                    continue;
                }
                let to = named(&val, "to").or_else(|| val.as_call()?.1.first().cloned());
                if !self
                    .related(to.as_ref())
                    .is_some_and(|c| Rc::ptr_eq(&c, model))
                {
                    continue;
                }
                let low = other.name.to_lowercase();
                let label = named(&val, "related_name")
                    .and_then(|r| r.as_str())
                    .map_or_else(
                        || {
                            if single {
                                low.clone()
                            } else {
                                format!("{low}_set")
                            }
                        },
                        |r| r.replace("%(class)s", &low),
                    );
                if label == name {
                    return Some((other, !single));
                }
            }
        }
        None
    }

    /// A column as a serializer of this kind shows it: relations as addresses or
    /// as whole objects, files as what is sent.
    pub fn shown_column(
        &self,
        model: &Rc<Class>,
        mut field: FieldOf,
        linked: bool,
        depth: i64,
    ) -> FieldOf {
        let Some(val) = model.find_fixed(&field.name) else {
            return field;
        };
        let word = called(&val).map(|(_, n)| n).unwrap_or_default();
        match word.as_str() {
            "FileField" | "ImageField" if self.taking.get() => {
                field.schema = json!({"type": "string", "format": "binary"});
            }
            "ForeignKey" | "OneToOneField" | "ManyToManyField" if linked || depth > 0 => {
                let mut one = json!({"type": "string", "format": "uri"});
                if depth > 0 {
                    let to = named(&val, "to").or_else(|| val.as_call()?.1.first().cloned());
                    let Some(other) = self.related(to.as_ref()) else {
                        return field;
                    };
                    one = self.deeper(unknown_schema(), || {
                        let fields = self.django_fields(&other);
                        let names = fields.iter().map(|f| f.name.clone()).collect();
                        object_schema(
                            fields.into_iter().map(|f| (f.name, f.schema)).collect(),
                            names,
                        )
                    });
                    one = super::models::marked(one, "readOnly");
                    field.required = false;
                }
                let empty = field.schema.get("nullable").is_some();
                if word == "ManyToManyField" {
                    one = json!({"type": "array", "items": one});
                    if depth > 0 {
                        one = super::models::marked(one, "readOnly");
                    }
                }
                field.schema = if empty {
                    crate::langs::script::record::nullable(one)
                } else {
                    one
                };
            }
            _ => {}
        }
        field
    }

    // ----- Media types -----

    /// The parsers of a view, or those of the project.
    fn parsers_of(&self, handler: &Val, method: &str) -> Option<Vec<Val>> {
        match handler {
            Val::Func(func) => {
                let own = func.decorators.iter().find_map(|(dec, _)| {
                    let (_, word) = called(dec)?;
                    (word == "parser_classes")
                        .then(|| dec.as_call()?.1.first().cloned())
                        .flatten()
                });
                own.or_else(|| self.rest_setting("parser_classes"))
                    .map(|p| p.items())
            }
            Val::Map(_) => {
                let (owner, class, ..) = self.view_part(handler, method)?;
                self.view_setting(&owner, &class, "parser_classes")
                    .map(|p| p.items())
            }
            _ => {
                let inner = handler
                    .as_call()?
                    .1
                    .iter()
                    .find(|a| a.is_callable() || a.as_call().is_some())?
                    .clone();
                self.parsers_of(&inner, method)
            }
        }
    }

    /// Bodies in every form the parsers of a view read.
    pub fn drf_parsed(&self, handler: &Val, ops: &mut [Op]) {
        for op in ops {
            let Request::Bodies { bodies, .. } = &mut op.request else {
                continue;
            };
            let Some(at) = bodies.iter().position(|b| b.mime == "application/json") else {
                continue;
            };
            if let Some(form) = bodies.iter().position(|b| {
                let files = b.schema.get("properties").and_then(Value::as_object);
                files.is_some_and(|p| {
                    p.values()
                        .any(|s| s.get("format") == Some(&json!("binary")))
                })
            }) {
                // Files and the other fields travel together.
                if form != at {
                    let other = self.settled(&bodies[at].schema);
                    if !is_unknown_schema(&other) {
                        bodies[form].schema = joined(&bodies[form].schema, &other);
                    }
                    bodies.remove(at);
                    continue;
                }
            }
            let types: Vec<&str> = match self.parsers_of(handler, &op.method) {
                Some(list) => {
                    let mut types = Vec::new();
                    for parser in &list {
                        let word = match parser {
                            Val::Class(class) => class
                                .outside_bases()
                                .first()
                                .map(|(_, n)| last(n).to_owned()),
                            other => other.ext_name().map(|(_, n)| last(&n).to_owned()),
                        };
                        types.extend(word.as_deref().and_then(parser_type));
                    }
                    types
                }
                None => vec![
                    "application/json",
                    "application/x-www-form-urlencoded",
                    "multipart/form-data",
                ],
            };
            if types.is_empty() {
                continue;
            }
            let json = bodies.remove(at);
            let mut made: Vec<Body> = Vec::new();
            for mime in types {
                if !made.iter().any(|b| b.mime == mime) {
                    made.push(Body {
                        mime: mime.to_owned(),
                        schema: json.schema.clone(),
                    });
                }
            }
            for other in bodies.drain(..) {
                if !made.iter().any(|b| b.mime == other.mime) {
                    made.push(other);
                }
            }
            *bodies = made;
        }
    }

    // ----- Ready-made -----

    /// The list a library brings for include(), as if it stood at that line.
    pub fn library_urls(&self, name: &str, file: &str, line: u32) -> Option<Val> {
        let made = library_list(name)?
            .iter()
            .map(|(path, view)| {
                Val::map(vec![
                    ("%url".to_owned(), Val::str(path)),
                    (
                        "%view".to_owned(),
                        Val::ext("django", &["contrib", "auth", "views", view, "as_view"]),
                    ),
                    ("%file".to_owned(), Val::str(file)),
                    ("%line".to_owned(), Val::Int(i64::from(line))),
                ])
            })
            .collect();
        Some(Val::list(made))
    }

    /// The text of Django's own models, for projects that use them.
    pub fn own_models(texts: &mut BTreeMap<String, String>) {
        let used = |t: &String| {
            t.contains("contrib.auth")
                || t.contains("contrib.contenttypes")
                || t.contains("get_user_model")
        };
        if texts.values().any(used) {
            texts.insert(OWN_MODELS.to_owned(), OWN_MODELS_TEXT.to_owned());
        }
    }

    /// A model that comes with Django.
    pub fn library_model(&self, module: &str, name: &str) -> Option<Val> {
        let fits = match module {
            "django.contrib.auth.models" => matches!(name, "User" | "Group" | "Permission"),
            "django.contrib.contenttypes.models" => name == "ContentType",
            _ => false,
        };
        if !fits {
            return None;
        }
        self.load(OWN_MODELS)?.scope.get(name)
    }

    /// The model of the accounts: the one the settings name, or Django's.
    pub fn user_model(&self) -> Option<Val> {
        if let Some(name) = self
            .django_setting("AUTH_USER_MODEL")
            .and_then(|m| m.as_str())
        {
            if let Some(class) = self.class_named(last(&name), usize::MAX) {
                return Some(Val::Class(class));
            }
            if name != "auth.User" {
                return None;
            }
        }
        self.library_model("django.contrib.auth.models", "User")
    }
}

/// The type of a value in the text of a path: it is still text for the view.
pub(super) fn as_text(schema: &Value, pattern: Option<&str>) -> Value {
    if schema.get("type") == Some(&json!("string")) {
        return schema.clone();
    }
    match pattern {
        Some(pattern) => {
            let core = pattern.trim_start_matches('^').trim_end_matches('$');
            json!({"type": "string", "pattern": format!("^{core}$")})
        }
        None => string_schema(),
    }
}
