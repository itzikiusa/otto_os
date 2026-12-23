//! A spec's operation as the saved request a person would have written: the
//! address behind a variable, parameters, login, an example body and notes.
//! Pure: nothing is read or stored here.

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::spec::{
    item_of, json_media, media_example, op_key, operation, operations, split_key, success_response,
    Operation,
};
use crate::types::{ImportedCollection, ImportedRequest, PlannedVar};

/// The variable names of one repository's requests. They carry its name, so
/// two services fit in one environment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Naming {
    pub slug: String,
}

impl Naming {
    /// `orders-service` → `orders_service`.
    pub fn new(name: &str) -> Self {
        let mut slug = String::new();
        for c in name.chars() {
            if c.is_ascii_alphanumeric() {
                slug.push(c.to_ascii_lowercase());
            } else if !slug.ends_with('_') && !slug.is_empty() {
                slug.push('_');
            }
        }
        let slug = slug.trim_matches('_').to_string();
        Self {
            slug: if slug.is_empty() { "api".into() } else { slug },
        }
    }
    pub fn url(&self) -> String {
        format!("{}_url", self.slug)
    }
    pub fn token(&self) -> String {
        format!("{}_token", self.slug)
    }
    pub fn user(&self) -> String {
        format!("{}_user", self.slug)
    }
    pub fn password(&self) -> String {
        format!("{}_password", self.slug)
    }
    pub fn api_key(&self) -> String {
        format!("{}_api_key", self.slug)
    }
}

/// What Otto wrote into a request, kept beside it: an update compares the
/// request with this to know what the person changed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Generated {
    pub name: String,
    pub method: String,
    pub url: String,
    pub headers: Value,
    pub query: Value,
    pub body_mode: String,
    pub body: String,
    pub auth: Value,
    pub docs: String,
}

fn var(name: &str) -> String {
    format!("{{{{{name}}}}}")
}

fn row(key: &str, value: String, enabled: bool) -> Value {
    json!({"key": key, "value": value, "enabled": enabled})
}

/// The request for `key`, or `None` when the spec has no such operation.
pub fn generate(spec: &Value, key: &str, names: &Naming) -> Option<Generated> {
    let op = operation(spec, key)?;
    let (method, path) = split_key(key)?;
    let item = item_of(spec, key)?;
    let mut parts = parts(spec, item, op);
    let auth = auth_for(spec, op, names);
    // A key sent as a header or query is the login's; never list it twice.
    if let Some(k) = auth.get("key").and_then(Value::as_str) {
        for rows in [&mut parts.headers, &mut parts.query] {
            rows.retain(|r| !r["key"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(k)));
        }
    }
    Some(Generated {
        name: op_name(op, &method, path),
        method: method.to_ascii_uppercase(),
        url: format!(
            "{}{}",
            var(&names.url()),
            path.replace('{', "{{").replace('}', "}}")
        ),
        headers: Value::Array(parts.headers),
        query: Value::Array(parts.query),
        body_mode: parts.body_mode,
        body: parts.body,
        auth,
        docs: docs(op),
    })
}

/// Parameters and body of an operation, as editor rows.
struct Parts {
    headers: Vec<Value>,
    query: Vec<Value>,
    body_mode: String,
    body: String,
}

fn parts(spec: &Value, item: &Value, op: &Value) -> Parts {
    let mut headers = Vec::new();
    let mut query = Vec::new();
    for p in parameters(spec, item, op) {
        let name = p.get("name").and_then(Value::as_str).unwrap_or("");
        let required = p.get("required").and_then(Value::as_bool) == Some(true);
        match p.get("in").and_then(Value::as_str) {
            Some("query") => query.push(row(name, param_value(spec, &p), required)),
            // These three describe the exchange, not a header a person types.
            Some("header")
                if !["accept", "content-type", "authorization"]
                    .contains(&name.to_ascii_lowercase().as_str()) =>
            {
                headers.push(row(name, param_value(spec, &p), required))
            }
            _ => {}
        }
    }
    let (body_mode, body) = body_for(spec, op);
    if body_mode == "json" {
        headers.push(row("Content-Type", "application/json".into(), true));
    }
    Parts {
        headers,
        query,
        body_mode,
        body,
    }
}

