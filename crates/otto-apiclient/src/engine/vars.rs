//! `{{var}}` substitution (nested + Postman dynamics) and variable-map helpers.

use std::borrow::Cow;

use super::*;

/// Replace `{{name}}` occurrences with the corresponding variable value
/// (string-coerced), borrowing `input` with zero allocation when no
/// placeholder is present.
/// USER/ENV variables win over the built-in dynamics (`$timestamp` & co) — a
/// user who defines their own `$timestamp` means theirs. Values that
/// themselves contain `{{…}}` re-expand for up to 3 bounded passes (nested
/// vars like `base_url = {{host}}/api` now resolve; the bound keeps
/// self-referencing definitions from looping).
pub fn substitute_cow<'a>(input: &'a str, vars: &serde_json::Map<String, Value>) -> Cow<'a, str> {
    let mut cur = match substitute_once_cow(input, vars) {
        Cow::Borrowed(s) => return Cow::Borrowed(s),
        Cow::Owned(s) => s,
    };
    for _ in 0..2 {
        if !cur.contains("{{") {
            break;
        }
        let next = substitute_once_cow(&cur, vars);
        if next.as_ref() == cur.as_str() {
            break; // only unknown placeholders remain
        }
        cur = next.into_owned();
    }
    Cow::Owned(cur)
}

/// Replace `{{name}}` occurrences with the corresponding variable value
/// (string-coerced). Unknown placeholders are left intact.
pub fn substitute(input: &str, vars: &serde_json::Map<String, Value>) -> String {
    substitute_cow(input, vars).into_owned()
}

/// One substitution pass (see [`substitute`] for ordering + recursion rules).
/// Copies literal spans in bulk via `find("{{")` instead of char-by-char.
pub(crate) fn substitute_once_cow<'a>(
    input: &'a str,
    vars: &serde_json::Map<String, Value>,
) -> Cow<'a, str> {
    let Some(first) = input.find("{{") else {
        return Cow::Borrowed(input);
    };
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    let mut pos = first;
    loop {
        out.push_str(&rest[..pos]);
        let after_open = &rest[pos + 2..];
        if let Some(end) = after_open.find("}}") {
            let name = after_open[..end].trim();
            if let Some(v) = vars.get(name) {
                match v {
                    Value::String(s) => out.push_str(s),
                    Value::Null => {}
                    other => out.push_str(&other.to_string()),
                }
            } else if let Some(dynamic) = resolve_dynamic_var(name) {
                out.push_str(&dynamic);
            } else {
                // leave placeholder as-is
                out.push_str(&rest[pos..pos + 2 + end + 2]);
            }
            rest = &after_open[end + 2..];
        } else {
            out.push_str(&rest[pos..]);
            return Cow::Owned(out);
        }
        match rest.find("{{") {
            Some(next) => pos = next,
            None => {
                out.push_str(rest);
                return Cow::Owned(out);
            }
        }
    }
}

pub(crate) fn value_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Resolve Postman-style dynamic variables (`{{$guid}}`, `{{$timestamp}}`, …).
/// Returns `None` for anything that isn't a known dynamic name.
pub(crate) fn resolve_dynamic_var(name: &str) -> Option<String> {
    use std::time::{SystemTime, UNIX_EPOCH};
    match name {
        "$guid" | "$randomUUID" => Some(uuid::Uuid::new_v4().to_string()),
        "$timestamp" => Some(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0)
                .to_string(),
        ),
        "$isoTimestamp" => Some(chrono::Utc::now().to_rfc3339()),
        "$randomInt" => Some((rand::random::<u32>() % 1000).to_string()),
        _ => None,
    }
}

/// Extract enabled `(key, value)` pairs from a `[{key,value,enabled}]` array.
/// A missing `enabled` field defaults to true.
pub(crate) fn enabled_kv(v: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some(arr) = v.as_array() {
        for item in arr {
            let enabled = item.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            if !enabled {
                continue;
            }
            let key = item.get("key").and_then(Value::as_str).unwrap_or("");
            if key.is_empty() {
                continue;
            }
            let value = item.get("value").and_then(Value::as_str).unwrap_or("");
            out.push((key.to_string(), value.to_string()));
        }
    }
    out
}

/// Reject overrides that could recursively expand a workspace secret.
/// Checks both string values and the stringified form of non-string JSON values
/// (`Array`/`Object`), since [`substitute_once_cow`] stringifies non-string
/// values via `to_string()` and subsequent passes re-expand any `{{…}}` inside.
pub fn check_override_vars(vars: &serde_json::Map<String, Value>) -> Result<(), String> {
    for (key, value) in vars {
        if value_to_string(value).contains("{{") {
            return Err(format!(
                "vars override '{key}' must not contain '{{{{' (no nested substitution)"
            ));
        }
    }
    Ok(())
}

/// String view of the chained variable map for the script engine.
pub fn string_vars(vars: &serde_json::Map<String, Value>) -> BTreeMap<String, String> {
    vars.iter()
        .map(|(k, v)| (k.clone(), value_to_string(v)))
        .collect()
}

/// The script engine returns a complete snapshot, including deletions.
pub fn merge_string_vars(
    vars: &mut serde_json::Map<String, Value>,
    svars: &BTreeMap<String, String>,
) {
    vars.retain(|key, _| svars.contains_key(key));
    for (k, v) in svars {
        vars.insert(k.clone(), Value::String(v.clone()));
    }
}
