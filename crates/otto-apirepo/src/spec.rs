//! Reading an OpenAPI document: its operations, the schema names a person
//! recognises, whether a value fits a schema, and the pass that removes
//! anything secret-looking before the document is stored or shown.

use otto_apiclient::secrets::{secret_shaped, sensitive_header_key};
use otto_core::redact::redact_text;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

/// The methods an OpenAPI path item can hold, in the order a collection
/// lists them.
pub const METHODS: [&str; 8] = [
    "get", "post", "put", "patch", "delete", "head", "options", "trace",
];

/// What an example that looked like a secret is replaced with.
const HIDDEN: &str = "hidden";

/// Nesting followed in a schema or an example.
const MAX_DEPTH: usize = 12;

/// `"METHOD /path"`, the identity of an operation that asks for nothing else.
pub fn op_key(method: &str, path: &str) -> String {
    format!("{} {path}", method.to_ascii_uppercase())
}

/// `(method, path)` of a key; the host and the patterns some keys end in
/// (`GET /seeds/{id} [id=[0-9]+]`) are left out.
pub fn split_key(key: &str) -> Option<(String, &str)> {
    let (m, p) = key.split_once(' ')?;
    let p = p.split_once(" [").map_or(p, |(p, _)| p);
    Some((m.to_ascii_lowercase(), p))
}

/// Where a path item keeps the operations it cannot hold under a method: an
/// unusual method, or a second route with this method and path that answers on
/// another host or for other values.
const BESIDE: &str = "x-otto-operations";

/// One operation of a document.
pub struct Operation<'a> {
    /// Its identity across updates, see [`otto_apispec::operation_key`].
    pub key: String,
    /// Lower case.
    pub method: String,
    pub path: &'a str,
    pub item: &'a Value,
    pub op: &'a Value,
}

/// Every operation of `spec`.
pub fn operations(spec: &Value) -> Vec<Operation<'_>> {
    let Some(paths) = spec.get("paths").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (path, item) in paths {
        for m in METHODS {
            if let Some(op) = item.get(m).filter(|o| o.is_object()) {
                out.push(Operation {
                    key: otto_apispec::operation_key(m, path, op),
                    method: m.to_string(),
                    path,
                    item,
                    op,
                });
            }
        }
        for extra in beside(item) {
            let (Some((m, p)), Some(op)) = (address(extra), extra.get("operation")) else {
                continue;
            };
            out.push(Operation {
                key: otto_apispec::operation_key(m, p, op),
                method: m.to_ascii_lowercase(),
                path: p,
                item,
                op,
            });
        }
    }
    out
}

fn beside(item: &Value) -> impl Iterator<Item = &Value> {
    item.get(BESIDE)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

/// Method and path of an operation kept beside the others.
fn address(extra: &Value) -> Option<(&str, &str)> {
    Some((extra.get("method")?.as_str()?, extra.get("path")?.as_str()?))
}

/// Where an operation stands: its path item, and its place beside the others
/// when it is not under a method.
struct Spot {
    item: String,
    beside: Option<usize>,
}

fn find(spec: &Value, key: &str) -> Option<Spot> {
    let (m, p) = split_key(key)?;
    let paths = spec.get("paths")?.as_object()?;
    let is = |m: &str, p: &str, op: &Value| otto_apispec::operation_key(m, p, op) == key;
    if let Some(op) = paths.get(p).and_then(|item| item.get(&m)) {
        if METHODS.contains(&m.as_str()) && is(&m, p, op) {
            return Some(Spot {
                item: p.to_string(),
                beside: None,
            });
        }
    }
    paths.iter().find_map(|(item, node)| {
        let at = beside(node).position(|extra| {
            address(extra).is_some_and(|(m, at)| at == p && is(m, at, &extra["operation"]))
        })?;
        Some(Spot {
            item: item.clone(),
            beside: Some(at),
        })
    })
}

/// The operation `key` names.
pub fn operation<'a>(spec: &'a Value, key: &str) -> Option<&'a Value> {
    let spot = find(spec, key)?;
    let item = spec.get("paths")?.get(&spot.item)?;
    match spot.beside {
        None => item.get(&split_key(key)?.0),
        Some(at) => item.get(BESIDE)?.get(at)?.get("operation"),
    }
}

