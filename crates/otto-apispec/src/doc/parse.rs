//! Reads JSON or YAML, OpenAPI 3.x or Swagger 2, into OpenAPI 3.0.3.

use serde_json::{json, Map, Value};

use crate::ReadError;

/// Parse a spec and bring it to OpenAPI 3.0.3.
pub fn parse_spec(text: &str) -> Result<Value, ReadError> {
    let doc = parse_document(text)?;
    if !doc.is_object() {
        return Err(ReadError::Spec(
            "the file does not hold an object".to_owned(),
        ));
    }
    let version = |key: &str| match doc.get(key) {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    };
    let mut doc = if let Some(version) = version("openapi") {
        if !version.starts_with('3') {
            return Err(ReadError::Spec(format!(
                "version {version} is not supported"
            )));
        }
        doc
    } else if let Some(version) = version("swagger") {
        if !version.starts_with('2') {
            return Err(ReadError::Spec(format!(
                "Swagger {version} is not supported"
            )));
        }
        from_swagger2(doc)
    } else {
        return Err(ReadError::Spec(
            "it has no \"openapi\" or \"swagger\" version".to_owned(),
        ));
    };
    to_3_0(&mut doc, "");
    let Some(root) = doc.as_object_mut() else {
        return Err(ReadError::Spec(
            "the file does not hold an object".to_owned(),
        ));
    };
    root.insert("openapi".to_owned(), json!("3.0.3"));
    root.shift_remove("jsonSchemaDialect");
    if let Some(hooks) = root.shift_remove("webhooks") {
        root.insert("x-webhooks".to_owned(), hooks);
    }
    if !root.get("paths").is_some_and(Value::is_object) {
        root.insert("paths".to_owned(), json!({}));
    }
    if !root.get("info").is_some_and(Value::is_object) {
        root.insert("info".to_owned(), json!({}));
    }
    if let Some(info) = root.get_mut("info").and_then(Value::as_object_mut) {
        for (key, default) in [("title", "API"), ("version", "0.0.0")] {
            match info.get(key) {
                Some(Value::String(_)) => {}
                Some(Value::Number(n)) => {
                    let text = n.to_string();
                    info.insert(key.to_owned(), json!(text));
                }
                _ => {
                    info.insert(key.to_owned(), json!(default));
                }
            }
        }
        info.shift_remove("summary");
        if let Some(license) = info.get_mut("license").and_then(Value::as_object_mut) {
            license.shift_remove("identifier");
        }
    }
    Ok(doc)
}

/// Whether lists and objects in brackets lie in each other deeper than the
/// parsers go. They say so as well, but YAML only after minutes. A bracket
/// inside a text rarely stands where a value begins, and does not count then.
fn nests_too_deeply(text: &str) -> bool {
    const MOST: usize = 500;
    let mut depth = 0usize;
    let mut before = b':';
    for c in text.bytes() {
        match c {
            b' ' | b'\t' | b'\r' | b'\n' => continue,
            b'[' | b'{' if matches!(before, b':' | b',' | b'-' | b'[' | b'{') => depth += 1,
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth > MOST {
            return true;
        }
        before = c;
    }
    false
}

/// JSON or YAML text as a JSON value.
pub(crate) fn parse_document(text: &str) -> Result<Value, ReadError> {
    let text = text.trim_start_matches('\u{feff}');
    if nests_too_deeply(text) {
        return Err(ReadError::Spec("it nests too deeply".to_owned()));
    }
    if text.trim_start().starts_with('{') {
        if let Ok(value) = serde_json::from_str(text) {
            return Ok(value);
        }
    }
    let mut value: serde_yaml::Value =
        serde_yaml::from_str(text).map_err(|e| ReadError::Spec(e.to_string()))?;
    // `<<: *base`; a malformed merge stays an ordinary key.
    let _ = value.apply_merge();
    Ok(to_json(value))
}

/// YAML allows keys JSON does not, such as the numbers of response statuses.
fn to_json(value: serde_yaml::Value) -> Value {
    match value {
        serde_yaml::Value::Null => Value::Null,
        serde_yaml::Value::Bool(b) => Value::Bool(b),
        serde_yaml::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                json!(i)
            } else if let Some(u) = n.as_u64() {
                json!(u)
            } else {
                n.as_f64().map_or(Value::Null, |f| json!(f))
            }
        }
        serde_yaml::Value::String(s) => Value::String(s),
        serde_yaml::Value::Sequence(items) => {
            Value::Array(items.into_iter().map(to_json).collect())
        }
        serde_yaml::Value::Mapping(map) => {
            let mut out = Map::new();
            for (key, value) in map {
                let key = match to_json(key) {
                    Value::String(s) => s,
                    other => other.to_string(),
                };
                out.insert(key, to_json(value));
            }
            Value::Object(out)
        }
        serde_yaml::Value::Tagged(tagged) => to_json(tagged.value),
    }
}

