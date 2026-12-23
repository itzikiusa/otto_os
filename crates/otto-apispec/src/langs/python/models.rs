//! Fields of marshmallow schemas, serializers and database models, and what
//! their objects and queries give.

use std::rc::Rc;

use serde_json::{json, Value};

use super::interp::{Given, Py};
use super::types::{called, generic_of, last, literal, named, with_text, DataKind, FieldOf, Held};
use crate::ast::Nd;
use crate::langs::script::record::{nullable, string_schema};
use crate::langs::script::value::{Class, Http, Slot, Val};
use crate::model::{any_of, is_unknown_schema, object_schema, reference, unknown_schema};

pub(super) fn flag(val: &Val, keys: &[&str]) -> bool {
    keys.iter()
        .any(|k| named(val, k).and_then(|v| v.as_bool()) == Some(true))
}

impl Py {
    // ----- One field -----

    /// The schema of a field object and whether it has to be sent.
    pub fn field_schema(&self, val: &Val) -> Option<(Value, bool)> {
        self.deeper(None, || self.field_schema_in(val))
    }

    fn field_schema_in(&self, val: &Val) -> Option<(Value, bool)> {
        if let Val::Inst(inst) = val {
            let kind = self.data_kind(&inst.class);
            if kind == Some(DataKind::Colander) {
                return self.colander_node(val);
            }
            if matches!(kind, Some(DataKind::Serializer | DataKind::Marshmallow)) {
                let schema = self.schema_of(val);
                let needed = val.entry("required").and_then(|r| r.as_bool()) != Some(false)
                    && val.entry("read_only").and_then(|r| r.as_bool()) != Some(true)
                    && val.entry("default").is_none();
                let mut schema = schema;
                if val.entry("allow_null").and_then(|r| r.as_bool()) == Some(true) {
                    schema = nullable(schema);
                }
                if val.entry("read_only").and_then(|r| r.as_bool()) == Some(true) {
                    schema = marked(schema, "readOnly");
                }
                return Some((schema, needed && kind == Some(DataKind::Serializer)));
            }
            // A field class of the repository built on one of the library.
            return self.field_schema(&val.entry("%base")?);
        }
        let (pkg, word) = called(val)?;
        let (_, args, _) = val.as_call()?;
        let (mut schema, mut needed) = match pkg.as_str() {
            "colander" => return self.colander_node(val),
            "marshmallow"
            | "flask_marshmallow"
            | "webargs"
            | "marshmallow_enum"
            | "marshmallow_sqlalchemy"
            | "flask_smorest"
            | "apiflask" => (
                self.marshmallow_field(&word, val, args)?,
                flag(val, &["required"]),
            ),
            "rest_framework" | "rest_framework_gis" | "phonenumber_field" | "drf_extra_fields" => {
                let schema = self.serializer_field(&word, val, args)?;
                let free = named(val, "required").and_then(|r| r.as_bool()) == Some(false)
                    || named(val, "default").is_some()
                    || flag(val, &["read_only"]);
                (schema, !free)
            }
            "django" | "model_utils" | "ckeditor" | "django_extensions" => {
                let schema = self.django_field(&word, val, args)?;
                let auto = flag(val, &["auto_now", "auto_now_add"]) || word.ends_with("AutoField");
                let free = auto
                    || flag(val, &["blank", "null"])
                    || ["default", "db_default"]
                        .iter()
                        .any(|k| named(val, k).is_some());
                let schema =
                    if auto || named(val, "editable").and_then(|e| e.as_bool()) == Some(false) {
                        marked(schema, "readOnly")
                    } else {
                        schema
                    };
                (schema, !free)
            }
            "flask_restful" | "flask_restx" | "flask_restplus" => (
                self.restful_field(&word, val, args)?,
                flag(val, &["required"]),
            ),
            "tortoise" | "peewee" | "playhouse" => {
                let schema = self.small_model_field(&word, val, args)?;
                let key = super::columns::is_key(val);
                let schema = if key && word != "UUIDField" {
                    marked(schema, "readOnly")
                } else {
                    schema
                };
                let free = key
                    || flag(val, &["null", "auto_now", "auto_now_add"])
                    || named(val, "default").is_some();
                (schema, !free)
            }
            _ => return None,
        };
        self.constrain(&mut schema, val);
        // validate=[Length(max=3), OneOf(...)], validators=[...]
        for key in ["validate", "validators"] {
            for check in named(val, key).map(|v| v.items()).unwrap_or_default() {
                self.checked_by(&mut schema, &check);
            }
        }
        for key in ["load_default", "missing", "default"] {
            if let Some(default) = named(val, key) {
                needed = false;
                self.set_default(&mut schema, &default);
                break;
            }
        }
        if let Some(meta) = named(val, "metadata") {
            if let Some(text) = meta.entry("description").and_then(|d| d.as_str()) {
                schema = with_text(schema, Some(&text));
            }
        }
        if flag(val, &["allow_none", "allow_null", "null"]) {
            schema = nullable(schema);
        }
        if flag(val, &["dump_only", "read_only", "readonly"]) {
            schema = marked(schema, "readOnly");
            needed = false;
        }
        if flag(val, &["load_only", "write_only"]) {
            schema = marked(schema, "writeOnly");
        }
        Some((schema, needed))
    }

    fn checked_by(&self, schema: &mut Value, check: &Val) {
        let Some((_, args, _)) = check.as_call() else {
            return;
        };
        let word = called(check).map(|(_, n)| n).unwrap_or_default();
        let json = |i: usize, key: &str| {
            named(check, key)
                .or_else(|| args.get(i).cloned())
                .and_then(|v| v.to_json())
                .filter(|v| !v.is_null())
        };
        if schema.get("$ref").is_some() || is_unknown_schema(schema) {
            return;
        }
        let array = schema.get("type") == Some(&json!("array"));
        let (low, high) = if array {
            ("minItems", "maxItems")
        } else {
            ("minLength", "maxLength")
        };
        match word.as_str() {
            "Length" => {
                if let Some(n) = json(0, "min") {
                    schema[low] = n;
                }
                if let Some(n) = json(1, "max") {
                    schema[high] = n;
                }
                if let Some(n) = json(2, "equal") {
                    schema[low] = n.clone();
                    schema[high] = n;
                }
            }
            "Range" => {
                if let Some(n) = json(0, "min") {
                    schema["minimum"] = n;
                }
                if let Some(n) = json(1, "max") {
                    schema["maximum"] = n;
                }
            }
            "OneOf" => {
                if let Some(items) = json(0, "choices").filter(Value::is_array) {
                    schema["enum"] = items;
                }
            }
            "Regexp" | "RegexValidator" => {
                if let Some(text) = json(0, "regex").filter(Value::is_string) {
                    schema["pattern"] = text;
                }
            }
            "Email" => schema["format"] = json!("email"),
            "URL" => schema["format"] = json!("uri"),
            "MinValueValidator" => {
                if let Some(n) = json(0, "limit_value") {
                    schema["minimum"] = n;
                }
            }
            "MaxValueValidator" => {
                if let Some(n) = json(0, "limit_value") {
                    schema["maximum"] = n;
                }
            }
            "MinLengthValidator" => {
                if let Some(n) = json(0, "limit_value") {
                    schema["minLength"] = n;
                }
            }
            "MaxLengthValidator" => {
                if let Some(n) = json(0, "limit_value") {
                    schema["maxLength"] = n;
                }
            }
            _ => {}
        }
    }

    /// A field type that may be a class instead of an object of it.
    fn inner_field(&self, val: Option<&Val>) -> Value {
        let Some(val) = val else {
            return unknown_schema();
        };
        if let Some((schema, _)) = self.field_schema(val) {
            return schema;
        }
        if matches!(val, Val::Class(_)) {
            return self.schema_or_field_class(val);
        }
        if val.origin().is_some() && val.as_call().is_none() {
            let made = Val::call(val.clone(), Vec::new(), Vec::new(), None);
            return self
                .field_schema(&made)
                .map_or_else(unknown_schema, |f| f.0);
        }
        if val.entry("%fields").is_some() || matches!(val, Val::Map(_)) {
            return self.table_of_fields(val);
        }
        unknown_schema()
    }

