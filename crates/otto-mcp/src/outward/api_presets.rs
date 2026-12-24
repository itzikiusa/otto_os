//! Presets of the API client on the outward MCP surface: a login, a group of
//! headers or a script under a name (`otto.api_list_presets`,
//! `otto.api_save_preset`, `otto.api_use_preset`), and the saved requests that
//! use them (`otto.api_upsert_request`). In their own module so that
//! `catalog::otto_tool_specs` and `exec::route_for` stay under their ratchets.

use otto_core::Error;
use serde_json::{json, Value};

use super::catalog::preview;
use super::exec::{arg_str, seg, SelfCall};

const PRESET_REF_DESC: &str = "Id or name (otto.api_list_presets).";

/// The login "Signed token (JWT)", the case agents ask for most, spelled out.
const SAVE_DESC: &str = "Create or update one preset of the API client: a login, headers or a script that many saved requests share. `preset` (id or name) updates that one; what you leave out keeps its value. Then put it on requests with otto.api_use_preset.\n\
`data` by `kind`:\n\
- auth: {\"auth\":{...}}, type bearer {token}, basic {username,password}, api_key {key,value,in}, oauth2 {grant,token_url,client_id,client_secret,scope} or jwt, which signs a new token for every send, no script needed: {\"auth\":{\"type\":\"jwt\",\"algorithm\":\"HS256\",\"signing_key\":\"{{JWT_KEY}}\",\"key_encoding\":\"base64\",\"subject\":\"my-service\",\"expires_in_minutes\":5,\"claims\":\"{\\\"role\\\":\\\"internal\\\"}\",\"header\":\"x-internal-token\",\"prefix\":\"\"}}. algorithm HS256|HS384|HS512|RS256|ES256; key_encoding text (as it is), base64 (the base64 TEXT of the key is the key) or base64-decoded (the decoded bytes are the key); sub and exp are added; empty header = Authorization, empty prefix = the bare token.\n\
- headers: {\"headers\":[{\"key\":\"accept\",\"value\":\"application/json\",\"enabled\":true}]}.\n\
- script: {\"code\":\"...\"} in `lang`: js (default), python, shell, go, java or rust; otto.api_list_presets with how \"script\" shows one of each (how \"jwt\": more on the login).\n\
Never ask for a key in the chat: name an environment variable (\"{{JWT_KEY}}\") or leave the key empty; the answer then says needs_key and a person enters it once on the API page. DANGEROUS: requests are sent with it — approval-gated.";

/// Tool specs appended to `otto_tool_specs()`.
pub fn specs() -> [Value; 3] {
    [
        json!({"name":"otto.api_list_presets","mutating":false,"category":"API Client",
            "description":"READ-ONLY: the presets of the API client (logins, headers and scripts that saved requests share): what each one is, how many requests use it, and needs_key when a person still has to enter its key. With `preset`: that one in full. Never a secret value.",
            "inputSchema":{"type":"object","required":["workspace_id"],"properties":{
                "workspace_id":{"type":"string"},"preset":{"type":"string","description":PRESET_REF_DESC},
                "kind":{"type":"string","enum":["auth","headers","script"]},
                "how":{"type":"string","enum":["script","jwt"],"description":"Instead: how to write one, with examples."}}}}),
        json!({"name":"otto.api_save_preset","mutating":true,"category":"API Client",
            "description":SAVE_DESC,
            "inputSchema":{"type":"object","required":["workspace_id"],"properties":{
                "workspace_id":{"type":"string"},"preset":{"type":"string","description":"To update: its id or name."},
                "kind":{"type":"string","enum":["auth","headers","script"],"description":"Required to create."},
                "name":{"type":"string"},
                "data":{"type":"object"},
                "lang":{"type":"string","enum":["js","python","shell","go","java","rust"]}}}}),
        json!({"name":"otto.api_use_preset","mutating":true,"category":"API Client",
            "description":"Put a preset on saved API requests, or take it off (`remove`): on `request_ids`, or on every request in a collection and its folders. Answers `changed`, and `skipped` with the reason: one that has another login needs `replace`. DANGEROUS: changes what the requests send — approval-gated.",
            "inputSchema":{"type":"object","required":["workspace_id","preset"],"properties":{
                "workspace_id":{"type":"string"},"preset":{"type":"string","description":PRESET_REF_DESC},
                "request_ids":{"type":"array","items":{"type":"string"}},
                "collection_id":{"type":"string","description":"Id or name."},
                "when":{"type":"string","enum":["before","after"],"description":"A script; default before."},
                "remove":{"type":"boolean"},
                "replace":{"type":"boolean"}}}}),
    ]
}

