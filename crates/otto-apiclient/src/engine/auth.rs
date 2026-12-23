//! Request auth (`bearer` / `oauth2` / `basic` / `api_key`) onto headers or
//! query, and the token of a `jwt` login, signed anew for every send.

use super::*;

/// Apply the `auth` object to headers/query. Shapes:
/// `{type:bearer, token}` → Authorization: Bearer …
/// `{type:basic, username, password}` → Authorization: Basic base64
/// `{type:api_key, in:"header"|"query", key, value}`
/// A `jwt` login is an `api_key` one by now ([`sign_login`]); one that is not
/// fails, so that no path sends without it.
pub(crate) fn apply_auth(
    auth: &Value,
    vars: &serde_json::Map<String, Value>,
    headers: &mut reqwest::header::HeaderMap,
    query: &mut Vec<(String, String)>,
) -> Result<(), String> {
    use reqwest::header::{HeaderName, HeaderValue, AUTHORIZATION};

    let kind = auth.get("type").and_then(Value::as_str).unwrap_or("none");
    match kind {
        "bearer" => {
            let token = substitute(
                auth.get("token").and_then(Value::as_str).unwrap_or(""),
                vars,
            );
            if !token.is_empty() {
                let hv = HeaderValue::from_str(&format!("Bearer {token}"))
                    .map_err(|_| "invalid bearer token".to_string())?;
                headers.insert(AUTHORIZATION, hv);
            }
        }
        "oauth2" => {
            // The token is fetched separately (POST .../oauth2/token) and stored
            // on the auth object; here we just attach it.
            let token = substitute(
                auth.get("access_token")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                vars,
            );
            let ttype = auth
                .get("token_type")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("Bearer");
            if !token.is_empty() {
                let hv = HeaderValue::from_str(&format!("{ttype} {token}"))
                    .map_err(|_| "invalid oauth2 token".to_string())?;
                headers.insert(AUTHORIZATION, hv);
            }
        }
        "basic" => {
            use base64::engine::general_purpose::STANDARD as B64;
            use base64::Engine;
            let user = substitute(
                auth.get("username").and_then(Value::as_str).unwrap_or(""),
                vars,
            );
            let pass = substitute(
                auth.get("password").and_then(Value::as_str).unwrap_or(""),
                vars,
            );
            // Both empty → send NO header. `Basic Og==` (base64 of ":") is a
            // real-but-empty credential some servers treat differently from
            // an anonymous request.
            if !user.is_empty() || !pass.is_empty() {
                let encoded = B64.encode(format!("{user}:{pass}"));
                let hv = HeaderValue::from_str(&format!("Basic {encoded}"))
                    .map_err(|_| "invalid basic auth".to_string())?;
                headers.insert(AUTHORIZATION, hv);
            }
        }
        "api_key" => {
            let key = substitute(auth.get("key").and_then(Value::as_str).unwrap_or(""), vars);
            let value = substitute(
                auth.get("value").and_then(Value::as_str).unwrap_or(""),
                vars,
            );
            if key.is_empty() {
                return Ok(());
            }
            let location = auth.get("in").and_then(Value::as_str).unwrap_or("header");
            if location == "query" {
                query.push((key, value));
            } else {
                let hn = HeaderName::from_bytes(key.as_bytes())
                    .map_err(|_| format!("invalid api_key header name '{key}'"))?;
                let hv = HeaderValue::from_str(&value)
                    .map_err(|_| "invalid api_key header value".to_string())?;
                headers.insert(hn, hv);
            }
        }
        "jwt" => return Err("the token of this login was not signed".into()),
        _ => {}
    }
    Ok(())
}

/// Sign the token of a `jwt` login (its key resolved) and put it in as the
/// header it goes in. Right before a send and after everything that is kept of
/// the request, because nothing may keep the token. Returns what must not show
/// in anything the send reports: the token and the key.
pub(crate) fn sign_login(
    req: &mut ExecuteApiReq,
    vars: &serde_json::Map<String, Value>,
) -> Result<Vec<String>, String> {
    if req.auth.get("type").and_then(Value::as_str) != Some("jwt") {
        return Ok(Vec::new());
    }
    let (auth, secrets) = signed_login(&req.auth, vars, chrono::Utc::now().timestamp())?;
    req.auth = auth;
    Ok(secrets)
}