/// The path item of the operation `key` names.
pub fn item_of<'a>(spec: &'a Value, key: &str) -> Option<&'a Value> {
    spec.get("paths")?.get(&find(spec, key)?.item)
}

/// Whether any operation has this method and path, whatever else it asks for.
pub fn has_address(spec: &Value, method: &str, path: &str) -> bool {
    operations(spec)
        .iter()
        .any(|o| o.method.eq_ignore_ascii_case(method) && o.path == path)
}

/// Put `op` at `key`, creating the path item.
pub fn set_operation(spec: &mut Value, key: &str, op: Value) {
    let Some((m, p)) = split_key(key) else { return };
    let spot = find(spec, key);
    let Some(root) = spec.as_object_mut() else {
        return;
    };
    let paths = root
        .entry("paths")
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(paths) = paths.as_object_mut() else {
        return;
    };
    if let Some(spot) = spot {
        let item = paths.get_mut(&spot.item);
        match (item, spot.beside) {
            (Some(item), Some(at)) => item[BESIDE][at]["operation"] = op,
            (Some(item), None) => item[m] = op,
            (None, _) => {}
        }
        return;
    }
    // A document cannot have two paths that differ only in the names of their
    // parameters: the second is kept beside the first.
    let shape = |p: &str| (otto_apispec::text::path_shape(p), p.ends_with('/'));
    let home = if paths.contains_key(p) {
        p.to_string()
    } else {
        let like = paths.keys().find(|known| shape(known) == shape(p));
        like.cloned().unwrap_or_else(|| p.to_string())
    };
    let item = paths
        .entry(home.clone())
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(item) = item.as_object_mut() else {
        return;
    };
    if home == p && METHODS.contains(&m.as_str()) && !item.contains_key(&m) {
        item.insert(m, op);
        return;
    }
    let list = item.entry(BESIDE).or_insert_with(|| json!([]));
    if let Some(list) = list.as_array_mut() {
        list.push(json!({"method": m.to_ascii_uppercase(), "path": p, "operation": op}));
    }
}

/// Take the operation `key` out; a path item with no operation left goes too.
pub fn remove_operation(spec: &mut Value, key: &str) {
    let (Some((m, _)), Some(spot)) = (split_key(key), find(spec, key)) else {
        return;
    };
    let Some(paths) = spec.get_mut("paths").and_then(Value::as_object_mut) else {
        return;
    };
    let mut empty = false;
    if let Some(item) = paths.get_mut(&spot.item).and_then(Value::as_object_mut) {
        match spot.beside {
            None => {
                item.remove(&m);
            }
            Some(at) => {
                if let Some(list) = item.get_mut(BESIDE).and_then(Value::as_array_mut) {
                    list.remove(at);
                    if list.is_empty() {
                        item.remove(BESIDE);
                    }
                }
            }
        }
        empty = !item.contains_key(BESIDE) && !METHODS.iter().any(|m| item.contains_key(*m));
    }
    if empty {
        paths.remove(&spot.item);
    }
}

/// The JSON-like entry of a `content` map: `(media type, media object)`.
pub fn json_media(content: Option<&Value>) -> Option<(&str, &Value)> {
    let map = content?.as_object()?;
    map.iter()
        .find(|(k, _)| k.starts_with("application/json"))
        .or_else(|| map.iter().find(|(k, _)| k.contains("json")))
        .map(|(k, v)| (k.as_str(), v))
}

/// The success response of an operation: the lowest 2xx, else `default`.
pub fn success_response(op: &Value) -> Option<(&str, &Value)> {
    let map = op.get("responses")?.as_object()?;
    let mut codes: Vec<&String> = map.keys().filter(|k| k.starts_with('2')).collect();
    codes.sort();
    codes
        .first()
        .and_then(|k| map.get_key_value(k.as_str()))
        .or_else(|| map.get_key_value("default"))
        .map(|(k, v)| (k.as_str(), v))
}