    fn schema_or_field_class(&self, val: &Val) -> Value {
        match val {
            Val::Class(class) if self.data_kind(class).is_some() => self.class_schema(class),
            Val::Class(class) => {
                let made = self.instance(class, Given::default(), None);
                self.field_schema(&made)
                    .map_or_else(unknown_schema, |f| f.0)
            }
            _ => unknown_schema(),
        }
    }

    /// A schema given by class, object, name or function.
    pub fn nested_schema(&self, val: Option<&Val>) -> Value {
        self.deeper(unknown_schema(), || self.nested_schema_in(val))
    }

    fn nested_schema_in(&self, val: Option<&Val>) -> Value {
        match val {
            Some(Val::Func(func)) => {
                let made = self.apart(|| self.call_func(func, Given::default(), None, None));
                self.nested_schema(Some(&made))
            }
            Some(Val::Str(name)) => self
                .class_named(name, usize::MAX)
                .map_or_else(unknown_schema, |c| self.class_schema(&c)),
            Some(val @ (Val::Class(_) | Val::Inst(_))) => match val {
                Val::Class(class) => self.class_schema(class),
                other => self.schema_of(other),
            },
            Some(map @ Val::Map(_)) => self.table_of_fields(map),
            Some(list @ Val::List(_)) => {
                let one = list.items();
                json!({"type": "array", "items": self.nested_schema(one.first())})
            }
            Some(other) => self.inner_field(Some(other)),
            None => unknown_schema(),
        }
    }

    fn marshmallow_field(&self, word: &str, val: &Val, args: &[Val]) -> Option<Value> {
        let first = args.first().cloned();
        Some(match word {
            "Str" | "String" => string_schema(),
            "Int" | "Integer" => json!({"type": "integer"}),
            "Float" | "Number" | "Decimal" => json!({"type": "number"}),
            "Bool" | "Boolean" => json!({"type": "boolean"}),
            "DateTime" | "NaiveDateTime" | "AwareDateTime" => {
                json!({"type": "string", "format": "date-time"})
            }
            "Date" => json!({"type": "string", "format": "date"}),
            "Time" => json!({"type": "string", "format": "time"}),
            "TimeDelta" => json!({"type": "integer"}),
            "UUID" => json!({"type": "string", "format": "uuid"}),
            "Url" | "URL" | "URLFor" | "AbsoluteURLFor" | "UrlFor" => {
                json!({"type": "string", "format": "uri"})
            }
            "Email" => json!({"type": "string", "format": "email"}),
            "IP" | "IPv4" => json!({"type": "string", "format": "ipv4"}),
            "IPv6" => json!({"type": "string", "format": "ipv6"}),
            "Dict" | "Mapping" => {
                let vals = named(val, "values").or_else(|| args.get(1).cloned());
                match vals {
                    Some(inner) => json!({
                        "type": "object", "additionalProperties": self.inner_field(Some(&inner)),
                    }),
                    None => json!({"type": "object"}),
                }
            }
            "List" | "DelimitedList" => {
                let inner = first.or_else(|| named(val, "cls_or_instance"));
                json!({"type": "array", "items": self.inner_field(inner.as_ref())})
            }
            "Tuple" => {
                let items = first.map(|f| f.items()).unwrap_or_default();
                let items = items.iter().map(|i| self.inner_field(Some(i))).collect();
                json!({"type": "array", "items": any_of(items)})
            }
            "Nested" | "Pluck" => {
                let inner = first.or_else(|| named(val, "nested"));
                let mut schema = match &inner {
                    Some(Val::Str(name)) if name.as_ref() == "self" => unknown_schema(),
                    other => self.nested_schema(other.as_ref()),
                };
                if word == "Pluck" {
                    let key = args.get(1).and_then(Val::as_str).unwrap_or_default();
                    schema = self.property(&schema, &key).unwrap_or_else(unknown_schema);
                }
                let only = named(val, "only").map(|o| o.items()).unwrap_or_default();
                let without = named(val, "exclude").map(|o| o.items()).unwrap_or_default();
                if !only.is_empty() || !without.is_empty() {
                    schema = self.cut(&schema, &only, &without);
                }
                if flag(val, &["many"]) {
                    schema = json!({"type": "array", "items": schema});
                }
                schema
            }
            "Enum" | "EnumField" => match &first {
                Some(Val::Class(class)) => {
                    let by_value = named(val, "by_value").is_some();
                    let vals: Vec<Val> = self
                        .enum_values(class)
                        .into_iter()
                        .map(|(n, v)| if by_value { v } else { Val::str(n) })
                        .collect();
                    literal(&vals)
                }
                _ => unknown_schema(),
            },
            "Constant" => first
                .as_ref()
                .map_or_else(unknown_schema, |v| literal(std::slice::from_ref(v))),
            "Upload" | "File" | "Image" => json!({"type": "string", "format": "binary"}),
            "Raw" | "Field" | "Method" | "Function" | "Related" => unknown_schema(),
            "auto_field" => unknown_schema(),
            _ => return None,
        })
    }

    fn serializer_field(&self, word: &str, val: &Val, args: &[Val]) -> Option<Value> {
        let first = args.first().cloned();
        let one = match word {
            "CharField" | "RegexField" | "IPAddressField" | "StringRelatedField"
            | "SlugRelatedField" | "PhoneNumberField" | "FilePathField" => string_schema(),
            "EmailField" => json!({"type": "string", "format": "email"}),
            "SlugField" => json!({"type": "string", "pattern": "^[-a-zA-Z0-9_]+$"}),
            "URLField" | "HyperlinkedRelatedField" | "HyperlinkedIdentityField" => {
                json!({"type": "string", "format": "uri"})
            }
            "UUIDField" => json!({"type": "string", "format": "uuid"}),
            "IntegerField" => json!({"type": "integer"}),
            "FloatField" => json!({"type": "number"}),
            "DecimalField" => json!({"type": "string", "format": "decimal"}),
            "BooleanField" | "NullBooleanField" => json!({"type": "boolean"}),
            "DateTimeField" => json!({"type": "string", "format": "date-time"}),
            "DateField" => json!({"type": "string", "format": "date"}),
            "TimeField" => json!({"type": "string", "format": "time"}),
            "DurationField" => json!({"type": "string", "format": "duration"}),
            "ChoiceField" => self.choices(named(val, "choices").or(first).as_ref()),
            "MultipleChoiceField" => {
                let one = self.choices(named(val, "choices").or(first).as_ref());
                json!({"type": "array", "items": one, "uniqueItems": true})
            }
            "FileField" | "ImageField" => json!({"type": "string", "format": "binary"}),
            "ListField" => {
                json!({"type": "array", "items": self.inner_field(named(val, "child").as_ref())})
            }
            "DictField" | "HStoreField" => match named(val, "child") {
                Some(child) => json!({
                    "type": "object", "additionalProperties": self.inner_field(Some(&child)),
                }),
                None => json!({"type": "object"}),
            },
            "JSONField" | "ReadOnlyField" | "SerializerMethodField" | "ModelField" | "Field" => {
                unknown_schema()
            }
            "PrimaryKeyRelatedField" => {
                let model = named(val, "queryset").and_then(|q| q.entry("%query"));
                match model {
                    Some(Val::Class(model)) => self.key_schema(&model),
                    _ => json!({"type": "integer"}),
                }
            }
            "HiddenField" => return None,
            _ => return None,
        };
        let read_only = matches!(
            word,
            "SerializerMethodField"
                | "ReadOnlyField"
                | "StringRelatedField"
                | "HyperlinkedIdentityField"
        );
        let one = if flag(val, &["many"]) {
            json!({"type": "array", "items": one})
        } else {
            one
        };
        Some(if read_only {
            marked(one, "readOnly")
        } else {
            one
        })
    }

