//! JSON schemas of Go types and of the values a handler sends.

use serde_json::{json, Map, Value};

use super::ctx::{tag_value, ParamUse, Style};
use super::eval::Interp;
use super::huma::huma_rules;
use super::types::{Binds, Method, NamedTy, Ty};
use super::value::{Val, K};
use crate::ast::Nd;
use crate::model::{
    any_of, is_unknown_schema, object_schema, reference, unknown_schema, Components,
};

const MAX_DEPTH: u8 = 24;
/// Most values listed for one enum.
const MAX_ENUM: usize = 200;
/// Most types one document describes. A generic type that holds itself with
/// another argument would go on for ever.
const MAX_TYPES: usize = 20_000;

/// How a struct is written: which tag names its fields and which framework
/// says what is required.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Form {
    pub style: Style,
    pub tag: &'static str,
}

impl Form {
    pub fn json(style: Style) -> Self {
        Self { style, tag: "json" }
    }

    /// The form a media type is written in.
    pub fn of(mime: &str, style: Style) -> Self {
        let tag = if mime.contains("form") {
            "form"
        } else if mime.ends_with("xml") {
            "xml"
        } else {
            "json"
        };
        Self { style, tag }
    }
}

/// Turns types into schemas and collects the shared ones.
#[derive(Default)]
pub(crate) struct Schemas {
    pub components: Components,
    /// So many types were described that further ones are left open.
    pub full: bool,
    /// Whether objects of the current operation name their schema.
    pub links: bool,
}

/// Last element of an import path that is not a version.
fn owner(pkg: &str) -> &str {
    pkg.rsplit('/')
        .find(|p| {
            !p.strip_prefix('v')
                .is_some_and(|v| !v.is_empty() && v.chars().all(|c| c.is_ascii_digit()))
        })
        .unwrap_or(pkg)
}

fn type_name(ty: &Ty) -> String {
    match ty {
        Ty::Named(n) => {
            let mut out = n.name.clone();
            for arg in &n.args {
                out.push('_');
                out.push_str(&type_name(arg));
            }
            out
        }
        Ty::Basic(b) => (*b).to_owned(),
        Ty::Ptr(inner) => type_name(inner),
        Ty::Slice(inner) => format!("{}List", type_name(inner)),
        Ty::Map(_, value) => format!("{}Map", type_name(value)),
        Ty::Any => "any".to_owned(),
        _ => "value".to_owned(),
    }
}

/// Tells two types apart, however deep they are nested.
fn identity(ty: &Ty) -> String {
    match ty {
        Ty::Named(n) => {
            let args: Vec<String> = n.args.iter().map(identity).collect();
            format!("{}.{}[{}]", n.pkg, n.name, args.join(","))
        }
        Ty::Ptr(inner) => format!("*{}", identity(inner)),
        Ty::Slice(inner) => format!("[]{}", identity(inner)),
        Ty::Map(key, value) => format!("map[{}]{}", identity(key), identity(value)),
        Ty::Struct(node, _) | Ty::Iface(node, _) | Ty::Func(node, _) => {
            format!("{}:{:?}", node.f.rel, node.id())
        }
        other => type_name(other),
    }
}

