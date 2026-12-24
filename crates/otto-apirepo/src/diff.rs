//! What the person changed, and what an update may therefore touch. A saved
//! request is compared with what Otto generated for it: a part that still
//! matches takes the new value, a part the person edited stays. Pure.

use otto_apiclient::secrets::{marker_ref, saved_guard, secret_members};
use otto_core::domain::ApiRequest;
use serde_json::{json, Value};

use crate::plan::Generated;

/// The names a person sees for the parts of a request.
pub const NAME: &str = "name";
pub const ADDRESS: &str = "address";
pub const PARAMETERS: &str = "parameters";
pub const HEADERS: &str = "headers";
pub const BODY: &str = "body";
pub const LOGIN: &str = "login";
pub const NOTES: &str = "notes";

/// `(key, value, enabled)` of every named row.
fn rows(v: &Value) -> Vec<(&str, &str, bool)> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let key = r.get("key")?.as_str().filter(|k| !k.is_empty())?;
            Some((
                key,
                r.get("value").and_then(Value::as_str).unwrap_or(""),
                r.get("enabled").and_then(Value::as_bool) != Some(false),
            ))
        })
        .collect()
}

pub fn notes(r: &ApiRequest) -> &str {
    r.extras
        .as_ref()
        .and_then(|e| e.get("docs_md"))
        .and_then(Value::as_str)
        .unwrap_or("")
}

/// The login still has the generated shape. A stored value is a Keychain
/// marker, so whether it is still the generated variable is not visible here.
pub fn same_login(current: &Value, base: &Value) -> bool {
    let kind = |v: &Value| {
        v.get("type")
            .and_then(Value::as_str)
            .unwrap_or("none")
            .to_string()
    };
    let t = kind(base);
    if kind(current) != t {
        return false;
    }
    let secret = secret_members(&t);
    base.as_object().into_iter().flatten().all(|(k, v)| {
        let now = current.get(k);
        if secret.contains(&k.as_str()) {
            now == Some(v) || now.is_some_and(|n| marker_ref(n).is_some())
        } else {
            now == Some(v)
        }
    })
}

/// The parts of `r` the person changed since `base` was generated.
pub fn edited(r: &ApiRequest, base: &Generated) -> Vec<String> {
    let mut out = Vec::new();
    let mut add = |changed: bool, what: &str| {
        if changed {
            out.push(what.to_string());
        }
    };
    add(r.name.trim() != base.name.trim(), NAME);
    add(
        !r.method.eq_ignore_ascii_case(&base.method) || r.url.trim() != base.url,
        ADDRESS,
    );
    add(rows(&r.query) != rows(&base.query), PARAMETERS);
    add(rows(&r.headers) != rows(&base.headers), HEADERS);
    add(!same_body(r, base), BODY);
    // A preset the person chose stands in for the generated login.
    let chosen = saved_guard(&r.auth).is_some();
    add(chosen || !same_login(&r.auth, &base.auth), LOGIN);
    add(notes(r).trim() != base.docs.trim(), NOTES);
    out
}

fn same_body(r: &ApiRequest, base: &Generated) -> bool {
    r.body_mode == base.body_mode && r.body.trim() == base.body.trim()
}

/// Three-way merge of editor rows: a row the person left alone follows the
/// code, a row they changed or added stays, new rows join at the end.
fn merge_rows(current: &Value, base: &Value, next: &Value) -> Value {
    let (base_rows, next_rows) = (rows(base), rows(next));
    let find = |list: &[(&str, &str, bool)], key: &str| {
        list.iter()
            .find(|r| r.0.eq_ignore_ascii_case(key))
            .map(|r| (r.1.to_string(), r.2))
    };
    let mut out = Vec::new();
    for row in current.as_array().into_iter().flatten() {
        let key = row.get("key").and_then(Value::as_str).unwrap_or("");
        let now = (
            row.get("value")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            row.get("enabled").and_then(Value::as_bool) != Some(false),
        );
        let untouched = find(&base_rows, key).is_some_and(|b| b == now);
        match (untouched, find(&next_rows, key)) {
            (true, Some((value, enabled))) => {
                let mut row = row.clone();
                row["value"] = json!(value);
                row["enabled"] = json!(enabled);
                out.push(row);
            }
            // The parameter left the code and nobody had touched it.
            (true, None) => {}
            (false, _) => out.push(row.clone()),
        }
    }
    let current_rows = rows(current);
    for (key, value, enabled) in &next_rows {
        // A row the person deleted stays deleted.
        if find(&current_rows, key).is_none() && find(&base_rows, key).is_none() {
            out.push(json!({"key": key, "value": value, "enabled": enabled}));
        }
    }
    Value::Array(out)
}

/// The result of following the code in one request.
pub struct Merged {
    pub request: ApiRequest,
    /// Set: the login follows the code, and this is its new (plain) value.
    pub login: Option<Value>,
    pub updates: Vec<String>,
    pub keeps: Vec<String>,
}