/// The self-call of a preset tool or of `api_upsert_request`; `None`: another tool.
pub fn route_for(tool: &str, args: &Value) -> Option<Result<SelfCall, Error>> {
    match tool {
        "api_list_presets" => Some(list(args)),
        "api_save_preset" => Some(save(args)),
        "api_use_preset" => Some(use_preset(args)),
        "api_upsert_request" => Some(upsert(args)),
        _ => None,
    }
}

fn text<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

fn base(args: &Value) -> Result<String, Error> {
    let ws = arg_str(args, "workspace_id")?;
    Ok(format!("/api/v1/workspaces/{}/api-client", seg(&ws)))
}

fn list(args: &Value) -> Result<SelfCall, Error> {
    let base = base(args)?;
    if let Some(how) = text(args, "how") {
        return Ok(SelfCall::get(format!(
            "{base}/saved-parts?how={}",
            seg(how)
        )));
    }
    Ok(SelfCall::get(
        match (text(args, "preset"), text(args, "kind")) {
            (Some(preset), _) => format!("{base}/saved-parts/{}?shape=agent", seg(preset)),
            (None, Some(kind)) => format!("{base}/saved-parts?shape=agent&kind={}", seg(kind)),
            (None, None) => format!("{base}/saved-parts?shape=agent"),
        },
    ))
}

/// `data` as the route takes it: a login given without its `auth` around it is
/// a login all the same, and `lang` belongs to the script.
fn preset_data(args: &Value) -> Option<Value> {
    let mut data = args.get("data").filter(|data| !data.is_null()).cloned();
    if data
        .as_ref()
        .is_some_and(|d| d["type"].is_string() && d.get("auth").is_none())
    {
        data = data.map(|auth| json!({"auth": auth}));
    }
    if let Some(lang) = args.get("lang").filter(|lang| !lang.is_null()) {
        let mut with = data.unwrap_or_else(|| json!({}));
        if let Some(map) = with.as_object_mut() {
            map.insert("lang".into(), lang.clone());
        }
        data = Some(with);
    }
    data
}

fn save(args: &Value) -> Result<SelfCall, Error> {
    let base = base(args)?;
    let mut body = json!({});
    for key in ["kind", "name"] {
        if let Some(value) = text(args, key) {
            body[key] = json!(value);
        }
    }
    if let Some(data) = preset_data(args) {
        body["data"] = data;
    }
    Ok(match text(args, "preset") {
        Some(preset) => {
            // What is left out keeps its value.
            body["merge"] = json!(true);
            SelfCall::patch(
                format!("{base}/saved-parts/{}?shape=agent", seg(preset)),
                body,
            )
        }
        None => {
            for key in ["kind", "name"] {
                arg_str(args, key)?;
            }
            SelfCall::post(format!("{base}/saved-parts?shape=agent"), body)
        }
    })
}

fn use_preset(args: &Value) -> Result<SelfCall, Error> {
    let base = base(args)?;
    let preset = arg_str(args, "preset")?;
    let mut body = json!({});
    for key in ["collection_id", "request_ids", "remove", "replace"] {
        if let Some(value) = args.get(key).filter(|value| !value.is_null()) {
            body[key] = value.clone();
        }
    }
    match text(args, "when") {
        None => {}
        Some("before") => body["slot"] = json!("pre"),
        Some("after") => body["slot"] = json!("post"),
        Some(_) => return Err(Error::Invalid("when is before or after".into())),
    }
    Ok(SelfCall::post(
        format!("{base}/saved-parts/{}/use", seg(&preset)),
        body,
    ))
}

