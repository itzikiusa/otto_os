//! Values read from a request: a parameter's type is often told only by what the
//! code turns its text into.

use serde_json::{json, Value};

use super::eval::{CallIn, Frame, Val, Vm, BODY, MAYBE, VALUE};
use super::handler::JSON;
use super::ir::Type;
use super::routes::{Dialect, Web};
use super::text::header_case;
use crate::model::Place;

/// The uploaded files of a form, or one of them, and the name of its field.
const UPLOADS: &str = "uploads";
const FIELD: &str = "upload field";
/// A property taken out of a JSON body that was read without a type.
const NODE: &str = "json field";

impl Web<'_> {
    /// The files of a form, whose fields show when the code picks them by name.
    pub fn uploads(&mut self) -> Val {
        if let Some(now) = self.now() {
            now.form();
        }
        Val::Host(UPLOADS, 0)
    }

    /// A field of a form that holds a file.
    pub fn upload(&mut self, name: Option<&Val>) {
        if let (Some(Val::Str(name)), Some(now)) = (name, self.now()) {
            let file = json!({"type": "string", "format": "binary"});
            now.form_field(name, file, false);
        }
    }

    /// Two values are compared.
    pub fn compared(&mut self, left: &Val, right: &Val) {
        for (a, b) in [(left, right), (right, left)] {
            self.credential(a);
            if matches!(b, Val::Host(FIELD, _)) {
                self.upload(Some(a));
            }
        }
    }

    /// `"Bearer"` or `"Bearer secret"` in the code tells the kind of login.
    pub fn credential(&mut self, val: &Val) {
        let (Val::Str(s), Some(now)) = (val, self.reads.last_mut()) else {
            return;
        };
        let lower = s.trim().to_ascii_lowercase();
        let mut words = lower.split_whitespace();
        if let (Some(kind @ ("bearer" | "basic")), _, None) =
            (words.next(), words.next(), words.next())
        {
            now.words.insert(kind.to_owned());
        }
    }

    /// Note a parameter the handler reads and give a value that stands for it.
    /// A name worked out at run time is only remarked.
    pub fn value(
        &mut self,
        place: Place,
        name: Option<&Val>,
        ty: Option<&Type>,
        required: bool,
    ) -> Val {
        let name = match (place, name) {
            (Place::Header, Some(v)) => header_name(v),
            (_, Some(Val::Str(s))) => Some(s.clone()),
            (_, Some(v @ Val::Obj(_))) => v.word(),
            _ => None,
        };
        let Some(name) = name else {
            if let Some(now) = self.now() {
                let note = format!(
                    "Reads a {} parameter whose name is worked out at run time.",
                    place.name()
                );
                if !now.notes.contains(&note) {
                    now.notes.push(note);
                }
            }
            return ty.map_or(Val::Typed(Type::plain("String")), |t| Val::Typed(t.clone()));
        };
        let schema = match ty {
            Some(t) => self.schemas.of(t),
            None => super::routes::text(),
        };
        self.values.push((Some(place), name.clone()));
        match place {
            Place::Header => self.header_read(&name, schema, required),
            Place::Cookie => self.cookie_read(&name, schema, required),
            _ => {
                if let Some(now) = self.now() {
                    now.param(place, &name, schema, required);
                }
            }
        }
        match ty {
            Some(t) if t.simple() != "String" => Val::Typed(t.clone()),
            None if !required => Val::Host(MAYBE, self.values.len() - 1),
            _ => Val::Host(VALUE, self.values.len() - 1),
        }
    }

    /// A parameter of the path, or of the query when the path has no such name.
    pub fn loose_value(&mut self, name: Option<&Val>, ty: Option<&Type>) -> Val {
        if let (Some(Val::Str(n)), Some(now)) = (name, self.now()) {
            now.loose.insert(n.clone());
        }
        self.value(Place::Path, name, ty, false)
    }

    /// A field of a form the handler reads, and a value that stands for it.
    pub fn form_value(&mut self, name: Option<&Val>, ty: Option<&Type>) -> Val {
        let schema = match ty {
            Some(t) => self.schemas.of(t),
            None => super::routes::text(),
        };
        let given = ty.map_or_else(|| Type::plain("String"), Type::clone);
        let (Some(Val::Str(name)), Some(now)) = (name, self.reads.last_mut()) else {
            return Val::Typed(given);
        };
        now.form_field(name, schema, false);
        if ty.is_some() {
            return Val::Typed(given);
        }
        self.values.push((None, name.clone()));
        Val::Host(MAYBE, self.values.len() - 1)
    }

    /// The body is read as text or bytes; what it holds shows when it is parsed.
    pub fn raw_body(&mut self) -> Val {
        if let Some(now) = self.now() {
            now.body_unknown = true;
        }
        Val::Host(BODY, 0)
    }

    /// The body is a list; what is in it shows elsewhere, if at all.
    pub fn array_body(&mut self) {
        if let Some(now) = self.now() {
            let schema = json!({"type": "array", "items": crate::model::unknown_schema()});
            now.body(JSON, schema, true);
        }
    }

    /// One property of a JSON body; its type shows when it is used.
    fn json_node(&mut self, name: &str) -> Val {
        if let Some(now) = self.reads.last_mut() {
            now.json_field_seen(name);
        }
        self.values.push((None, name.to_owned()));
        Val::Host(NODE, self.values.len() - 1)
    }

    /// The property was used as this type.
    fn node_is(&mut self, id: usize, schema: Value) {
        let name = self.values.get(id).map(|(_, n)| n.clone());
        if let (Some(name), Some(now)) = (name, self.reads.last_mut()) {
            now.json_field(&name, schema);
        }
    }

    /// The body is read as this type.
    pub fn typed_body(&mut self, mime: &str, ty: &Type, required: bool) -> Val {
        let schema = self.schemas.of(ty);
        if let Some(now) = self.now() {
            now.body(mime, schema, required);
        }
        Val::Typed(ty.clone())
    }

    /// `(int)value` tells the type of the parameter the value came from.
    pub fn used_as(&mut self, val: &Val, ty: &Type) -> Option<Val> {
        let Val::Host(VALUE | MAYBE, id) = val else {
            return None;
        };
        let simple = super::schema::is_number(ty.simple())
            || matches!(
                ty.simple(),
                "bool" | "boolean" | "Boolean" | "Guid" | "DateTime"
            );
        if !simple {
            return None;
        }
        let schema = self.schemas.of(ty);
        self.retype(*id, schema);
        Some(Val::Typed(ty.clone()))
    }

    /// The value is used as this type, so the parameter has it.
    fn retype(&mut self, id: usize, schema: Value) {
        let Some((place, name)) = self.values.get(id).cloned() else {
            return;
        };
        if let Some(now) = self.now() {
            let Some(place) = place else {
                for body in &mut now.bodies {
                    if let Some(field) = body.schema.pointer_mut(&format!("/properties/{name}")) {
                        if *field == super::routes::text() {
                            field.clone_from(&schema);
                        }
                    }
                }
                return;
            };
            if let Some(p) = now
                .params
                .iter_mut()
                .find(|p| p.place == place && p.name == name)
            {
                if p.schema == super::routes::text() {
                    p.schema = schema;
                }
            }
        }
    }
}

