//! Schemas from validation libraries, JSON Schema literals, classes and values.

use std::rc::Rc;

use serde_json::{json, Map, Value};

use super::interp::{field_name, Js};
use super::types::{enum_schema, merge_into, owner_of};
use crate::ast::Nd;
use crate::langs::script::record::{nullable, scalar_schema, union};
use crate::langs::script::value::{Class, Http, Slot, SymKind, Ty, Val};
use crate::model::{is_unknown_schema, object_schema, reference, unknown_schema};

const MAX_DEPTH: u32 = 40;

/// Libraries that describe data by building it up in calls.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Family {
    Zod,
    Joi,
    Yup,
    TypeBox,
    Valibot,
    Fluent,
    Vine,
    Ark,
}

pub(super) fn family_of(pkg: &str) -> Option<Family> {
    Some(match pkg {
        "@hono/zod-openapi" | "zod-openapi" | "astro/zod" | "zod-to-openapi" => Family::Zod,
        p if p == "zod" || p.starts_with("zod/") => Family::Zod,
        "joi" | "@hapi/joi" | "celebrate" | "joi-browser" => Family::Joi,
        "yup" => Family::Yup,
        "@sinclair/typebox"
        | "typebox"
        | "@fastify/type-provider-typebox"
        | "elysia"
        | "@feathersjs/typebox"
        | "@elysiajs/swagger" => Family::TypeBox,
        "valibot" | "superstruct" => Family::Valibot,
        p if p.starts_with("remix/data-schema") || p.starts_with("@remix-run/data-schema") => {
            Family::Valibot
        }
        "fluent-json-schema" | "fluent-schema" => Family::Fluent,
        "@vinejs/vine" | "@ioc:Adonis/Core/Validator" => Family::Vine,
        "arktype" => Family::Ark,
        _ => return None,
    })
}

/// A schema with what the place it is used in has to know.
#[derive(Clone)]
struct Built {
    schema: Value,
    required: bool,
}

impl Built {
    fn new(schema: Value) -> Self {
        Self {
            schema,
            required: true,
        }
    }

    fn set(&mut self, key: &str, val: Value) {
        let mut more = Map::new();
        more.insert(key.to_owned(), val);
        merge_into(&mut self.schema, more);
    }

    fn kind(&self) -> &str {
        self.schema
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
    }

    /// Mark or unmark the properties of an object as required.
    fn need(&mut self, names: Option<&[String]>, needed: bool) {
        let all: Vec<String> = self
            .schema
            .get("properties")
            .and_then(Value::as_object)
            .map(|p| p.keys().cloned().collect())
            .unwrap_or_default();
        let mut required = self.required_names();
        for name in all {
            if names.is_some_and(|n| !n.contains(&name)) {
                continue;
            }
            required.retain(|r| *r != name);
            if needed {
                required.push(name);
            }
        }
        self.write_required(required);
    }

    fn required_names(&self) -> Vec<String> {
        self.schema
            .get("required")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn write_required(&mut self, required: Vec<String>) {
        if let Some(map) = self.schema.as_object_mut() {
            if required.is_empty() {
                map.shift_remove("required");
            } else {
                map.insert("required".to_owned(), json!(required));
            }
        }
    }

    /// Add the properties of another object schema.
    fn extend(&mut self, other: &Value) {
        let mut required = self.required_names();
        let more: Vec<String> = other
            .get("required")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let Some(props) = other.get("properties").and_then(Value::as_object) else {
            return;
        };
        required.retain(|r| !props.contains_key(r));
        required.extend(more);
        if let Some(map) = self.schema.as_object_mut() {
            map.insert("type".to_owned(), json!("object"));
            let own = map
                .entry("properties".to_owned())
                .or_insert_with(|| json!({}));
            if let Some(own) = own.as_object_mut() {
                for (key, val) in props {
                    own.insert(key.clone(), val.clone());
                }
            }
        }
        self.write_required(required);
    }

    fn keep(&mut self, keep: impl Fn(&str) -> bool) {
        let required = self
            .required_names()
            .into_iter()
            .filter(|n| keep(n))
            .collect();
        if let Some(props) = self
            .schema
            .get_mut("properties")
            .and_then(Value::as_object_mut)
        {
            let gone: Vec<String> = props.keys().filter(|k| !keep(k)).cloned().collect();
            for key in gone {
                props.shift_remove(&key);
            }
        }
        self.write_required(required);
    }
}

impl Js {
    /// The schema a value describes, and whether a value has to be given.
    pub fn built_schema(&self, val: &Val) -> Option<(Value, bool)> {
        self.build(val, None, 0).map(|b| (b.schema, b.required))
    }

    /// The schema of an object given as a plain table of fields.
    pub fn table_schema(&self, val: &Val) -> Option<Value> {
        if let Val::Map(map) = val {
            if !is_json_schema(val) {
                let items = map.items.borrow().clone();
                return Some(self.table(&items, None, 0).schema);
            }
        }
        self.built_schema(val).map(|(schema, _)| schema)
    }

    fn table(&self, items: &[(String, Val)], family: Option<Family>, depth: u32) -> Built {
        let mut props = Vec::new();
        let mut required = Vec::new();
        for (key, val) in items {
            let (name, optional) = match (family, key.strip_suffix('?')) {
                (Some(Family::Ark), Some(name)) => (name.to_owned(), true),
                _ => (key.clone(), false),
            };
            let Some(field) = self.build(val, family, depth + 1) else {
                props.push((name, unknown_schema()));
                continue;
            };
            if field.required && !optional {
                required.push(name.clone());
            }
            props.push((name, field.schema));
        }
        Built::new(object_schema(props, required))
    }

    fn build(&self, val: &Val, family: Option<Family>, depth: u32) -> Option<Built> {
        if depth > MAX_DEPTH {
            return None;
        }
        self.deeper(None, || self.build_in(val, family, depth))
    }

    fn build_in(&self, val: &Val, family: Option<Family>, depth: u32) -> Option<Built> {
        match val {
            Val::Map(map) => {
                if is_json_schema(val) && !matches!(family, Some(Family::Joi | Family::Yup)) {
                    return Some(Built::new(self.json_schema(val, depth + 1)));
                }
                let items = map.items.borrow().clone();
                if items.is_empty() && family.is_none() {
                    return None;
                }
                let mut out = self.table(&items, family, depth + 1);
                // A nested plain object is optional in Joi like everything else.
                out.required = !matches!(family, Some(Family::Joi | Family::Yup));
                Some(out)
            }
            Val::Class(class) => Some(Built::new(self.class_schema(class))),
            Val::Str(text) if family == Some(Family::Ark) => Some(ark_text(text)),
            Val::Str(_) | Val::Num(_) | Val::Int(_) | Val::Bool(_) if family.is_some() => {
                val.to_json().map(|v| {
                    let mut out = Built::new(enum_schema(vec![v]));
                    out.required = family != Some(Family::Joi);
                    out
                })
            }
            Val::OneOf(all) => {
                let parts: Vec<Built> = all
                    .iter()
                    .filter_map(|v| self.build(v, family, depth + 1))
                    .collect();
                if parts.is_empty() {
                    return None;
                }
                let required = parts.iter().all(|p| p.required);
                Some(Built {
                    schema: union(parts.into_iter().map(|p| p.schema).collect()),
                    required,
                })
            }
            Val::Func(func) if family.is_some() => {
                let made = self.call_func(func, Vec::new(), None, None);
                self.build(&made, family, depth + 1)
            }
            Val::Sym(sym) => match &sym.kind {
                SymKind::Call { of, args, .. } => self.build_call(of, args, depth),
                SymKind::Member { of, name } => self.build_member(of, name, depth),
                SymKind::Ext { pkg, path } => {
                    if pkg == "%global" {
                        return global_type(&path.join(".")).map(Built::new);
                    }
                    let family = family_of(pkg)?;
                    // zod/mini and vine have members that are schemas themselves.
                    let last = path.last()?;
                    self.base(family, last, &[], depth)
                }
                _ => sym
                    .ty
                    .as_ref()
                    .map(|ty| Built::new(self.type_schema(ty)))
                    .filter(|b| !is_unknown_schema(&b.schema)),
            },
            _ => None,
        }
    }