/// Types whose JSON form is known without reading them.
fn known_type(n: &NamedTy) -> Option<Value> {
    let last = owner(&n.pkg);
    let text = |format: &str| json!({ "type": "string", "format": format });
    Some(match (last, n.name.as_str()) {
        ("time", "Time") => text("date-time"),
        ("time", "Duration") => json!({"type": "integer", "format": "int64"}),
        ("time", "Month" | "Weekday") => json!({"type": "integer"}),
        ("json", "RawMessage") => json!({}),
        ("json", "Number") => json!({"type": "number"}),
        ("net", "IP") | ("netip", "Addr") => json!({"type": "string"}),
        ("big", "Int") => json!({"type": "integer"}),
        ("big", "Float" | "Rat") => json!({"type": "string"}),
        ("multipart", "FileHeader" | "File") => text("binary"),
        ("huma" | "v2", "FormFile") => text("binary"),
        (_, "UUID") if n.pkg.contains("uuid") => text("uuid"),
        (_, "NullUUID") if n.pkg.contains("uuid") => {
            json!({"type": "string", "format": "uuid", "nullable": true})
        }
        ("decimal", "Decimal") => text("decimal"),
        ("decimal", "NullDecimal") => {
            json!({"type": "string", "format": "decimal", "nullable": true})
        }
        ("primitive" | "bson", "ObjectID" | "ObjectId") => json!({"type": "string"}),
        ("primitive" | "bson", "DateTime") => text("date-time"),
        ("primitive" | "bson", "M" | "D") => json!({"type": "object"}),
        ("gorm", "DeletedAt") => {
            json!({"type": "string", "format": "date-time", "nullable": true})
        }
        // Text that is an address, which Go has no type for.
        ("", "uri") => text("uri"),
        ("sql", name) if name.starts_with("Null") => {
            let (field, schema) = match name {
                "NullString" => ("String", json!({"type": "string"})),
                "NullBool" => ("Bool", json!({"type": "boolean"})),
                "NullFloat64" => ("Float64", json!({"type": "number"})),
                "NullInt64" => ("Int64", json!({"type": "integer", "format": "int64"})),
                "NullInt32" => ("Int32", json!({"type": "integer", "format": "int32"})),
                "NullInt16" => ("Int16", json!({"type": "integer"})),
                "NullByte" => ("Byte", json!({"type": "integer"})),
                "NullTime" => ("Time", text("date-time")),
                _ => return None,
            };
            object_schema(
                vec![
                    (field.to_owned(), schema),
                    ("Valid".to_owned(), json!({"type": "boolean"})),
                ],
                Vec::new(),
            )
        }
        _ => return None,
    })
}

fn basic_schema(name: &str) -> Value {
    match name {
        "bool" => json!({"type": "boolean"}),
        "string" => json!({"type": "string"}),
        "int64" => json!({"type": "integer", "format": "int64"}),
        "int32" | "rune" => json!({"type": "integer", "format": "int32"}),
        "uint64" => json!({"type": "integer", "format": "int64", "minimum": 0}),
        "uint" | "uint8" | "uint16" | "uint32" | "byte" | "uintptr" => {
            json!({"type": "integer", "minimum": 0})
        }
        "int" | "int8" | "int16" => json!({"type": "integer"}),
        "float64" => json!({"type": "number", "format": "double"}),
        "float32" => json!({"type": "number", "format": "float"}),
        // An error value has no fields to write.
        "error" => json!({}),
        _ => unknown_schema(),
    }
}

/// A schema that may also be null.
fn nullable(schema: Value) -> Value {
    if is_unknown_schema(&schema) || schema.as_object().is_some_and(Map::is_empty) {
        return schema;
    }
    if schema.get("$ref").is_some() {
        return json!({ "allOf": [schema], "nullable": true });
    }
    let mut schema = schema;
    schema["nullable"] = json!(true);
    schema
}

fn without_null(mut schema: Value) -> Value {
    if let Some(object) = schema.as_object_mut() {
        object.shift_remove("nullable");
    }
    schema
}

impl Schemas {
    pub fn of_type(&mut self, interp: &mut Interp, ty: &Ty, form: Form) -> Value {
        self.ty(interp, ty, form, 0)
    }

    fn ty(&mut self, interp: &mut Interp, ty: &Ty, form: Form, depth: u8) -> Value {
        if depth > MAX_DEPTH {
            return unknown_schema();
        }
        match ty {
            Ty::Any => json!({}),
            Ty::Basic(name) => basic_schema(name),
            Ty::Ptr(inner) => self.ty(interp, inner, form, depth),
            Ty::Slice(inner) => match inner.as_ref() {
                Ty::Basic("byte" | "uint8") => json!({"type": "string", "format": "byte"}),
                inner => {
                    let items = self.ty(interp, inner, form, depth + 1);
                    let list = json!({ "type": "array", "items": items });
                    // Huma declares every list that way.
                    if form.style == Style::Huma {
                        nullable(list)
                    } else {
                        list
                    }
                }
            },
            Ty::Map(_, value) => {
                let value = self.ty(interp, value, form, depth + 1);
                let open = value.as_object().is_some_and(Map::is_empty);
                if open {
                    json!({"type": "object", "additionalProperties": true})
                } else {
                    json!({ "type": "object", "additionalProperties": value })
                }
            }
            Ty::Struct(body, binds) => {
                self.structure(interp, body, binds, form, &[], &[], depth + 1)
            }
            Ty::Named(n) => self.named(interp, ty, n, form, depth),
            Ty::Unknown | Ty::Iface(..) | Ty::Func(..) | Ty::Tuple(_) | Ty::Other => {
                unknown_schema()
            }
        }
    }

