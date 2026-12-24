//! Structural checks of an OpenAPI 3.0 document.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

use super::refs::resolve;
use super::METHODS;
use crate::text::path_shape;

/// Most problems reported at once.
const MAX_PROBLEMS: usize = 200;

struct Checker<'a> {
    spec: &'a Value,
    problems: Vec<String>,
}

/// What is wrong with a document; empty when it is valid.
pub fn validate(spec: &Value) -> Vec<String> {
    let mut check = Checker {
        spec,
        problems: Vec::new(),
    };
    check.document();
    check.problems
}

impl Checker<'_> {
    fn problem(&mut self, at: &str, what: &str) {
        if self.problems.len() < MAX_PROBLEMS {
            self.problems.push(format!("{at}: {what}"));
        }
    }

    fn document(&mut self) {
        let spec = self.spec;
        let Some(root) = spec.as_object() else {
            self.problem("document", "is not an object");
            return;
        };
        match root.get("openapi").and_then(Value::as_str) {
            Some(v) if v.starts_with("3.0.") => {}
            _ => self.problem("openapi", "must be a 3.0 version"),
        }
        for key in ["title", "version"] {
            if !spec["info"][key].is_string() {
                self.problem("info", &format!("needs a {key}"));
            }
        }
        self.components();
        let Some(paths) = root.get("paths").and_then(Value::as_object) else {
            self.problem("paths", "is missing");
            return;
        };
        let mut shapes: BTreeMap<String, &str> = BTreeMap::new();
        let mut ids: BTreeSet<&str> = BTreeSet::new();
        for (path, item) in paths {
            if path.starts_with("x-") {
                continue;
            }
            if !path.starts_with('/') {
                self.problem(path, "a path must start with /");
            }
            // A trailing slash makes another path.
            let slash = if path.len() > 1 && path.ends_with('/') {
                "/"
            } else {
                ""
            };
            let shape = format!("{}{slash}", path_shape(path));
            if let Some(other) = shapes.insert(shape, path) {
                self.problem(path, &format!("is the same path as {other}"));
            }
            let Some(item) = item.as_object() else {
                self.problem(path, "must be an object");
                continue;
            };
            let shared = item.get("parameters");
            for method in METHODS {
                let Some(op) = item.get(*method) else {
                    continue;
                };
                let at = format!("{} {path}", method.to_uppercase());
                let Some(op) = op.as_object() else {
                    self.problem(&at, "must be an object");
                    continue;
                };
                if let Some(id) = op.get("operationId") {
                    match id.as_str() {
                        Some(id) if ids.insert(id) => {}
                        Some(id) => self.problem(&at, &format!("operationId {id} is used twice")),
                        None => self.problem(&at, "operationId must be text"),
                    }
                }
                self.operation(&at, path, op, shared);
            }
        }
    }

    fn components(&mut self) {
        let spec = self.spec;
        let Some(components) = spec.get("components") else {
            return;
        };
        let Some(components) = components.as_object() else {
            self.problem("components", "must be an object");
            return;
        };
        for (section, entries) in components {
            if section.starts_with("x-") {
                continue;
            }
            let Some(entries) = entries.as_object() else {
                self.problem(&format!("components.{section}"), "must be an object");
                continue;
            };
            for (name, value) in entries {
                let at = format!("components.{section}.{name}");
                let fine = !name.is_empty()
                    && name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
                if !fine {
                    self.problem(&at, "has a name with characters that are not allowed");
                }
                match section.as_str() {
                    "schemas" => self.schema(&at, value, 0),
                    "parameters" => self.parameter(&at, value),
                    "responses" => self.response(&at, value),
                    "requestBodies" => self.body(&at, value),
                    "securitySchemes" => self.security_scheme(&at, value),
                    _ => {}
                }
            }
        }
    }

    fn security_scheme(&mut self, at: &str, scheme: &Value) {
        if self.reference(at, scheme) {
            return;
        }
        let has = |key: &str| scheme.get(key).is_some_and(Value::is_string);
        let fine = match scheme.get("type").and_then(Value::as_str) {
            Some("apiKey") => {
                has("name")
                    && matches!(
                        scheme.get("in").and_then(Value::as_str),
                        Some("header" | "query" | "cookie")
                    )
            }
            Some("http") => has("scheme"),
            Some("oauth2") => scheme.get("flows").is_some_and(Value::is_object),
            Some("openIdConnect") => has("openIdConnectUrl"),
            _ => false,
        };
        if !fine {
            self.problem(at, "is not a complete security scheme");
        }
    }

    /// True when the node is a reference, which is then checked.
    fn reference(&mut self, at: &str, node: &Value) -> bool {
        let Some(reference) = node.get("$ref") else {
            return false;
        };
        match reference.as_str() {
            Some(text) if resolve(self.spec, text).is_some() => {}
            Some(text) => self.problem(at, &format!("refers to {text}, which does not exist")),
            None => self.problem(at, "$ref must be text"),
        }
        true
    }

    fn operation(&mut self, at: &str, path: &str, op: &Map<String, Value>, shared: Option<&Value>) {
        let mut declared: BTreeMap<(String, String), ()> = BTreeMap::new();
        for (own, list) in [(false, shared), (true, op.get("parameters"))] {
            let Some(list) = list else { continue };
            let Some(list) = list.as_array() else {
                self.problem(at, "parameters must be a list");
                continue;
            };
            let mut seen = BTreeSet::new();
            for param in list {
                self.parameter(at, param);
                let param = follow(self.spec, param);
                let key = (
                    param["in"].as_str().unwrap_or("").to_owned(),
                    param["name"].as_str().unwrap_or("").to_owned(),
                );
                if !seen.insert(key.clone()) {
                    self.problem(at, &format!("parameter {} is listed twice", key.1));
                }
                let _ = own;
                declared.insert(key, ());
            }
        }
        let in_path = template_names(path);
        for name in &in_path {
            if !declared.contains_key(&("path".to_owned(), name.clone())) {
                self.problem(at, &format!("path parameter {name} is not described"));
            }
        }
        for (place, name) in declared.keys() {
            if place == "path" && !in_path.contains(name) {
                self.problem(at, &format!("path parameter {name} is not in the path"));
            }
        }
        if let Some(body) = op.get("requestBody") {
            self.body(at, body);
        }
        match op.get("responses").and_then(Value::as_object) {
            Some(responses) if responses.keys().any(|k| !k.starts_with("x-")) => {
                for (status, response) in responses {
                    if status.starts_with("x-") {
                        continue;
                    }
                    let digits: Vec<char> = status.chars().collect();
                    let fine = status == "default"
                        || (digits.len() == 3
                            && ('1'..='5').contains(&digits[0])
                            && (digits[1..].iter().all(char::is_ascii_digit)
                                || digits[1..] == ['X', 'X']));
                    if !fine {
                        self.problem(at, &format!("{status} is not a response status"));
                    }
                    self.response(&format!("{at} {status}"), response);
                }
            }
            _ => self.problem(at, "has no responses"),
        }
        if let Some(security) = op.get("security") {
            let Some(list) = security.as_array() else {
                self.problem(at, "security must be a list");
                return;
            };
            for name in list.iter().filter_map(Value::as_object).flat_map(Map::keys) {
                if self.spec["components"]["securitySchemes"]
                    .get(name)
                    .is_none()
                {
                    self.problem(at, &format!("security scheme {name} is not defined"));
                }
            }
        }
    }

    fn parameter(&mut self, at: &str, param: &Value) {
        if self.reference(at, param) {
            return;
        }
        let name = param["name"].as_str().unwrap_or("");
        if name.is_empty() {
            self.problem(at, "a parameter has no name");
        }
        let place = param["in"].as_str().unwrap_or("");
        if !matches!(place, "path" | "query" | "header" | "cookie") {
            self.problem(at, &format!("parameter {name} has no valid place"));
        }
        if place == "path" && param.get("required") != Some(&Value::Bool(true)) {
            self.problem(at, &format!("path parameter {name} must be required"));
        }
        match (param.get("schema"), param.get("content")) {
            (Some(schema), _) => self.schema(&format!("{at} {name}"), schema, 0),
            (None, Some(content)) => self.content(at, content),
            (None, None) => self.problem(at, &format!("parameter {name} has no schema")),
        }
    }

    fn body(&mut self, at: &str, body: &Value) {
        if self.reference(at, body) {
            return;
        }
        match body.get("content") {
            Some(content) => self.content(&format!("{at} body"), content),
            None => self.problem(at, "requestBody has no content"),
        }
    }

    fn response(&mut self, at: &str, response: &Value) {
        if self.reference(at, response) {
            return;
        }
        if !response["description"].is_string() {
            self.problem(at, "a response needs a description");
        }
        if let Some(content) = response.get("content") {
            self.content(at, content);
        }
    }

    fn content(&mut self, at: &str, content: &Value) {
        let Some(map) = content.as_object() else {
            self.problem(at, "content must be an object");
            return;
        };
        for (mime, media) in map {
            if !mime.contains('/') {
                self.problem(at, &format!("{mime} is not a media type"));
            }
            if let Some(schema) = media.get("schema") {
                self.schema(&format!("{at} {mime}"), schema, 0);
            }
        }
    }

    fn schema(&mut self, at: &str, schema: &Value, depth: usize) {
        if depth > 60 {
            return;
        }
        let Some(map) = schema.as_object() else {
            self.problem(at, "a schema must be an object");
            return;
        };
        if self.reference(at, schema) {
            return;
        }
        if let Some(kind) = map.get("type") {
            let known = matches!(
                kind.as_str(),
                Some("string" | "number" | "integer" | "boolean" | "array" | "object")
            );
            if !known {
                self.problem(at, &format!("{kind} is not a type"));
            }
            if kind == "array" && !map.contains_key("items") {
                self.problem(at, "an array needs items");
            }
        }
        if map
            .get("enum")
            .is_some_and(|e| e.as_array().is_none_or(Vec::is_empty))
        {
            self.problem(at, "enum needs at least one value");
        }
        if let Some(required) = map.get("required") {
            let names: Option<Vec<&str>> = required
                .as_array()
                .map(|r| r.iter().map(|v| v.as_str().unwrap_or("")).collect());
            match names {
                Some(names)
                    if !names.is_empty()
                        && names.iter().collect::<BTreeSet<_>>().len() == names.len()
                        && !names.contains(&"") => {}
                _ => self.problem(at, "required must be a list of different names"),
            }
        }
        for key in ["allOf", "anyOf", "oneOf"] {
            if let Some(list) = map.get(key) {
                match list.as_array().filter(|l| !l.is_empty()) {
                    Some(list) => {
                        for item in list {
                            self.schema(at, item, depth + 1);
                        }
                    }
                    None => self.problem(at, &format!("{key} needs at least one schema")),
                }
            }
        }
        if let Some(properties) = map.get("properties") {
            match properties.as_object() {
                Some(properties) => {
                    for (name, property) in properties {
                        self.schema(&format!("{at}.{name}"), property, depth + 1);
                    }
                }
                None => self.problem(at, "properties must be an object"),
            }
        }
        for key in ["items", "not"] {
            if let Some(inner) = map.get(key) {
                self.schema(&format!("{at}.{key}"), inner, depth + 1);
            }
        }
        if let Some(extra) = map.get("additionalProperties").filter(|e| !e.is_boolean()) {
            self.schema(&format!("{at}.*"), extra, depth + 1);
        }
    }
}

/// The node, or what it refers to.
pub(super) fn follow<'a>(spec: &'a Value, node: &'a Value) -> &'a Value {
    node.get("$ref")
        .and_then(Value::as_str)
        .and_then(|r| resolve(spec, r))
        .unwrap_or(node)
}

/// Names between braces in a path template.
pub(crate) fn template_names(path: &str) -> Vec<String> {
    path.split('{')
        .skip(1)
        .filter_map(|part| part.split_once('}').map(|(name, _)| name.to_owned()))
        .collect()
}