    /// Schema.shape.name and Schema.element.
    fn build_member(&self, of: &Val, name: &str, depth: u32) -> Option<Built> {
        if let Some((inner, "shape" | "fields" | "entries" | "properties")) = of.as_member() {
            let whole = self.build(inner, None, depth + 1)?;
            let schema = self.settled(&whole.schema);
            let required = schema
                .get("required")
                .and_then(Value::as_array)
                .is_some_and(|r| r.contains(&json!(name)));
            return Some(Built {
                schema: schema.get("properties")?.get(name)?.clone(),
                required,
            });
        }
        let whole = self.build(of, None, depth + 1)?;
        match name {
            "element" | "items" => {
                let schema = self.settled(&whole.schema);
                Some(Built::new(schema.get("items")?.clone()))
            }
            "shape" | "fields" | "entries" => Some(whole),
            // Joi's Joi.string().required without a call, or a getter.
            _ => Some(whole),
        }
    }

    fn build_call(&self, of: &Val, args: &[Val], depth: u32) -> Option<Built> {
        let sym = of.as_sym()?;
        match &sym.kind {
            SymKind::Ext { pkg, path } => {
                let family = family_of(pkg)?;
                let name = path.last().map(String::as_str).unwrap_or("");
                if name.eq_ignore_ascii_case("lazy") || name.eq_ignore_ascii_case("recursive") {
                    return self.lazy(args.first()?, family);
                }
                let mut name = name.to_owned();
                // z.coerce.number(), z.iso.date()
                if path.len() > 1 && path[path.len() - 2] == "iso" {
                    name = format!("iso{name}");
                }
                if family == Family::Ark {
                    return args
                        .first()
                        .and_then(|a| self.build(a, Some(Family::Ark), depth + 1));
                }
                self.base(family, &name, args, depth)
            }
            SymKind::Member { of: inner, name } => {
                let (pkg, _) = inner.origin()?;
                let family = family_of(pkg)?;
                let base = self.build(inner, None, depth + 1).unwrap_or_else(|| {
                    // Types a chain starts with that are not known stay so.
                    Built::new(unknown_schema())
                });
                Some(self.refine(family, base, name, args, depth))
            }
            _ => None,
        }
    }

    /// A schema that refers to itself becomes a component.
    fn lazy(&self, make: &Val, family: Family) -> Option<Built> {
        let Val::Func(func) = make else { return None };
        let label = func
            .nd
            .field("body")
            .map(|b| b.text().to_owned())
            .filter(|t| t.len() < 60 && t.chars().all(|c| c.is_alphanumeric() || c == '_'))
            .unwrap_or_else(|| "Recursive".to_owned());
        let this = Val::member(Val::ext("zod", &["%self"]), "%self", None);
        let inner = self.call_func(func, vec![this], None, None);
        let identity = format!("js:lazy:{}:{}", self.module_at(func.module).rel, label);
        let owner = owner_of(&self.module_at(func.module).rel);
        let (name, new) = self
            .components
            .borrow_mut()
            .claim(&identity, &label, &owner);
        if new {
            let schema = self
                .build(&inner, Some(family), 1)
                .map_or_else(unknown_schema, |b| b.schema);
            self.components.borrow_mut().fill(&name, schema);
        }
        Some(Built::new(reference(&name)))
    }

    /// The first call of a chain.
    fn base(&self, family: Family, name: &str, args: &[Val], depth: u32) -> Option<Built> {
        let first = args.first();
        let inner = |v: Option<&Val>| v.and_then(|v| self.build(v, Some(family), depth + 1));
        let schema_or_unknown =
            |v: Option<&Val>| inner(v).map_or_else(unknown_schema, |b| b.schema);
        let each = |v: Option<&Val>| -> Vec<Value> {
            v.map(Val::items)
                .unwrap_or_default()
                .iter()
                .map(|v| schema_or_unknown(Some(v)))
                .collect()
        };
        let low = name.to_ascii_lowercase();
        // enum_ and null_ are words a function cannot be called.
        let low = low.trim_end_matches('_').to_owned();
        let mut out = match low.as_str() {
            // The parts of a form, each with a schema for its text or file.
            "field" | "fields" | "file" | "files"
                if family == Family::Valibot && first.is_some_and(|f| !f.is_nothing()) =>
            {
                inner(first).unwrap_or_else(|| {
                    let one = json!({"type": "string", "format": "binary"});
                    Built::new(match low.as_str() {
                        "file" => one,
                        "files" => json!({"type": "array", "items": one}),
                        "fields" => json!({"type": "array", "items": {"type": "string"}}),
                        _ => json!({"type": "string"}),
                    })
                })
            }
            "coercestring" | "text" | "password" => Built::new(json!({"type": "string"})),
            "coercenumber" => Built::new(json!({"type": "number"})),
            "coerceboolean" | "checkbox" => Built::new(json!({"type": "boolean"})),
            "coercedate" => Built::new(json!({"type": "string", "format": "date-time"})),
            "coercebigint" => Built::new(json!({"type": "integer", "format": "int64"})),
            "string" | "str" | "trimmed" | "nonempty" => Built::new(json!({"type": "string"})),
            "number" | "float32" | "float64" | "float" | "numeric" => {
                Built::new(json!({"type": "number"}))
            }
            "int" | "integer" | "uint32" => Built::new(json!({"type": "integer"})),
            "int32" => Built::new(json!({"type": "integer", "format": "int32"})),
            "int64" | "uint64" | "bigint" => {
                Built::new(json!({"type": "integer", "format": "int64"}))
            }
            "boolean" | "bool" | "stringbool" | "booleanstring" | "accepted" => {
                Built::new(json!({"type": "boolean"}))
            }
            "date" => Built::new(json!({"type": "string", "format": "date-time"})),
            "isodate" => Built::new(json!({"type": "string", "format": "date"})),
            "isodatetime" | "isotimestamp" => {
                Built::new(json!({"type": "string", "format": "date-time"}))
            }
            "isotime" => Built::new(json!({"type": "string", "format": "time"})),
            "email" => Built::new(json!({"type": "string", "format": "email"})),
            "url" | "uri" | "httpurl" => Built::new(json!({"type": "string", "format": "uri"})),
            "uuid" | "guid" | "uuidv4" | "uuidv6" | "uuidv7" => {
                Built::new(json!({"type": "string", "format": "uuid"}))
            }
            "ipv4" | "ipv6" => Built::new(json!({"type": "string", "format": low})),
            "cuid" | "cuid2" | "ulid" | "nanoid" | "xid" | "ksuid" | "jwt" | "base64"
            | "base64url" | "emoji" | "cidrv4" | "cidrv6" | "e164" | "hostname"
            | "templateliteral" | "regexp" | "hex" => Built::new(json!({"type": "string"})),
            "file" | "nativefile" | "blob" | "binary" | "instanceof" | "uint8array" => {
                Built::new(json!({"type": "string", "format": "binary"}))
            }
            "files" => Built::new(json!({
                "type": "array",
                "items": {"type": "string", "format": "binary"},
            })),
            "any" | "unknown" | "mixed" | "never" | "json" | "custom" | "ref" | "link" => {
                let mut out = Built::new(unknown_schema());
                if low == "never" {
                    out.required = false;
                }
                // Typebox names a shared schema, Fastify looks it up.
                if low == "ref" {
                    if let Some(found) = first.and_then(|v| self.shared_schema(&v.as_str()?)) {
                        out.schema = found;
                    } else if family == Family::TypeBox {
                        if let Some(found) = inner(first) {
                            out = found;
                        }
                    }
                }
                out
            }
            "null" | "void" | "undefined" => {
                let mut out = Built::new(json!({"nullable": true}));
                out.required = low == "null";
                out
            }
            "literal" | "const" | "eq" => {
                let vals: Option<Vec<Value>> =
                    first.map(Val::items)?.iter().map(Val::to_json).collect();
                Built::new(enum_schema(vals.unwrap_or_default()))
            }
            "enum" | "nativeenum" | "picklist" | "unionenum" | "enums" => {
                let vals: Option<Vec<Value>> = match first? {
                    Val::Map(map) => map
                        .items
                        .borrow()
                        .iter()
                        .map(|(_, v)| v.to_json())
                        .collect(),
                    other => other.items().iter().map(Val::to_json).collect(),
                };
                Built::new(enum_schema(vals.unwrap_or_default()))
            }
            "array" | "set" => {
                let mut schema = json!({"type": "array", "items": schema_or_unknown(first)});
                if low == "set" {
                    schema["uniqueItems"] = json!(true);
                }
                Built::new(schema)
            }
            "object" | "strictobject" | "looseobject" | "interface" | "form" | "cookie"
            | "objectstring" | "create" | "type" | "group" | "compile" | "schema" => match first {
                Some(Val::Map(map)) => {
                    let items = map.items.borrow().clone();
                    self.table(&items, Some(family), depth + 1)
                }
                Some(other) => inner(Some(other))?,
                None => Built::new(json!({"type": "object"})),
            },
            "record" | "map" | "partialrecord" | "looserecord" => {
                let value = args.get(1).or(first);
                Built::new(json!({
                    "type": "object",
                    "additionalProperties": schema_or_unknown(value),
                }))
            }
            "tuple" => Built::new(json!({"type": "array", "items": union(each(first))})),
            "union" | "xor" | "unionoftypes" => Built::new(union(each(first))),
            "alternatives" | "alt" => Built::new(match first {
                Some(_) => union(args.iter().flat_map(|a| each(Some(a))).collect()),
                None => unknown_schema(),
            }),
            "discriminatedunion" | "variant" => {
                let mut schema = union(each(args.get(1)));
                if let (Some(key), Some(map)) =
                    (first.and_then(Val::as_str), schema.as_object_mut())
                {
                    if map.contains_key("anyOf")
                        && map["anyOf"]
                            .as_array()
                            .is_some_and(|a| a.iter().all(|s| s.get("$ref").is_some()))
                    {
                        map.insert("discriminator".to_owned(), json!({ "propertyName": key }));
                    }
                }
                Built::new(schema)
            }
            "intersection" | "intersect" | "composite" | "assign" => {
                let parts: Vec<Value> = if args.len() > 1 && !matches!(first, Some(Val::List(_))) {
                    args.iter().map(|a| schema_or_unknown(Some(a))).collect()
                } else {
                    each(first)
                };
                Built::new(self.all_of(parts))
            }
            "preprocess" => inner(args.get(1))?,
            "promise" | "decode" | "encode" | "readonly" => inner(first)?,
            "unsafe" => Built::new(self.json_schema(first?, depth + 1)),
            // v.pipe(v.string(), v.email())
            "pipe" => {
                let mut out = inner(first)?;
                for step in &args[1..] {
                    if let Some((of, args, _)) = step.as_call() {
                        if let Some((_, action)) = of.ext_name() {
                            let action = action.rsplit('.').next().unwrap_or("").to_owned();
                            if action.eq_ignore_ascii_case("transform") {
                                break;
                            }
                            out = self.refine(family, out, &action, args, depth);
                        }
                    }
                }
                out
            }
            "keyof" => {
                let whole = inner(first)?;
                key_names(&self.settled(&whole.schema))
            }
            "%self" => Built::new(unknown_schema()),
            // Functions that change the schema they are given.
            _ => {
                let base = inner(first)?;
                self.refine(family, base, name, &args[1..], depth)
            }
        };
        if family == Family::TypeBox {
            // Options are JSON Schema keywords.
            let options = args.iter().rev().find(|a| matches!(a, Val::Map(_)));
            let is_options = !(low == "object" && args.len() < 2
                || matches!(low.as_str(), "enum" | "cookie" | "form") && args.len() < 2
                || low == "unsafe");
            if let (Some(Val::Map(map)), true) = (options, is_options) {
                for (key, val) in map.items.borrow().iter() {
                    if key == "additionalProperties" && matches!(val, Val::Bool(true)) {
                        continue;
                    }
                    if key.starts_with('$') || matches!(key.as_str(), "error" | "title") {
                        if key == "$id" {
                            if let Some(id) = val.as_str() {
                                out = self.named_schema(&id, out);
                            }
                        }
                        continue;
                    }
                    if let Some(val) = val.to_json() {
                        out.set(key, val);
                    }
                }
            }
        }
        if matches!(family, Family::Joi | Family::Yup | Family::Fluent) {
            out.required = false;
        }
        // Vine's schema.string.optional(...) and options in the first argument.
        if family == Family::Vine {
            if let Some(rules) = args.iter().find(|a| matches!(a, Val::List(_))) {
                for rule in rules.items() {
                    if let Some((of, args, _)) = rule.as_call() {
                        if let Some((_, action)) = of.ext_name() {
                            let action = action.rsplit('.').next().unwrap_or("").to_owned();
                            out = self.refine(family, out, &action, args, depth);
                        }
                    }
                }
            }
        }
        Some(out)
    }