    fn named(&mut self, interp: &mut Interp, ty: &Ty, n: &NamedTy, form: Form, depth: u8) -> Value {
        if let Some(schema) = known_type(n) {
            return schema;
        }
        if n.pkg.contains("/null") && n.pkg.contains("guregu") {
            let inner = n
                .name
                .strip_prefix("Null")
                .unwrap_or(&n.name)
                .to_lowercase();
            return nullable(match inner.as_str() {
                "time" => json!({"type": "string", "format": "date-time"}),
                "int" => basic_schema("int64"),
                "float" => basic_schema("float64"),
                "bool" => basic_schema("bool"),
                "string" => basic_schema("string"),
                _ => return unknown_schema(),
            });
        }
        let repo = interp.repo;
        if form.tag == "json" {
            if matches!(repo.method(ty, "MarshalJSON"), Some(Method::Decl(..))) {
                // Whatever it writes is decided in code.
                return unknown_schema();
            }
            if matches!(repo.method(ty, "MarshalText"), Some(Method::Decl(..))) {
                return json!({"type": "string"});
            }
        }
        match repo.underlying(ty) {
            Ty::Struct(body, binds) => {
                if form.tag != "json" {
                    return self.structure(interp, &body, &binds, form, &[], &[], depth + 4);
                }
                if self.components.schemas.len() >= MAX_TYPES {
                    self.full = true;
                    return unknown_schema();
                }
                let key = format!("{} {:?}", identity(ty), form.style);
                let (name, new) = self.components.claim(&key, &type_name(ty), owner(&n.pkg));
                if new {
                    let schema = self.structure(interp, &body, &binds, form, &[], &[], depth + 1);
                    let schema = with_doc(schema, repo.type_decl(n).and_then(|(d, _)| d.doc()));
                    self.components.fill(&name, schema);
                }
                reference(&name)
            }
            Ty::Basic(name) => {
                let mut schema = basic_schema(name);
                let (values, names) = enum_values(interp, n);
                if values.len() > 1 {
                    schema["enum"] = json!(values);
                    schema["x-enum-varnames"] = json!(names);
                }
                schema
            }
            Ty::Any => json!({}),
            // The type's source is not on this computer, or it has methods only.
            Ty::Named(_) | Ty::Unknown => unknown_schema(),
            other => self.ty(interp, &other, form, depth + 1),
        }
    }

