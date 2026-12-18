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
/// Copies literal spans in bulk via `find("{{")` instead of char-by-char, and
/// returns `Cow::Borrowed` with zero allocation when no placeholder resolves.
pub(crate) fn substitute_once_cow<'a>(
    input: &'a str,
    vars: &serde_json::Map<String, Value>,
) -> Cow<'a, str> {
    use std::fmt::Write as _;

    let Some(first) = input.find("{{") else {
        return Cow::Borrowed(input);
    };
    let mut out: Option<String> = None;
    let mut rest = input;
    let mut pos = first;
    let mut committed = 0usize;
    loop {
        let after_open = &rest[pos + 2..];
        let Some(end) = after_open.find("}}") else {
            if let Some(mut buf) = out {
                buf.push_str(&input[committed..]);
                return Cow::Owned(buf);
            }
            return Cow::Borrowed(input);
        };
        let abs_open = input.len() - rest.len() + pos;
        let abs_after_close = abs_open + 2 + end + 2;
        let name = after_open[..end].trim();
        let resolved_var = vars.get(name);
        let is_dynamic = resolved_var.is_none() && is_dynamic_var(name);
        if resolved_var.is_some() || is_dynamic {
            let buf = out.get_or_insert_with(|| String::with_capacity(input.len()));
            buf.push_str(&input[committed..abs_open]);
            if let Some(v) = resolved_var {
                match v {
                    Value::String(s) => buf.push_str(s),
                    Value::Null => {}
                    Value::Bool(b) => buf.push_str(if *b { "true" } else { "false" }),
                    Value::Number(n) => {
                        let _ = write!(buf, "{n}");
                    }
                    other => {
                        let _ = write!(buf, "{other}");
                    }
                }
            } else {
                write_dynamic_var(buf, name);
            }
            committed = abs_after_close;
        }
        rest = &after_open[end + 2..];
        match rest.find("{{") {
            Some(next) => pos = next,
            None => {
                if let Some(mut buf) = out {
                    buf.push_str(&input[committed..]);
                    return Cow::Owned(buf);
                }
                return Cow::Borrowed(input);
            }
        }
    }
}

fn is_dynamic_var(name: &str) -> bool {
    matches!(
        name,
        "$guid" | "$randomUUID" | "$timestamp" | "$isoTimestamp" | "$randomInt"
    )
}

fn write_dynamic_var(out: &mut String, name: &str) {
    use std::fmt::Write as _;
    use std::time::{SystemTime, UNIX_EPOCH};
    match name {
        "$guid" | "$randomUUID" => {
            let _ = write!(out, "{}", uuid::Uuid::new_v4());
        }
        "$timestamp" => {
            let secs = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let _ = write!(out, "{secs}");
        }
        "$isoTimestamp" => {
            let _ = write!(out, "{}", chrono::Utc::now().to_rfc3339());
        }
        "$randomInt" => {
            let _ = write!(out, "{}", rand::random::<u32>() % 1000);
        }
        _ => {}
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
#[allow(dead_code)]
pub(crate) fn resolve_dynamic_var(name: &str) -> Option<String> {
    if !is_dynamic_var(name) {
        return None;
    }
    let mut out = String::with_capacity(36);
    write_dynamic_var(&mut out, name);
    Some(out)
}

/// Extract enabled `(key, value)` pairs from a `[{key,value,enabled}]` array.
/// A missing `enabled` field defaults to true.
pub(crate) fn enabled_kv(v: &Value) -> Vec<(String, String)> {
    let Some(arr) = v.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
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
    out
}

fn value_contains_placeholder(v: &Value) -> bool {
    match v {
        Value::String(s) => s.contains("{{"),
        Value::Array(arr) => arr.iter().any(value_contains_placeholder),
        Value::Object(map) => map
            .iter()
            .any(|(k, val)| k.contains("{{") || value_contains_placeholder(val)),
        Value::Null | Value::Bool(_) | Value::Number(_) => false,
    }
}

/// Reject overrides that could recursively expand a workspace secret.
/// Checks both string values and nested JSON arrays/objects without allocating
/// full serialized strings.
pub fn check_override_vars(vars: &serde_json::Map<String, Value>) -> Result<(), String> {
    for (key, value) in vars {
        if value_contains_placeholder(value) {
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

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn substitute_cow_borrows_without_allocation_when_only_unknown_placeholders_present() {
        let vars = serde_json::Map::new();
        let input = "https://api.example.com/{{unknown}}/items/{{also_missing}}";
        let res = substitute_cow(input, &vars);
        assert!(
            matches!(res, Cow::Borrowed(_)),
            "unresolved placeholders must stay Cow::Borrowed without allocating"
        );
        assert_eq!(res.as_ref(), input);
    }

    #[test]
    fn check_override_vars_rejects_nested_placeholders_in_arrays_and_objects() {
        let mut ok_vars = serde_json::Map::new();
        ok_vars.insert("count".into(), serde_json::json!(42));
        ok_vars.insert(
            "nested".into(),
            serde_json::json!({"a": ["plain", 1, true]}),
        );
        assert!(check_override_vars(&ok_vars).is_ok());

        let mut bad_vars = serde_json::Map::new();
        bad_vars.insert("nested".into(), serde_json::json!({"a": ["{{secret}}"]}));
        assert!(check_override_vars(&bad_vars).is_err());

        let mut bad_key = serde_json::Map::new();
        bad_key.insert("nested".into(), serde_json::json!({"{{secret}}": "v"}));
        assert!(check_override_vars(&bad_key).is_err());
    }
}