    /// Later calls of a chain.
    fn refine(&self, family: Family, mut b: Built, name: &str, args: &[Val], depth: u32) -> Built {
        let first = args.first();
        let number = || first.and_then(Val::to_json).filter(Value::is_number);
        let low = name.to_ascii_lowercase();
        let names = |v: Option<&Val>| -> Option<Vec<String>> {
            match v {
                None => None,
                Some(Val::Map(map)) => {
                    Some(map.items.borrow().iter().map(|(k, _)| k.clone()).collect())
                }
                Some(_) => Some(
                    args.iter()
                        .flat_map(Val::items)
                        .filter_map(|v| v.as_str())
                        .collect(),
                ),
            }
        };
        match low.as_str() {
            "optional" | "exactoptional" | "notrequired" => b.required = false,
            "nullish" | "maybeempty" => {
                b.required = false;
                b.schema = nullable(b.schema);
            }
            "nullable" => b.schema = nullable(b.schema),
            "required" | "defined" | "exist" | "nonoptional" | "requiredwhen" => {
                if family == Family::Fluent && first.is_some() {
                    let names = names(first).unwrap_or_default();
                    b.need(Some(&names), true);
                } else if family == Family::Zod
                    || matches!(family, Family::TypeBox | Family::Valibot)
                {
                    if low == "nonoptional" {
                        b.required = true;
                    } else {
                        b.schema = self.settled(&b.schema);
                        b.need(names(first).as_deref(), true);
                    }
                } else {
                    b.required = true;
                }
            }
            // schema.pipe(minLength(2), email())
            "pipe" if family == Family::Valibot => {
                for step in args {
                    let Some((of, args, _)) = step.as_call() else {
                        continue;
                    };
                    if let Some((_, action)) = of.ext_name() {
                        let action = action.rsplit('.').next().unwrap_or("").to_owned();
                        b = self.refine(family, b, &action, args, depth);
                    }
                }
            }
            "default" | "catch" | "prefault" | "fallback" | "failover" | "defaulted" => {
                b.required = false;
                let val = match first {
                    Some(Val::Func(_)) | None => None,
                    Some(v) => v.to_json().filter(|v| !v.is_null()),
                };
                if let Some(val) = val {
                    b.set("default", val);
                }
                if low == "failover" {
                    b.required = true;
                }
            }
            "allow" | "nulltoundefined" => {
                if args
                    .iter()
                    .flat_map(Val::items)
                    .any(|v| matches!(v, Val::Null))
                {
                    b.schema = nullable(b.schema);
                }
            }
            "valid" | "equal" | "oneof" | "equals" | "enum" | "in" => {
                let vals: Option<Vec<Value>> = args
                    .iter()
                    .flat_map(Val::items)
                    .map(|v| v.to_json())
                    .collect();
                if let Some(vals) = vals.filter(|v| !v.is_empty()) {
                    let null = vals.contains(&Value::Null);
                    let vals: Vec<Value> = vals.into_iter().filter(|v| !v.is_null()).collect();
                    let mut schema = enum_schema(vals);
                    if null {
                        schema = nullable(schema);
                    }
                    b.schema = schema;
                }
            }
            "email" => b.set("format", json!("email")),
            "url" | "uri" => b.set("format", json!("uri")),
            "uuid" | "guid" | "uuidv4" => b.set("format", json!("uuid")),
            "datetime" | "isodate" | "isotimestamp" | "iso" if b.kind() != "number" => {
                let only_date = low == "isodate" && family == Family::Valibot;
                b.set(
                    "format",
                    json!(if only_date { "date" } else { "date-time" }),
                );
            }
            "date" if b.kind() == "string" => b.set("format", json!("date")),
            "ip" | "ipv4" | "ipv6" => {
                b.set("format", json!(if low == "ipv6" { "ipv6" } else { "ipv4" }));
            }
            "format" => {
                let word = first.and_then(|v| {
                    v.as_str().or_else(|| {
                        v.ext_name()
                            .map(|(_, n)| n.rsplit('.').next().unwrap_or("").to_lowercase())
                    })
                });
                if let Some(word) = word {
                    b.set("format", json!(word.replace('_', "-")));
                }
            }
            "regex" | "pattern" | "matches" => {
                if let Some(Val::Regex(text)) = first {
                    b.set("pattern", json!(text.to_string()));
                } else if let Some(text) = first.and_then(Val::as_str) {
                    b.set("pattern", json!(text));
                }
            }
            "min" | "gte" | "minlength" | "minimum" | "minvalue" | "minitems" | "minsize" => {
                if let Some(n) = number() {
                    b.set(bound_key(b.kind(), true), n);
                }
            }
            "max" | "lte" | "maxlength" | "maximum" | "maxvalue" | "maxitems" | "maxsize" => {
                if let Some(n) = number() {
                    b.set(bound_key(b.kind(), false), n);
                }
            }
            "length" | "len" | "fixedlength" => {
                if let Some(n) = number() {
                    b.set(bound_key(b.kind(), true), n.clone());
                    b.set(bound_key(b.kind(), false), n);
                }
            }
            "gt" | "greater" | "morethan" | "exclusiveminimum" => {
                if let Some(n) = number() {
                    b.set("minimum", n);
                    b.set("exclusiveMinimum", json!(true));
                }
            }
            "lt" | "less" | "lessthan" | "exclusivemaximum" => {
                if let Some(n) = number() {
                    b.set("maximum", n);
                    b.set("exclusiveMaximum", json!(true));
                }
            }
            "positive" => {
                b.set("minimum", json!(0));
                b.set("exclusiveMinimum", json!(true));
            }
            "negative" => {
                b.set("maximum", json!(0));
                b.set("exclusiveMaximum", json!(true));
            }
            "nonnegative" => b.set("minimum", json!(0)),
            "nonpositive" => b.set("maximum", json!(0)),
            "nonempty" if b.kind() != "object" => b.set(bound_key(b.kind(), true), json!(1)),
            "range" => {
                if let Some(Val::List(items)) = first {
                    let items = items.borrow();
                    for (val, key) in items.iter().zip(["minimum", "maximum"]) {
                        if let Some(val) = val.to_json() {
                            b.set(key, val);
                        }
                    }
                }
            }
            "int" | "integer" | "withoutdecimals" if b.kind() == "number" => {
                b.set("type", json!("integer"));
            }
            "multipleof" | "step" | "multiple" => {
                if let Some(n) = number() {
                    b.set("multipleOf", n);
                }
            }
            "unique" | "distinct" | "uniqueitems" => {
                if b.kind() == "array" {
                    b.set("uniqueItems", json!(true));
                }
            }
            "array" => {
                b = Built::new(json!({"type": "array", "items": b.schema}));
            }
            "or" | "try" => {
                let more: Vec<Value> = args
                    .iter()
                    .flat_map(Val::items)
                    .filter_map(|v| self.build(&v, Some(family), depth + 1))
                    .map(|v| v.schema)
                    .collect();
                let mut all = vec![b.schema];
                all.extend(more);
                b.schema = union(all);
            }
            "and" => {
                if let Some(other) = first.and_then(|v| self.build(v, Some(family), depth + 1)) {
                    b.schema = self.all_of(vec![b.schema, other.schema]);
                }
            }
            "of" | "items" | "element" => {
                let items: Vec<Value> = args
                    .iter()
                    .flat_map(Val::items)
                    .filter_map(|v| self.build(&v, Some(family), depth + 1))
                    .map(|v| v.schema)
                    .collect();
                b.set("items", union(items));
            }
            "keys" | "shape" | "append" | "extend" | "safeextend" | "augment" | "merge"
            | "concat" | "fields" => {
                b.schema = self.settled(&b.schema);
                let other = match first {
                    Some(Val::Map(map)) => {
                        let items = map.items.borrow().clone();
                        Some(self.table(&items, Some(family), depth + 1).schema)
                    }
                    Some(other) => self
                        .build(other, Some(family), depth + 1)
                        .map(|o| self.settled(&o.schema)),
                    None => None,
                };
                if let Some(other) = other {
                    b.extend(&other);
                }
            }
            "prop" => {
                if let Some(key) = first.and_then(Val::as_str) {
                    let field = args
                        .get(1)
                        .and_then(|v| self.build(v, Some(family), depth + 1))
                        .unwrap_or(Built {
                            schema: unknown_schema(),
                            required: false,
                        });
                    let required = if field.required {
                        vec![key.clone()]
                    } else {
                        Vec::new()
                    };
                    b.extend(&object_schema(vec![(key, field.schema)], required));
                }
            }
            "pick" | "only" => {
                b.schema = self.settled(&b.schema);
                let names = names(first).unwrap_or_default();
                b.keep(|k| names.iter().any(|n| n == k));
            }
            "omit" | "without" => {
                b.schema = self.settled(&b.schema);
                let names = names(first).unwrap_or_default();
                b.keep(|k| !names.iter().any(|n| n == k));
            }
            "partial" | "deeppartial" => {
                b.schema = self.settled(&b.schema);
                b.need(names(first).as_deref(), false);
            }
            "keyof" => b = key_names(&self.settled(&b.schema)),
            "unwrap" | "innertype" | "removedefault" => b.required = true,
            "describe" | "description" => {
                if let Some(text) = first.and_then(Val::as_str) {
                    b.set("description", json!(text));
                }
            }
            "example" | "examples" => {
                if let Some(val) = first.and_then(Val::to_json) {
                    if low == "example" {
                        b.set("example", val);
                    }
                }
            }
            "openapi" | "meta" | "metadata" | "id" | "register" => {
                b = self.with_meta(b, args);
            }
            "additionalproperties" => {
                if let Some(Val::Bool(open)) = first {
                    b.set("additionalProperties", json!(*open));
                }
            }
            "null" => b.schema = json!({"nullable": true}),
            "string" | "number" | "boolean" if family == Family::Fluent => {
                b.set("type", json!(low));
            }
            // Checks and changes that say nothing about the shape.
            _ => {}
        }
        b
    }