/// Rewrite what OpenAPI 3.1 writes differently. `within` is the key above.
fn to_3_0(node: &mut Value, within: &str) {
    match node {
        Value::Array(items) => {
            for item in items {
                to_3_0(item, "");
            }
        }
        Value::Object(map) => {
            // A map of names may hold one called `type` or `const`.
            let names = matches!(
                within,
                "properties" | "schemas" | "patternProperties" | "$defs" | "definitions"
            );
            if !names {
                schema_to_3_0(map);
            }
            for (key, value) in map.iter_mut() {
                if key.starts_with("x-")
                    || (!names
                        && matches!(key.as_str(), "example" | "examples" | "default" | "enum"))
                {
                    continue;
                }
                let schema_place = names
                    || matches!(
                        key.as_str(),
                        "schema" | "items" | "additionalProperties" | "not"
                    );
                if schema_place && key != "additionalProperties" && value.is_boolean() {
                    *value = json!({});
                }
                let next = if names { "" } else { key.as_str() };
                to_3_0(value, next);
            }
        }
        _ => {}
    }
}

fn schema_to_3_0(map: &mut Map<String, Value>) {
    if let Some(Value::Array(types)) = map.get("type").cloned() {
        let mut types: Vec<Value> = types.into_iter().filter(Value::is_string).collect();
        let before = types.len();
        types.retain(|t| t != "null");
        if types.len() < before {
            map.insert("nullable".to_owned(), json!(true));
        }
        map.shift_remove("type");
        match types.len() {
            0 => {}
            1 => {
                map.insert("type".to_owned(), types.remove(0));
            }
            _ => {
                let options: Vec<Value> = types.into_iter().map(|t| json!({"type": t})).collect();
                if !map.contains_key("anyOf") {
                    map.insert("anyOf".to_owned(), Value::Array(options));
                }
            }
        }
    } else if map.get("type") == Some(&json!("null")) {
        map.shift_remove("type");
        map.insert("nullable".to_owned(), json!(true));
    }
    for key in ["anyOf", "oneOf"] {
        let Some(Value::Array(options)) = map.get_mut(key) else {
            continue;
        };
        let before = options.len();
        options.retain(|o| o.get("type") != Some(&json!("null")));
        if options.len() < before {
            let only = (options.len() == 1).then(|| options[0].clone());
            map.insert("nullable".to_owned(), json!(true));
            if let Some(Value::Object(inner)) = only {
                map.shift_remove(key);
                if inner.contains_key("$ref") {
                    // Other keys next to `$ref` are ignored in 3.0.
                    map.insert("allOf".to_owned(), json!([inner]));
                } else {
                    for (k, v) in inner {
                        map.entry(k).or_insert(v);
                    }
                }
            }
        }
    }
    for (bound, flag) in [
        ("minimum", "exclusiveMinimum"),
        ("maximum", "exclusiveMaximum"),
    ] {
        if let Some(limit) = map.get(flag).filter(|v| v.is_number()).cloned() {
            map.insert(bound.to_owned(), limit);
            map.insert(flag.to_owned(), json!(true));
        }
    }
    let is_schema = map.contains_key("type")
        || map.contains_key("properties")
        || map.contains_key("anyOf")
        || map.contains_key("allOf");
    if let Some(value) = map.get("const").cloned() {
        // Under a schema `const` is a value; elsewhere it could be a name.
        if is_schema || map.len() == 1 || !value.is_object() {
            map.shift_remove("const");
            map.insert("enum".to_owned(), json!([value]));
        }
    }
    if is_schema {
        if let Some(Value::Array(examples)) = map.get("examples").cloned() {
            map.shift_remove("examples");
            if let Some(first) = examples.into_iter().next() {
                map.entry("example").or_insert(first);
            }
        }
        map.shift_remove("$schema");
        map.shift_remove("$id");
        map.shift_remove("$comment");
    }
}

