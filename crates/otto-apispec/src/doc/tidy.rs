//! Repairs what specs written by hand often lack, so that the result is valid.
//! Nothing is added that says more than the document did.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Map, Value};

use super::refs::resolve;
use super::validate::{follow, template_names};
use super::METHODS;
use crate::model::{component_name, unknown_schema};

const TYPES: &[&str] = &["string", "number", "integer", "boolean", "array", "object"];

pub(crate) fn tidy(spec: &mut Value) {
    if !spec.get("paths").is_some_and(Value::is_object) {
        spec["paths"] = json!({});
    }
    component_names(spec);
    let whole = spec.clone();
    if let Some(components) = spec.get_mut("components").and_then(Value::as_object_mut) {
        for (section, entries) in components.iter_mut() {
            let Some(entries) = entries.as_object_mut() else {
                *entries = json!({});
                continue;
            };
            for value in entries.values_mut() {
                match section.as_str() {
                    "schemas" => schema(&whole, value, 0),
                    "parameters" => parameter(&whole, value),
                    "responses" => response(&whole, value),
                    "requestBodies" => body(&whole, value),
                    _ => {}
                }
            }
            if section == "securitySchemes" {
                entries.retain(|_, v| v.get("type").is_some_and(Value::is_string));
            }
        }
    }
    let schemes: BTreeSet<String> = spec["components"]["securitySchemes"]
        .as_object()
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    if spec["components"].is_null() {
        // Indexing above may not leave an empty value behind.
        if let Some(root) = spec.as_object_mut() {
            root.shift_remove("components");
        }
    }
    if let Some(list) = spec.get_mut("security").and_then(Value::as_array_mut) {
        known_security(list, &schemes);
    }
    let mut ids: BTreeSet<String> = BTreeSet::new();
    let Some(paths) = spec.get_mut("paths").and_then(Value::as_object_mut) else {
        return;
    };
    for (path, item) in paths.iter_mut() {
        if path.starts_with("x-") {
            continue;
        }
        if let Some(target) = item
            .get("$ref")
            .and_then(Value::as_str)
            .and_then(|r| resolve(&whole, r))
        {
            *item = target.clone();
        }
        let Some(map) = item.as_object_mut() else {
            *item = json!({});
            continue;
        };
        let names = template_names(path);
        if let Some(shared) = map.get_mut("parameters") {
            parameters(&whole, shared, &names);
        }
        let shared: Vec<String> = path_names(&whole, map.get("parameters"));
        for method in METHODS {
            let Some(op) = map.get_mut(*method) else {
                continue;
            };
            let Some(op) = op.as_object_mut() else {
                *op = json!({"responses": {"default": {"description": "Not described."}}});
                continue;
            };
            operation(&whole, op, &names, &shared);
            if let Some(list) = op.get_mut("security").and_then(Value::as_array_mut) {
                known_security(list, &schemes);
            }
            if let Some(id) = op.get("operationId").cloned() {
                let base = match id {
                    Value::String(s) => s,
                    other => other.to_string(),
                };
                let mut id = base.clone();
                let mut n = 2;
                while !ids.insert(id.clone()) {
                    id = format!("{base}_{n}");
                    n += 1;
                }
                op.insert("operationId".to_owned(), json!(id));
            }
        }
    }
}

/// Requirements that name a scheme nobody defined cannot be kept.
fn known_security(list: &mut Vec<Value>, schemes: &BTreeSet<String>) {
    list.retain(|entry| {
        entry
            .as_object()
            .is_some_and(|e| e.keys().all(|k| schemes.contains(k)))
    });
}