    /// Choices as pairs, a dictionary, groups of pairs or an enumeration.
    pub fn choices(&self, val: Option<&Val>) -> Value {
        let Some(val) = val else {
            return string_schema();
        };
        if let Val::Class(class) = val {
            if self.is_enum(class) {
                return self.class_schema(class);
            }
        }
        let mut out = Vec::new();
        for item in self.known_items(val).unwrap_or_default() {
            match &item {
                Val::List(_) => {
                    let pair = item.items();
                    match pair.get(1) {
                        Some(Val::List(group)) => {
                            for inner in group.borrow().iter() {
                                out.extend(inner.items().first().cloned());
                            }
                        }
                        _ => out.extend(pair.first().cloned()),
                    }
                }
                other => out.push(other.clone()),
            }
        }
        let schema = literal(&out);
        if is_unknown_schema(&schema) {
            string_schema()
        } else {
            schema
        }
    }

    pub fn django_field(&self, word: &str, val: &Val, args: &[Val]) -> Option<Value> {
        if let Some(choices) = named(val, "choices") {
            let schema = self.choices(Some(&choices));
            if schema.get("enum").is_some() || schema.get("$ref").is_some() {
                return Some(schema);
            }
        }
        Some(match word {
            "CharField" | "TextField" | "FilePathField" | "RichTextField" => string_schema(),
            "SlugField" | "AutoSlugField" => {
                json!({"type": "string", "pattern": "^[-a-zA-Z0-9_]+$"})
            }
            "EmailField" => json!({"type": "string", "format": "email"}),
            "URLField" | "FileField" | "ImageField" => json!({"type": "string", "format": "uri"}),
            "UUIDField" => json!({"type": "string", "format": "uuid"}),
            "AutoField" | "BigAutoField" | "SmallAutoField" | "IntegerField"
            | "BigIntegerField" | "SmallIntegerField" => json!({"type": "integer"}),
            "PositiveIntegerField" | "PositiveSmallIntegerField" | "PositiveBigIntegerField" => {
                json!({"type": "integer", "minimum": 0})
            }
            "FloatField" => json!({"type": "number"}),
            "DecimalField" => json!({"type": "string", "format": "decimal"}),
            "BooleanField" | "NullBooleanField" => json!({"type": "boolean"}),
            "DateTimeField"
            | "CreationDateTimeField"
            | "ModificationDateTimeField"
            | "AutoCreatedField"
            | "AutoLastModifiedField" => {
                json!({"type": "string", "format": "date-time"})
            }
            "DateField" => json!({"type": "string", "format": "date"}),
            "TimeField" => json!({"type": "string", "format": "time"}),
            "DurationField" => json!({"type": "string", "format": "duration"}),
            "GenericIPAddressField" => string_schema(),
            "BinaryField" => json!({"type": "string", "format": "byte"}),
            "JSONField" => unknown_schema(),
            "ArrayField" => json!({"type": "array", "items": self.inner_field(args.first())}),
            "ForeignKey" | "OneToOneField" => self.related_key(val, args),
            "ManyToManyField" => json!({"type": "array", "items": self.related_key(val, args)}),
            _ => return None,
        })
    }

    fn related_key(&self, val: &Val, args: &[Val]) -> Value {
        match self.related(named(val, "to").or_else(|| args.first().cloned()).as_ref()) {
            Some(class) => self.key_schema(&class),
            None => json!({"type": "integer"}),
        }
    }

    /// The model a relation points to.
    pub fn related(&self, to: Option<&Val>) -> Option<Rc<Class>> {
        self.deeper(None, || self.related_in(to))
    }

    fn related_in(&self, to: Option<&Val>) -> Option<Rc<Class>> {
        match to? {
            Val::Class(class) => Some(Rc::clone(class)),
            // "Maker", "shop.Maker", "models.Maker"
            Val::Str(name) => self.class_named(last(name), usize::MAX).or_else(|| {
                let model = self.library_model("django.contrib.auth.models", last(name))?;
                self.related(Some(&model))
            }),
            Val::Func(func) => {
                let made = self.apart(|| self.call_func(func, Given::default(), None, None));
                self.related(Some(&made))
            }
            _ => None,
        }
    }

    /// The type of a model's primary key.
    pub fn key_schema(&self, model: &Rc<Class>) -> Value {
        for owner in model.line_up() {
            for (_, val) in owner.statics.borrow().iter() {
                if super::columns::is_key(val) {
                    if let Some((_, word)) = called(val) {
                        let args = val
                            .as_call()
                            .map(|(_, a, _)| a.to_vec())
                            .unwrap_or_default();
                        if let Some(schema) = self.small_model_field(&word, val, &args) {
                            return schema;
                        }
                    }
                }
            }
        }
        json!({"type": "integer"})
    }

    fn restful_field(&self, word: &str, val: &Val, args: &[Val]) -> Option<Value> {
        let first = args.first().cloned();
        let mut schema = match word {
            "String" | "FormattedString" => string_schema(),
            "Integer" => json!({"type": "integer"}),
            "Float" | "Arbitrary" => json!({"type": "number"}),
            "Fixed" | "Price" => string_schema(),
            "Boolean" => json!({"type": "boolean"}),
            "DateTime" => json!({"type": "string", "format": "date-time"}),
            "Date" => json!({"type": "string", "format": "date"}),
            "Url" => json!({"type": "string", "format": "uri"}),
            "List" => json!({"type": "array", "items": self.inner_field(first.as_ref())}),
            "Nested" => {
                let table = first.unwrap_or(Val::Nothing);
                let mut one = self.table_of_fields(&table);
                if called(val).is_some_and(|(pkg, _)| pkg == "flask_restful") {
                    lacking(&mut one, &table);
                }
                if flag(val, &["as_list"]) {
                    json!({"type": "array", "items": one})
                } else {
                    one
                }
            }
            "Raw" | "ClassName" | "Polymorph" => unknown_schema(),
            "Wildcard" => {
                json!({"type": "object", "additionalProperties": self.inner_field(first.as_ref())})
            }
            _ => return None,
        };
        if let Some(items) = named(val, "enum")
            .and_then(|e| e.to_json())
            .filter(Value::is_array)
        {
            schema["enum"] = items;
        }
        for (key, place) in [("min", "minimum"), ("max", "maximum")] {
            if let Some(n) = named(val, key)
                .and_then(|v| v.to_json())
                .filter(Value::is_number)
            {
                schema[place] = n;
            }
        }
        Some(schema)
    }

    /// A dictionary of fields, such as a model of Flask-RESTX.
    pub fn table_of_fields(&self, val: &Val) -> Value {
        if let Some(list) = val.entry("%list") {
            return json!({"type": "array", "items": self.table_of_fields(&list)});
        }
        let fields = val.entry("%fields").unwrap_or_else(|| val.clone());
        if !matches!(fields, Val::Map(_)) {
            return match val {
                Val::Map(_) => unknown_schema(),
                other => self.nested_schema(
                    Some(other).filter(|v| !matches!(v, Val::Nothing | Val::Sym(_))),
                ),
            };
        }
        let rest = fields.entries().iter().any(|(_, f)| match f {
            Val::Inst(inst) => self.data_kind(&inst.class) == Some(DataKind::Serializer),
            other => called(other).is_some_and(|(p, _)| p == "rest_framework"),
        });
        let build = || {
            let mut out: Vec<FieldOf> = Vec::new();
            for (key, field) in fields.entries() {
                if key.starts_with('%') {
                    continue;
                }
                let key = named(&field, "data_key")
                    .and_then(|k| k.as_str())
                    .unwrap_or(key);
                let (schema, must) = match &field {
                    Val::Map(_) => (self.table_of_fields(&field), false),
                    other => match self.field_schema(other) {
                        Some(found) => found,
                        None => (self.inner_field(Some(other)), false),
                    },
                };
                out.push(FieldOf {
                    name: key,
                    schema,
                    required: must,
                });
            }
            if rest {
                out = self.one_sided(out);
            }
            let needed = out
                .iter()
                .filter(|f| f.required)
                .map(|f| f.name.clone())
                .collect();
            object_schema(
                out.into_iter().map(|f| (f.name, f.schema)).collect(),
                needed,
            )
        };
        let Some(mut name) = val.entry("%name").and_then(|n| n.as_str()) else {
            return build();
        };
        if rest && self.taking.get() {
            name.push_str("Request");
        }
        let identity = format!("python:model:{name}:{}", fields.address());
        let (label, new) = self
            .components
            .borrow_mut()
            .claim(&identity, &name, "model");
        if new {
            let schema = build();
            self.components.borrow_mut().fill(&label, schema);
        }
        reference(&label)
    }