fn from_swagger2(mut doc: Value) -> Value {
    rewrite_refs(&mut doc);
    let Some(root) = doc.as_object_mut() else {
        return doc;
    };
    root.shift_remove("swagger");
    let text = |v: Option<Value>| v.and_then(|v| v.as_str().map(str::to_owned));
    let host = text(root.shift_remove("host"));
    let base = text(root.shift_remove("basePath")).unwrap_or_default();
    let schemes = root.shift_remove("schemes");
    let base = base.trim_end_matches('/').to_owned();
    let url = match host {
        Some(host) => {
            let scheme = schemes
                .as_ref()
                .and_then(|s| s.get(0))
                .and_then(Value::as_str)
                .unwrap_or("https");
            format!("{scheme}://{host}{base}")
        }
        None if base.is_empty() => "/".to_owned(),
        None => base,
    };
    root.insert("servers".to_owned(), json!([{ "url": url }]));
    let consumes = mimes(root.shift_remove("consumes"));
    let produces = mimes(root.shift_remove("produces"));

    let mut components = Map::new();
    if let Some(schemas) = root.shift_remove("definitions") {
        components.insert("schemas".to_owned(), schemas);
    }
    let shared = root.shift_remove("parameters").unwrap_or_else(|| json!({}));
    let mut plain = Map::new();
    for (name, param) in shared.as_object().into_iter().flatten() {
        let place = param.get("in").and_then(Value::as_str).unwrap_or("");
        if place != "body" && place != "formData" {
            plain.insert(name.clone(), parameter(param));
        }
    }
    if !plain.is_empty() {
        components.insert("parameters".to_owned(), Value::Object(plain));
    }
    if let Some(Value::Object(responses)) = root.shift_remove("responses") {
        let out: Map<String, Value> = responses
            .into_iter()
            .map(|(k, v)| (k, response(&v, &produces)))
            .collect();
        components.insert("responses".to_owned(), Value::Object(out));
    }
    if let Some(Value::Object(defs)) = root.shift_remove("securityDefinitions") {
        let out: Map<String, Value> = defs.into_iter().map(|(k, v)| (k, scheme(v))).collect();
        components.insert("securitySchemes".to_owned(), Value::Object(out));
    }
    if let Some(paths) = root.get_mut("paths").and_then(Value::as_object_mut) {
        for item in paths.values_mut() {
            path_item(item, &shared, &consumes, &produces);
        }
    }
    root.insert("components".to_owned(), Value::Object(components));
    doc
}

fn mimes(value: Option<Value>) -> Vec<String> {
    let list: Vec<String> = value
        .as_ref()
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if list.is_empty() {
        vec!["application/json".to_owned()]
    } else {
        list
    }
}

fn rewrite_refs(node: &mut Value) {
    match node {
        Value::Array(items) => items.iter_mut().for_each(rewrite_refs),
        Value::Object(map) => {
            if let Some(Value::String(reference)) = map.get_mut("$ref") {
                for (old, new) in [
                    ("#/definitions/", "#/components/schemas/"),
                    ("#/parameters/", "#/components/parameters/"),
                    ("#/responses/", "#/components/responses/"),
                ] {
                    if let Some(rest) = reference.strip_prefix(old) {
                        *reference = format!("{new}{rest}");
                        break;
                    }
                }
            }
            map.values_mut().for_each(rewrite_refs);
        }
        _ => {}
    }
}

