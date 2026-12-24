//! Short forms of what was found, for the tests of the readers.

use crate::langs::Found;
use crate::model::{Auth, Op, Request, Scheme};
use serde_json::Value;

/// A path without the marks for optional parts and for the rest of a path.
fn unmarked(path: &str) -> String {
    path.replace("{*", "{").replace("?}", "}")
}

/// `GET /x` for every operation, sorted.
pub(crate) fn routes(found: &Found) -> Vec<String> {
    let mut out: Vec<String> = found
        .ops
        .iter()
        .map(|o| format!("{} {}", o.method, unmarked(&o.path)))
        .collect();
    out.sort();
    out
}

pub(crate) fn op<'f>(found: &'f Found, method: &str, path: &str) -> &'f Op {
    found
        .ops
        .iter()
        .find(|o| o.method == method && unmarked(&o.path) == path)
        .unwrap_or_else(|| panic!("{method} {path} is missing: {:?}", routes(found)))
}

/// `query:page?` for every parameter, sorted; the mark is for optional ones.
pub(crate) fn params(op: &Op) -> Vec<String> {
    let mut out: Vec<String> = op
        .params
        .iter()
        .map(|p| {
            let mark = if p.required { "" } else { "?" };
            format!("{}:{}{mark}", p.place.name(), p.name)
        })
        .collect();
    out.sort();
    out
}

pub(crate) fn statuses(op: &Op) -> Vec<i64> {
    let mut out: Vec<i64> = op.replies.iter().filter_map(|r| r.status).collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// The media type of the first body that can be sent.
pub(crate) fn mime(op: &Op) -> &str {
    match &op.request {
        Request::Bodies { bodies, .. } => &bodies[0].mime,
        _ => "",
    }
}

/// The names of the fields of the first body.
pub(crate) fn fields(found: &Found, op: &Op) -> Vec<String> {
    match &op.request {
        Request::Bodies { bodies, .. } => names(found, &bodies[0].schema),
        _ => Vec::new(),
    }
}

/// The names of the fields a status answers with.
pub(crate) fn answer(found: &Found, op: &Op, status: i64) -> Vec<String> {
    let reply = op.replies.iter().find(|r| r.status == Some(status));
    reply
        .and_then(|r| r.schema.as_ref())
        .map(|s| names(found, s))
        .unwrap_or_default()
}

fn names(found: &Found, schema: &Value) -> Vec<String> {
    let schema = match schema.get("items") {
        Some(items) => items,
        None => schema,
    };
    let known;
    let schema = match schema.get("$ref").and_then(Value::as_str) {
        Some(to) => {
            let name = to.rsplit('/').next().unwrap_or(to);
            known = found
                .components
                .schemas
                .get(name)
                .cloned()
                .unwrap_or_default();
            &known
        }
        None => schema,
    };
    let mut out: Vec<String> = schema
        .get("properties")
        .and_then(Value::as_object)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    out.sort();
    out
}

pub(crate) fn needs(op: &Op, scheme: &Scheme) -> bool {
    matches!(&op.auth, Auth::Schemes { any_of, .. } if any_of.iter().flatten().any(|s| s == scheme))
}