    /// Only some properties of an object.
    pub fn cut(&self, schema: &Value, only: &[Val], without: &[Val]) -> Value {
        let mut whole = self.settled(schema);
        let names = |v: &[Val]| -> Vec<String> { v.iter().filter_map(Val::as_str).collect() };
        let (only, without) = (names(only), names(without));
        let keep = |k: &str| {
            (only.is_empty() || only.iter().any(|o| o == k)) && !without.iter().any(|w| w == k)
        };
        if let Some(props) = whole.get_mut("properties").and_then(Value::as_object_mut) {
            props.retain(|k, _| keep(k));
        }
        if let Some(list) = whole.get_mut("required").and_then(Value::as_array_mut) {
            list.retain(|n| n.as_str().is_some_and(keep));
            if list.is_empty() {
                if let Some(map) = whole.as_object_mut() {
                    map.shift_remove("required");
                }
            }
        }
        whole
    }

    // ----- Classes of fields -----

    pub fn marshmallow_fields(&self, class: &Rc<Class>) -> Vec<FieldOf> {
        let mut out: Vec<(String, FieldOf)> = Vec::new();
        let meta = match class.find_fixed("Meta") {
            Some(Val::Class(meta)) => Some(meta),
            _ => None,
        };
        let setting = |key: &str| meta.as_ref().and_then(|m| m.find_fixed(key));
        let model = match setting("model") {
            Some(Val::Class(model)) => Some(model),
            _ => None,
        };
        let auto = class
            .outside_bases()
            .iter()
            .any(|(_, n)| n.contains("Auto"))
            || setting("fields").is_some();
        if let (Some(model), true) = (&model, auto) {
            for field in self.fields_of_class(model) {
                out.push((field.name.clone(), field));
            }
        }
        for owner in class.line_up().iter().rev() {
            for (name, val) in owner.statics.borrow().iter() {
                let auto_field = called(val).is_some_and(|(_, n)| n == "auto_field");
                let found = if auto_field {
                    let from = val
                        .as_call()
                        .and_then(|(_, a, _)| a.first().and_then(Val::as_str))
                        .unwrap_or_else(|| name.clone());
                    model
                        .as_ref()
                        .and_then(|m| self.fields_of_class(m).into_iter().find(|f| f.name == from))
                        .map(|f| (f.schema, f.required))
                } else {
                    self.field_schema(val)
                };
                let Some((schema, required)) = found else {
                    continue;
                };
                let label = named(val, "data_key")
                    .and_then(|k| k.as_str())
                    .unwrap_or_else(|| name.clone());
                let field = FieldOf {
                    name: label,
                    schema,
                    required,
                };
                match out.iter_mut().find(|(n, _)| n == name) {
                    Some(slot) => slot.1 = field,
                    None => out.push((name.clone(), field)),
                }
            }
        }
        // Method fields say their type in the method.
        for owner in class.line_up() {
            for (name, val) in owner.statics.borrow().iter() {
                let method = called(val)
                    .filter(|(_, n)| n == "Method")
                    .and_then(|_| val.as_call()?.1.first()?.as_str())
                    .and_then(|m| class.find_method(&m));
                if let (Some(func), Some(slot)) = (method, out.iter_mut().find(|(n, _)| n == name))
                {
                    slot.1.schema = marked(self.returned_type(&func), "readOnly");
                }
            }
        }
        let names = |key: &str| -> Vec<String> {
            setting(key)
                .map(|v| v.items().iter().filter_map(Val::as_str).collect())
                .unwrap_or_default()
        };
        let (only, without) = (names("fields"), names("exclude"));
        out.retain(|(n, _)| (only.is_empty() || only.contains(n)) && !without.contains(n));
        out.into_iter().map(|(_, f)| f).collect()
    }

    /// The declared result of a method.
    fn returned_type(&self, func: &Rc<crate::langs::script::value::Func>) -> Value {
        match func.nd.field("return_type") {
            Some(ty) => {
                let ty = self.eval(&ty, &func.scope);
                self.type_schema(&ty, &func.scope)
            }
            None => unknown_schema(),
        }
    }

    pub fn serializer_fields(&self, class: &Rc<Class>) -> Vec<FieldOf> {
        self.one_sided(self.both_sides(class))
    }