/// Bring `r` from `base` to `next`. `login_untouched`: the stored login is
/// still the generated one (the caller looked into the Keychain when it had to).
pub fn follow(r: &ApiRequest, base: &Generated, next: &Generated, login_untouched: bool) -> Merged {
    let mine = edited(r, base);
    let mut out = r.clone();
    let mut updates: Vec<String> = Vec::new();
    let mut keeps: Vec<String> = Vec::new();
    let mut step = |what: &str, wanted: bool, applied: bool| {
        if applied {
            updates.push(what.to_string());
        }
        if wanted && mine.iter().any(|m| m == what) {
            keeps.push(what.to_string());
        }
    };
    let is_mine = |what: &str| mine.iter().any(|m| m == what);

    let wanted = base.name != next.name;
    if wanted && !is_mine(NAME) {
        out.name = next.name.clone();
    }
    step(NAME, wanted, out.name != r.name);

    let wanted = base.method != next.method || base.url != next.url;
    if wanted && !is_mine(ADDRESS) {
        out.method = next.method.clone();
        out.url = next.url.clone();
    }
    step(ADDRESS, wanted, out.url != r.url || out.method != r.method);

    let wanted = base.query != next.query;
    if wanted {
        out.query = merge_rows(&r.query, &base.query, &next.query);
    }
    step(PARAMETERS, wanted, rows(&out.query) != rows(&r.query));

    let wanted = base.headers != next.headers;
    if wanted {
        out.headers = merge_rows(&r.headers, &base.headers, &next.headers);
    }
    step(HEADERS, wanted, rows(&out.headers) != rows(&r.headers));

    let wanted = base.body != next.body || base.body_mode != next.body_mode;
    if wanted && !is_mine(BODY) {
        out.body = next.body.clone();
        out.body_mode = next.body_mode.clone();
    }
    step(
        BODY,
        wanted,
        out.body != r.body || out.body_mode != r.body_mode,
    );

    let wanted = base.docs != next.docs;
    if wanted && !is_mine(NOTES) {
        out.extras = with_notes(r.extras.as_ref(), &next.docs);
    }
    step(NOTES, wanted, notes(&out) != notes(r));

    let wanted = base.auth != next.auth;
    let login = (wanted && login_untouched && !is_mine(LOGIN)).then(|| next.auth.clone());
    if login.is_some() {
        updates.push(LOGIN.into());
    } else if wanted {
        keeps.push(LOGIN.into());
    }
    Merged {
        request: out,
        login,
        updates,
        keeps,
    }
}

fn with_notes(extras: Option<&Value>, docs: &str) -> Option<Value> {
    match extras {
        Some(Value::Object(o)) => {
            let mut o = o.clone();
            o.insert("docs_md".into(), json!(docs));
            Some(Value::Object(o))
        }
        _ => crate::plan::extras(docs),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn generated() -> Generated {
        Generated {
            name: "List orders".into(),
            method: "GET".into(),
            url: "{{o_url}}/orders".into(),
            headers: json!([]),
            query: json!([
                {"key": "page", "value": "1", "enabled": false},
                {"key": "old", "value": "", "enabled": false}
            ]),
            body_mode: "none".into(),
            body: String::new(),
            auth: json!({"type": "bearer", "token": "{{o_token}}"}),
            docs: "All of them".into(),
        }
    }

    pub(crate) fn request(g: &Generated) -> ApiRequest {
        serde_json::from_value(json!({
            "id": "r1",
            "workspace_id": "w",
            "collection_id": "c",
            "name": g.name,
            "method": g.method,
            "url": g.url,
            "headers": g.headers,
            "query": g.query,
            "body_mode": g.body_mode,
            "body": g.body,
            "auth": {"type": "bearer", "token": {"$secret": "otto.api.request.r1"}},
            "extras": crate::plan::extras(&g.docs),
            "position": 0,
            "created_at": "2026-12-23T00:00:00Z",
            "updated_at": "2026-12-23T00:00:00Z",
        }))
        .unwrap()
    }

    #[test]
    fn a_fresh_request_is_unedited() {
        let g = generated();
        assert!(edited(&request(&g), &g).is_empty());
    }

    #[test]
    fn edits_stay_and_the_rest_follows() {
        let base = generated();
        let mut r = request(&base);
        r.name = "My orders".into();
        r.query[0]["value"] = json!("7");
        let next = Generated {
            name: "List all orders".into(),
            url: "{{o_url}}/v2/orders".into(),
            query: json!([
                {"key": "page", "value": "2", "enabled": false},
                {"key": "status", "value": "", "enabled": true}
            ]),
            ..base.clone()
        };
        let m = follow(&r, &base, &next, true);
        assert_eq!(m.request.name, "My orders");
        assert_eq!(m.request.url, "{{o_url}}/v2/orders");
        assert_eq!(
            rows(&m.request.query),
            vec![("page", "7", false), ("status", "", true)]
        );
        assert_eq!(m.updates, vec![ADDRESS, PARAMETERS]);
        assert_eq!(m.keeps, vec![NAME, PARAMETERS]);
        assert!(m.login.is_none());
    }

    #[test]
    fn a_deleted_row_stays_deleted() {
        let base = generated();
        let mut r = request(&base);
        r.query = json!([]);
        let next = Generated {
            query: json!([{"key": "page", "value": "9", "enabled": false}]),
            ..base.clone()
        };
        assert_eq!(follow(&r, &base, &next, true).request.query, json!([]));
    }

    #[test]
    fn a_login_the_person_typed_is_kept() {
        let base = generated();
        let r = request(&base);
        let next = Generated {
            auth: json!({"type": "api_key", "key": "X-Key", "value": "{{o_api_key}}", "in": "header"}),
            ..base.clone()
        };
        let kept = follow(&r, &base, &next, false);
        assert!(kept.login.is_none());
        assert_eq!(kept.keeps, vec![LOGIN]);
        assert_eq!(follow(&r, &base, &next, true).login, Some(next.auth));
    }

    #[test]
    fn a_change_of_login_kind_is_an_edit() {
        let base = generated();
        let mut r = request(&base);
        r.auth = json!({"type": "none"});
        assert_eq!(edited(&r, &base), vec![LOGIN]);
    }

    #[test]
    fn a_preset_login_is_the_persons_choice() {
        let base = generated();
        let mut r = request(&base);
        r.auth["saved"] = json!({"$secret": "otto.api.saved.p1"});
        assert_eq!(edited(&r, &base), vec![LOGIN]);
    }
}