const SCHEMA_KEYS: &[&str] = &[
    "type",
    "format",
    "items",
    "default",
    "enum",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "minLength",
    "maxLength",
    "pattern",
    "minItems",
    "maxItems",
    "uniqueItems",
    "multipleOf",
];

fn schema_of(param: &Value) -> Value {
    if let Some(schema) = param.get("schema") {
        return schema.clone();
    }
    let mut out = Map::new();
    for key in SCHEMA_KEYS {
        if let Some(value) = param.get(*key) {
            out.insert((*key).to_owned(), value.clone());
        }
    }
    if out.get("type") == Some(&json!("file")) {
        out.insert("type".to_owned(), json!("string"));
        out.insert("format".to_owned(), json!("binary"));
    }
    Value::Object(out)
}

fn parameter(param: &Value) -> Value {
    if param.get("$ref").is_some() {
        return param.clone();
    }
    let mut out = Map::new();
    for (key, value) in param.as_object().into_iter().flatten() {
        if !SCHEMA_KEYS.contains(&key.as_str()) && key != "schema" && key != "collectionFormat" {
            out.insert(key.clone(), value.clone());
        }
    }
    out.insert("schema".to_owned(), schema_of(param));
    if param.get("type") == Some(&json!("array")) {
        let multi = param.get("collectionFormat") == Some(&json!("multi"));
        out.insert("explode".to_owned(), json!(multi));
    }
    Value::Object(out)
}

fn response(old: &Value, produces: &[String]) -> Value {
    if old.get("$ref").is_some() {
        return old.clone();
    }
    let mut out = old.as_object().cloned().unwrap_or_default();
    let examples = out.shift_remove("examples");
    if let Some(schema) = out.shift_remove("schema") {
        let schema = if schema.get("type") == Some(&json!("file")) {
            json!({"type": "string", "format": "binary"})
        } else {
            schema
        };
        let mut content = Map::new();
        for mime in produces {
            let mut media = json!({ "schema": schema });
            if let Some(example) = examples.as_ref().and_then(|e| e.get(mime)) {
                media["example"] = example.clone();
            }
            content.insert(mime.clone(), media);
        }
        out.insert("content".to_owned(), Value::Object(content));
    }
    if let Some(Value::Object(headers)) = out.get_mut("headers") {
        for header in headers.values_mut() {
            let description = header.get("description").cloned();
            let mut new = json!({ "schema": schema_of(header) });
            if let Some(description) = description {
                new["description"] = description;
            }
            *header = new;
        }
    }
    Value::Object(out)
}

fn scheme(old: Value) -> Value {
    match old.get("type").and_then(Value::as_str) {
        Some("basic") => json!({"type": "http", "scheme": "basic"}),
        Some("oauth2") => {
            let flow = old
                .get("flow")
                .and_then(Value::as_str)
                .unwrap_or("implicit");
            let name = match flow {
                "accessCode" => "authorizationCode",
                "application" => "clientCredentials",
                other => other,
            };
            let mut body = Map::new();
            for key in ["authorizationUrl", "tokenUrl"] {
                if let Some(url) = old.get(key) {
                    body.insert(key.to_owned(), url.clone());
                }
            }
            let scopes = old.get("scopes").cloned().unwrap_or_else(|| json!({}));
            body.insert("scopes".to_owned(), scopes);
            let mut flows = Map::new();
            flows.insert(name.to_owned(), Value::Object(body));
            json!({"type": "oauth2", "flows": flows})
        }
        _ => old,
    }
}