fn upsert(args: &Value) -> Result<SelfCall, Error> {
    let base = base(args)?;
    let mut body = json!({
        "name": arg_str(args, "name")?,
        "method": arg_str(args, "method")?,
        "url": arg_str(args, "url")?,
    });
    for key in [
        "collection_id",
        "headers",
        "query",
        "body_mode",
        "body",
        "auth",
        "extras",
        "presets",
        "ssh_connection_id",
        "k8s_route",
    ] {
        if let Some(value) = args.get(key) {
            body[key] = value.clone();
        }
    }
    Ok(match text(args, "request_id") {
        Some(request) => SelfCall::patch(format!("{base}/requests/{}", seg(request)), body),
        None => SelfCall::post(format!("{base}/requests"), body),
    })
}

/// What the approval card knows beyond the arguments (looked up by the host).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Facts {
    /// The preset's present name.
    pub preset: Option<String>,
    /// The preset as it is stored, for a change that names neither its kind
    /// nor its login type.
    pub what: Option<Value>,
    /// How many requests use the preset now.
    pub used_by: usize,
    pub collection: Option<String>,
    /// How many requests the call reaches.
    pub requests: Option<usize>,
}

fn quoted(name: &str) -> String {
    format!("'{}'", preview(name, 120))
}

fn requests(n: usize) -> String {
    match n {
        1 => "1 request".into(),
        n => format!("{n} requests"),
    }
}

/// "signed token, header jwt-auth": what a preset is, never what it holds.
fn what(kind: &str, data: &Value) -> String {
    match kind {
        "auth" => {
            let auth = &data["auth"];
            let header = |key: &str| {
                let name = auth[key].as_str().filter(|name| !name.is_empty());
                name.map_or(String::new(), |name| {
                    format!(", header {}", preview(name, 80))
                })
            };
            match auth["type"].as_str().unwrap_or("") {
                "jwt" => format!("signed token{}", header("header")),
                "bearer" => "bearer token".into(),
                "basic" => "username and password".into(),
                "api_key" if auth["in"] == "query" => "API key in the address".into(),
                "api_key" => format!("API key{}", header("key")),
                "oauth2" => "OAuth 2.0".into(),
                _ => "login".into(),
            }
        }
        "headers" => {
            let rows = data["headers"].as_array();
            let names: Vec<&str> = rows
                .into_iter()
                .flatten()
                .filter_map(|row| row["key"].as_str())
                .collect();
            match names.is_empty() {
                true => "headers".into(),
                false => format!("headers {}", preview(&names.join(", "), 200)),
            }
        }
        "script" => match data["lang"].as_str().unwrap_or("js") {
            "js" => "JavaScript script".into(),
            lang => format!("{} script", preview(lang, 20)),
        },
        _ => String::new(),
    }
}

/// The presets a save of a request names, for its approval card.
pub(super) fn named_in(args: &Value) -> String {
    let names: Vec<&str> = args["presets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    match names.is_empty() {
        true => String::new(),
        false => format!(" with the presets {}", preview(&names.join(", "), 200)),
    }
}