    fn both_sides(&self, class: &Rc<Class>) -> Vec<FieldOf> {
        let owner_model = self.model_of(class);
        let mut declared: Vec<(String, FieldOf)> = Vec::new();
        for owner in class.line_up().iter().rev() {
            for (name, val) in owner.statics.borrow().iter() {
                if called(val).is_some_and(|(_, n)| n == "HiddenField") {
                    continue;
                }
                let Some((mut schema, required)) = self.field_schema(val) else {
                    continue;
                };
                if called(val).is_some_and(|(_, n)| n == "SerializerMethodField") {
                    let method = named(val, "method_name")
                        .or_else(|| val.as_call()?.1.first().cloned())
                        .and_then(|m| m.as_str())
                        .unwrap_or_else(|| format!("get_{name}"));
                    if let Some(func) = class.find_method(&method) {
                        schema = marked(
                            self.method_type(class, &func, owner_model.as_ref()),
                            "readOnly",
                        );
                    }
                }
                if called(val).is_some_and(|(_, n)| n == "ReadOnlyField") {
                    let source = named(val, "source")
                        .and_then(|s| s.as_str())
                        .unwrap_or_else(|| name.clone());
                    if let Some(found) = owner_model
                        .as_ref()
                        .and_then(|m| self.source_type(m, &source))
                    {
                        schema = marked(found, "readOnly");
                    }
                }
                let field = FieldOf {
                    name: name.clone(),
                    schema,
                    required,
                };
                match declared.iter_mut().find(|(n, _)| n == name) {
                    Some(slot) => slot.1 = field,
                    None => declared.push((name.clone(), field)),
                }
            }
        }
        let meta = match class.find_fixed("Meta") {
            Some(Val::Class(meta)) => meta,
            _ => return declared.into_iter().map(|(_, f)| f).collect(),
        };
        let Some(Val::Class(model)) = meta.find_fixed("model") else {
            return declared.into_iter().map(|(_, f)| f).collect();
        };
        let names = |key: &str| -> Vec<String> {
            meta.find_fixed(key)
                .map(|v| v.items().iter().filter_map(Val::as_str).collect())
                .unwrap_or_default()
        };
        let listed = names("fields");
        let without = names("exclude");
        let all = listed.is_empty() || listed.iter().any(|n| n == "__all__");
        let linked = class
            .outside_bases()
            .iter()
            .any(|(_, n)| last(n) == "HyperlinkedModelSerializer");
        let depth = meta
            .find_fixed("depth")
            .and_then(|d| d.as_int())
            .unwrap_or(0);
        let mut columns: Vec<FieldOf> = self
            .fields_of_class(&model)
            .into_iter()
            .map(|f| self.shown_column(&model, f, linked, depth))
            .collect();
        if linked {
            // The address of the row stands where its number would.
            columns.retain(|f| !all || f.name != "id");
            columns.insert(
                0,
                FieldOf {
                    name: "url".to_owned(),
                    schema: json!({"type": "string", "format": "uri", "readOnly": true}),
                    required: false,
                },
            );
        }
        let own: Vec<String> = declared.iter().map(|(n, _)| n.clone()).collect();
        let mut out: Vec<FieldOf> = Vec::new();
        let order: Vec<String> = if all {
            let mut order: Vec<String> = Vec::new();
            for name in columns
                .iter()
                .map(|f| &f.name)
                .chain(declared.iter().map(|(n, _)| n))
            {
                if !order.contains(name) && !without.contains(name) {
                    order.push(name.clone());
                }
            }
            order
        } else {
            listed
        };
        for name in order {
            if let Some(at) = declared.iter().position(|(n, _)| *n == name) {
                out.push(declared.remove(at).1);
                continue;
            }
            if let Some(at) = columns.iter().position(|f| f.name == name) {
                out.push(columns.remove(at));
                continue;
            }
            // Rows of other models that point here.
            if let Some((other, many)) = self.reverse_relation(&model, &name) {
                let mut schema = if linked {
                    json!({"type": "string", "format": "uri"})
                } else {
                    self.key_schema(&other)
                };
                if many {
                    schema = json!({"type": "array", "items": schema});
                }
                out.push(FieldOf {
                    name,
                    schema,
                    required: true,
                });
                continue;
            }
            // A property or a method of the model.
            let schema = match model.find_method(&name) {
                Some(func) => self.method_type(class, &func, Some(&model)),
                None if name == "id" || name == "pk" => self.key_schema(&model),
                None => unknown_schema(),
            };
            out.push(FieldOf {
                name,
                schema: marked(schema, "readOnly"),
                required: false,
            });
        }
        let read_only = names("read_only_fields");
        let extra = meta.find_fixed("extra_kwargs").unwrap_or(Val::Nothing);
        // Both only change what is made from the model.
        for field in out.iter_mut().filter(|f| !own.contains(&f.name)) {
            if read_only.contains(&field.name) {
                field.schema = marked(field.schema.clone(), "readOnly");
                field.required = false;
            }
            let Some(more) = extra.entry(&field.name) else {
                continue;
            };
            let yes = |key: &str| more.entry(key).and_then(|v| v.as_bool());
            if yes("read_only") == Some(true) {
                field.schema = marked(field.schema.clone(), "readOnly");
                field.required = false;
            }
            if yes("write_only") == Some(true) {
                field.schema = marked(field.schema.clone(), "writeOnly");
            }
            if let Some(required) = yes("required") {
                field.required = required;
            } else if more.entry("default").is_some() {
                field.required = false;
            }
            let limits = Val::call(
                Val::ext("rest_framework", &["serializers", "Field"]),
                Vec::new(),
                more.entries(),
                None,
            );
            self.constrain(&mut field.schema, &limits);
        }
        out
    }

    pub fn django_fields(&self, class: &Rc<Class>) -> Vec<FieldOf> {
        let mut out: Vec<FieldOf> = Vec::new();
        let mut has_key = false;
        for owner in class.line_up().iter().rev() {
            for (name, val) in owner.statics.borrow().iter() {
                let Some((schema, required)) = self.field_schema(val) else {
                    continue;
                };
                has_key |= super::columns::is_key(val);
                out.retain(|f| f.name != *name);
                out.push(FieldOf {
                    name: name.clone(),
                    schema,
                    required,
                });
            }
        }
        if !has_key && !out.iter().any(|f| f.name == "id") {
            out.insert(
                0,
                FieldOf {
                    name: "id".to_owned(),
                    schema: json!({"type": "integer", "readOnly": true}),
                    required: false,
                },
            );
        }
        // What django.contrib.auth declares.
        if class
            .outside_bases()
            .iter()
            .any(|(_, n)| n.ends_with("AbstractUser"))
        {
            for (name, schema, required) in [
                (
                    "username",
                    json!({"type": "string", "maxLength": 150}),
                    true,
                ),
                (
                    "first_name",
                    json!({"type": "string", "maxLength": 150}),
                    false,
                ),
                (
                    "last_name",
                    json!({"type": "string", "maxLength": 150}),
                    false,
                ),
                ("email", json!({"type": "string", "format": "email"}), false),
                (
                    "password",
                    json!({"type": "string", "maxLength": 128}),
                    true,
                ),
                ("is_staff", json!({"type": "boolean"}), false),
                ("is_active", json!({"type": "boolean"}), false),
                ("is_superuser", json!({"type": "boolean"}), false),
                (
                    "date_joined",
                    json!({"type": "string", "format": "date-time"}),
                    false,
                ),
                (
                    "last_login",
                    json!({"type": "string", "format": "date-time", "nullable": true}),
                    false,
                ),
            ] {
                if !out.iter().any(|f| f.name == name) {
                    out.push(FieldOf {
                        name: name.to_owned(),
                        schema,
                        required,
                    });
                }
            }
        }
        out
    }

    /// The schema of an SQLAlchemy column type.
    fn column_type(&self, ty: &Val) -> Option<Value> {
        let word = match called(ty) {
            Some((_, word)) => word,
            None => match ty.ext_name() {
                Some((_, name)) => last(&name).to_owned(),
                None => ty.as_member()?.1.to_owned(),
            },
        };
        let first = ty.as_call().and_then(|(_, a, _)| a.first().cloned());
        Some(match word.as_str() {
            "Integer" | "BigInteger" | "SmallInteger" | "INTEGER" | "BIGINT" => {
                json!({"type": "integer"})
            }
            "String" | "Text" | "Unicode" | "UnicodeText" | "VARCHAR" | "CHAR" | "TEXT" => {
                let mut schema = string_schema();
                if let Some(n) = first.and_then(|f| f.as_int()) {
                    schema["maxLength"] = json!(n);
                }
                schema
            }
            "Float" | "Numeric" | "REAL" | "DECIMAL" | "Double" => json!({"type": "number"}),
            "Boolean" | "BOOLEAN" => json!({"type": "boolean"}),
            "DateTime" | "TIMESTAMP" | "DATETIME" => {
                json!({"type": "string", "format": "date-time"})
            }
            "Date" | "DATE" => json!({"type": "string", "format": "date"}),
            "Time" => json!({"type": "string", "format": "time"}),
            "Interval" => json!({"type": "string", "format": "duration"}),
            "UUID" | "Uuid" => json!({"type": "string", "format": "uuid"}),
            "JSON" | "JSONB" => unknown_schema(),
            "ARRAY" => {
                let item = first
                    .and_then(|f| self.column_type(&f))
                    .unwrap_or_else(unknown_schema);
                json!({"type": "array", "items": item})
            }
            "Enum" => match first {
                Some(Val::Class(class)) => self.class_schema(&class),
                Some(_) => literal(ty.as_call()?.1),
                None => string_schema(),
            },
            _ => return None,
        })
    }

