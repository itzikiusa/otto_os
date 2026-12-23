//! The stored OpenAPI document of a collection read from a repository, with
//! the person's edits in it. An operation nobody edited comes out exactly as
//! it was stored.

use otto_apiclient::engine::for_export;
use otto_apiclient::rest::collection_to_openapi;
use otto_core::domain::{ApiCollection, ApiRequest};
use otto_core::{Id, Result};
use otto_state::{ApiClientRepo, DbPool};
use serde_json::{json, Map, Value};

use crate::diff::{self, edited};
use crate::plan::{response_notes, Naming};
use crate::spec::{
    has_address, hide_value, json_media, op_key, operation, remove_operation, set_operation,
    split_key,
};
use crate::store::{OpRecord, Store};
use crate::view;

/// `None`: the collection was not read from a repository; the caller exports
/// it the way it always did.
pub async fn stored(
    pool: DbPool,
    repo: &ApiClientRepo,
    collection: &ApiCollection,
) -> Result<Option<Value>> {
    let store = Store::new(pool);
    let Some(source) = store.find(&collection.id).await? else {
        return Ok(None);
    };
    let records = store.operations(&collection.id).await?;
    let mut saved = view::requests(repo, &records).await?;
    // What a preset gives a request is an edit like any other here.
    for r in saved.values_mut() {
        *r = for_export(repo, &collection.workspace_id, r.clone()).await;
    }
    let mut spec = source.spec;
    for rec in &records {
        match saved.get(&rec.key) {
            Some(r) => apply_edits(&mut spec, rec, r, &source.names),
            // The person deleted the request.
            None => remove_operation(&mut spec, &rec.key),
        }
    }
    let known: Vec<&Id> = saved.values().map(|r| &r.id).collect();
    let mut own = Vec::new();
    for id in subtree(repo, collection).await? {
        for r in repo
            .list_requests(&collection.workspace_id, Some(&id))
            .await?
        {
            let transport = r.extras.as_ref().and_then(|e| e.get("transport"));
            let http = transport.and_then(Value::as_str).unwrap_or("http") == "http";
            if http && !known.contains(&&r.id) {
                let r = for_export(repo, &collection.workspace_id, r).await;
                own.push(ApiRequest {
                    url: path_of(&r.url, &source.names),
                    ..r
                });
            }
        }
    }
    add_own(&mut spec, collection, &own);
    Ok(Some(spec))
}

/// The collection and every folder in it.
async fn subtree(repo: &ApiClientRepo, root: &ApiCollection) -> Result<Vec<Id>> {
    let all = repo.list_collections(&root.workspace_id).await?;
    let mut out = vec![root.id.clone()];
    let mut i = 0;
    while i < out.len() {
        let parent = out[i].clone();
        for c in &all {
            if c.parent_id.as_ref() == Some(&parent) && !out.contains(&c.id) {
                out.push(c.id.clone());
            }
        }
        i += 1;
    }
    Ok(out)
}

/// Requests the person added themselves, in the plain form of the export.
fn add_own(spec: &mut Value, collection: &ApiCollection, own: &[ApiRequest]) {
    if own.is_empty() {
        return;
    }
    let plain = collection_to_openapi(collection, own);
    for o in crate::spec::operations(&plain) {
        if !has_address(spec, &o.method, o.path) {
            let mut op = o.op.clone();
            hide_examples(&mut op);
            set_operation(spec, &o.key, op);
        }
    }
}

fn hide_examples(op: &mut Value) {
    let mut wrapped = json!({"paths": {"/": {"get": op.take()}}});
    crate::spec::hide_secrets(&mut wrapped);
    *op = wrapped["paths"]["/"]["get"].take();
}

/// `{{orders_url}}/orders/{{id}}` → `/orders/{id}`.
fn path_of(url: &str, names: &Naming) -> String {
    let base = format!("{{{{{}}}}}", names.url());
    match url.trim().strip_prefix(&base) {
        Some(rest) => {
            let path = rest.split(['?', '#']).next().unwrap_or("");
            let path = path.replace("{{", "{").replace("}}", "}");
            if path.starts_with('/') {
                path
            } else {
                format!("/{path}")
            }
        }
        None => url.to_string(),
    }
}