/// The path item's parameters with the operation's own on top.
fn parameters(spec: &Value, item: &Value, op: &Value) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let id = |p: &Value| {
        (
            p.get("name").and_then(Value::as_str).map(str::to_string),
            p.get("in").and_then(Value::as_str).map(str::to_string),
        )
    };
    for source in [item, op] {
        let list = source.get("parameters").and_then(Value::as_array);
        for p in list.into_iter().flatten() {
            let p = otto_apispec::deref(spec, p);
            if p.get("name").and_then(Value::as_str).is_none() {
                continue;
            }
            match out.iter_mut().find(|o| id(o) == id(&p)) {
                Some(slot) => *slot = p,
                None => out.push(p),
            }
        }
    }
    out
}

/// A parameter's written example or default; empty when it has none, so the
/// person sees what to fill.
fn param_value(spec: &Value, p: &Value) -> String {
    let schema = p.get("schema").map(|s| otto_apispec::deref(spec, s));
    let from_schema = |k: &str| schema.as_ref().and_then(|s| s.get(k)).cloned();
    let v = p
        .get("example")
        .cloned()
        .or_else(|| media_example(p))
        .or_else(|| from_schema("example"))
        .or_else(|| from_schema("default"));
    match v {
        Some(Value::String(s)) => s,
        Some(Value::Null) | None => String::new(),
        Some(Value::Array(list)) => list.iter().map(plain).collect::<Vec<_>>().join(","),
        Some(other) => other.to_string(),
    }
}

fn plain(v: &Value) -> String {
    v.as_str().map_or_else(|| v.to_string(), str::to_string)
}

/// `(body mode, body text)` with an example that fits the schema.
fn body_for(spec: &Value, op: &Value) -> (String, String) {
    let none = || ("none".to_string(), String::new());
    let Some(body) = op.get("requestBody") else {
        return none();
    };
    let body = otto_apispec::deref(spec, body);
    let content = body.get("content");
    let example = |media: &Value| {
        media_example(media).unwrap_or_else(|| match media.get("schema") {
            Some(s) => otto_apispec::example_for(spec, s),
            None => json!({}),
        })
    };
    if let Some((_, media)) = json_media(content) {
        let text = serde_json::to_string_pretty(&example(media)).unwrap_or_default();
        return ("json".into(), text);
    }
    let Some(map) = content.and_then(Value::as_object) else {
        return none();
    };
    if let Some(media) = map.get("application/x-www-form-urlencoded") {
        let pairs: Vec<String> = fields(&example(media))
            .iter()
            .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
            .collect();
        return ("form".into(), pairs.join("&"));
    }
    if let Some(media) = map.get("multipart/form-data") {
        let schema = media.get("schema").map(|s| otto_apispec::deref(spec, s));
        let is_file = |k: &str| {
            schema
                .as_ref()
                .and_then(|s| s.pointer(&format!("/properties/{k}/format")))
                .and_then(Value::as_str)
                == Some("binary")
        };
        let rows: Vec<Value> = fields(&example(media))
            .into_iter()
            .map(|(k, v)| {
                if is_file(&k) {
                    json!({"key": k, "type": "file", "filename": "", "value": "", "missing_content": true})
                } else {
                    json!({"key": k, "type": "text", "value": v})
                }
            })
            .collect();
        return ("multipart".into(), Value::Array(rows).to_string());
    }
    match map.values().next() {
        Some(media) => ("raw".into(), plain(&example(media))),
        None => none(),
    }
}

fn fields(example: &Value) -> Vec<(String, String)> {
    example
        .as_object()
        .map(|o| o.iter().map(|(k, v)| (k.clone(), plain(v))).collect())
        .unwrap_or_default()
}