/// The approval card's text of a preset tool.
pub fn detail(tool: &str, args: &Value, facts: &Facts) -> Option<String> {
    let named = facts.preset.as_deref().or_else(|| text(args, "preset"));
    match tool {
        "api_save_preset" => {
            let data = preset_data(args).unwrap_or_default();
            let stored = facts.what.clone().unwrap_or_default();
            let kind = text(args, "kind").or(stored["kind"].as_str()).unwrap_or("");
            let mut about = data.clone();
            if kind == "auth" {
                // A change may name only the members it changes.
                let mut auth = stored["data"]["auth"]
                    .as_object()
                    .cloned()
                    .unwrap_or_default();
                auth.extend(data["auth"].as_object().cloned().unwrap_or_default());
                about["auth"] = Value::Object(auth);
            } else if data.is_null() {
                about = stored["data"].clone();
            }
            let about = match what(kind, &about) {
                about if about.is_empty() => about,
                about => format!(" ({about})"),
            };
            Some(match named {
                None => format!(
                    "Save preset {}{about}",
                    quoted(text(args, "name").unwrap_or("?"))
                ),
                Some(preset) => {
                    let to = text(args, "name").filter(|name| *name != preset);
                    let to = to.map_or(String::new(), |to| format!(", renamed to {}", quoted(to)));
                    let reach = match facts.used_by {
                        0 => String::new(),
                        n => format!(
                            ". It changes what {} send{}",
                            requests(n),
                            if n == 1 { "s" } else { "" }
                        ),
                    };
                    format!("Change preset {}{about}{to}{reach}", quoted(preset))
                }
            })
        }
        "api_use_preset" => {
            let preset = quoted(named.unwrap_or("?"));
            let listed = args["request_ids"].as_array().map_or(0, Vec::len);
            let collection = facts
                .collection
                .as_deref()
                .or_else(|| text(args, "collection_id"));
            let on = match (collection, facts.requests) {
                (Some(name), Some(n)) if listed == 0 => {
                    format!("{} in {}", requests(n), quoted(name))
                }
                (Some(name), Some(n)) => format!("{}, also those in {}", requests(n), quoted(name)),
                (Some(name), None) => format!("every request in {}", quoted(name)),
                (None, n) => requests(n.unwrap_or(listed)),
            };
            let flag = |key: &str| args[key].as_bool() == Some(true);
            let mut out = match flag("remove") {
                true => format!("Take preset {preset} off {on}"),
                false => format!("Use preset {preset} on {on}"),
            };
            if text(args, "when") == Some("after") {
                out.push_str(", after sending");
            }
            if flag("replace") && !flag("remove") {
                out.push_str(", also in place of another login");
            }
            Some(out)
        }
        _ => None,
    }
}

/// Members of a login that say how it works. Any other is hidden: a member
/// nobody thought of must not end up in a log.
const LOGIN_SETTINGS: &[&str] = &[
    "type",
    "algorithm",
    "key_encoding",
    "subject",
    "expires_in_minutes",
    "claims",
    "header",
    "prefix",
    "username",
    "in",
    "grant",
    "token_url",
    "authorization_url",
    "client_id",
    "scope",
    "audience",
];

const HIDDEN: &str = "[redacted]";

/// Whether `value` holds nothing to hide: no text, or only the name of a variable.
fn harmless(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(_) => true,
        Value::String(s) => {
            let s = s.trim();
            let name = s.strip_prefix("{{").and_then(|s| s.strip_suffix("}}"));
            s.is_empty() || name.is_some_and(|name| !name.contains(['{', '}']))
        }
        _ => false,
    }
}

fn hide_login(auth: &mut Value) {
    let api_key = auth["type"] == "api_key";
    match auth {
        Value::Object(map) => {
            for (key, value) in map.iter_mut() {
                // `key` of an API key is the name of its header.
                let setting = LOGIN_SETTINGS.contains(&key.as_str()) || (api_key && key == "key");
                if !setting && !harmless(value) {
                    *value = json!(HIDDEN);
                }
            }
        }
        other if !harmless(other) => *other = json!(HIDDEN),
        _ => {}
    }
}

/// Header and query rows with a name that says secret.
fn hide_rows(rows: &mut Value) {
    for row in rows.as_array_mut().into_iter().flatten() {
        let name = row["key"].as_str().or(row["name"].as_str()).unwrap_or("");
        let secret = otto_core::redact::is_sensitive_name(name)
            || name.eq_ignore_ascii_case("cookie")
            || name.eq_ignore_ascii_case("authorization");
        if secret && !harmless(&row["value"]) {
            row["value"] = json!(HIDDEN);
        }
    }
}