/// Write what the person changed into the operation of `rec`.
fn apply_edits(spec: &mut Value, rec: &OpRecord, r: &ApiRequest, names: &Naming) {
    let mine = edited(r, &rec.generated);
    let Some(mut op) = operation(spec, &rec.key).cloned() else {
        return;
    };
    if rec.removed {
        op["deprecated"] = json!(true);
    }
    let is = |what: &str| mine.iter().any(|m| m == what);
    if is(diff::NAME) {
        op["summary"] = json!(r.name.trim());
    }
    if is(diff::NOTES) {
        let tail = response_notes(&op);
        let text = diff::notes(r).trim();
        let text = text.strip_suffix(tail.as_str()).unwrap_or(text).trim_end();
        op["description"] = json!(otto_core::redact::redact_text(text).value);
    }
    if is(diff::PARAMETERS) {
        edit_parameters(spec, &mut op, "query", &rec.generated.query, &r.query);
    }
    if is(diff::HEADERS) {
        edit_parameters(spec, &mut op, "header", &rec.generated.headers, &r.headers);
    }
    if is(diff::BODY) {
        edit_body(spec, &mut op, r);
    }
    if is(diff::LOGIN) {
        edit_login(spec, &mut op, &r.auth);
    }
    let mut key = rec.key.clone();
    if is(diff::ADDRESS) {
        let path = path_of(&r.url, names);
        key = op_key(&r.method, &path);
        // An address outside this service, or one another operation has,
        // cannot be a path here: the operation stays where it was.
        let here = split_key(&rec.key).map(|(m, p)| op_key(&m, p));
        if !path.starts_with('/')
            || here.as_ref() == Some(&key)
            || has_address(spec, &r.method, &path)
        {
            key = rec.key.clone();
        }
        if key != rec.key {
            // Host and patterns belong to the address the code has.
            if let Some(op) = op.as_object_mut() {
                op.remove("x-otto-match");
            }
            path_parameters(&mut op, split_key(&key).map(|(_, p)| p).unwrap_or(""));
            remove_operation(spec, &rec.key);
        }
    }
    if !mine.is_empty() || rec.removed {
        set_operation(spec, &key, op);
    }
}

fn row_of<'a>(rows: &'a Value, name: &str) -> Option<&'a Value> {
    rows.as_array()?.iter().find(|r| {
        r["key"]
            .as_str()
            .is_some_and(|k| k.eq_ignore_ascii_case(name))
    })
}

fn edit_parameters(spec: &Value, op: &mut Value, place: &str, base: &Value, now: &Value) {
    let mut params: Vec<Value> = op
        .get("parameters")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|p| otto_apispec::deref(spec, p))
        .collect();
    let here = |p: &Value| p["in"] == place;
    // A row the person deleted leaves the operation.
    params.retain(|p| {
        let name = p["name"].as_str().unwrap_or("");
        !here(p) || row_of(base, name).is_none() || row_of(now, name).is_some()
    });
    for row in now.as_array().into_iter().flatten() {
        let name = row["key"].as_str().unwrap_or("");
        let skip = name.is_empty()
            || (place == "header"
                && ["accept", "content-type", "authorization"]
                    .contains(&name.to_ascii_lowercase().as_str()));
        let before = row_of(base, name);
        if skip || before.is_some_and(|b| b["value"] == row["value"]) {
            continue;
        }
        let mut value = row["value"].clone();
        hide_value(&mut value, Some(name), &mut 0, 0);
        match params.iter_mut().find(|p| {
            here(p)
                && p["name"]
                    .as_str()
                    .is_some_and(|n| n.eq_ignore_ascii_case(name))
        }) {
            Some(p) => p["example"] = value,
            None => params.push(json!({
                "name": name, "in": place, "schema": {"type": "string"}, "example": value
            })),
        }
    }
    op["parameters"] = Value::Array(params);
}