/// Percent-encoding for a form pair (the editor stores encoded pairs).
fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The login of an operation: its first requirement Otto can send. The value
/// is always a variable; nothing here ever holds a credential.
pub fn auth_for(spec: &Value, op: &Value, names: &Naming) -> Value {
    let none = json!({"type": "none"});
    let Some(reqs) = op
        .get("security")
        .or_else(|| spec.get("security"))
        .and_then(Value::as_array)
    else {
        return none;
    };
    let schemes = spec.pointer("/components/securitySchemes");
    for name in reqs
        .iter()
        .filter_map(Value::as_object)
        .flat_map(|r| r.keys())
    {
        let Some(s) = schemes.and_then(|s| s.get(name)) else {
            continue;
        };
        let s = otto_apispec::deref(spec, s);
        let text = |k: &str| s.get(k).and_then(Value::as_str).unwrap_or("");
        match text("type") {
            "http" if text("scheme").eq_ignore_ascii_case("basic") => {
                return json!({"type": "basic", "username": var(&names.user()), "password": var(&names.password())});
            }
            "http" | "oauth2" | "openIdConnect" => {
                return json!({"type": "bearer", "token": var(&names.token())});
            }
            "apiKey" if text("in") == "header" || text("in") == "query" => {
                return json!({"type": "api_key", "key": text("name"), "value": var(&names.api_key()), "in": text("in")});
            }
            _ => {}
        }
    }
    none
}

fn op_name(op: &Value, method: &str, path: &str) -> String {
    ["summary", "operationId"]
        .iter()
        .find_map(|k| op.get(*k).and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(|| op_key(method, path), str::to_string)
}

/// The request's notes: its description, what it answers for and its answers.
fn docs(op: &Value) -> String {
    let said = op.get("description").and_then(Value::as_str).unwrap_or("");
    let parts = [said.trim().to_string(), match_notes(op), response_notes(op)];
    let parts: Vec<String> = parts.into_iter().filter(|p| !p.is_empty()).collect();
    parts.join("\n\n")
}

/// Two routes can share a method and a path: this says which one it is.
fn match_notes(op: &Value) -> String {
    let demands = &op["x-otto-match"];
    let host = demands["host"].as_str();
    let mut lines: Vec<String> = host
        .map(|h| format!("Answers on the host `{h}`."))
        .into_iter()
        .collect();
    for (name, pattern) in demands["patterns"].as_object().into_iter().flatten() {
        // `*` only says that slashes may follow.
        if let Some(pattern) = pattern.as_str().filter(|p| *p != "*") {
            lines.push(format!("`{name}` has to match `{pattern}`."));
        }
    }
    lines.join("\n")
}

/// One line per described response, as it stands at the end of the notes.
pub fn response_notes(op: &Value) -> String {
    let lines: Vec<String> = op
        .get("responses")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(code, r)| {
            let d = r.get("description").and_then(Value::as_str)?.trim();
            (!d.is_empty()).then(|| format!("- `{code}` {d}"))
        })
        .collect();
    lines.join("\n")
}

/// The folder of an operation: its first tag, else the first word of its path
/// that says something (`/api/v1/orders/{id}` → orders).
pub fn folder(path: &str, op: &Value) -> Option<String> {
    if let Some(t) = op.pointer("/tags/0") {
        let t = plain(t);
        if !t.trim().is_empty() {
            return Some(t.trim().to_string());
        }
    }
    path.split('/')
        .find(|s| {
            let version = s.strip_prefix('v').is_some_and(|n| {
                !n.is_empty() && n.chars().all(|c| c.is_ascii_digit() || c == '.')
            });
            !s.is_empty() && !s.starts_with('{') && !version && *s != "api" && *s != "rest"
        })
        .map(str::to_string)
}

/// The first server address as a value for the URL variable: absolute, no
/// trailing slash, its own variables at their defaults. Empty when the spec
/// names only a path or nothing.
pub fn base_url(spec: &Value) -> String {
    let Some(server) = spec.pointer("/servers/0") else {
        return String::new();
    };
    let mut url = server
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    for (k, v) in server
        .get("variables")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        if let Some(d) = v.get("default") {
            url = url.replace(&format!("{{{k}}}"), &plain(d));
        }
    }
    let http = url.starts_with("http://") || url.starts_with("https://");
    if !http || url.contains('{') {
        return String::new();
    }
    url.trim_end_matches('/').to_string()
}