/// Give components names that are allowed, and correct what refers to them.
fn component_names(spec: &mut Value) {
    let mut renamed: BTreeMap<String, String> = BTreeMap::new();
    let Some(components) = spec.get_mut("components").and_then(Value::as_object_mut) else {
        return;
    };
    for (section, entries) in components.iter_mut() {
        let Some(entries) = entries.as_object_mut() else {
            continue;
        };
        let names: Vec<String> = entries.keys().cloned().collect();
        for name in names {
            let clean = component_name(&name);
            if clean == name {
                continue;
            }
            let mut chosen = clean.clone();
            let mut n = 2;
            while entries.contains_key(&chosen) {
                chosen = format!("{clean}_{n}");
                n += 1;
            }
            if let Some(value) = entries.shift_remove(&name) {
                entries.insert(chosen.clone(), value);
            }
            let escaped = name.replace('~', "~0").replace('/', "~1");
            for old in [name.clone(), escaped] {
                renamed.insert(
                    format!("#/components/{section}/{old}"),
                    format!("#/components/{section}/{chosen}"),
                );
            }
        }
    }
    if !renamed.is_empty() {
        rename(spec, &renamed);
    }
}

fn rename(node: &mut Value, names: &BTreeMap<String, String>) {
    match node {
        Value::Object(map) => {
            if let Some(Value::String(reference)) = map.get_mut("$ref") {
                let plain = reference
                    .replace("%7B", "{")
                    .replace("%7D", "}")
                    .replace("%5B", "[")
                    .replace("%5D", "]")
                    .replace("%20", " ");
                if let Some(new) = names.get(reference.as_str()).or_else(|| names.get(&plain)) {
                    *reference = new.clone();
                }
            }
            map.values_mut().for_each(|v| rename(v, names));
        }
        Value::Array(items) => items.iter_mut().for_each(|v| rename(v, names)),
        _ => {}
    }
}

fn dangling(whole: &Value, node: &Value) -> bool {
    match node.get("$ref") {
        Some(Value::String(reference)) => resolve(whole, reference).is_none(),
        Some(_) => true,
        None => false,
    }
}

fn path_names(whole: &Value, list: Option<&Value>) -> Vec<String> {
    list.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|p| follow(whole, p))
        .filter(|p| p["in"] == "path")
        .filter_map(|p| p["name"].as_str().map(str::to_owned))
        .collect()
}

/// Repair a list of parameters and drop the ones that cannot be used.
fn parameters(whole: &Value, list: &mut Value, names: &[String]) {
    let Some(items) = list.as_array_mut() else {
        *list = json!([]);
        return;
    };
    let mut seen = BTreeSet::new();
    items.retain(|param| {
        if dangling(whole, param) {
            return false;
        }
        let param = follow(whole, param);
        let place = param["in"].as_str().unwrap_or("").to_owned();
        let name = param["name"].as_str().unwrap_or("").to_owned();
        !name.is_empty()
            && matches!(place.as_str(), "path" | "query" | "header" | "cookie")
            && (place != "path" || names.contains(&name))
            && seen.insert((place, name))
    });
    for param in items {
        parameter(whole, param);
    }
}

fn parameter(whole: &Value, param: &mut Value) {
    if param.get("$ref").is_some() {
        return;
    }
    let Some(map) = param.as_object_mut() else {
        return;
    };
    if map.get("in") == Some(&json!("path")) {
        map.insert("required".to_owned(), json!(true));
    }
    if !map.contains_key("schema") && !map.contains_key("content") {
        map.insert("schema".to_owned(), json!({}));
    }
    if let Some(inner) = map.get_mut("schema") {
        schema(whole, inner, 0);
    }
}

fn operation(whole: &Value, op: &mut Map<String, Value>, names: &[String], shared: &[String]) {
    let mut list = op.shift_remove("parameters").unwrap_or_else(|| json!([]));
    parameters(whole, &mut list, names);
    let have = path_names(whole, Some(&list));
    if let Some(items) = list.as_array_mut() {
        for (i, name) in names.iter().enumerate() {
            if !have.contains(name) && !shared.contains(name) && !names[..i].contains(name) {
                items.push(json!({
                    "name": name, "in": "path", "required": true, "schema": {"type": "string"},
                }));
            }
        }
        if !items.is_empty() {
            op.insert("parameters".to_owned(), list);
        }
    }
    if let Some(request) = op.get_mut("requestBody") {
        if dangling(whole, request) {
            op.shift_remove("requestBody");
        } else {
            body(whole, request);
        }
    }
    let responses = op.entry("responses").or_insert_with(|| json!({}));
    if !responses.is_object() {
        *responses = json!({});
    }
    if let Some(map) = responses.as_object_mut() {
        map.retain(|status, _| {
            let digits = status.as_bytes();
            status == "default"
                || status.starts_with("x-")
                || (digits.len() == 3
                    && (b'1'..=b'5').contains(&digits[0])
                    && (digits[1..].iter().all(u8::is_ascii_digit) || &digits[1..] == b"XX"))
        });
        for value in map.values_mut() {
            if dangling(whole, value) || !value.is_object() {
                *value = json!({"description": "Not described."});
            }
            response(whole, value);
        }
        if !map.keys().any(|k| !k.starts_with("x-")) {
            map.insert(
                "default".to_owned(),
                json!({"description": "Not described."}),
            );
        }
    }
}