/// The word a person knows a schema by: its component name, `Order list` for
/// an array of them, its title. `None` for an unnamed shape.
pub fn schema_label(schema: &Value) -> Option<String> {
    if let Some(r) = schema.get("$ref").and_then(Value::as_str) {
        return r.rsplit('/').next().map(str::to_string);
    }
    if let Some(items) = schema.get("items") {
        return Some(match schema_label(items) {
            Some(n) => format!("{n} list"),
            None => "List".into(),
        });
    }
    if let Some(t) = schema.get("title").and_then(Value::as_str) {
        return Some(t.to_string());
    }
    for k in ["allOf", "oneOf", "anyOf"] {
        if let Some(n) = schema
            .get(k)
            .and_then(Value::as_array)
            .and_then(|a| a.iter().find_map(schema_label))
        {
            return Some(n);
        }
    }
    match schema.get("type").and_then(Value::as_str) {
        Some("object") if schema.get("properties").is_some() => Some("Object".into()),
        Some(t) if t != "object" => Some(t.to_string()),
        _ => None,
    }
}

/// Why `value` does not fit `schema` (already dereferenced); `None`: it fits.
pub fn mismatch(schema: &Value, value: &Value, at: &str, depth: usize) -> Option<String> {
    if depth > MAX_DEPTH || !schema.is_object() {
        return None;
    }
    if let Some(all) = schema.get("allOf").and_then(Value::as_array) {
        if let Some(m) = all.iter().find_map(|s| mismatch(s, value, at, depth + 1)) {
            return Some(m);
        }
    }
    for k in ["oneOf", "anyOf"] {
        if let Some(any) = schema.get(k).and_then(Value::as_array) {
            if !any.is_empty()
                && any
                    .iter()
                    .all(|s| mismatch(s, value, at, depth + 1).is_some())
            {
                return Some(format!("{at} fits none of its allowed shapes"));
            }
        }
    }
    let types = type_names(schema);
    if value.is_null() {
        let ok = schema.get("nullable").and_then(Value::as_bool) == Some(true)
            || types.is_empty()
            || types.contains(&"null");
        return (!ok).then(|| format!("{at} is empty but must be {}", types.join(" or ")));
    }
    if !types.is_empty() && !types.iter().any(|t| is_type(value, t)) {
        return Some(format!("{at} is not {}", types.join(" or ")));
    }
    if let Some(list) = schema.get("enum").and_then(Value::as_array) {
        if !list.contains(value) {
            return Some(format!("{at} is not one of its allowed values"));
        }
    }
    if let (Some(obj), Some(props)) = (
        value.as_object(),
        schema.get("properties").and_then(Value::as_object),
    ) {
        let required = schema.get("required").and_then(Value::as_array);
        if let Some(name) = required
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .find(|n| !obj.contains_key(*n))
        {
            return Some(format!("{at}.{name} is missing"));
        }
        for (name, s) in props {
            if let Some(v) = obj.get(name) {
                if let Some(m) = mismatch(s, v, &format!("{at}.{name}"), depth + 1) {
                    return Some(m);
                }
            }
        }
    }
    if let (Some(list), Some(items)) = (value.as_array(), schema.get("items")) {
        return list
            .iter()
            .take(50)
            .find_map(|v| mismatch(items, v, &format!("{at}[]"), depth + 1));
    }
    None
}