/// [`sign_login`] at the time `now` (seconds).
pub(crate) fn signed_login(
    login: &Value,
    vars: &serde_json::Map<String, Value>,
    now: i64,
) -> Result<(Value, Vec<String>), String> {
    let text = |member: &str| login.get(member).and_then(Value::as_str).unwrap_or("");
    let filled = |member: &str| {
        let value = substitute(text(member), vars);
        match open_variable(&value) {
            Some(name) => Err(no_value(name)),
            None => Ok(value),
        }
    };
    let key = substitute(text("signing_key"), vars);
    if key.trim().is_empty() {
        return Err("The signed token login has no key. Enter it in Auth.".into());
    }
    if api_secrets::is_placeholder(&key) {
        return Err(no_value(key.trim().trim_matches(['{', '}']).trim()));
    }
    let minutes = match login.get("expires_in_minutes") {
        Some(Value::String(text)) => text.trim().parse().ok(),
        other => other.and_then(Value::as_f64),
    }
    .filter(|m: &f64| m.is_finite() && *m > 0.0)
    .ok_or("A signed token is valid for more than 0 minutes. Set it in Auth.")?;
    let not_an_object = "The claims of the signed token are not a JSON object.";
    let claims = fill_json(text("claims"), vars)?;
    // Sorted, whatever the JSON library's own order is.
    let mut claims: BTreeMap<String, Value> = if claims.trim().is_empty() {
        BTreeMap::new()
    } else {
        serde_json::from_str(&claims).map_err(|_| not_an_object)?
    };
    let lifetime = (minutes * 60.0).round() as i64;
    claims.insert("exp".into(), json!(now.saturating_add(lifetime)));
    let subject = filled("subject")?;
    if !subject.is_empty() {
        claims.insert("sub".into(), json!(subject));
    }
    let payload = serde_json::to_string(&claims).map_err(|e| e.to_string())?;
    let algorithm = match text("algorithm") {
        "" => "HS256",
        algorithm => algorithm,
    };
    let token = crate::jwt::sign(algorithm, &key, text("key_encoding"), &payload)?;
    let header = match filled("header")? {
        name if name.trim().is_empty() => "Authorization".to_string(),
        name => name.trim().to_string(),
    };
    let prefix = filled("prefix")?;
    let value = match prefix.trim() {
        "" => token.clone(),
        prefix => format!("{prefix} {token}"),
    };
    let auth = json!({"type": "api_key", "in": "header", "key": header, "value": value});
    let encoded = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &key);
    Ok((auth, vec![token, encoded, key]))
}

fn not_one(name: &str) -> String {
    format!("Not sent: the value of {{{{{name}}}}} in the claims of the signed token login is not one JSON value. Put the variable in quotes if it is a text.")
}

fn no_value(name: &str) -> String {
    format!("Not sent: the signed token login has no value for {{{{{name}}}}}.")
}

/// The first `{{name}}` left in `text`.
fn open_variable(text: &str) -> Option<&str> {
    let (_, rest) = text.split_once("{{")?;
    let (name, _) = rest.split_once("}}")?;
    Some(name.trim())
}

/// JSON `text` with its `{{variables}}` filled in: inside quotes escaped, so a
/// value stays the string it is in; elsewhere one JSON value (a number, a list),
/// so that no value adds a claim beside its own.
fn fill_json(text: &str, vars: &serde_json::Map<String, Value>) -> Result<String, String> {
    let mut out = String::with_capacity(text.len());
    let (mut rest, mut quoted) = (text, false);
    while let Some(c) = rest.chars().next() {
        if rest.starts_with("{{") {
            // `{{"a":1}}` is no variable: its name would hold a quote.
            let name = open_variable(rest).filter(|n| !n.is_empty() && !n.contains(['"', '{']));
            if let Some(name) = name {
                let end = rest.find("}}").map_or(rest.len(), |at| at + 2);
                let value = substitute(&rest[..end], vars);
                if value == rest[..end] {
                    return Err(no_value(name));
                }
                if quoted {
                    let escaped = json!(value).to_string();
                    out.push_str(&escaped[1..escaped.len() - 1]);
                } else {
                    let one: Value = serde_json::from_str(&value).map_err(|_| not_one(name))?;
                    out.push_str(&one.to_string());
                }
                rest = &rest[end..];
                continue;
            }
        }
        let mut take = c.len_utf8();
        match c {
            '"' => quoted = !quoted,
            '\\' if quoted => take += rest[1..].chars().next().map_or(0, char::len_utf8),
            _ => {}
        }
        out.push_str(&rest[..take]);
        rest = &rest[take..];
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claims(text: &str, vars: Value) -> Result<Value, String> {
        let login = json!({"type": "jwt", "signing_key": "k-invented", "expires_in_minutes": 5,
            "claims": text});
        let vars = vars.as_object().unwrap().clone();
        let (auth, _) = signed_login(&login, &vars, 1_000)?;
        let token = auth["value"].as_str().unwrap();
        let payload = token.split('.').nth(1).unwrap();
        let payload = crate::jwt::decode_base64(payload).unwrap();
        Ok(serde_json::from_slice(&payload).unwrap())
    }

    /// The person wrote which claims there are; a value fills in one of them.
    #[test]
    fn a_variable_in_the_claims_is_one_value() {
        let text = r#"{"id": {{id}}, "name": "{{name}}"}"#;
        for id in [json!(7), json!([1, 2]), json!({"a": "b,c"}), json!("text")] {
            let vars = json!({"id": id.to_string(), "name": "a\",\"role\":\"admin"});
            let out = claims(text, vars).unwrap();
            assert_eq!(
                out,
                json!({"id": id, "name": "a\",\"role\":\"admin", "exp": 1_300})
            );
        }
        for id in [
            r#"1,"role":"admin""#,
            r#"1}, {"role":"admin""#,
            "1 2",
            "admin",
            "",
        ] {
            let error = claims(text, json!({"id": id, "name": "n"})).unwrap_err();
            assert!(
                error.contains("{{id}}") && error.contains("one JSON value"),
                "{error}"
            );
            assert!(!error.contains("role"), "{error}");
        }
    }
}