/// The name of a header given as text or by a library's constant.
pub(crate) fn header_name(val: &Val) -> Option<String> {
    match val {
        Val::Str(s) => Some(s.clone()),
        Val::Sym(s) if !s.is_call => Some(header_case(&s.name)),
        // `HeaderNames.create("X-Trace-Id")`.
        Val::Sym(s) => match s.args.as_slice() {
            [(_, Val::Str(name))] => Some(name.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// The type a conversion function gives.
fn converts_to(name: &str) -> Option<&'static str> {
    Some(match name {
        "toInt" | "toIntOrNull" | "parseInt" | "intValue" | "asInt" | "ToInt32" => "int",
        "toLong" | "toLongOrNull" | "parseLong" | "longValue" | "asLong" | "ToInt64" => "long",
        "toDouble" | "toDoubleOrNull" | "parseDouble" | "doubleValue" | "ToDouble" => "double",
        "toFloat" | "toFloatOrNull" | "parseFloat" => "float",
        "toBoolean"
        | "toBooleanStrict"
        | "toBooleanStrictOrNull"
        | "parseBoolean"
        | "booleanValue"
        | "ToBoolean" => "boolean",
        "toBigDecimal" | "toBigDecimalOrNull" | "ToDecimal" => "BigDecimal",
        "toUUID" | "toUuid" | "fromString" => "UUID",
        _ => return None,
    })
}

/// The type a property of a JSON tree is read or tested as.
fn node_type(name: &str) -> Option<&'static str> {
    Some(match name {
        "asText" | "textValue" | "asString" | "stringValue" | "GetString" | "isTextual"
        | "isString" => "String",
        "asInt" | "intValue" | "GetInt32" | "isInt" | "getAsInt" => "int",
        "asLong" | "longValue" | "GetInt64" | "isLong" | "isIntegralNumber" | "getAsLong" => "long",
        "asDouble" | "doubleValue" | "GetDouble" | "isDouble" | "isNumber" | "getAsDouble" => {
            "double"
        }
        "decimalValue" | "GetDecimal" => "BigDecimal",
        "asBoolean" | "booleanValue" | "GetBoolean" | "isBoolean" | "getAsBoolean" => "boolean",
        "getAsString" => "String",
        _ => return None,
    })
}

/// Calls on a property of a JSON tree.
fn node_call(w: &mut Web<'_>, c: &CallIn<'_>, id: usize) -> Option<Val> {
    if let Some(ty) = node_type(c.name) {
        let ty = Type::plain(ty);
        let schema = w.schemas.of(&ty);
        w.node_is(id, schema);
        let test = c.name.starts_with("is");
        return Some(Val::Typed(if test { Type::plain("boolean") } else { ty }));
    }
    match c.name {
        // A property of the property: only that it is an object is known.
        "get" | "path" | "GetProperty" if c.str(0).is_some() => {
            w.node_is(id, json!({"type": "object"}));
            Some(Val::Unknown)
        }
        "isMissingNode" | "isNull" | "isEmpty" | "isArray" | "isObject" => {
            Some(Val::Typed(Type::plain("boolean")))
        }
        _ => None,
    }
}

/// Calls on the uploaded files of a form.
fn upload_call(w: &mut Web<'_>, vm: &Vm<'_>, kind: &str, c: &CallIn<'_>) -> Option<Val> {
    if kind == FIELD {
        if let ("equals" | "Equals" | "contentEquals" | "equalsIgnoreCase", Some(v)) =
            (c.name, c.arg(0))
        {
            w.upload(Some(v));
            return Some(Val::Typed(Type::plain("boolean")));
        }
        let same = c.name.starts_with("Trim") || c.name.starts_with("trim");
        return same.then_some(Val::Host(FIELD, 0));
    }
    if c.args.is_empty() {
        return Some(upload_member(c.name).unwrap_or(Val::Host(UPLOADS, 0)));
    }
    if c.name.to_ascii_lowercase().contains("field") && c.str(0).is_some() {
        return Some(w.form_value(c.arg(0), None));
    }
    // `files.getFile("photo")`, `parts.get("photo")`.
    if c.name.starts_with(['g', 'G']) || c.name.contains("ile") {
        w.upload(c.arg(0));
    }
    let mut last = Val::Host(UPLOADS, 0);
    for (_, v) in c.args.iter().filter(|(_, v)| v.is_fn()) {
        let given = vm.invoke(w, v, vec![(None, Val::Host(UPLOADS, 0))]);
        if matches!(c.name, "map" | "Select" | "let" | "flatMap" | "run") {
            last = given;
        }
    }
    Some(last)
}

/// What is known of one uploaded file.
fn upload_member(name: &str) -> Option<Val> {
    Some(match name {
        "name" | "getName" | "Name" | "Key" => Val::Host(FIELD, 0),
        "fileName"
        | "getFileName"
        | "filename"
        | "getFilename"
        | "FileName"
        | "uploadedFileName"
        | "contentType"
        | "getContentType"
        | "ContentType"
        | "submittedFileName"
        | "getSubmittedFileName"
        | "originalFilename"
        | "getOriginalFilename" => Val::Typed(Type::plain("String")),
        "size" | "getSize" | "length" | "Length" | "ContentLength" => {
            Val::Typed(Type::plain("long"))
        }
        "isEmpty" | "isPresent" | "Any" => Val::Typed(Type::plain("boolean")),
        _ => return None,
    })
}

/// Follows what is done with values of a request.
pub(crate) struct Values;

/// A setting the program reads itself while it starts, such as the `getProperty`
/// of Koin or `Configuration.GetValue<string>("Base:Path")`.
fn setting(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
    let reads = [
        "getProperty",
        "getPropertyOrNull",
        "getRequiredProperty",
        "getString",
        "GetValue",
    ];
    if !reads.contains(&c.name) || w.now().is_some() {
        return None;
    }
    // An object of the program has its own idea of what this means.
    if c.recv
        .is_some_and(|v| matches!(v, Val::Host(..) | Val::Obj(_) | Val::Map(_)))
    {
        return None;
    }
    if c.recv.is_none() && !vm.prog.functions(c.name, &frame.scope).is_empty() {
        return None;
    }
    let key = c.str(0)?.replace(':', ".");
    let file = &frame.scope.unit.file;
    vm.prog.config.get(file, &key).map(Val::Str)
}

impl Dialect for Values {
    fn packages(&self) -> &[&str] {
        &[]
    }

    fn triggers(&self) -> &[&str] {
        &[]
    }

    fn member(&self, _w: &mut Web<'_>, _vm: &Vm<'_>, recv: &Val, name: &str) -> Option<Val> {
        match recv {
            Val::Host(UPLOADS, _) => upload_member(name).or(Some(recv.clone())),
            Val::Host(VALUE | MAYBE, _) if matches!(name, "text" | "value") => Some(recv.clone()),
            _ => None,
        }
    }

    fn index(&self, w: &mut Web<'_>, _vm: &Vm<'_>, recv: &Val, at: &[Val]) -> Option<Val> {
        match (recv, at) {
            (Val::Host(BODY, _), [Val::Str(name)]) => Some(w.json_node(name)),
            (Val::Host(UPLOADS, _), [name @ Val::Str(_)]) => {
                w.upload(Some(name));
                Some(recv.clone())
            }
            _ => None,
        }
    }

    fn call(&self, w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
        if let Some(v) = setting(w, vm, frame, c) {
            return Some(v);
        }
        if let Some(Val::Host(kind @ (UPLOADS | FIELD), _)) = c.recv {
            return upload_call(w, vm, kind, c);
        }
        if let Some(Val::Host(kind @ (VALUE | MAYBE), id)) = c.recv {
            if let Some(ty) = converts_to(c.name) {
                let ty = Type::plain(ty);
                let schema = w.schemas.of(&ty);
                w.retype(*id, schema);
                return Some(Val::Typed(ty));
            }
            return match c.name {
                "get" | "orElse" | "getOrDefault" | "value" | "toString" | "ToString"
                | "lowercase" | "uppercase" | "toLowerCase" | "toUpperCase" | "orElseGet"
                | "asString" | "ifBlank" | "ifEmpty" | "orEmpty" | "orElseThrow" => {
                    Some(Val::Host(VALUE, *id))
                }
                "getOrNull" | "trim" | "Trim" | "removePrefix" | "check" | "allowNullable"
                | "replace" | "substring" => Some(Val::Host(kind, *id)),
                _ => None,
            };
        }
        if let Some(Val::Host(NODE, id)) = c.recv {
            return node_call(w, c, *id);
        }
        // `mapper.readTree(body).get("name")`.
        if let (Some(Val::Host(BODY, _)), "get" | "path" | "GetProperty", Some(name)) =
            (c.recv, c.name, c.str(0))
        {
            return Some(w.json_node(name));
        }
        // `ctx.body().asJsonObject().getString("name")`.
        if let (Some(Val::Host(BODY, _)), Some(name)) = (c.recv, c.str(0)) {
            let schema = match c.name {
                "getString" | "optString" => Some("String"),
                "getInteger" | "getInt" | "optInt" => Some("int"),
                "getLong" | "optLong" => Some("long"),
                "getDouble" | "optDouble" => Some("double"),
                "getFloat" => Some("float"),
                "getBoolean" | "optBoolean" => Some("boolean"),
                "getJsonObject" | "getJSONObject" => Some("JsonObject"),
                "getJsonArray" | "getJSONArray" => Some("JsonArray"),
                "getInstant" => Some("Instant"),
                _ => None,
            };
            if let Some(ty) = schema.map(Type::plain) {
                let schema = w.schemas.of(&ty);
                if let Some(now) = w.now() {
                    now.json_field(name, schema);
                }
                return Some(Val::Typed(ty));
            }
        }
        if let (Some(Val::Host(BODY, _)), "asJsonArray", true) = (c.recv, c.name, c.args.is_empty())
        {
            w.array_body();
            return Some(Val::Host(BODY, 0));
        }
        if matches!(c.recv, Some(Val::Host(BODY, _)))
            && matches!(
                c.name,
                "asJsonObject"
                    | "asString"
                    | "buffer"
                    | "toJsonObject"
                    | "toString"
                    | "toByteArray"
                    | "bufferedReader"
                    | "readText"
                    | "decodeToString"
                    | "use"
            )
            && c.args.is_empty()
        {
            return Some(Val::Host(BODY, 0));
        }
        // `gson.fromJson(body, Order.class)`, `Json.decodeFromString<Order>(body)`.
        let holds_body = |v: Option<&Val>| matches!(v, Some(Val::Host(BODY, _)));
        if c.args.iter().any(|(_, v)| holds_body(Some(v))) || holds_body(c.recv) {
            let by_function = c
                .recv
                .is_some_and(|r| !matches!(r, Val::Obj(_) | Val::Typed(_)))
                || matches!(
                    c.name,
                    "fromJson"
                        | "readValue"
                        | "decodeFromString"
                        | "parseObject"
                        | "Deserialize"
                        | "DeserializeObject"
                        | "DeserializeAsync"
                        | "convertValue"
                );
            let ty = c.given_type().filter(|_| by_function)?;
            return Some(w.typed_body(JSON, &ty, true));
        }
        // `Integer.parseInt(x)`, `UUID.fromString(x)`, `Status.valueOf(x)`.
        let id = c.args.iter().find_map(|(_, v)| match v {
            Val::Host(VALUE | MAYBE, id) => Some(*id),
            _ => None,
        })?;
        let owner = match c.recv? {
            Val::Sym(s) if !s.is_call => Type::plain(&s.name),
            Val::Type(t) => t.clone(),
            _ => return None,
        };
        let known = vm.prog.class(&owner.name);
        if known.is_some_and(|k| k.kind != super::ir::Kind::Enum) {
            return None;
        }
        let ty = match c.name {
            "valueOf" | "parse" | "Parse" | "TryParse" | "fromString" | "of" | "decode" => owner,
            // `Convert.ToInt32(x)`.
            other if owner.simple() == "Convert" => Type::plain(converts_to(other)?),
            other if converts_to(other).is_some() => owner,
            _ => return None,
        };
        let schema = w.schemas.of(&ty);
        if crate::model::is_unknown_schema(&schema) {
            return None;
        }
        w.retype(id, schema);
        Some(Val::Typed(ty))
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::super::eval::Sym;
    use super::*;

    #[test]
    fn header_constants_become_header_names() {
        let name = |text: &str| {
            header_name(&Val::Sym(Rc::new(Sym {
                name: text.to_owned(),
                recv: None,
                args: Vec::new(),
                types: Vec::new(),
                is_call: false,
                line: 1,
            })))
        };
        assert_eq!(name("X_REQUEST_ID").as_deref(), Some("X-Request-Id"));
        assert_eq!(name("ContentType").as_deref(), Some("Content-Type"));
    }
}