/// `type` as a list (3.1 allows an array).
pub fn type_names(schema: &Value) -> Vec<&str> {
    match schema.get("type") {
        Some(Value::String(s)) => vec![s.as_str()],
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

fn is_type(v: &Value, t: &str) -> bool {
    match t {
        "string" => v.is_string(),
        "integer" => v.is_i64() || v.is_u64() || v.as_f64().is_some_and(|f| f.fract() == 0.0),
        "number" => v.is_number(),
        "boolean" => v.is_boolean(),
        "array" => v.is_array(),
        "object" => v.is_object(),
        _ => true,
    }
}

/// Every body example written in `spec` that does not fit its own schema, as
/// a sentence naming the operation.
pub fn example_errors(spec: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for Operation { key, op, .. } in operations(spec) {
        let body = op.get("requestBody").map(|b| otto_apispec::deref(spec, b));
        let response = success_response(op).map(|(_, r)| otto_apispec::deref(spec, r));
        for (what, node) in [("body", body), ("response", response)] {
            let Some(node) = node else { continue };
            let Some((_, media)) = json_media(node.get("content")) else {
                continue;
            };
            let (Some(schema), Some(example)) = (media.get("schema"), media_example(media)) else {
                continue;
            };
            if let Some(why) = mismatch(schema, &example, what, 0) {
                out.push(format!("{key}: {why}"));
            }
        }
    }
    out
}

/// The example a media object carries: `example`, else the first `examples`.
pub fn media_example(media: &Value) -> Option<Value> {
    if let Some(e) = media.get("example") {
        return Some(e.clone());
    }
    media
        .get("examples")?
        .as_object()?
        .values()
        .find_map(|e| e.get("value").cloned())
}

/// A hash of what an operation means: its dereferenced content without where
/// it was read from, so a moved line is not a change.
pub fn fingerprint(op: &Value) -> String {
    let mut h = Sha256::new();
    hash_canonical(op, &mut h);
    hex::encode(h.finalize())
}

/// [`fingerprint`] of everything `key` means in `spec`: shared schemas and
/// parameters followed, the path's parameters and the login in force included.
pub fn operation_print(spec: &Value, key: &str) -> String {
    let Some(op) = operation(spec, key) else {
        return String::new();
    };
    let item_parameters = item_of(spec, key)
        .and_then(|item| item.get("parameters"))
        .map(|p| otto_apispec::deref(spec, p));
    fingerprint(&json!({
        "operation": otto_apispec::deref(spec, op),
        "parameters": item_parameters,
        "security": op.get("security").or_else(|| spec.get("security")),
    }))
}

/// Keys in order: the same document hashes the same however it was built.
fn hash_canonical(v: &Value, h: &mut Sha256) {
    match v {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().filter(|k| *k != "x-otto-source").collect();
            keys.sort();
            h.update(b"{");
            for k in keys {
                h.update(k.as_bytes());
                h.update(b":");
                hash_canonical(&map[k], h);
                h.update(b",");
            }
            h.update(b"}");
        }
        Value::Array(list) => {
            h.update(b"[");
            for x in list {
                hash_canonical(x, h);
                h.update(b",");
            }
            h.update(b"]");
        }
        other => h.update(other.to_string().as_bytes()),
    }
}

/// Remove what must never be stored: example and default values under a
/// secret-looking name, tokens pasted into texts, and a user or password in a
/// server address. Returns how many values were replaced.
pub fn hide_secrets(spec: &mut Value) -> usize {
    let mut n = 0;
    if let Some(servers) = spec.get_mut("servers").and_then(Value::as_array_mut) {
        for s in servers {
            if let Some(Value::String(url)) = s.get_mut("url") {
                if let Some(clean) = without_userinfo(url) {
                    *url = clean;
                    n += 1;
                }
            }
        }
    }
    walk(spec, None, &mut n, 0);
    n
}

/// `https://user:pass@host/x` → `https://host/x`; `None` when there is none.
pub fn without_userinfo(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let at = rest[..end].rfind('@')?;
    Some(format!("{scheme}://{}", &rest[at + 1..]))
}

/// `token_type` or `token_expires_in` talk about a secret without being one.
fn is_secret_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    let about = [
        "type",
        "expires",
        "expires_in",
        "expires_at",
        "count",
        "url",
        "uri",
    ]
    .iter()
    .any(|w| n.ends_with(w));
    !about && (secret_shaped(name) || sensitive_header_key(name))
}