/// The arguments of a tool call as they are kept and shown: in the audit log, on
/// an approval card, in the activity of a session, in a dry run. A key that an
/// agent passes for a login of the API client is in none of them. `tool` in any
/// spelling (`otto.x`, `otto_x`, `x`).
pub fn shown_args(tool: &str, args: &Value) -> Value {
    let short = tool
        .strip_prefix("otto.")
        .or_else(|| tool.strip_prefix("otto_"))
        .unwrap_or(tool);
    let mut out = args.clone();
    match (short, out.is_object()) {
        ("api_upsert_request", true) => {
            for (key, hide) in [
                ("auth", hide_login as fn(&mut Value)),
                ("headers", hide_rows),
                ("query", hide_rows),
            ] {
                if let Some(value) = out.get_mut(key) {
                    hide(value);
                }
            }
        }
        ("api_save_preset", true) => {
            if let Some(data) = out.get_mut("data") {
                if data["type"].is_string() && data.get("auth").is_none() {
                    hide_login(data);
                } else if let Some(map) = data.as_object_mut() {
                    for (key, value) in map.iter_mut() {
                        match key.as_str() {
                            "auth" => hide_login(value),
                            "headers" => hide_rows(value),
                            "code" | "lang" => {}
                            _ if harmless(value) => {}
                            _ => *value = json!(HIDDEN),
                        }
                    }
                } else if !harmless(data) {
                    *data = json!(HIDDEN);
                }
            }
        }
        // Code Mode's calls of the API client's own routes.
        (rest, true) if rest.starts_with("rest_") => {
            let auth = out.pointer_mut("/body/auth");
            if let Some(auth) = auth.filter(|auth| auth["type"].is_string()) {
                hide_login(auth);
            }
        }
        _ => {}
    }
    otto_core::redact::redact_json(&out).value
}

#[cfg(test)]
mod tests {
    use super::super::exec::Method;
    use super::*;

    fn call(tool: &str, args: Value) -> SelfCall {
        route_for(tool, &args).unwrap().unwrap()
    }

    #[test]
    fn the_preset_tools_call_the_preset_routes() {
        let base = "/api/v1/workspaces/w1/api-client/saved-parts";
        let list = call(
            "api_list_presets",
            json!({"workspace_id": "w1", "kind": "auth"}),
        );
        assert_eq!(list.path, format!("{base}?shape=agent&kind=auth"));
        let one = call(
            "api_list_presets",
            json!({"workspace_id": "w1", "preset": "p1"}),
        );
        assert_eq!(one.path, format!("{base}/p1?shape=agent"));

        let how = call(
            "api_list_presets",
            json!({"workspace_id": "w1", "how": "script"}),
        );
        assert_eq!(how.path, format!("{base}?how=script"));

        // A login without its `auth` around it, and a language beside the code.
        let made = call(
            "api_save_preset",
            json!({"workspace_id": "w1", "kind": "auth", "name": "A", "data": {"type": "jwt"}}),
        );
        assert_eq!(
            (made.method, made.path),
            (Method::Post, format!("{base}?shape=agent"))
        );
        assert_eq!(
            made.body.unwrap(),
            json!({"kind": "auth", "name": "A", "data": {"auth": {"type": "jwt"}}})
        );
        let changed = call(
            "api_save_preset",
            json!({"workspace_id": "w1", "preset": "p1", "lang": "python", "data": {"code": "x"}}),
        );
        assert_eq!(
            (changed.method, changed.path),
            (Method::Patch, format!("{base}/p1?shape=agent"))
        );
        assert_eq!(
            changed.body.unwrap(),
            json!({"merge": true, "data": {"code": "x", "lang": "python"}})
        );
        let nameless = json!({"workspace_id": "w1", "kind": "auth", "data": {}});
        assert!(route_for("api_save_preset", &nameless).unwrap().is_err());

        let used = call(
            "api_use_preset",
            json!({"workspace_id": "w1", "preset": "p1", "collection_id": "c1", "when": "after"}),
        );
        assert_eq!(
            (used.method, used.path),
            (Method::Post, format!("{base}/p1/use"))
        );
        assert_eq!(
            used.body.unwrap(),
            json!({"collection_id": "c1", "slot": "post"})
        );

        let saved = call(
            "api_upsert_request",
            json!({"workspace_id": "w1", "name": "n", "method": "GET", "url": "u", "presets": ["A"]}),
        );
        assert_eq!(saved.body.unwrap()["presets"], json!(["A"]));
    }