fn path_item(item: &mut Value, shared: &Value, consumes: &[String], produces: &[String]) {
    let Some(map) = item.as_object_mut() else {
        return;
    };
    let common: Vec<Value> = map
        .shift_remove("parameters")
        .and_then(|p| p.as_array().cloned())
        .unwrap_or_default();
    let mut kept = Vec::new();
    let mut moved = Vec::new();
    for param in common {
        if in_body(&param, shared) {
            moved.push(param);
        } else {
            kept.push(parameter(&param));
        }
    }
    if !kept.is_empty() {
        map.insert("parameters".to_owned(), Value::Array(kept));
    }
    for method in super::METHODS {
        if let Some(op) = map.get_mut(*method).and_then(Value::as_object_mut) {
            operation(op, &moved, shared, consumes, produces);
        }
    }
}

/// The shared parameter behind a reference, or the parameter itself.
fn shared_parameter<'a>(param: &'a Value, shared: &'a Value) -> &'a Value {
    param
        .get("$ref")
        .and_then(Value::as_str)
        .and_then(|r| r.rsplit('/').next())
        .and_then(|name| shared.get(name))
        .unwrap_or(param)
}

fn in_body(param: &Value, shared: &Value) -> bool {
    matches!(
        shared_parameter(param, shared)
            .get("in")
            .and_then(Value::as_str),
        Some("body" | "formData")
    )
}

fn operation(
    op: &mut Map<String, Value>,
    moved: &[Value],
    shared: &Value,
    consumes: &[String],
    produces: &[String],
) {
    let consumes = op
        .shift_remove("consumes")
        .map_or_else(|| consumes.to_vec(), |c| mimes(Some(c)));
    let produces = op
        .shift_remove("produces")
        .map_or_else(|| produces.to_vec(), |p| mimes(Some(p)));
    op.shift_remove("schemes");
    let params: Vec<Value> = op
        .shift_remove("parameters")
        .and_then(|p| p.as_array().cloned())
        .unwrap_or_default();
    let mut kept = Vec::new();
    let mut body: Option<Value> = None;
    let mut fields: Vec<(String, Value)> = Vec::new();
    let mut required: Vec<String> = Vec::new();
    let mut has_file = false;
    for param in moved.iter().chain(&params) {
        if !in_body(param, shared) {
            kept.push(parameter(param));
            continue;
        }
        let param = shared_parameter(param, shared);
        let is_required = param.get("required") == Some(&json!(true));
        if param.get("in") == Some(&json!("body")) {
            let mut content = Map::new();
            for mime in &consumes {
                content.insert(mime.clone(), json!({ "schema": schema_of(param) }));
            }
            let mut new = json!({ "content": content, "required": is_required });
            if let Some(description) = param.get("description") {
                new["description"] = description.clone();
            }
            body = Some(new);
        } else {
            let name = param
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("field")
                .to_owned();
            has_file |= param.get("type") == Some(&json!("file"));
            if is_required {
                required.push(name.clone());
            }
            let mut schema = schema_of(param);
            if let Some(description) = param.get("description") {
                schema["description"] = description.clone();
            }
            fields.push((name, schema));
        }
    }
    if body.is_none() && !fields.is_empty() {
        let declared = consumes
            .iter()
            .find(|m| m.contains("form"))
            .map(String::as_str);
        let mime = if has_file {
            "multipart/form-data"
        } else {
            declared.unwrap_or("application/x-www-form-urlencoded")
        };
        let mut content = Map::new();
        let any = !required.is_empty();
        content.insert(
            mime.to_owned(),
            json!({ "schema": crate::model::object_schema(fields, required) }),
        );
        body = Some(json!({ "content": content, "required": any }));
    }
    if !kept.is_empty() {
        op.insert("parameters".to_owned(), Value::Array(kept));
    }
    if let Some(body) = body {
        op.insert("requestBody".to_owned(), body);
    }
    if let Some(Value::Object(responses)) = op.get_mut("responses") {
        for (key, value) in responses.iter_mut() {
            if !key.starts_with("x-") {
                *value = response(value, &produces);
            }
        }
    }
}