fn body(whole: &Value, body: &mut Value) {
    if body.get("$ref").is_some() {
        return;
    }
    if !body.get("content").is_some_and(Value::is_object) {
        *body = json!({"content": {"application/json": {"schema": {}}}});
    }
    content(whole, &mut body["content"]);
}

fn response(whole: &Value, response: &mut Value) {
    if response.get("$ref").is_some() {
        return;
    }
    if !response.get("description").is_some_and(Value::is_string) {
        response["description"] = json!("Not described.");
    }
    if let Some(inner) = response.get_mut("content") {
        content(whole, inner);
    }
}

fn content(whole: &Value, content: &mut Value) {
    let Some(map) = content.as_object_mut() else {
        *content = json!({});
        return;
    };
    map.retain(|mime, _| mime.contains('/'));
    for media in map.values_mut() {
        if !media.is_object() {
            *media = json!({});
        }
        if let Some(inner) = media.get_mut("schema") {
            schema(whole, inner, 0);
        }
    }
}

fn schema(whole: &Value, node: &mut Value, depth: usize) {
    if depth > 60 {
        return;
    }
    if !node.is_object() {
        *node = json!({});
    }
    if node.get("$ref").is_some() {
        if dangling(whole, node) {
            *node = unknown_schema();
        }
        return;
    }
    let Some(map) = node.as_object_mut() else {
        return;
    };
    let kind = map.get("type").and_then(Value::as_str).map(str::to_owned);
    match kind {
        Some(kind) if TYPES.contains(&kind.as_str()) => {
            if kind == "array" && !map.contains_key("items") {
                map.insert("items".to_owned(), json!({}));
            }
        }
        _ => {
            map.shift_remove("type");
        }
    }
    if map
        .get("enum")
        .is_some_and(|e| e.as_array().is_none_or(Vec::is_empty))
    {
        map.shift_remove("enum");
    }
    if let Some(required) = map.get("required") {
        // A property's own `required: true` belongs to older drafts.
        let mut names: Vec<String> = Vec::new();
        for name in required.as_array().into_iter().flatten() {
            if let Some(name) = name.as_str().filter(|n| !n.is_empty()) {
                if !names.iter().any(|n| n == name) {
                    names.push(name.to_owned());
                }
            }
        }
        if names.is_empty() {
            map.shift_remove("required");
        } else {
            map.insert("required".to_owned(), json!(names));
        }
    }
    for key in ["allOf", "anyOf", "oneOf"] {
        let empty = match map.get_mut(key) {
            Some(Value::Array(list)) if !list.is_empty() => {
                for item in list {
                    schema(whole, item, depth + 1);
                }
                false
            }
            Some(_) => true,
            None => false,
        };
        if empty {
            map.shift_remove(key);
        }
    }
    match map.get_mut("properties") {
        Some(Value::Object(properties)) => {
            for value in properties.values_mut() {
                schema(whole, value, depth + 1);
            }
        }
        Some(_) => {
            map.shift_remove("properties");
        }
        None => {}
    }
    for key in ["items", "not"] {
        if let Some(inner) = map.get_mut(key) {
            schema(whole, inner, depth + 1);
        }
    }
    if let Some(extra) = map.get_mut("additionalProperties") {
        if !extra.is_boolean() {
            schema(whole, extra, depth + 1);
        }
    }
}