/// `name`: the property or parameter whose schema this node describes.
fn walk(node: &mut Value, name: Option<&str>, n: &mut usize, depth: usize) {
    if depth > 200 {
        return;
    }
    match node {
        Value::Array(list) => {
            for x in list {
                walk(x, name, n, depth + 1);
            }
        }
        Value::Object(map) => {
            let own = map
                .get("name")
                .filter(|_| map.contains_key("in"))
                .and_then(Value::as_str)
                .map(str::to_string);
            let name = own.as_deref().or(name);
            for (k, v) in map.iter_mut() {
                match k.as_str() {
                    "example" | "default" | "const" => hide_value(v, name, n, 0),
                    "examples" => match v {
                        // A media object's named examples, or 3.1's plain list.
                        Value::Object(all) => {
                            for e in all.values_mut() {
                                if let Some(value) = e.get_mut("value") {
                                    hide_value(value, name, n, 0);
                                }
                            }
                        }
                        other => hide_value(other, name, n, 0),
                    },
                    // Maps from a name to a schema, header or response: their
                    // keys (a property called "example", the "default"
                    // response) are not keywords.
                    "properties" | "schemas" | "headers" | "responses" | "requestBodies"
                    | "parameters" => match v {
                        Value::Object(named) => {
                            for (p, s) in named.iter_mut() {
                                walk(s, Some(p), n, depth + 1);
                            }
                        }
                        list => walk(list, None, n, depth + 1),
                    },
                    "description" | "summary" => {
                        if let Value::String(s) = v {
                            let clean = redact_text(s).value;
                            if clean != *s {
                                *s = clean;
                                *n += 1;
                            }
                        }
                    }
                    // Where it is from and what it answers for: no examples,
                    // and the operation's key is made from the latter.
                    "x-otto-source" | "x-otto-match" => {}
                    // A nested schema keeps the name; a container starts fresh.
                    "schema" | "items" | "allOf" | "oneOf" | "anyOf" => walk(v, name, n, depth + 1),
                    _ => walk(v, None, n, depth + 1),
                }
            }
        }
        _ => {}
    }
}

/// Hide secrets in an example value; keys inside it count as names too.
pub fn hide_value(v: &mut Value, name: Option<&str>, n: &mut usize, depth: usize) {
    if depth > MAX_DEPTH * 4 {
        return;
    }
    match v {
        Value::String(s) if !s.is_empty() => {
            let template = s.starts_with("{{") && s.ends_with("}}");
            let clean = if name.is_some_and(is_secret_name) && !template {
                HIDDEN.to_string()
            } else {
                redact_text(s).value
            };
            // The placeholder a generator writes is not a secret.
            if clean != *s && s != "string" {
                *s = clean;
                *n += 1;
            }
        }
        Value::Number(x) if name.is_some_and(is_secret_name) && x.as_i64() != Some(0) => {
            *v = json!(0);
            *n += 1;
        }
        Value::Array(list) => {
            for x in list {
                hide_value(x, name, n, depth + 1);
            }
        }
        Value::Object(map) => {
            for (k, x) in map.iter_mut() {
                hide_value(x, Some(k), n, depth + 1);
            }
        }
        _ => {}
    }
}

/// Copy into `spec` the components `old` has and `spec` lost, when something
/// in `spec` still points at them (an operation kept from the older version).
pub fn keep_referenced_components(spec: &mut Value, old: &Value) {
    for _ in 0..MAX_DEPTH {
        let mut refs = Vec::new();
        collect_refs(spec, &mut refs);
        let missing: Vec<String> = refs
            .into_iter()
            .filter(|r| pointer(spec, r).is_none() && pointer(old, r).is_some())
            .collect();
        if missing.is_empty() {
            return;
        }
        for r in missing {
            let Some(v) = pointer(old, &r).cloned() else {
                continue;
            };
            let parts: Vec<String> = r[2..].split('/').map(unescape).collect();
            let [root, kind, name] = parts.as_slice() else {
                continue;
            };
            if root != "components" {
                continue;
            }
            if let Some(slot) = spec
                .as_object_mut()
                .map(|o| o.entry("components").or_insert_with(|| json!({})))
                .and_then(Value::as_object_mut)
                .map(|c| c.entry(kind.clone()).or_insert_with(|| json!({})))
                .and_then(Value::as_object_mut)
            {
                slot.insert(name.clone(), v);
            }
        }
    }
}

fn unescape(s: &str) -> String {
    s.replace("~1", "/").replace("~0", "~")
}