/// The variables the requests of `generated` use, the address first.
pub fn variables<'a>(
    names: &Naming,
    base_url: &str,
    generated: impl Iterator<Item = &'a Generated>,
) -> Vec<PlannedVar> {
    let mut out = vec![PlannedVar {
        name: names.url(),
        secret: false,
        value: base_url.to_string(),
    }];
    let mut add = |name: String, secret: bool| {
        if !out.iter().any(|v| v.name == name) {
            out.push(PlannedVar {
                name,
                secret,
                value: String::new(),
            });
        }
    };
    for g in generated {
        match g.auth.get("type").and_then(Value::as_str) {
            Some("bearer") => add(names.token(), true),
            Some("basic") => {
                add(names.user(), false);
                add(names.password(), true);
            }
            Some("api_key") => add(names.api_key(), true),
            _ => {}
        }
    }
    out
}

/// A document picked in the Import sheet as the requests it describes.
/// Addresses are written out (there is no repository to name a variable
/// after) and a login is left for the person, as the import always did.
pub fn import_draft(spec: &Value) -> ImportedCollection {
    let base = spec
        .pointer("/servers/0/url")
        .and_then(Value::as_str)
        .unwrap_or("");
    let base = crate::spec::without_userinfo(base).unwrap_or_else(|| base.to_string());
    let base = base.trim_end_matches('/');
    let requests = operations(spec)
        .into_iter()
        .filter(|o| o.method != "trace")
        .map(|o| {
            let Operation {
                method: m,
                path,
                item,
                op,
                ..
            } = o;
            let mut p = parts(spec, item, op);
            // The import never switched a parameter off.
            for r in p.headers.iter_mut().chain(p.query.iter_mut()) {
                r["enabled"] = Value::Bool(true);
            }
            let notes = docs(op);
            ImportedRequest {
                folder_path: op
                    .pointer("/tags/0")
                    .map(|t| vec![plain(t)])
                    .unwrap_or_default(),
                name: op_name(op, &m, path),
                method: m.to_ascii_uppercase(),
                url: format!("{base}{path}"),
                headers: Value::Array(p.headers),
                query: Value::Array(p.query),
                body_mode: p.body_mode,
                body: p.body,
                auth: json!({"type": "none"}),
                extras: (!notes.is_empty()).then(|| json!({"v": 1, "docs_md": notes})),
            }
        })
        .collect();
    let title = spec.pointer("/info/title").map(plain).unwrap_or_default();
    ImportedCollection {
        name: if title.trim().is_empty() {
            "OpenAPI Import".into()
        } else {
            title
        },
        format: "openapi".into(),
        requests,
    }
}

/// The names of an operation's body and answer (`NewOrder`, `Order list`).
pub fn labels(spec: &Value, op: &Value) -> (Option<String>, Option<String>) {
    let of = |holder: Option<&Value>| {
        let holder = holder?;
        // A referenced body or response keeps its schema's own name.
        let resolved = match holder.get("$ref") {
            Some(_) => otto_apispec::deref(spec, holder),
            None => holder.clone(),
        };
        let content = resolved.get("content")?;
        let media = json_media(Some(content))
            .map(|(_, m)| m)
            .or_else(|| content.as_object()?.values().next())?;
        crate::spec::schema_label(media.get("schema")?)
    };
    (
        of(op.get("requestBody")),
        of(success_response(op).map(|(_, r)| r)),
    )
}