    pub fn table_fields(&self, class: &Rc<Class>) -> Vec<FieldOf> {
        let mut out: Vec<FieldOf> = Vec::new();
        for owner in class.line_up().iter().rev() {
            let scope = self.class_scope(owner);
            let notes = self.annotated(owner);
            let mut names: Vec<String> = notes.iter().map(|(n, ..)| n.clone()).collect();
            for (name, _) in owner.statics.borrow().iter() {
                if !names.contains(name) {
                    names.push(name.clone());
                }
            }
            for name in names {
                if name.starts_with(['_', '%']) {
                    continue;
                }
                let val = owner.fixed(&name).unwrap_or(Val::Nothing);
                let word = called(&val).map(|(_, n)| n).unwrap_or_default();
                let mut schema = None;
                if let Some((_, ty, _, _)) = notes.iter().find(|(n, ..)| *n == name) {
                    let ty = self.eval(ty, &scope);
                    let inner = generic_of(&ty)
                        .filter(|(b, _)| {
                            b.ext_name()
                                .is_some_and(|(_, n)| last(&n).ends_with("Mapped"))
                        })
                        .and_then(|(_, a)| a.first().cloned());
                    let Some(inner) = inner else { continue };
                    if word == "relationship" {
                        continue;
                    }
                    schema = Some(self.type_schema(&inner, &scope));
                }
                if !matches!(word.as_str(), "Column" | "mapped_column") {
                    if let Some(schema) = schema {
                        out.retain(|f| f.name != name);
                        out.push(FieldOf {
                            name,
                            schema,
                            required: true,
                        });
                    }
                    continue;
                }
                let args = val
                    .as_call()
                    .map(|(_, a, _)| a.to_vec())
                    .unwrap_or_default();
                let mut found = args.iter().find_map(|a| self.column_type(a));
                if found.is_none() {
                    found = named(&val, "type_").and_then(|t| self.column_type(&t));
                }
                let mut schema = schema.or(found).unwrap_or_else(unknown_schema);
                let nullable_column = named(&val, "nullable").and_then(|n| n.as_bool());
                let old_style = !notes.iter().any(|(n, ..)| *n == name);
                if nullable_column == Some(true)
                    || old_style && nullable_column.is_none() && !flag(&val, &["primary_key"])
                {
                    schema = nullable(schema);
                }
                let free = flag(&val, &["primary_key"])
                    || ["default", "server_default"]
                        .iter()
                        .any(|k| named(&val, k).is_some())
                    || schema.get("nullable").is_some();
                out.retain(|f| f.name != name);
                out.push(FieldOf {
                    name,
                    schema,
                    required: !free,
                });
            }
        }
        out
    }

    /// The columns of a database model as an object.
    pub fn model_schema(&self, class: &Rc<Class>) -> Value {
        let fields = match self.data_kind(class) {
            Some(DataKind::Table) => self.table_fields(class),
            Some(DataKind::DjangoModel) => self.django_fields(class),
            Some(_) => return self.class_schema(class),
            None => return unknown_schema(),
        };
        if fields.is_empty() {
            return unknown_schema();
        }
        object_schema(
            fields.into_iter().map(|f| (f.name, f.schema)).collect(),
            Vec::new(),
        )
    }

    // ----- Objects -----

    /// An attribute of an object of a data class or a view.
    pub fn object_get(&self, owner: &Val, class: &Rc<Class>, name: &str) -> Option<Val> {
        let kind = self.data_kind(class);
        match kind {
            Some(DataKind::Serializer) => match name {
                "data" => return Some(Val::shaped(self.schema_of(owner))),
                "validated_data" | "initial_data" => {
                    return Some(Val::shaped(self.as_taken(|| self.schema_of(owner))));
                }
                "errors" => return Some(Val::opaque(None)),
                "instance" => return None,
                "context" => {
                    return Some(Val::map(vec![(
                        "request".to_owned(),
                        Val::http(Http::Request("drf")),
                    )]))
                }
                _ => {}
            },
            Some(DataKind::DjangoModel) => {
                if matches!(name, "pk" | "id") {
                    return Some(Val::shaped(self.key_schema(class)));
                }
                if let Some(val) = class.find_fixed(name) {
                    if let Some((_, word)) = called(&val) {
                        let to = named(&val, "to").or_else(|| val.as_call()?.1.first().cloned());
                        if matches!(
                            word.as_str(),
                            "ForeignKey" | "OneToOneField" | "ForeignKeyField"
                        ) {
                            return self.related(to.as_ref()).map(|c| self.row(&c));
                        }
                        if word == "ManyToManyField" {
                            return self.related(to.as_ref()).map(|c| query(&c));
                        }
                    }
                }
                if let Some(key) = name.strip_suffix("_id") {
                    if let Some(val) = class.find_fixed(key) {
                        return Some(Val::shaped(self.field_schema(&val)?.0));
                    }
                }
            }
            Some(DataKind::Table) => {
                if let Some(val) = class.find_fixed(name) {
                    if called(&val).is_some_and(|(_, n)| n == "relationship") {
                        return self.relation(class, name, &val);
                    }
                }
            }
            Some(DataKind::Enum) => {
                return match name {
                    "value" => {
                        let vals: Vec<Val> = self
                            .enum_values(class)
                            .into_iter()
                            .map(|(_, v)| v)
                            .collect();
                        Some(Val::shaped(literal(&vals)))
                    }
                    "name" => Some(Val::shaped(string_schema())),
                    _ => None,
                }
            }
            Some(_) => {}
            None if self.is_form(class) => return self.form_get(owner, class, name),
            None => return self.view_get(owner, class, name),
        }
        let plain = self.settled_classes() && self.binds.borrow().iter().all(Vec::is_empty);
        let of = Rc::as_ptr(class) as usize;
        let key = plain.then(|| {
            (
                (
                    of,
                    self.outgoing.get(),
                    self.taking.get(),
                    self.family.get(),
                ),
                name.to_owned(),
            )
        });
        let known = key
            .as_ref()
            .and_then(|k| self.held.borrow().get(k).cloned());
        let held = known.unwrap_or_else(|| {
            let held = self.held_by(class, name);
            if let Some(key) = key.filter(|_| self.sizes.get() > 0) {
                self.held.borrow_mut().insert(key, held.clone());
            }
            held
        });
        match held {
            Held::Nothing => None,
            Held::Value(val) => Some(val),
            Held::Row(class) => Some(self.row(&class)),
        }
    }

    fn held_by(&self, class: &Rc<Class>, name: &str) -> Held {
        let Some(field) = self
            .fields_of_class(class)
            .into_iter()
            .find(|f| f.name == name)
        else {
            return Held::Nothing;
        };
        // A model inside a model keeps its class, for its methods.
        for near in class.line_up() {
            if let Some((_, ty, _, _)) = self.annotated(&near).into_iter().find(|(n, ..)| n == name)
            {
                let scope = self.class_scope(&near);
                let ty = self.eval(&ty, &scope);
                if let Val::Class(inner) = ty {
                    if self.data_kind(&inner).is_some() {
                        return Held::Row(inner);
                    }
                }
            }
        }
        Held::Value(Val::shaped(field.schema))
    }

    fn relation(&self, class: &Rc<Class>, name: &str, val: &Val) -> Option<Val> {
        let to = val.as_call()?.1.first().cloned();
        let mut many = named(val, "uselist").and_then(|u| u.as_bool());
        let mut target = self.related(to.as_ref());
        for near in class.line_up() {
            if let Some((_, ty, _, _)) = self.annotated(&near).into_iter().find(|(n, ..)| n == name)
            {
                let scope = self.class_scope(&near);
                let ty = self.eval(&ty, &scope);
                let mut inner = generic_of(&ty).and_then(|(_, a)| a.first().cloned());
                if let Some((base, args)) = inner.clone().as_ref().and_then(generic_of) {
                    let word = base.ext_name().map(|(_, n)| last(&n).to_lowercase());
                    many = many.or(Some(matches!(word.as_deref(), Some("list" | "set"))));
                    inner = args.first().cloned();
                }
                target = target.or_else(|| match &inner {
                    Some(Val::Str(text)) => self.class_named(text, near.module),
                    other => self.related(other.as_ref()),
                });
                many = many.or(Some(false));
            }
        }
        let target = target?;
        // Without a hint a relation is the list side unless it names one row.
        if many.unwrap_or_else(|| name.ends_with('s')) {
            Some(query(&target))
        } else {
            Some(self.row(&target))
        }
    }