    #[test]
    fn the_approval_says_what_is_saved_and_how_far_it_reaches() {
        let none = Facts::default();
        let args = json!({"workspace_id": "w1", "kind": "auth", "name": "Internal JWT",
            "data": {"auth": {"type": "jwt", "header": "jwt-auth", "signing_key": "k-1"}}});
        assert_eq!(
            detail("api_save_preset", &args, &none).unwrap(),
            "Save preset 'Internal JWT' (signed token, header jwt-auth)"
        );
        let facts = Facts {
            preset: Some("Internal JWT".into()),
            what: Some(
                json!({"kind": "auth", "data": {"auth": {"type": "jwt", "header": "jwt-auth"}}}),
            ),
            used_by: 24,
            collection: Some("Orders".into()),
            requests: Some(24),
        };
        let args =
            json!({"workspace_id": "w1", "preset": "p1", "data": {"auth": {"subject": "x"}}});
        assert_eq!(
            detail("api_save_preset", &args, &facts).unwrap(),
            "Change preset 'Internal JWT' (signed token, header jwt-auth). It changes what 24 requests send"
        );
        let args = json!({"workspace_id": "w1", "preset": "p1", "collection_id": "c1"});
        assert_eq!(
            detail("api_use_preset", &args, &facts).unwrap(),
            "Use preset 'Internal JWT' on 24 requests in 'Orders'"
        );
        let args = json!({"workspace_id": "w1", "preset": "Trace", "request_ids": ["a"],
            "when": "after", "remove": true});
        assert_eq!(
            detail("api_use_preset", &args, &none).unwrap(),
            "Take preset 'Trace' off 1 request, after sending"
        );
    }

    #[test]
    fn no_key_of_a_login_is_kept_or_shown() {
        let key = "invented-key-3f9a";
        for (tool, args) in [
            (
                "otto.api_save_preset",
                json!({"data": {"auth": {"type": "jwt", "signing_key": key}}}),
            ),
            (
                "api_save_preset",
                json!({"data": {"type": "jwt", "signing_key": key}}),
            ),
            (
                "otto_api_save_preset",
                json!({"data": {"auth": {"type": "api_key", "key": "X", "value": key}}}),
            ),
            (
                "api_save_preset",
                json!({"data": {"auth": {"type": "jwt", "signingKey": key}}}),
            ),
            ("api_save_preset", json!({"data": {"key": key}})),
            ("api_save_preset", json!({"data": {"auth": key}})),
            ("api_save_preset", json!({"data": key})),
            (
                "api_save_preset",
                json!({"data": {"headers": [{"key": "Authorization", "value": key}]}}),
            ),
            (
                "otto.api_upsert_request",
                json!({"auth": {"type": "jwt", "signing_key": key}}),
            ),
            (
                "otto_api_upsert_request",
                json!({"auth": {"type": "bearer", "token": key}}),
            ),
            (
                "api_upsert_request",
                json!({"headers": [{"key": "x-api-key", "value": key}]}),
            ),
            (
                "rest_x",
                json!({"body": {"auth": {"type": "jwt", "signing_key": key}}}),
            ),
        ] {
            let shown = shown_args(tool, &args).to_string();
            assert!(!shown.contains(key), "{tool} {shown}");
        }
        let args = json!({"name": "A", "data": {"auth": {"type": "jwt", "header": "h",
            "signing_key": "{{JWT_KEY}}", "subject": "me"}}});
        assert_eq!(shown_args("api_save_preset", &args), args);
        let args = json!({"data": {"code": "f()", "lang": "js"}});
        assert_eq!(shown_args("api_save_preset", &args), args);
    }
}