    /// .openapi('Name') and .meta({ id: 'Name' }) name a component.
    fn with_meta(&self, mut b: Built, args: &[Val]) -> Built {
        let mut id = args.first().and_then(Val::as_str);
        for arg in args {
            let Val::Map(map) = arg else { continue };
            for (key, val) in map.items.borrow().iter() {
                match key.as_str() {
                    "id" | "ref" => id = id.or_else(|| val.as_str()),
                    "description" | "example" | "format" | "type" | "default" | "deprecated"
                    | "enum" | "minimum" | "maximum" | "pattern" => {
                        if let Some(val) = val.to_json() {
                            b.set(key, val);
                        }
                    }
                    _ => {}
                }
            }
        }
        match id {
            Some(id) => self.named_schema(&id, b),
            None => b,
        }
    }

    fn named_schema(&self, id: &str, b: Built) -> Built {
        let identity = format!("js:id:{id}");
        let (name, new) = self.components.borrow_mut().claim(&identity, id, "schema");
        if new {
            self.components.borrow_mut().fill(&name, b.schema);
        }
        Built {
            schema: reference(&name),
            required: b.required,
        }
    }

    fn all_of(&self, parts: Vec<Value>) -> Value {
        let settled: Vec<Value> = parts.iter().map(|p| self.settled(p)).collect();
        if settled.iter().all(|p| p.get("properties").is_some()) {
            let mut out = Built::new(json!({"type": "object"}));
            for part in &settled {
                out.extend(part);
            }
            return out.schema;
        }
        json!({ "allOf": parts })
    }

    // ----- JSON Schema written as it is -----

    /// A schema other code refers to by its $id.
    pub fn shared_schema(&self, id: &str) -> Option<Value> {
        let id = id.trim_end_matches('#');
        let (id, inner) = match id.split_once("#/") {
            Some((id, inner)) => (id, Some(inner.to_owned())),
            None => (id, None),
        };
        let known = self.shared.borrow().get(&format!("schema:{id}")).cloned()?;
        if let Some(inner) = inner {
            let whole = self.json_schema(&known, 1);
            let mut at = &whole;
            for part in inner.split('/') {
                at = at.get(part)?;
            }
            return Some(at.clone());
        }
        let identity = format!("js:shared:{id}");
        let (name, new) = self.components.borrow_mut().claim(&identity, id, "schema");
        if new {
            let schema = match &known {
                Val::Map(_) => self.json_schema(&known, 1),
                other => self
                    .built_schema(other)
                    .map_or_else(unknown_schema, |(s, _)| s),
            };
            self.components.borrow_mut().fill(&name, schema);
        }
        Some(reference(&name))
    }