    pub fn class_get(&self, class: &Rc<Class>, name: &str) -> Option<Val> {
        match self.data_kind(class)? {
            DataKind::DjangoModel if name == "objects" || name.ends_with("_objects") => {
                Some(query(class))
            }
            DataKind::Table if name == "query" => Some(query(class)),
            DataKind::Enum if name == "choices" => Some(Val::Class(Rc::clone(class))),
            DataKind::Enum if name == "values" => Some(Val::list(
                self.enum_values(class)
                    .into_iter()
                    .map(|(_, v)| v)
                    .collect(),
            )),
            DataKind::Enum if name == "__members__" => Some(Val::map(self.enum_values(class))),
            _ => None,
        }
    }

    /// Calling a class that does not make an ordinary object.
    pub fn made_of_class(&self, class: &Rc<Class>, given: &Given, _at: Option<&Nd>) -> Option<Val> {
        if self.is_enum(class) {
            if let Some(Val::Sym(_)) = given.args.first() {
                if let Some(Http::Field(slot, name)) = given.args[0].as_http() {
                    let schema = self.class_schema(class);
                    self.note(|r| r.refine(*slot, name, schema));
                }
            }
            return Some(self.row(class));
        }
        None
    }

    /// Methods of an object that its class does not define itself.
    pub fn object_method(
        &self,
        owner: &Val,
        class: &Rc<Class>,
        name: &str,
        given: Given,
        at: Option<&Nd>,
    ) -> Val {
        let Some(kind) = self.data_kind(class) else {
            if self.is_form(class) {
                return self.form_method(owner, class, name, at);
            }
            return self.view_method(owner, class, name, given, at);
        };
        match (kind, name) {
            (
                DataKind::Pydantic | DataKind::Data | DataKind::Struct,
                "model_dump" | "dict" | "copy" | "model_copy",
            ) => {
                let mut schema = self.schema_of(owner);
                let names = |key: &str| {
                    given
                        .name(key)
                        .map(|v| self.known_items(&v).unwrap_or_default())
                        .unwrap_or_default()
                };
                let (only, without) = (names("include"), names("exclude"));
                if !only.is_empty() || !without.is_empty() {
                    schema = self.cut(&schema, &only, &without);
                }
                if name.contains("copy") {
                    return owner.clone();
                }
                Val::shaped(schema)
            }
            (DataKind::Pydantic, "json" | "model_dump_json") => {
                Val::map(vec![("%json".to_owned(), owner.clone())])
            }
            (DataKind::Marshmallow, "dump" | "dumps") => {
                let made = self.with_many(owner, &given);
                let out = Val::shaped(self.schema_of(&made));
                if name == "dumps" {
                    Val::map(vec![("%json".to_owned(), out)])
                } else {
                    out
                }
            }
            (DataKind::Marshmallow, "load" | "loads" | "validate") => {
                let made = self.with_many(owner, &given);
                let schema = self.schema_of(&made);
                if let Some(data) = given.args.first() {
                    self.checks(data, schema.clone());
                }
                if name == "validate" {
                    Val::opaque(at)
                } else {
                    Val::shaped(schema)
                }
            }
            (DataKind::Colander, "deserialize" | "serialize") => {
                let schema = self.class_schema(class);
                if let (Some(data), "deserialize") = (given.args.first(), name) {
                    self.checks(data, schema.clone());
                }
                Val::shaped(schema)
            }
            (DataKind::Colander, "bind" | "clone") => owner.clone(),
            (DataKind::Marshmallow, "jsonify") => {
                let made = self.with_many(owner, &given);
                let schema = self.schema_of(&made);
                super::replies::reply(None, "application/json", Some(Val::shaped(schema)))
            }
            (DataKind::Serializer, "is_valid") => {
                // The object, and then what came with the request
                let data = owner
                    .entry("data")
                    .or_else(|| owner.entry("%base")?.as_call()?.1.get(1).cloned());
                if let Some(data) = data {
                    self.takes_serializer(owner, &data);
                }
                if given.get(0, "raise_exception").and_then(|v| v.as_bool()) == Some(true) {
                    let many = owner.entry("many").and_then(|m| m.as_bool()) == Some(true);
                    self.note(|r| {
                        r.reply(
                            Some(400),
                            Some("application/json".to_owned()),
                            Some(super::drf::invalid(many)),
                        );
                    });
                }
                super::eval::boolean()
            }
            (DataKind::Serializer, "save") => match self.model_of(class) {
                Some(model) => self.row(&model),
                None => Val::opaque(at),
            },
            (
                DataKind::DjangoModel | DataKind::Table,
                "save" | "delete" | "refresh_from_db" | "full_clean",
            ) => Val::Null,
            (DataKind::DjangoModel, _)
                if name.starts_with("get_") && name.ends_with("_display") =>
            {
                Val::shaped(string_schema())
            }
            (DataKind::DjangoModel, _) if name.ends_with("_set") => Val::opaque(at),
            (DataKind::TypedDict, "get") => given
                .text(0, "key")
                .and_then(|k| self.object_get(owner, class, &k))
                .unwrap_or_else(|| Val::opaque(at)),
            _ => {
                self.outside(&given);
                Val::opaque(at)
            }
        }
    }

    pub fn model_of(&self, class: &Rc<Class>) -> Option<Rc<Class>> {
        match class.find_fixed("Meta")? {
            Val::Class(meta) => match meta.find_fixed("model")? {
                Val::Class(model) => Some(model),
                _ => None,
            },
            _ => None,
        }
    }

    /// The same object with many=True taken over from a call.
    fn with_many(&self, owner: &Val, given: &Given) -> Val {
        let mut out = owner.clone();
        if let (Val::Inst(inst), Some(many)) = (owner, given.get(1, "many")) {
            let mut props = inst.props.borrow().clone();
            crate::langs::script::value::put(&mut props, "many", many);
            out = Val::Inst(Rc::new(crate::langs::script::value::Inst {
                class: Rc::clone(&inst.class),
                props: std::cell::RefCell::new(props),
            }));
        }
        out
    }

    /// The same object where nothing has to be sent.
    pub fn optional(&self, schema: &Value) -> Value {
        let mut whole = self.settled(schema);
        if let Some(map) = whole.as_object_mut() {
            map.shift_remove("required");
        }
        whole
    }

    /// Data of the request was compared with a schema.
    pub fn checks(&self, data: &Val, schema: Value) {
        let Some(what) = data.as_http().cloned() else {
            return;
        };
        match what {
            Http::Body | Http::Request(_) | Http::Context(_) => {
                self.note(|r| r.body("application/json", schema));
            }
            Http::Form => self.note(|r| r.body("application/x-www-form-urlencoded", schema)),
            Http::Files => self.note(|r| r.body("multipart/form-data", schema)),
            Http::Field(slot, name) => self.note(|r| r.refine(slot, &name, schema)),
            Http::Query => self.fields_as_reads(Slot::Query, schema),
            Http::Headers => self.fields_as_reads(Slot::Header, schema),
            Http::Cookies => self.fields_as_reads(Slot::Cookie, schema),
            Http::Params => self.fields_as_reads(Slot::Path, schema),
            _ => {}
        }
    }