fn edit_body(spec: &Value, op: &mut Value, r: &ApiRequest) {
    let Some(map) = op.as_object_mut() else {
        return;
    };
    if r.body_mode == "none" || r.body.trim().is_empty() {
        map.remove("requestBody");
        return;
    }
    let mut example: Value = if r.body_mode == "json" {
        serde_json::from_str(&r.body).unwrap_or_else(|_| json!(r.body))
    } else {
        json!(r.body)
    };
    hide_value(&mut example, None, &mut 0, 0);
    let mut body = map
        .get("requestBody")
        .map(|b| shared(spec, b))
        .unwrap_or_else(|| json!({"content": {}}));
    let kind = match r.body_mode.as_str() {
        "json" | "graphql" => json_media(body.get("content"))
            .map(|(k, _)| k.to_string())
            .unwrap_or_else(|| "application/json".into()),
        "form" => "application/x-www-form-urlencoded".into(),
        "multipart" => "multipart/form-data".into(),
        _ => "text/plain".into(),
    };
    if !body["content"].is_object() {
        body["content"] = json!({});
    }
    let media = &mut body["content"][kind];
    if !media.is_object() {
        *media = json!({});
    }
    if let Some(m) = media.as_object_mut() {
        m.remove("examples");
        m.insert("example".into(), example);
    }
    map.insert("requestBody".into(), body);
}

/// A shared body as its own copy; the schemas inside keep their names.
fn shared(spec: &Value, node: &Value) -> Value {
    node.get("$ref")
        .and_then(Value::as_str)
        .and_then(|r| spec.pointer(r.strip_prefix('#')?))
        .unwrap_or(node)
        .clone()
}

/// The scheme of `kind` in the document, added when it has none.
fn scheme(spec: &mut Value, kind: &str, wanted: Value) -> String {
    let schemes = spec.pointer("/components/securitySchemes");
    let found = schemes.and_then(Value::as_object).and_then(|m| {
        m.iter()
            .find(|(_, s)| {
                ["type", "scheme", "in", "name"]
                    .iter()
                    .all(|k| wanted.get(*k).is_none() || s.get(*k) == wanted.get(*k))
            })
            .map(|(k, _)| k.clone())
    });
    if let Some(name) = found {
        return name;
    }
    let name = format!("{kind}Auth");
    if !spec["components"].is_object() {
        spec["components"] = json!({});
    }
    if !spec["components"]["securitySchemes"].is_object() {
        spec["components"]["securitySchemes"] = json!({});
    }
    spec["components"]["securitySchemes"][&name] = wanted;
    name
}

fn edit_login(spec: &mut Value, op: &mut Value, auth: &Value) {
    let text = |k: &str| auth.get(k).and_then(Value::as_str).unwrap_or("");
    let name = match text("type") {
        "bearer" | "oauth2" => scheme(spec, "bearer", json!({"type": "http", "scheme": "bearer"})),
        "basic" => scheme(spec, "basic", json!({"type": "http", "scheme": "basic"})),
        // The header a signed token travels in, as the login says.
        "jwt"
            if text("header").is_empty()
                || text("header").eq_ignore_ascii_case("authorization") =>
        {
            scheme(spec, "bearer", json!({"type": "http", "scheme": "bearer"}))
        }
        "jwt" => scheme(
            spec,
            "apiKey",
            json!({"type": "apiKey", "in": "header", "name": text("header")}),
        ),
        "api_key" if !text("key").is_empty() => {
            let place = if text("in") == "query" {
                "query"
            } else {
                "header"
            };
            scheme(
                spec,
                "apiKey",
                json!({"type": "apiKey", "in": place, "name": text("key")}),
            )
        }
        _ => {
            op["security"] = json!([]);
            return;
        }
    };
    let mut requirement = Map::new();
    requirement.insert(name, json!([]));
    op["security"] = json!([requirement]);
}

/// Keep the declared path parameters of the new address and declare the rest.
fn path_parameters(op: &mut Value, path: &str) {
    let names: Vec<String> = path
        .split('{')
        .skip(1)
        .filter_map(|s| s.split_once('}').map(|(n, _)| n.to_string()))
        .collect();
    let mut params = op["parameters"].as_array().cloned().unwrap_or_default();
    params.retain(|p| p["in"] != "path" || names.iter().any(|n| p["name"] == n.as_str()));
    for n in &names {
        if !params
            .iter()
            .any(|p| p["in"] == "path" && p["name"] == n.as_str())
        {
            params.push(
                json!({"name": n, "in": "path", "required": true, "schema": {"type": "string"}}),
            );
        }
    }
    op["parameters"] = Value::Array(params);
}