    /// JSON Schema in the form OpenAPI 3.0 has.
    pub fn json_schema(&self, val: &Val, depth: u32) -> Value {
        if depth > MAX_DEPTH {
            return unknown_schema();
        }
        let Val::Map(map) = val else {
            return self
                .build(val, None, depth + 1)
                .map_or_else(unknown_schema, |b| b.schema);
        };
        let items = map.items.borrow().clone();
        let deeper = |v: &Val| self.json_schema(v, depth + 1);
        if let Some(target) = map.get("$ref").and_then(|r| r.as_str()) {
            if let Some(name) = target
                .strip_prefix("#/components/schemas/")
                .or_else(|| target.strip_prefix("#/definitions/"))
            {
                if let Some(found) = self.shared_schema(name) {
                    return found;
                }
                return unknown_schema();
            }
            return self.shared_schema(&target).unwrap_or_else(unknown_schema);
        }
        let mut out = Map::new();
        let mut null = false;
        for (key, val) in &items {
            match key.as_str() {
                "properties" | "patternProperties" => {
                    if let Val::Map(props) = val {
                        let props: Map<String, Value> = props
                            .items
                            .borrow()
                            .iter()
                            .map(|(k, v)| (k.clone(), deeper(v)))
                            .collect();
                        if key == "properties" {
                            out.insert(key.clone(), Value::Object(props));
                            out.entry("type".to_owned()).or_insert(json!("object"));
                        }
                    }
                }
                "items" => {
                    let inner = match val {
                        Val::List(all) => {
                            union(all.borrow().iter().map(deeper).collect::<Vec<_>>())
                        }
                        other => deeper(other),
                    };
                    out.insert(key.clone(), inner);
                }
                "additionalProperties" => {
                    let inner = match val {
                        Val::Bool(b) => json!(b),
                        other => deeper(other),
                    };
                    out.insert(key.clone(), inner);
                }
                "anyOf" | "oneOf" | "allOf" => {
                    let parts: Vec<Value> = val.items().iter().map(deeper).collect();
                    out.insert(key.clone(), json!(parts));
                }
                "not" => {
                    out.insert(key.clone(), deeper(val));
                }
                "type" => match val {
                    Val::List(kinds) => {
                        let mut kinds: Vec<String> =
                            kinds.borrow().iter().filter_map(Val::as_str).collect();
                        let before = kinds.len();
                        kinds.retain(|k| k != "null");
                        null = kinds.len() < before;
                        if kinds.len() == 1 {
                            out.insert("type".to_owned(), json!(kinds[0]));
                        } else {
                            let parts: Vec<Value> =
                                kinds.iter().map(|k| json!({ "type": k })).collect();
                            out.insert("anyOf".to_owned(), json!(parts));
                        }
                    }
                    Val::Str(kind) if &**kind == "null" => null = true,
                    Val::Str(kind) => {
                        out.insert("type".to_owned(), json!(kind.to_lowercase()));
                    }
                    other => {
                        if let Some(Value::Object(more)) = self.type_of_val(other) {
                            out.extend(more);
                        }
                    }
                },
                "const" => {
                    if let Some(val) = val.to_json() {
                        out.insert("enum".to_owned(), json!([val]));
                    }
                }
                "examples" => {
                    if let Some(first) = val.items().first().and_then(Val::to_json) {
                        out.insert("example".to_owned(), first);
                    }
                }
                "required" => match val {
                    // Draft 3 and hand-written tables have it on the field.
                    Val::Bool(_) => {}
                    other => {
                        if let Some(names) = other.to_json() {
                            if names.as_array().is_some_and(|a| !a.is_empty()) {
                                out.insert(key.clone(), names);
                            }
                        }
                    }
                },
                "exclusiveMinimum" | "exclusiveMaximum" => {
                    if let Some(n) = val.to_json().filter(Value::is_number) {
                        let plain = if key == "exclusiveMinimum" {
                            "minimum"
                        } else {
                            "maximum"
                        };
                        out.insert(plain.to_owned(), n);
                        out.insert(key.clone(), json!(true));
                    } else if let Some(b) = val.as_bool() {
                        out.insert(key.clone(), json!(b));
                    }
                }
                "title" | "description" | "format" | "pattern" | "enum" | "default" | "example"
                | "minimum" | "maximum" | "minLength" | "maxLength" | "minItems" | "maxItems"
                | "minProperties" | "maxProperties" | "uniqueItems" | "multipleOf" | "nullable"
                | "readOnly" | "writeOnly" | "deprecated" => {
                    if let Some(val) = val.to_json() {
                        out.insert(key.clone(), val);
                    }
                }
                _ => {}
            }
        }
        if out.contains_key("enum") && !out.contains_key("type") {
            if let Some(kind) = enum_schema(out["enum"].as_array().cloned().unwrap_or_default())
                .get("type")
                .cloned()
            {
                out.insert("type".to_owned(), kind);
            }
        }
        // Properties that are given with required: true on each.
        if let Some(Val::Map(props)) = map.get("properties") {
            let mut names: Vec<Value> = out
                .get("required")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for (name, prop) in props.items.borrow().iter() {
                if matches!(prop.entry("required"), Some(Val::Bool(true)))
                    && !names.contains(&json!(name))
                {
                    names.push(json!(name));
                }
            }
            if !names.is_empty() {
                out.insert("required".to_owned(), json!(names));
            }
        }
        if out.is_empty() && !null {
            return if items.is_empty() {
                json!({})
            } else {
                unknown_schema()
            };
        }
        let schema = Value::Object(out);
        if null {
            nullable(schema)
        } else {
            schema
        }
    }

    // ----- Classes -----

    /// String, [Order], () => Order or a class, as decorators take them.
    pub fn type_of_val(&self, val: &Val) -> Option<Value> {
        match val {
            Val::Class(class) => Some(self.class_schema(class)),
            Val::List(items) => {
                let inner = items.borrow().first().cloned();
                let inner = inner.and_then(|v| self.type_of_val(&v));
                Some(json!({
                    "type": "array",
                    "items": inner.unwrap_or_else(unknown_schema),
                }))
            }
            Val::Func(func) => {
                let made = self.call_func(func, Vec::new(), None, None);
                if matches!(made, Val::Func(_)) {
                    return None;
                }
                self.type_of_val(&made)
            }
            Val::Str(text) => Some(match &**text {
                "file" => json!({"type": "string", "format": "binary"}),
                "string" | "number" | "integer" | "boolean" | "object" | "array" => {
                    json!({ "type": text.to_string() })
                }
                _ => return None,
            }),
            Val::Sym(_) => match val.ext_name() {
                Some(("%global", name)) => global_type(&name),
                _ => self.built_schema(val).map(|(schema, _)| schema),
            },
            Val::Map(_) if is_json_schema(val) => Some(self.json_schema(val, 1)),
            _ => None,
        }
    }

    pub fn class_schema(&self, class: &Rc<Class>) -> Value {
        let rel = self.module_at(class.module).rel.clone();
        if let Some(schema) = self.dto_schema(class) {
            return schema;
        }
        let label = if class.name.is_empty() {
            "Object"
        } else {
            &class.name
        };
        let identity = format!("js:{rel}#{label}@{}", class.nd.line());
        let (name, new) = self
            .components
            .borrow_mut()
            .claim(&identity, label, &owner_of(&rel));
        if new {
            let mut props = Vec::new();
            let mut required = Vec::new();
            for (field, schema, needed) in self.class_fields(class) {
                if needed {
                    required.push(field.clone());
                }
                props.push((field, schema));
            }
            let schema = if props.is_empty() {
                unknown_schema()
            } else {
                object_schema(props, required)
            };
            self.components.borrow_mut().fill(&name, schema);
        }
        reference(&name)
    }