    /// Put the properties of an object among the parameters.
    pub fn fields_as_reads(&self, slot: Slot, schema: Value) {
        let whole = self.settled(&schema);
        let needed: Vec<String> = whole
            .get("required")
            .and_then(Value::as_array)
            .map(|l| {
                l.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        for (name, schema) in whole
            .get("properties")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            if schema.get("readOnly") == Some(&json!(true)) {
                continue;
            }
            self.note(|r| {
                r.read(slot, name, schema.clone(), needed.contains(name));
                if let Some(read) = r
                    .reads
                    .iter_mut()
                    .find(|x| x.slot == slot && x.name == *name)
                {
                    read.description = schema
                        .get("description")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                }
            });
        }
    }

    pub fn class_method(
        &self,
        class: &Rc<Class>,
        name: &str,
        given: Given,
        at: Option<&Nd>,
    ) -> Val {
        let Some(kind) = self.data_kind(class) else {
            return self.view_class_method(class, name, given, at);
        };
        match (kind, name) {
            // @define on a class of views
            (DataKind::Data, "as_view" | "register" | "as_asgi") => {
                self.view_class_method(class, name, given, at)
            }
            (
                DataKind::Pydantic,
                "model_validate"
                | "parse_obj"
                | "from_orm"
                | "validate"
                | "model_validate_json"
                | "parse_raw"
                | "model_construct"
                | "construct",
            ) => {
                if let Some(data) = given.args.first() {
                    let body = data
                        .entry("%raw")
                        .map_or_else(|| data.clone(), |_| Val::http(Http::Body));
                    self.checks(&body, self.class_schema(class));
                }
                self.row(class)
            }
            (
                DataKind::Pydantic | DataKind::Table,
                "get" | "find_one" | "get_or_404" | "first_or_404" | "get_or_none",
            ) => self.row(class),
            (
                DataKind::Pydantic | DataKind::Table,
                "find" | "find_all" | "all" | "filter" | "where" | "select",
            ) => query(class),
            // Ship.filter(...) of Tortoise, Dock.select() of Peewee
            (DataKind::DjangoModel, "get_by_id" | "get" | "create" | "get_or_none") => {
                self.outside(&given);
                let row = self.row(class);
                if name == "get_or_none" {
                    Val::one_of(vec![row, Val::Null])
                } else {
                    row
                }
            }
            (
                DataKind::DjangoModel,
                "all" | "filter" | "exclude" | "select" | "first" | "annotate" | "exists"
                | "get_or_create" | "update_or_create" | "raw",
            ) => self.query_call(&query(class), name, given, at),
            (DataKind::Marshmallow, "from_dict") => given.args.first().map_or(Val::Nothing, |m| {
                Val::map(vec![("%fields".to_owned(), m.clone())])
            }),
            _ => {
                self.outside(&given);
                Val::opaque(at)
            }
        }
    }

    // ----- Queries -----

    pub fn query_call(&self, owner: &Val, name: &str, given: Given, at: Option<&Nd>) -> Val {
        if let Some(found) = self.columns_call(owner, name) {
            self.outside(&given);
            return found;
        }
        let Some(Val::Class(class)) = owner.entry("%query") else {
            return Val::opaque(at);
        };
        self.outside(&given);
        match name {
            "get" | "first" | "last" | "latest" | "earliest" | "create" | "one" | "one_or_none"
            | "scalar_one" | "scalar_one_or_none" | "scalar" | "first_or_404" | "get_or_404"
            | "one_or_404" | "aget" | "afirst" | "acreate" | "alast" | "find_one" => {
                let row = self.row(&class);
                if matches!(name, "first_or_404" | "get_or_404" | "one_or_404") {
                    self.not_found();
                }
                if matches!(
                    name,
                    "first"
                        | "last"
                        | "one_or_none"
                        | "scalar_one_or_none"
                        | "scalar"
                        | "afirst"
                        | "alast"
                        | "find_one"
                ) {
                    return Val::one_of(vec![row, Val::Null]);
                }
                row
            }
            "count" | "acount" | "delete" | "update" | "adelete" | "aupdate" => {
                Val::shaped(json!({"type": "integer"}))
            }
            "exists" | "aexists" => super::eval::boolean(),
            "get_or_create" | "update_or_create" | "aget_or_create" => {
                Val::list(vec![self.row(&class), super::eval::boolean()])
            }
            "aggregate" => Val::opaque(at),
            "values" => {
                let mut one = self.model_schema(&class);
                if !given.args.is_empty() {
                    one = self.cut(&one, &given.args, &[]);
                }
                Val::shaped(json!({"type": "array", "items": one}))
            }
            "values_list" => {
                let first = given.args.first().and_then(Val::as_str);
                let one = first
                    .filter(|_| given.flag("flat") == Some(true))
                    .and_then(|f| self.property(&self.model_schema(&class), &f))
                    .unwrap_or_else(unknown_schema);
                Val::shaped(json!({"type": "array", "items": one}))
            }
            "paginate" => {
                let number = || Val::shaped(json!({"type": "integer"}));
                Val::map(vec![
                    ("items".to_owned(), owner.clone()),
                    ("total".to_owned(), number()),
                    ("page".to_owned(), number()),
                    ("pages".to_owned(), number()),
                    ("per_page".to_owned(), number()),
                    ("has_next".to_owned(), super::eval::boolean()),
                    ("has_prev".to_owned(), super::eval::boolean()),
                ])
            }
            // Everything else narrows, sorts or fetches the same rows.
            _ => owner.clone(),
        }
    }

    /// The code answers with 404 when there is no row.
    pub fn not_found(&self) {
        let family = self.family.get();
        let body = super::replies::error_body(family, None);
        self.note(|r| r.reply(Some(404), body.0, body.1));
    }

    /// A call on a value of a library that has to do with a model.
    pub fn row_call(&self, name: &str, given: &Given) -> Option<Val> {
        let query_given = given
            .args
            .iter()
            .find(|a| a.entry("%query").is_some())
            .cloned();
        if let Some(found) = query_given {
            if let Some(done) = self.columns_call(
                &found,
                if name == "scalars" || name == "scalar" {
                    name
                } else {
                    "all"
                },
            ) {
                return Some(done);
            }
            let Some(Val::Class(class)) = found.entry("%query") else {
                return None;
            };
            return Some(match name {
                "scalar" | "scalar_one" | "fetch_one" | "fetchrow" => self.row(&class),
                _ => found,
            });
        }
        if matches!(name, "select" | "query" | "with_only_columns") {
            if let Some(found) = self.select_columns(&given.args) {
                return Some(found);
            }
        }
        let Some(Val::Class(class)) = given.args.first() else {
            return None;
        };
        if !matches!(
            self.data_kind(class),
            Some(DataKind::Table | DataKind::DjangoModel | DataKind::Pydantic)
        ) {
            return None;
        }
        match name {
            "query" | "select" | "scalars" | "exec" => Some(query(class)),
            "get" => Some(Val::one_of(vec![self.row(class), Val::Null])),
            "get_one" => Some(self.row(class)),
            "get_or_404" | "first_or_404" | "one_or_404" | "get_object_or_404"
            | "aget_object_or_404" => {
                self.not_found();
                Some(self.row(class))
            }
            "get_list_or_404" => {
                self.not_found();
                Some(query(class))
            }
            _ => None,
        }
    }
}

/// Rows of a model.
pub(super) fn query(class: &Rc<Class>) -> Val {
    Val::map(vec![("%query".to_owned(), Val::Class(Rc::clone(class)))])
}

/// The schema with a mark such as readOnly.
pub(super) fn marked(schema: Value, mark: &str) -> Value {
    let mut schema = if schema.get("$ref").is_some() {
        json!({ "allOf": [schema] })
    } else {
        schema
    };
    if let Some(map) = schema.as_object_mut() {
        map.insert(mark.to_owned(), json!(true));
    }
    schema
}

/// When the inner object is not there, Flask-RESTful still sends its fields,
/// each with its default, which is null unless the code gives one.
fn lacking(schema: &mut Value, table: &Val) {
    let Some(props) = schema.get_mut("properties").and_then(Value::as_object_mut) else {
        return;
    };
    for (name, field) in table.entries() {
        let kept = named(&field, "default").is_some_and(|d| !matches!(d, Val::Null));
        let word = called(&field)
            .map(|(_, w)| w)
            .or_else(|| field.ext_name().map(|(_, n)| last(&n).to_owned()));
        let plain = matches!(
            word.as_deref(),
            Some(
                "String"
                    | "Float"
                    | "Boolean"
                    | "DateTime"
                    | "Fixed"
                    | "Price"
                    | "Arbitrary"
                    | "Raw"
                    | "List"
            )
        );
        if let (Some(prop), true, false) = (props.get_mut(&name), plain, kept) {
            prop["nullable"] = json!(true);
        }
    }
}