fn pointer<'a>(doc: &'a Value, r: &str) -> Option<&'a Value> {
    doc.pointer(r.strip_prefix('#')?)
}

fn collect_refs(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(map) => {
            for (k, x) in map {
                match (k.as_str(), x) {
                    ("$ref", Value::String(r)) if r.starts_with("#/") => {
                        if !out.contains(r) {
                            out.push(r.clone());
                        }
                    }
                    _ => collect_refs(x, out),
                }
            }
        }
        Value::Array(list) => list.iter().for_each(|x| collect_refs(x, out)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_leave_examples_defaults_texts_and_addresses() {
        let mut spec = json!({
            "servers": [{"url": "https://bob:hunter2@api.example.com/v1"}],
            "paths": {"/login": {"post": {
                "parameters": [
                    {"name": "X-Api-Key", "in": "header", "schema": {"type": "string", "example": "abc123"}},
                    {"name": "page", "in": "query", "example": "2"}
                ],
                "requestBody": {"content": {"application/json": {
                    "example": {"user": "ann", "password": "hunter2"},
                    "schema": {"properties": {
                        "client_secret": {"type": "string", "default": "s3cr3t"},
                        "user": {"type": "string", "example": "ann"}
                    }}
                }}}
            }}}
        });
        assert!(hide_secrets(&mut spec) >= 4);
        let text = spec.to_string();
        for leaked in ["hunter2", "abc123", "s3cr3t", "bob"] {
            assert!(!text.contains(leaked), "{leaked} in {text}");
        }
        assert!(text.contains("\"ann\""));
        assert_eq!(spec["servers"][0]["url"], "https://api.example.com/v1");
        assert_eq!(
            spec["paths"]["/login"]["post"]["parameters"][1]["example"],
            "2"
        );
    }

    #[test]
    fn a_property_called_example_is_not_an_example() {
        let mut spec = json!({"components": {"schemas": {"A": {"properties": {
            "example": {"type": "string"}, "token": {"type": "string"}
        }}}}});
        let before = spec.clone();
        assert_eq!(hide_secrets(&mut spec), 0);
        assert_eq!(spec, before);
    }

    #[test]
    fn a_default_response_is_read_like_any_other() {
        let mut spec = json!({"paths": {"/t": {"post": {"responses": {"default": {
            "description": "Failed",
            "content": {"application/json": {"schema": {"properties": {
                "token": {"type": "string", "example": "abc"},
                "token_type": {"type": "string", "enum": ["bearer"], "example": "bearer"}
            }}}}
        }}}}}});
        assert_eq!(hide_secrets(&mut spec), 1);
        assert!(!spec.to_string().contains("abc"));
        assert!(spec.to_string().contains("\"example\":\"bearer\""));
    }

    #[test]
    fn mismatch_names_the_field() {
        let schema = json!({"type": "object", "required": ["id"], "properties": {
            "id": {"type": "integer"},
            "tags": {"type": "array", "items": {"type": "string"}},
            "note": {"type": "string", "nullable": true}
        }});
        assert_eq!(
            mismatch(&schema, &json!({"id": 1, "note": null}), "body", 0),
            None
        );
        assert_eq!(
            mismatch(&schema, &json!({}), "body", 0).unwrap(),
            "body.id is missing"
        );
        assert_eq!(
            mismatch(&schema, &json!({"id": 1, "tags": [2]}), "body", 0).unwrap(),
            "body.tags[] is not string"
        );
    }

    #[test]
    fn a_moved_line_is_not_a_change() {
        let a = json!({"summary": "x", "x-otto-source": {"line": 3}});
        let b = json!({"x-otto-source": {"line": 90}, "summary": "x"});
        assert_eq!(fingerprint(&a), fingerprint(&b));
        assert_ne!(fingerprint(&a), fingerprint(&json!({"summary": "y"})));
    }

    #[test]
    fn labels_read_like_the_code() {
        let r = json!({"$ref": "#/components/schemas/Order"});
        assert_eq!(schema_label(&r).unwrap(), "Order");
        assert_eq!(
            schema_label(&json!({"type": "array", "items": r})).unwrap(),
            "Order list"
        );
        assert_eq!(schema_label(&json!({})), None);
    }

    #[test]
    fn a_kept_operation_keeps_its_schemas() {
        let old = json!({"components": {"schemas": {
            "Old": {"properties": {"x": {"$ref": "#/components/schemas/Deep"}}},
            "Deep": {"type": "string"}, "Unused": {}
        }}});
        let mut new =
            json!({"paths": {"/a": {"get": {"x": {"$ref": "#/components/schemas/Old"}}}}});
        keep_referenced_components(&mut new, &old);
        let kept = new["components"]["schemas"].as_object().unwrap();
        assert!(kept.contains_key("Old") && kept.contains_key("Deep"));
        assert!(!kept.contains_key("Unused"));
    }

    /// Two routes with one method and shape, and two hosts for one path.
    fn twins() -> Value {
        json!({"paths": {
            "/seeds/{word}": {
                "get": {"summary": "word", "x-otto-match": {"patterns": {"word": "popular|new"}}},
                "x-otto-operations": [
                    {"method": "GET", "path": "/seeds/{id}", "operation":
                        {"summary": "id", "x-otto-match": {"patterns": {"id": "[0-9]+"}}}},
                    {"method": "PURGE", "path": "/seeds/{word}", "operation": {"summary": "purge"}}
                ]
            },
            "/offers": {
                "get": {"summary": "a", "x-otto-match": {"host": "www.a.example"}},
                "x-otto-operations": [{"method": "GET", "path": "/offers", "operation":
                    {"summary": "b", "x-otto-match": {"host": "www.b.example"}}}]
            }
        }})
    }

    #[test]
    fn operations_kept_beside_the_others_are_operations_too() {
        let spec = twins();
        // The order of the paths is the JSON library's.
        let mut keys: Vec<String> = operations(&spec).into_iter().map(|o| o.key).collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                "GET /offers [www.a.example]",
                "GET /offers [www.b.example]",
                "GET /seeds/{id} [id=[0-9]+]",
                "GET /seeds/{word} [word=popular|new]",
                "PURGE /seeds/{word}",
            ]
        );
        let said = |key: &str| operation(&spec, key).map(|op| op["summary"].clone());
        assert_eq!(said("GET /offers [www.b.example]"), Some(json!("b")));
        assert_eq!(said("GET /seeds/{id} [id=[0-9]+]"), Some(json!("id")));
        assert_eq!(said("PURGE /seeds/{word}"), Some(json!("purge")));
        // Without what it demands the address names no operation.
        assert_eq!(said("GET /offers"), None);
        assert!(has_address(&spec, "GET", "/offers"));
        assert_eq!(
            split_key("GET /seeds/{id} [id=[0-9]+]"),
            Some(("get".to_string(), "/seeds/{id}"))
        );
    }

    #[test]
    fn setting_and_removing_one_leaves_its_twin_alone() {
        let whole = twins();
        for key in operations(&whole).into_iter().map(|o| o.key) {
            let mut spec = whole.clone();
            let op = operation(&whole, &key).unwrap().clone();
            remove_operation(&mut spec, &key);
            assert!(operation(&spec, &key).is_none(), "{key}");
            assert_eq!(operations(&spec).len(), 4, "{key}");
            set_operation(&mut spec, &key, op.clone());
            // Setting it again changes it and adds none.
            set_operation(&mut spec, &key, op.clone());
            assert_eq!(operations(&spec).len(), 5, "{key}");
            assert_eq!(operation(&spec, &key), Some(&op), "{key}");
        }
        let mut spec = whole.clone();
        for o in operations(&whole) {
            remove_operation(&mut spec, &o.key);
        }
        assert_eq!(spec["paths"], json!({}));
    }

    #[test]
    fn removing_the_last_operation_removes_the_path() {
        let mut spec = json!({"paths": {"/a": {"get": {}, "post": {}}}});
        remove_operation(&mut spec, "GET /a");
        assert!(spec["paths"]["/a"].get("post").is_some());
        remove_operation(&mut spec, "POST /a");
        assert!(spec["paths"].get("/a").is_none());
    }
}