    /// class OrderDto extends createZodDto(schema) {}
    fn dto_schema(&self, class: &Rc<Class>) -> Option<Value> {
        for base in &class.bases {
            let Some((of, args, _)) = base.as_call() else {
                continue;
            };
            if let Some((_, name)) = of.ext_name() {
                if name.contains("Dto") {
                    let (schema, _) = self.built_schema(args.first()?)?;
                    return Some(schema);
                }
            }
        }
        None
    }

    /// The data a class holds: name, schema, required.
    pub fn class_fields(&self, class: &Rc<Class>) -> Vec<(String, Value, bool)> {
        // Once handlers are followed all classes are there.
        let key = self
            .following()
            .then(|| (Rc::as_ptr(class) as usize, self.family_now()));
        if let Some(known) = key
            .as_ref()
            .and_then(|k| self.fields_of.borrow().get(k).cloned())
        {
            return known;
        }
        let shallow = self.nesting.get() < 20;
        let out = self.deeper(Vec::new(), || self.class_fields_in(class));
        if let Some(key) = key.filter(|_| shallow && self.sizes.get() > 0) {
            self.fields_of.borrow_mut().insert(key, out.clone());
        }
        out
    }

    fn class_fields_in(&self, class: &Rc<Class>) -> Vec<(String, Value, bool)> {
        let mut out: Vec<(String, Value, bool)> = Vec::new();
        let mut line_up = vec![Rc::clone(class)];
        // Bases first, so that a field of the class itself wins.
        while let Some(Val::Class(base)) = line_up.last().and_then(|c| c.bases.first().cloned()) {
            if line_up.len() > 20 || line_up.iter().any(|c| Rc::ptr_eq(c, &base)) {
                break;
            }
            line_up.push(base);
        }
        if let Some(last) = line_up.last() {
            for base in &last.bases {
                out.extend(self.mapped_fields(base, 0));
            }
        }
        for class in line_up.iter().rev() {
            for field in self.own_fields(class) {
                if let Some(known) = out.iter_mut().find(|f| f.0 == field.0) {
                    *known = field;
                } else {
                    out.push(field);
                }
            }
        }
        out
    }