    /// An object from a struct. `skip` fields travel elsewhere; `given` holds
    /// schemas of fields that a value tells more about than the type.
    #[allow(clippy::too_many_arguments)]
    fn structure(
        &mut self,
        interp: &mut Interp,
        body: &Nd,
        binds: &Binds,
        form: Form,
        skip: &[String],
        given: &[(String, Value)],
        depth: u8,
    ) -> Value {
        let mut properties: Vec<(String, Value, u8)> = Vec::new();
        let mut required: Vec<String> = Vec::new();
        self.fields(
            interp,
            (body, binds),
            form,
            skip,
            given,
            (depth, 0),
            &mut properties,
            &mut required,
        );
        required.retain(|r| properties.iter().any(|(n, _, _)| n == r));
        object_schema(
            properties.into_iter().map(|(n, s, _)| (n, s)).collect(),
            required,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn fields(
        &mut self,
        interp: &mut Interp,
        (body, binds): (&Nd, &Binds),
        form: Form,
        skip: &[String],
        given: &[(String, Value)],
        (depth, level): (u8, u8),
        out: &mut Vec<(String, Value, u8)>,
        required: &mut Vec<String>,
    ) {
        if depth > MAX_DEPTH {
            return;
        }
        for (field, embedded) in interp.repo.struct_fields(body, binds).iter().cloned() {
            if skip.contains(&field.go_name) {
                continue;
            }
            // Form binders fall back to the JSON name in no framework, but a
            // struct read from JSON may carry only `form` tags for its query.
            let tag = tag_value(&field.tag, form.tag);
            if tag.as_deref() == Some("-") {
                continue;
            }
            let tag = tag.unwrap_or_default();
            let mut parts = tag.split(',').map(str::trim);
            let mut name = parts.next().unwrap_or("").to_owned();
            let options: Vec<&str> = parts.collect();
            if form.tag == "xml" {
                if field.go_name == "XMLName" {
                    continue;
                }
                name = name.rsplit(['>', ' ']).next().unwrap_or("").to_owned();
            }
            if embedded && name.is_empty() {
                if let Ty::Struct(inner, inner_binds) = interp.repo.underlying(field.ty.base()) {
                    if field.ty.named().and_then(known_type).is_none() {
                        self.fields(
                            interp,
                            (&inner, &inner_binds),
                            form,
                            &[],
                            given,
                            (depth + 1, level + 1),
                            out,
                            required,
                        );
                        continue;
                    }
                }
            }
            if !field.go_name.starts_with(char::is_uppercase) {
                continue;
            }
            if name.is_empty() {
                name.clone_from(&field.go_name);
            }
            let known = given
                .iter()
                .find(|(n, _)| *n == field.go_name)
                .map(|(_, s)| s.clone());
            let listed = known.is_some();
            let fixed = field.ty.named().and_then(known_type).is_some();
            let mut schema = match known {
                Some(schema) => schema,
                None => self.ty(interp, &field.ty, form, depth + 1),
            };
            if options.contains(&"string") && form.tag == "json" {
                schema = json!({"type": "string"});
            }
            let optional = options.contains(&"omitempty") || options.contains(&"omitzero");
            let rules = match form.style {
                Style::Huma => huma_rules(&field.tag, false),
                _ => tag_value(&field.tag, "validate")
                    .or_else(|| tag_value(&field.tag, "binding"))
                    .unwrap_or_default(),
            };
            let demanded = match form.style {
                Style::Plain => is_required(&rules),
                Style::GoZero => {
                    !optional
                        && !options
                            .iter()
                            .any(|o| *o == "optional" || o.starts_with("default="))
                }
                Style::Huma => {
                    let said = tag_value(&field.tag, "required");
                    said.as_deref() == Some("true") || (said.is_none() && !optional)
                }
            };
            let mut schema = with_rules(schema, &rules);
            if form.style == Style::GoZero {
                schema = with_options(schema, &options);
            }
            // Go writes null for a list or map that was never made.
            let written = form.style == Style::Plain && !listed && !fixed;
            let nil = matches!(field.ty, Ty::Ptr(_)) || (written && interp.repo.may_be_nil(&field));
            let huma = form.style == Style::Huma;
            let kept = if huma {
                schema.get("$ref").is_none()
            } else {
                !demanded
            };
            if nil && !optional && form.tag == "json" && kept {
                schema = nullable(schema);
            }
            if let Some(said) = tag_value(&field.tag, "nullable").filter(|_| huma) {
                schema = if said == "true" {
                    nullable(schema)
                } else {
                    without_null(schema)
                };
            }
            let example = tag_value(&field.tag, "example");
            if let (Some(text), true) = (example, schema.get("$ref").is_none()) {
                schema["example"] = typed_text(&schema, &text);
            }
            let doc = tag_value(&field.tag, "doc")
                .or_else(|| field.node.trailing_comment())
                .or_else(|| field.node.doc());
            let schema = with_doc(schema, doc);
            // The field closest to the outer struct wins, as in encoding/json.
            match out.iter_mut().find(|(n, _, _)| *n == name) {
                Some(slot) if slot.2 > level => *slot = (name.clone(), schema, level),
                Some(_) => continue,
                None => out.push((name.clone(), schema, level)),
            }
            required.retain(|r| *r != name);
            if demanded {
                required.push(name);
            }
        }
    }

    /// The schema of a request body, without the fields that travel elsewhere.
    pub fn of_body(&mut self, interp: &mut Interp, ty: &Ty, skip: &[String], form: Form) -> Value {
        if skip.is_empty() {
            let schema = self.of_type(interp, ty, form);
            return self.linked(schema, form);
        }
        match interp.repo.underlying(ty.base()) {
            Ty::Struct(body, binds) => self.structure(interp, &body, &binds, form, skip, &[], 1),
            _ => self.of_type(interp, ty, form),
        }
    }

    /// The schema of a value that is sent.
    pub fn of_value(&mut self, interp: &mut Interp, val: &Val, form: Form) -> Value {
        let schema = self.value(interp, val, form, 0);
        self.linked(schema, form)
    }

    /// Huma adds `$schema` to the objects it reads and writes; a type that is
    /// also used inside another one has it there as well.
    fn linked(&mut self, mut schema: Value, form: Form) -> Value {
        if !self.links || form.style != Style::Huma {
            return schema;
        }
        let name = schema["$ref"].as_str().and_then(|r| r.rsplit('/').next());
        let object = match name.map(str::to_owned) {
            Some(name) => self.components.schemas.get_mut(&name),
            None => Some(&mut schema),
        };
        if let Some(properties) = object.and_then(|o| o["properties"].as_object_mut()) {
            properties
                .entry("$schema")
                .or_insert_with(|| json!({"type": "string", "format": "uri", "readOnly": true}));
        }
        schema
    }

    fn value(&mut self, interp: &mut Interp, val: &Val, form: Form, depth: u8) -> Value {
        let val = &val.real();
        if depth > MAX_DEPTH {
            return unknown_schema();
        }
        match &val.k {
            K::Encoded(inner, _) => self.value(interp, inner, form, depth + 1),
            K::OneOf(_) => {
                let options = val.options();
                let maps = options.iter().all(|o| matches!(o.k, K::Map(_)));
                if maps {
                    return self.merged_maps(interp, &options, form, depth);
                }
                let mut has_nil = false;
                let mut schemas = Vec::new();
                for option in &options {
                    if matches!(option.k, K::Nil) {
                        has_nil = true;
                    } else {
                        schemas.push(self.value(interp, option, form, depth + 1));
                    }
                }
                let schema = any_of(schemas);
                if has_nil {
                    nullable(schema)
                } else {
                    schema
                }
            }
            K::Map(_) if self.is_open(interp, &val.ty.elem()) => {
                self.merged_maps(interp, std::slice::from_ref(val), form, depth)
            }
            K::List(items) if self.is_open(interp, &val.ty.elem()) && !items.is_empty() => {
                let schemas = items
                    .iter()
                    .take(50)
                    .map(|i| self.value(interp, i, form, depth + 1))
                    .collect();
                json!({ "type": "array", "items": any_of(schemas) })
            }
            K::Struct { fields, .. } => match interp.repo.underlying(val.ty.base()) {
                Ty::Struct(body, binds) => {
                    let mut given = Vec::new();
                    for (name, inner) in fields.iter() {
                        let declared = interp.repo.field_type(&val.ty, name).unwrap_or(Ty::Unknown);
                        if self.tells_more(interp, inner, &declared, 0) {
                            let schema = self.value(interp, inner, form, depth + 1);
                            if !is_unknown_schema(&schema) {
                                given.push((name.clone(), schema));
                            }
                        }
                    }
                    if given.is_empty() {
                        return self.ty(interp, &val.ty, form, depth);
                    }
                    let mut schema =
                        self.structure(interp, &body, &binds, form, &[], &given, depth + 1);
                    if let Some(n) = val.ty.named() {
                        schema["title"] = json!(n.name);
                    }
                    schema
                }
                // Made by this reader, with the names as they are sent.
                _ if matches!(val.ty, Ty::Other) => {
                    let mut properties = Vec::new();
                    for (name, inner) in fields.iter() {
                        let schema = self.value(interp, inner, form, depth + 1);
                        properties.push((name.clone(), schema));
                    }
                    object_schema(properties, Vec::new())
                }
                _ => self.ty(interp, &val.ty, form, depth),
            },
            K::Nil => json!({}),
            K::Str(_) if val.ty.is_unknown() => json!({"type": "string"}),
            _ => self.ty(interp, &val.ty, form, depth),
        }
    }

    /// One object from the maps different paths send.
    fn merged_maps(&mut self, interp: &mut Interp, maps: &[Val], form: Form, depth: u8) -> Value {
        let mut properties: Vec<(String, Vec<Value>)> = Vec::new();
        let mut open = false;
        for map in maps {
            let K::Map(entries) = &map.k else { continue };
            for (key, inner) in entries.iter() {
                let Some(name) = key.as_str() else {
                    open = true;
                    continue;
                };
                let schema = self.value(interp, inner, form, depth + 1);
                match properties.iter_mut().find(|(n, _)| n == name) {
                    Some((_, all)) => all.push(schema),
                    None => properties.push((name.to_owned(), vec![schema])),
                }
            }
        }
        let mut schema = object_schema(
            properties
                .into_iter()
                .map(|(n, all)| (n, any_of(all)))
                .collect(),
            Vec::new(),
        );
        if open || schema["properties"].as_object().is_some_and(Map::is_empty) {
            schema["additionalProperties"] = json!(true);
        }
        schema
    }

    /// Whether a type says nothing about what a value of it holds.
    fn is_open(&self, interp: &Interp, ty: &Ty) -> bool {
        matches!(
            interp.repo.underlying(ty.base()),
            Ty::Any | Ty::Unknown | Ty::Iface(..)
        ) && ty.named().and_then(known_type).is_none()
    }

    /// Whether a field's value is known better than its declared type.
    fn tells_more(&self, interp: &Interp, val: &Val, declared: &Ty, depth: u8) -> bool {
        let val = &val.real();
        if depth > 6 {
            return false;
        }
        if self.is_open(interp, declared) {
            return match &val.k {
                K::None => !val.ty.is_unknown() && !self.is_open(interp, &val.ty),
                K::Nil => false,
                _ => true,
            };
        }
        match (&val.k, declared.base()) {
            (K::Struct { fields, .. }, _) => fields.iter().any(|(name, inner)| {
                let ty = interp.repo.field_type(declared, name);
                ty.is_some_and(|t| self.tells_more(interp, inner, &t, depth + 1))
            }),
            (K::Map(_) | K::List(_), base) => {
                let elem = interp.repo.underlying(base).elem();
                self.is_open(interp, &elem)
            }
            (K::OneOf(all), _) => all
                .iter()
                .any(|v| self.tells_more(interp, v, declared, depth + 1)),
            _ => false,
        }
    }

    /// The schema of a path, query, header or cookie parameter.
    pub fn of_param(&mut self, interp: &mut Interp, param: &ParamUse) -> Value {
        let base = match (param.format, &param.ty) {
            (Some(format), ty) if ty.is_string() || ty.is_unknown() => {
                json!({ "type": "string", "format": format })
            }
            // Everything outside a body travels as text.
            (_, Ty::Unknown | Ty::Any) => json!({"type": "string"}),
            (_, ty) => self.of_type(interp, ty, Form::json(Style::Plain)),
        };
        let mut schema = with_rules(base, &param.rules);
        if let (Some(default), None) = (&param.default, schema.get("$ref")) {
            schema["default"] = match default.as_str() {
                Some(text) => typed_text(&schema, text),
                None => default.clone(),
            };
        }
        schema
    }
}

fn with_doc(mut schema: Value, doc: Option<String>) -> Value {
    if let Some(text) = doc.filter(|d| !d.trim().is_empty()) {
        if schema.get("$ref").is_none() {
            schema["description"] = json!(text.trim());
        }
    }
    schema
}

/// Text from a tag as a value of the schema's type.
fn typed_text(schema: &Value, text: &str) -> Value {
    match schema.get("type").and_then(Value::as_str) {
        Some("string") | None => json!(text),
        _ => serde_json::from_str(text).unwrap_or_else(|_| json!(text)),
    }
}

/// `required` itself, not `required_if` and the like.
pub(crate) fn is_required(rules: &str) -> bool {
    rules
        .split(',')
        .take_while(|r| r.trim() != "dive")
        .any(|r| r.trim() == "required")
}

/// Values and names of the constants declared with a type.
fn enum_values(interp: &mut Interp, n: &NamedTy) -> (Vec<Value>, Vec<String>) {
    let mut values: Vec<Value> = Vec::new();
    let mut names = Vec::new();
    let Some(pkg) = interp.repo.pkg(&n.pkg) else {
        return (values, names);
    };
    for name in &pkg.const_order {
        let Some(decl) = pkg.values.get(name) else {
            continue;
        };
        let typed = decl.ty.as_ref().is_some_and(|t| t.text() == n.name)
            || decl
                .value
                .as_ref()
                .is_some_and(|v| v.is("call_expression") && v.field_text("function") == n.name);
        if !typed || name == "_" || values.len() >= MAX_ENUM {
            continue;
        }
        let found = interp
            .member(&n.pkg, name, &decl.spec)
            .and_then(|v| match v.k {
                K::Str(s) => Some(json!(s)),
                K::Int(i) => Some(json!(i)),
                _ => None,
            });
        let Some(value) = found else {
            // Part of a list would be wrong; the plain type is not.
            return (Vec::new(), Vec::new());
        };
        if !values.contains(&value) {
            values.push(value);
            names.push(name.clone());
        }
    }
    (values, names)
}

/// Limits from `validate` or `binding` tags.
pub(crate) fn with_rules(mut schema: Value, rules: &str) -> Value {
    if rules.is_empty() || schema.get("$ref").is_some() || is_unknown_schema(&schema) {
        return schema;
    }
    let (own, inner) = match rules.split_once("dive") {
        Some((own, inner)) => (own, Some(inner.trim_start_matches(','))),
        None => (rules, None),
    };
    let kind = schema
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    for rule in own.split(',') {
        let (name, value) = rule.trim().split_once('=').unwrap_or((rule.trim(), ""));
        // `a|b` allows either, which a schema cannot say this simply.
        if name.contains('|') {
            continue;
        }
        let number = value.parse::<f64>().ok().map(|f| {
            if f.fract() == 0.0 && f.abs() < 9e15 {
                json!(f as i64)
            } else {
                json!(f)
            }
        });
        let (least, most) = match kind.as_str() {
            "string" => ("minLength", "maxLength"),
            "array" => ("minItems", "maxItems"),
            "object" => ("minProperties", "maxProperties"),
            "integer" | "number" => ("minimum", "maximum"),
            _ => ("", ""),
        };
        let numeric = least == "minimum";
        match (name, number) {
            ("min" | "gte", Some(n)) if !least.is_empty() => schema[least] = n,
            ("max" | "lte", Some(n)) if !most.is_empty() => schema[most] = n,
            ("gt", Some(n)) if numeric => {
                schema["minimum"] = n;
                schema["exclusiveMinimum"] = json!(true);
            }
            ("lt", Some(n)) if numeric => {
                schema["maximum"] = n;
                schema["exclusiveMaximum"] = json!(true);
            }
            ("gt", Some(n)) if !least.is_empty() => {
                schema[least] = json!(n.as_i64().unwrap_or(0) + 1);
            }
            ("lt", Some(n)) if !most.is_empty() => {
                schema[most] = json!((n.as_i64().unwrap_or(1) - 1).max(0));
            }
            ("len", Some(n)) if !least.is_empty() && !numeric => {
                schema[least] = n.clone();
                schema[most] = n;
            }
            ("oneof", _) => {
                let values: Vec<Value> = quoted_words(value)
                    .iter()
                    .map(|v| typed_text(&schema, v))
                    .collect();
                if !values.is_empty() && kind != "array" {
                    schema["enum"] = json!(values);
                }
            }
            _ => {}
        }
        if kind == "string" && schema.get("format").is_none() {
            let format = match name {
                "email" => "email",
                "url" | "uri" | "http_url" => "uri",
                "uuid" | "uuid3" | "uuid4" | "uuid5" | "uuid_rfc4122" | "uuid4_rfc4122" => "uuid",
                "ipv4" | "ip4_addr" => "ipv4",
                "ipv6" | "ip6_addr" => "ipv6",
                "hostname" | "fqdn" | "hostname_rfc1123" => "hostname",
                "date-time" => "date-time",
                "date" => "date",
                "time" => "time",
                "base64" => "byte",
                _ => "",
            };
            let format = match (name, value) {
                ("datetime", "2006-01-02") => "date",
                ("datetime", "2006-01-02T15:04:05Z07:00") => "date-time",
                _ => format,
            };
            if !format.is_empty() {
                schema["format"] = json!(format);
            }
        }
    }
    if let Some(inner) = inner {
        for key in ["items", "additionalProperties"] {
            if schema.get(key).is_some_and(Value::is_object) {
                let item = schema[key].take();
                schema[key] = with_rules(item, inner);
            }
        }
    }
    schema
}

/// Words of a `oneof` rule; quotes hold several words together.
fn quoted_words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    for c in text.chars() {
        match c {
            '\'' => quoted = !quoted,
            ' ' if !quoted => {
                if !word.is_empty() {
                    out.push(std::mem::take(&mut word));
                }
            }
            c => word.push(c),
        }
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

/// go-zero's own options in a `json` tag.
pub(crate) fn with_options(mut schema: Value, options: &[&str]) -> Value {
    if schema.get("$ref").is_some() {
        return schema;
    }
    // A range is written `[1:10]` and never holds a comma.
    for option in options {
        if let Some(text) = option.strip_prefix("default=") {
            schema["default"] = typed_text(&schema, text);
        } else if let Some(text) = option.strip_prefix("options=") {
            let values: Vec<Value> = text
                .trim_matches(['[', ']'])
                .split('|')
                .map(|v| typed_text(&schema, v))
                .collect();
            schema["enum"] = json!(values);
        } else if let Some(text) = option.strip_prefix("range=") {
            let open_low = text.starts_with('(');
            let open_high = text.ends_with(')');
            let inner = text.trim_matches(['[', ']', '(', ')']);
            let (low, high) = inner.split_once(':').unwrap_or((inner, ""));
            for (value, key, flag, open) in [
                (low, "minimum", "exclusiveMinimum", open_low),
                (high, "maximum", "exclusiveMaximum", open_high),
            ] {
                if let Ok(number) = serde_json::from_str::<Value>(value) {
                    if number.is_number() {
                        schema[key] = number;
                        if open {
                            schema[flag] = json!(true);
                        }
                    }
                }
            }
        }
    }
    schema
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_become_limits_of_the_right_kind() {
        let text = with_rules(
            json!({"type": "string"}),
            "required,min=2,max=10,oneof=a 'b c'",
        );
        assert_eq!(
            text,
            json!({"type": "string", "minLength": 2, "maxLength": 10, "enum": ["a", "b c"]})
        );
        let number = with_rules(json!({"type": "integer"}), "gt=0,lte=5");
        assert_eq!(
            number,
            json!({"type": "integer", "minimum": 0, "exclusiveMinimum": true, "maximum": 5})
        );
        let list = with_rules(
            json!({"type": "array", "items": {"type": "string"}}),
            "min=1,dive,email",
        );
        assert_eq!(
            list,
            json!({"type": "array", "minItems": 1, "items": {"type": "string", "format": "email"}})
        );
    }

    #[test]
    fn only_a_plain_required_counts() {
        assert!(is_required("omitempty,required"));
        assert!(!is_required("required_if=Kind a"));
        assert!(!is_required("min=1,dive,required"));
    }

    #[test]
    fn a_nullable_reference_keeps_its_target() {
        assert_eq!(
            nullable(reference("Book")),
            json!({"allOf": [{"$ref": "#/components/schemas/Book"}], "nullable": true})
        );
    }
}