/// The extras a generated request starts with.
pub fn extras(docs: &str) -> Option<Value> {
    if docs.is_empty() {
        return None;
    }
    let mut m = Map::new();
    m.insert("v".into(), json!(1));
    m.insert("docs_md".into(), json!(docs));
    Some(Value::Object(m))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> Value {
        json!({
            "openapi": "3.0.3",
            "info": {"title": "Orders", "version": "1"},
            "servers": [{"url": "https://{env}.example.com/", "variables": {"env": {"default": "staging"}}}],
            "security": [{"bearer": []}],
            "paths": {"/api/v1/orders/{id}": {
                "parameters": [{"name": "id", "in": "path", "required": true}],
                "get": {
                    "summary": "Get an order",
                    "parameters": [
                        {"$ref": "#/components/parameters/Expand"},
                        {"name": "X-Tenant", "in": "header", "required": true, "example": "eu"},
                        {"name": "Authorization", "in": "header"}
                    ],
                    "responses": {"200": {"description": "The order", "content": {"application/json": {
                        "schema": {"$ref": "#/components/schemas/Order"}}}}}
                },
                "put": {
                    "security": [{"key": []}],
                    "requestBody": {"content": {"application/json": {
                        "schema": {"$ref": "#/components/schemas/Order"}, "example": {"id": 7}}}},
                    "responses": {}
                }
            }},
            "components": {
                "parameters": {"Expand": {"name": "expand", "in": "query", "schema": {"type": "string", "default": "lines"}}},
                "schemas": {"Order": {"type": "object", "properties": {"id": {"type": "integer"}}}},
                "securitySchemes": {
                    "bearer": {"type": "http", "scheme": "bearer"},
                    "key": {"type": "apiKey", "in": "header", "name": "X-Key"}
                }
            }
        })
    }

    #[test]
    fn a_request_uses_variables_for_address_and_login() {
        let names = Naming::new("orders-service");
        let g = generate(&spec(), "GET /api/v1/orders/{id}", &names).unwrap();
        assert_eq!(g.url, "{{orders_service_url}}/api/v1/orders/{{id}}");
        assert_eq!(g.name, "Get an order");
        assert_eq!(
            g.auth,
            json!({"type": "bearer", "token": "{{orders_service_token}}"})
        );
        assert_eq!(
            g.headers,
            json!([{"key": "X-Tenant", "value": "eu", "enabled": true}])
        );
        assert_eq!(
            g.query,
            json!([{"key": "expand", "value": "lines", "enabled": false}])
        );
        assert_eq!(g.docs, "- `200` The order");
        assert_eq!(base_url(&spec()), "https://staging.example.com");
    }

    #[test]
    fn an_operation_login_beats_the_document_one() {
        let names = Naming::new("orders");
        let g = generate(&spec(), "PUT /api/v1/orders/{id}", &names).unwrap();
        assert_eq!(g.auth["type"], "api_key");
        assert_eq!(g.auth["key"], "X-Key");
        assert_eq!(
            (g.body_mode.as_str(), g.body.as_str()),
            ("json", "{\n  \"id\": 7\n}")
        );
        let vars = variables(&names, "", [&g].into_iter());
        assert_eq!(
            vars[1],
            PlannedVar {
                name: "orders_api_key".into(),
                secret: true,
                value: String::new()
            }
        );
    }

    #[test]
    fn folders_skip_versions_and_parameters() {
        let none = json!({});
        assert_eq!(folder("/api/v1/orders/{id}", &none).unwrap(), "orders");
        assert_eq!(folder("/{tenant}/users", &none).unwrap(), "users");
        assert_eq!(folder("/", &none), None);
        assert_eq!(
            folder("/x", &json!({"tags": ["Billing"]})).unwrap(),
            "Billing"
        );
        // A word that only starts like a version is a folder.
        assert_eq!(folder("/vouchers", &none).unwrap(), "vouchers");
    }

    #[test]
    fn labels_name_the_types() {
        let s = spec();
        let op = operation(&s, "GET /api/v1/orders/{id}").unwrap();
        assert_eq!(labels(&s, op), (None, Some("Order".into())));
    }

    #[test]
    fn an_import_follows_shared_parameters() {
        let d = import_draft(&spec());
        assert_eq!(d.name, "Orders");
        let get = &d.requests[0];
        assert_eq!(
            get.query,
            json!([{"key": "expand", "value": "lines", "enabled": true}])
        );
        assert_eq!(get.url, "https://{env}.example.com/api/v1/orders/{id}");
        assert_eq!(get.auth, json!({"type": "none"}));
    }

    #[test]
    fn slugs_are_variable_names() {
        assert_eq!(
            Naming::new("Orders Service (v2)").url(),
            "orders_service_v2_url"
        );
        assert_eq!(Naming::new("---").url(), "api_url");
    }
}