    /// PartialType(X), PickType(X, [...]) and the like.
    fn mapped_fields(&self, val: &Val, depth: u32) -> Vec<(String, Value, bool)> {
        if depth > 8 {
            return Vec::new();
        }
        if let Val::Class(class) = val {
            return self.class_fields(class);
        }
        let Some((of, args, _)) = val.as_call() else {
            return Vec::new();
        };
        let Some((_, name)) = of.ext_name() else {
            return Vec::new();
        };
        let fields = args
            .first()
            .map(|a| self.mapped_fields(a, depth + 1))
            .unwrap_or_default();
        let names: Vec<String> = args
            .get(1)
            .map(Val::items)
            .unwrap_or_default()
            .iter()
            .filter_map(Val::as_str)
            .collect();
        match name.rsplit('.').next().unwrap_or(&name) {
            "PartialType" => fields.into_iter().map(|(n, s, _)| (n, s, false)).collect(),
            "RequiredType" => fields.into_iter().map(|(n, s, _)| (n, s, true)).collect(),
            "PickType" => fields
                .into_iter()
                .filter(|f| names.contains(&f.0))
                .collect(),
            "OmitType" => fields
                .into_iter()
                .filter(|f| !names.contains(&f.0))
                .collect(),
            "IntersectionType" => {
                let mut out: Vec<(String, Value, bool)> = Vec::new();
                for arg in args {
                    for field in self.mapped_fields(arg, depth + 1) {
                        if let Some(known) = out.iter_mut().find(|f| f.0 == field.0) {
                            *known = field;
                        } else {
                            out.push(field);
                        }
                    }
                }
                out
            }
            name if name.contains("Dto") => args
                .first()
                .and_then(|a| self.built_schema(a))
                .map(|(schema, _)| {
                    self.type_fields(&Ty::Schema(Rc::new(schema)))
                        .into_iter()
                        .map(|(n, t, optional)| (n, self.type_schema(&t), !optional))
                        .collect()
                })
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    fn own_fields(&self, class: &Rc<Class>) -> Vec<(String, Value, bool)> {
        let mut out = Vec::new();
        let Some(body) = class.nd.field("body") else {
            return out;
        };
        for item in body.kids() {
            if matches!(item.kind(), "public_field_definition" | "field_definition") {
                if item.has_token("static") {
                    continue;
                }
                let marks = self.decorators(&item.fields("decorator"), &class.scope);
                let hidden = item
                    .kid("accessibility_modifier")
                    .is_some_and(|m| m.text() != "public");
                let name = field_name(&item);
                if name.starts_with('#') || hidden && marks.is_empty() {
                    continue;
                }
                if let Some(field) = self.one_field(class, &item, name, &marks) {
                    out.push(field);
                }
            } else if item.is("method_definition") && item.field_text("name") == "constructor" {
                for param in self.params_of(&item) {
                    let public = param.pattern.parent().is_some_and(|p| {
                        p.kid("accessibility_modifier")
                            .is_none_or(|m| m.text() == "public")
                    });
                    if !param.property || !public {
                        continue;
                    }
                    let schema = match &param.ty {
                        Some(ty) => self.type_schema(&self.type_here(ty, &class.scope)),
                        None => unknown_schema(),
                    };
                    out.push((
                        param.pattern.text().to_owned(),
                        schema,
                        !param.optional && param.default.is_none(),
                    ));
                }
            }
        }
        out
    }

    fn one_field(
        &self,
        class: &Rc<Class>,
        item: &Nd,
        name: String,
        marks: &[(Val, u32)],
    ) -> Option<(String, Value, bool)> {
        let declared = item.field("type").and_then(|t| t.kids().first().cloned());
        if declared.as_ref().is_some_and(|t| t.is("function_type")) {
            return None;
        }
        let mut b = Built::new(match &declared {
            Some(ty) => self.type_schema(&self.type_here(ty, &class.scope)),
            None => match item.field("value") {
                // Without a type the first value shows it.
                Some(value) => self.schema_of(&self.eval(&value, &class.scope)),
                None => unknown_schema(),
            },
        });
        b.required = !item.has_token("?");
        // A value to start with: the field may be left out.
        if let Some(value) = item.field("value") {
            b.required = false;
            if let Some(val) = self.eval(&value, &class.scope).to_json() {
                if !val.is_null() && b.schema.get("$ref").is_none() {
                    b.set("default", val);
                }
            }
        }
        let mut name = name;
        for (mark, _) in marks {
            let (of, args) = match mark.as_call() {
                Some((of, args, _)) => (of.clone(), args.to_vec()),
                None => (mark.clone(), Vec::new()),
            };
            let Some((_, word)) = of.ext_name() else {
                continue;
            };
            let word = word.rsplit('.').next().unwrap_or(&word).to_owned();
            if matches!(word.as_str(), "ApiHideProperty" | "Exclude") {
                return None;
            }
            if word == "Expose" {
                if let Some(Val::Str(public)) = args.first().and_then(|a| a.entry("name")) {
                    name = public.to_string();
                }
                continue;
            }
            if let Some(Val::Str(public)) = self.property_mark(&mut b, &word, &args) {
                name = public.to_string();
            }
        }
        Some((name, b.schema, b.required))
    }

    /// What one decorator says about a field. Returns another name for it.
    fn property_mark(&self, b: &mut Built, word: &str, args: &[Val]) -> Option<Val> {
        let first = args.first();
        let number = |i: usize| args.get(i).and_then(Val::to_json).filter(Value::is_number);
        let each = args
            .iter()
            .any(|a| matches!(a.entry("each"), Some(Val::Bool(true))));
        // With each: true the rule is about the items.
        if each {
            let items = b
                .schema
                .get("items")
                .cloned()
                .unwrap_or_else(unknown_schema);
            let mut inner = Built::new(items);
            let plain: Vec<Val> = args
                .iter()
                .filter(|a| a.entry("each").is_none())
                .cloned()
                .collect();
            self.property_mark(&mut inner, word, &plain);
            b.schema = json!({"type": "array", "items": inner.schema});
            return None;
        }
        match word {
            "ApiProperty"
            | "ApiPropertyOptional"
            | "ApiResponseProperty"
            | "Property"
            | "property"
            | "Field" => {
                if word == "ApiPropertyOptional" {
                    b.required = false;
                }
                let options = first?;
                if let Some(schema) = self.type_of_val(options) {
                    if !is_json_schema(options) {
                        b.schema = schema;
                        return None;
                    }
                }
                self.property_options(b, options);
                return options.entry("name");
            }
            "IsOptional" | "Optional" => b.required = false,
            "IsDefined" | "IsNotEmpty" | "Required" => b.required = true,
            "IsString" => self.or_type(b, json!({"type": "string"})),
            "IsBoolean" => self.or_type(b, json!({"type": "boolean"})),
            "IsInt" => {
                if matches!(b.kind(), "" | "number") {
                    if is_unknown_schema(&b.schema) {
                        b.schema = json!({});
                    }
                    b.set("type", json!("integer"));
                }
            }
            "IsNumber" | "IsDecimal" => self.or_type(b, json!({"type": "number"})),
            "IsEmail" | "Email" => b.set("format", json!("email")),
            "IsUUID" => b.set("format", json!("uuid")),
            "IsUrl" | "IsURL" => b.set("format", json!("uri")),
            "IsDateString" | "IsISO8601" => b.set("format", json!("date-time")),
            "IsIP" => b.set("format", json!("ipv4")),
            "IsEnum" | "IsIn" | "Enum" => {
                let vals: Option<Vec<Value>> = match first? {
                    Val::Map(map) => map
                        .items
                        .borrow()
                        .iter()
                        .map(|(_, v)| v.to_json())
                        .collect(),
                    other => other.items().iter().map(Val::to_json).collect(),
                };
                if let Some(vals) = vals {
                    if b.schema.get("$ref").is_none() && !vals.is_empty() {
                        b.schema = enum_schema(vals);
                    }
                }
            }
            "Min" | "Minimum" => {
                if let Some(n) = number(0) {
                    b.set("minimum", n);
                }
            }
            "Max" | "Maximum" => {
                if let Some(n) = number(0) {
                    b.set("maximum", n);
                }
            }
            "IsPositive" => {
                b.set("minimum", json!(0));
                b.set("exclusiveMinimum", json!(true));
            }
            "MinLength" => {
                if let Some(n) = number(0) {
                    b.set("minLength", n);
                }
            }
            "MaxLength" => {
                if let Some(n) = number(0) {
                    b.set("maxLength", n);
                }
            }
            "Length" => {
                if let Some(n) = number(0) {
                    b.set("minLength", n);
                }
                if let Some(n) = number(1) {
                    b.set("maxLength", n);
                }
            }
            "Matches" | "Pattern" => {
                if let Some(Val::Regex(text)) = first {
                    b.set("pattern", json!(text.to_string()));
                }
            }
            "ArrayMinSize" => {
                if let Some(n) = number(0) {
                    b.set("minItems", n);
                }
            }
            "ArrayMaxSize" => {
                if let Some(n) = number(0) {
                    b.set("maxItems", n);
                }
            }
            "ArrayUnique" => b.set("uniqueItems", json!(true)),
            "ArrayNotEmpty" => b.set("minItems", json!(1)),
            // The class behind an interface or a plain array.
            "Type" | "CollectionOf" | "ArrayOf" => {
                let schema = self.type_of_val(first?)?;
                schema.get("$ref")?;
                if b.kind() == "array" {
                    let bare = b.schema.get("items").is_none_or(is_unknown_schema);
                    if bare {
                        b.set("items", schema);
                    }
                } else if is_unknown_schema(&b.schema) {
                    b.schema = schema;
                }
            }
            _ => {}
        }
        None
    }

    fn or_type(&self, b: &mut Built, schema: Value) {
        if is_unknown_schema(&b.schema) {
            b.schema = schema;
        }
    }

    /// The options of ApiProperty and of the parameter decorators.
    fn property_options(&self, b: &mut Built, options: &Val) {
        if let Some(schema) = options.entry("type").and_then(|t| match &t {
            // An object with its own properties.
            Val::Str(kind) if &**kind == "object" || &**kind == "array" => None,
            other => self.type_of_val(other),
        }) {
            b.schema = schema;
        } else if ["properties", "items", "oneOf", "anyOf", "allOf", "$ref"]
            .iter()
            .any(|k| options.entry(k).is_some())
        {
            b.schema = self.json_schema(options, 1);
        }
        if let Some(list) = options.entry("enum") {
            let list = match &list {
                Val::Func(func) => self.call_func(func, Vec::new(), None, None),
                other => other.clone(),
            };
            let vals: Option<Vec<Value>> = match &list {
                Val::Map(map) => map
                    .items
                    .borrow()
                    .iter()
                    .map(|(_, v)| v.to_json())
                    .collect(),
                other => other.items().iter().map(Val::to_json).collect(),
            };
            if let Some(vals) = vals.filter(|v| !v.is_empty()) {
                let schema = enum_schema(vals);
                let is_list = b.kind() == "array";
                b.schema = if is_list {
                    json!({"type": "array", "items": schema})
                } else {
                    schema
                };
            }
        }
        if matches!(options.entry("isArray"), Some(Val::Bool(true))) && b.kind() != "array" {
            b.schema = json!({"type": "array", "items": b.schema});
        }
        if let Some(Val::Bool(needed)) = options.entry("required") {
            b.required = needed;
        }
        if matches!(options.entry("nullable"), Some(Val::Bool(true))) {
            b.schema = nullable(b.schema.clone());
        }
        for key in [
            "description",
            "example",
            "default",
            "format",
            "minimum",
            "maximum",
            "minLength",
            "maxLength",
            "pattern",
            "minItems",
            "maxItems",
            "uniqueItems",
            "multipleOf",
            "readOnly",
            "writeOnly",
            "deprecated",
            "title",
        ] {
            if let Some(val) = options.entry(key).and_then(|v| v.to_json()) {
                if !val.is_null() {
                    b.set(key, val);
                }
            }
        }
    }

    /// Schema and required of a decorator's options, for parameters.
    pub fn option_schema(&self, options: &Val, start: Value) -> (Value, bool) {
        let mut b = Built::new(start);
        if let Some(schema) = options.entry("schema") {
            b.schema = self.json_schema(&schema, 1);
        }
        self.property_options(&mut b, options);
        (b.schema, b.required)
    }

    // ----- Values -----

    /// The schema of a value that is sent.
    pub fn schema_of(&self, val: &Val) -> Value {
        self.deeper(unknown_schema(), || self.schema_of_in(val))
    }

    fn schema_of_in(&self, val: &Val) -> Value {
        self.value_schema(val, 0)
    }

    pub fn value_schema(&self, val: &Val, depth: u32) -> Value {
        if depth > 12 {
            return unknown_schema();
        }
        if let Some(schema) = scalar_schema(val) {
            return schema;
        }
        self.deeper(unknown_schema(), || self.value_schema_in(val, depth))
    }

    fn value_schema_in(&self, val: &Val, depth: u32) -> Value {
        match val {
            Val::List(items) => {
                let parts: Vec<Value> = items
                    .borrow()
                    .iter()
                    .take(50)
                    .map(|v| self.value_schema(v, depth + 1))
                    .collect();
                json!({"type": "array", "items": union(parts)})
            }
            Val::Map(map) => {
                let items = map.items.borrow().clone();
                if items.is_empty() {
                    return if map.open.get() {
                        unknown_schema()
                    } else {
                        json!({"type": "object"})
                    };
                }
                let mut props = Vec::new();
                let mut required = Vec::new();
                let mut more = None;
                for (key, val) in items {
                    if matches!(val, Val::Func(_) | Val::Nothing) {
                        continue;
                    }
                    if key == super::eval::SAMPLE {
                        more = Some(self.value_schema(&val, depth + 1));
                        continue;
                    }
                    let absent = self.absent(&val);
                    let sometimes = match &val {
                        Val::OneOf(all) => all.iter().any(|v| matches!(v, Val::Nothing)),
                        _ => matches!(absent, Some(Val::Nothing)),
                    };
                    let mut schema = self.value_schema(&val, depth + 1);
                    if matches!(absent, Some(Val::Null)) {
                        schema = nullable(schema);
                    }
                    props.push((key.clone(), schema));
                    if !sometimes {
                        required.push(key);
                    }
                }
                let mut schema = object_schema(props, required);
                if let (Some(more), Some(whole)) = (more, schema.as_object_mut()) {
                    whole.insert("additionalProperties".to_owned(), more);
                } else if let (true, Some(whole)) = (map.open.get(), schema.as_object_mut()) {
                    whole.insert("additionalProperties".to_owned(), json!(true));
                }
                schema
            }
            Val::Inst(inst) => {
                let declared = self.class_schema(&inst.class);
                if !is_unknown_schema(&self.settled(&declared)) {
                    return declared;
                }
                let items = inst.props.borrow().clone();
                self.value_schema(&Val::map(items), depth + 1)
            }
            Val::OneOf(all) => {
                let mut parts: Vec<Value> = all
                    .iter()
                    .filter(|v| !matches!(v, Val::Nothing))
                    .map(|v| self.value_schema(v, depth + 1))
                    .collect();
                // An empty list beside one with items says nothing new.
                let is_list = |s: &Value| s.get("type") == Some(&json!("array"));
                let open = |s: &Value| is_list(s) && s.get("items").is_none_or(is_unknown_schema);
                if parts.iter().any(|p| is_list(p) && !open(p)) {
                    parts.retain(|p| !open(p));
                }
                union(parts)
            }
            Val::Sym(sym) => {
                if let Some(ty) = &sym.ty {
                    return self.type_schema(ty);
                }
                match &sym.kind {
                    SymKind::Http(Http::Field(slot, name)) => {
                        if let (Slot::Path, Some(cast)) = (slot, self.given_as(name)) {
                            return cast;
                        }
                        let text = format!("local:%text:{slot:?}:{name}");
                        if self.shared.borrow().contains_key(&text) {
                            return json!({"type": "string"});
                        }
                        let known = self
                            .records
                            .borrow()
                            .iter()
                            .rev()
                            .flat_map(|r| r.reads.iter())
                            .find(|r| r.slot == *slot && r.name == *name)
                            .map(|r| r.schema.clone());
                        match known {
                            Some(mut schema) if !is_unknown_schema(&schema) => {
                                if let Some(map) = schema.as_object_mut() {
                                    map.shift_remove("default");
                                }
                                schema
                            }
                            // Next to files there is only text.
                            _ if self.shared.borrow().contains_key("local:%multipart") => {
                                json!({"type": "string"})
                            }
                            // Outside the body everything is text.
                            _ if *slot != Slot::Body => json!({"type": "string"}),
                            _ => unknown_schema(),
                        }
                    }
                    SymKind::Http(Http::Body) => self
                        .records
                        .borrow()
                        .iter()
                        .rev()
                        .flat_map(|r| r.bodies.iter())
                        .next()
                        .map_or_else(unknown_schema, |b| b.schema.clone()),
                    SymKind::Env(_) | SymKind::Http(Http::Method | Http::Path) => {
                        json!({"type": "string"})
                    }
                    SymKind::Http(Http::Params) => {
                        let names = self.path_names();
                        let props = names
                            .iter()
                            .map(|n| {
                                (
                                    n.clone(),
                                    self.value_schema(&self.field(Slot::Path, n), depth + 1),
                                )
                            })
                            .collect();
                        // One that the address does not have is not in there.
                        let sure = names
                            .into_iter()
                            .filter(|n| {
                                let one = Val::http(Http::Field(Slot::Path, n.clone()));
                                self.absent(&one).is_none()
                            })
                            .collect();
                        object_schema(props, sure)
                    }
                    SymKind::Http(Http::Query | Http::Headers | Http::Cookies) => {
                        json!({"type": "object"})
                    }
                    SymKind::Call { of, args, .. } => match of.ext_name() {
                        Some(("%global", name)) if name == "JSON.stringify" => args
                            .first()
                            .map_or_else(unknown_schema, |a| self.value_schema(a, depth + 1)),
                        _ => unknown_schema(),
                    },
                    _ => unknown_schema(),
                }
            }
            _ => unknown_schema(),
        }
    }
}

/// Whether an object is JSON Schema rather than a table of fields.
pub(super) fn is_json_schema(val: &Val) -> bool {
    let Val::Map(map) = val else { return false };
    let is_type = match map.get("type") {
        Some(Val::Str(kind)) => matches!(
            &*kind.to_lowercase(),
            "object" | "string" | "number" | "integer" | "boolean" | "array" | "null" | "file"
        ),
        Some(Val::List(kinds)) => kinds.borrow().iter().all(|k| k.as_str().is_some()),
        _ => false,
    };
    is_type
        || matches!(map.get("properties"), Some(Val::Map(_)))
        || matches!(map.get("$ref"), Some(Val::Str(_)))
        || ["anyOf", "oneOf", "allOf"]
            .iter()
            .any(|k| matches!(map.get(k), Some(Val::List(_))))
        || matches!(map.get("enum"), Some(Val::List(_)))
        || matches!(map.get("format"), Some(Val::Str(_)))
        || map.get("const").is_some_and(|c| c.to_json().is_some())
}

fn global_type(name: &str) -> Option<Value> {
    Some(match name {
        "String" => json!({"type": "string"}),
        "Number" => json!({"type": "number"}),
        "Boolean" => json!({"type": "boolean"}),
        "BigInt" => json!({"type": "integer", "format": "int64"}),
        "Date" => json!({"type": "string", "format": "date-time"}),
        "Object" => json!({"type": "object"}),
        "Array" => json!({"type": "array", "items": unknown_schema()}),
        "Buffer" => json!({"type": "string", "format": "binary"}),
        _ => return None,
    })
}

fn bound_key(kind: &str, low: bool) -> &'static str {
    match (kind, low) {
        ("string", true) => "minLength",
        ("string", false) => "maxLength",
        ("array", true) => "minItems",
        ("array", false) => "maxItems",
        ("object", true) => "minProperties",
        ("object", false) => "maxProperties",
        (_, true) => "minimum",
        (_, false) => "maximum",
    }
}

fn key_names(schema: &Value) -> Built {
    let keys: Vec<Value> = schema
        .get("properties")
        .and_then(Value::as_object)
        .map(|p| p.keys().map(|k| json!(k)).collect())
        .unwrap_or_default();
    Built::new(enum_schema(keys))
}

/// Arktype's own notation, as far as it is plain.
fn ark_text(text: &str) -> Built {
    let text = text.trim();
    if text.contains('|') {
        let parts = text.split('|').map(|p| ark_text(p).schema).collect();
        return Built::new(union(parts));
    }
    if let Some(inner) = text.strip_suffix("[]") {
        let items = ark_text(inner.trim_matches(['(', ')'])).schema;
        return Built::new(json!({"type": "array", "items": items}));
    }
    if let Some(inner) = text.strip_prefix('\'').and_then(|t| t.strip_suffix('\'')) {
        return Built::new(json!({"type": "string", "enum": [inner]}));
    }
    let word: String = text
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '.')
        .collect();
    let mut b = Built::new(match word.as_str() {
        "string" => json!({"type": "string"}),
        "number" => json!({"type": "number"}),
        "number.integer" | "integer" => json!({"type": "integer"}),
        "boolean" | "true" | "false" => json!({"type": "boolean"}),
        "null" => json!({"nullable": true}),
        "Date" | "string.date" | "string.date.iso" => {
            json!({"type": "string", "format": "date-time"})
        }
        "string.email" | "email" => json!({"type": "string", "format": "email"}),
        "string.uuid" | "uuid" => json!({"type": "string", "format": "uuid"}),
        "string.url" | "url" => json!({"type": "string", "format": "uri"}),
        w if w.starts_with("string.") => json!({"type": "string"}),
        w if w.starts_with("number.") => json!({"type": "number"}),
        _ => return Built::new(unknown_schema()),
    });
    let rest = text[word.len()..].trim();
    for (sign, low, open) in [
        (">=", true, false),
        ("<=", false, false),
        (">", true, true),
        ("<", false, true),
    ] {
        if let Some(n) = rest
            .strip_prefix(sign)
            .and_then(|n| n.trim().parse::<i64>().ok())
        {
            let is_text = b.kind() == "string";
            // More than two characters are at least three.
            let n = match (is_text && open, low) {
                (true, true) => n + 1,
                (true, false) => n - 1,
                _ => n,
            };
            b.set(bound_key(b.kind(), low), json!(n));
            if open && !is_text {
                let key = if low {
                    "exclusiveMinimum"
                } else {
                    "exclusiveMaximum"
                };
                b.set(key, json!(true));
            }
            break;
        }
    }
    b
}
