//! Workflow references resolve against the run input and successful ancestors.
//! Never use the merged input to guess which predecessor supplied a value.
use otto_core::Error::Invalid;
use otto_core::{Error, Result};
use serde_json::{json, Value};
use std::collections::HashSet;

pub type Lookup<'a> = dyn Fn(&str) -> Option<Value> + Sync + 'a;

/// A condition's result may direct a write. Keep size markers on the
/// forwarded input and refuse to treat a missing suffix as evidence.
pub fn condition(expr: &str, input: Value, run: &Value) -> Result<(Value, Vec<String>)> {
    let root = crate::graph::condition_root(&input, run);
    if crate::http::inconclusive(expr, &root) {
        return Err(otto_core::Error::Invalid(crate::http::INCONCLUSIVE.into()));
    }
    let value = otto_core::expr::eval(expr, &root)
        .map_err(|e| otto_core::Error::Invalid(format!("condition: {e}")))?;
    let result = otto_core::expr::truthy(&value);
    let mut out = match input {
        Value::Object(m) => m,
        other => {
            let mut m = serde_json::Map::new();
            m.insert("input".into(), other);
            m
        }
    };
    out.insert("result".into(), json!(result));
    out.insert("value".into(), value);
    Ok((
        Value::Object(out),
        vec![format!("condition `{expr}` → {result}")],
    ))
}

fn missing(path: &str) -> Error {
    Error::Invalid(format!(
        "Missing required value {{{path}}}. Check its source step before running again."
    ))
}

fn select<'a>(mut v: &'a Value, fields: &str, path: &str) -> Result<&'a Value> {
    if !fields.is_empty() {
        for field in fields.split('.') {
            if field == "body" && crate::http::partial(v) {
                return Err(Error::Invalid(crate::http::INCONCLUSIVE.into()));
            }
            v = if v.is_array() {
                field.parse::<usize>().ok().and_then(|i| v.get(i))
            } else {
                v.get(field)
            }
            .ok_or_else(|| missing(path))?;
        }
    }
    if v.is_null() || v.as_str().is_some_and(|s| s.trim().is_empty()) {
        return Err(missing(path));
    }
    if crate::http::contains_partial(v) {
        return Err(Error::Invalid(crate::http::INCONCLUSIVE.into()));
    }
    Ok(v)
}

fn resolve(path: &str, input: &Value, lookup: &Lookup<'_>) -> Result<Value> {
    if let Some(key) = path.strip_prefix("input.").filter(|key| !key.is_empty()) {
        return select(input, key, path).cloned();
    }
    if let Some((id, tail)) = path
        .strip_prefix("steps.")
        .and_then(|s| s.split_once(".output"))
    {
        let fields = if tail.is_empty() {
            ""
        } else {
            tail.strip_prefix('.').ok_or_else(|| missing(path))?
        };
        let output = lookup(id).ok_or_else(|| missing(path))?;
        return select(&output, fields, path).cloned();
    }
    Err(missing(path))
}

pub fn is_reference(path: &str) -> bool {
    let key = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
    };
    let mut parts = path.split('.');
    match parts.next() {
        Some("input") => parts.next().is_some_and(key) && parts.all(key),
        Some("steps") => {
            parts.next().is_some_and(|s| {
                !s.is_empty()
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b':'))
            }) && parts.next() == Some("output")
                && parts.all(key)
        }
        _ => false,
    }
}

/// Only the two namespaces emitted by the picker are special. Preserve JSON,
/// doubled braces, ordinary prose and tokens inside a substituted value.
pub fn prompt(template: &str, input: &Value, lookup: &Lookup<'_>) -> Result<String> {
    let mut rendered = String::new();
    let mut last = 0;
    let mut open = None;
    let mut replacements = 0;
    for (i, brace) in template.match_indices(['{', '}']) {
        if brace == "{" {
            open = Some(i);
            continue;
        }
        let Some(start) = open.take() else { continue };
        let path = &template[start + 1..i];
        if template[..start].ends_with('{')
            || template[i + 1..].starts_with('}')
            || !is_reference(path)
        {
            continue;
        }
        if let Some(before) = template[last..start].strip_suffix('\\') {
            rendered.push_str(before);
            rendered.push_str(&template[start..=i]);
        } else {
            rendered.push_str(&template[last..start]);
            replacements += 1;
            if replacements > 512 {
                return Err(Invalid(
                    "Limit the prompt to 512 variable references.".into(),
                ));
            }
            let value = resolve(path, input, lookup)?;
            match value {
                Value::String(s) => rendered.push_str(&s),
                other => rendered.push_str(&other.to_string()),
            }
        }
        if rendered.len() > 1024 * 1024 {
            return Err(Error::Invalid(
                "Resolved prompt exceeds 1 MiB. Select a smaller field.".into(),
            ));
        }
        last = i + 1;
    }
    if replacements > 0 && rendered.len().saturating_add(template.len() - last) > 1024 * 1024 {
        return Err(Invalid(
            "Resolved prompt exceeds 1 MiB. Select a smaller field.".into(),
        ));
    }
    rendered.push_str(&template[last..]);
    Ok(rendered)
}

/// Replace only complete path segments. Data cannot select an origin, inject
/// another template, or alter headers, auth, query or body.
pub fn bind_path(
    url: &str,
    bindings: &Value,
    input: &Value,
    lookup: &Lookup<'_>,
) -> Result<String> {
    use std::fmt::Write;
    let map = bindings
        .as_object()
        .ok_or_else(|| Invalid("Expected path parameter mappings.".into()))?;
    if map.is_empty() {
        return Ok(url.to_owned());
    }
    let path_end = url.find(['?', '#']).unwrap_or(url.len());
    let prefix = &url[..path_end];
    let authority = prefix.find("://").map_or(0, |i| i + 3);
    let path_start = prefix[authority..]
        .find('/')
        .map_or(path_end, |i| authority + i);
    let mut used = HashSet::new();
    let mut result = prefix[..path_start].to_string();
    for segment in prefix[path_start..].split('/').skip(1) {
        result.push('/');
        let key = segment
            .strip_prefix("{{")
            .and_then(|s| s.strip_suffix("}}"))
            .or_else(|| segment.strip_prefix(':'));
        let Some((name, source)) = key.and_then(|name| map.get_key_value(name)) else {
            result.push_str(segment);
            continue;
        };
        used.insert(name);
        let path = source
            .as_str()
            .ok_or_else(|| Invalid(format!("Map the {name} path parameter.")))?;
        let value = resolve(path, input, lookup)?;
        let text = match value {
            Value::String(text) => text,
            Value::Number(n) => n.to_string(),
            _ => {
                return Err(Invalid(format!(
                    "Path parameter {name} needs text or a number from {{{path}}}."
                )))
            }
        };
        if matches!(text.as_str(), "." | "..")
            || text.len() > 2048
            || text.chars().any(char::is_control)
        {
            return Err(Invalid(format!(
                "Invalid path segment for {name} from {{{path}}}."
            )));
        }
        for b in text.bytes() {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                result.push(b as char);
            } else {
                let _ = write!(result, "%{b:02X}");
            }
        }
    }
    if used.len() != map.len() {
        return Err(Invalid(
            "A mapped parameter is no longer a path segment. Review the request.".into(),
        ));
    }
    result.push_str(&url[path_end..]);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapped_records_are_ephemeral_and_fail_closed() {
        let template = "https://example.invalid/api/{{id}}?q={{id}}";
        let map = json!({"id":"input.record.id"});
        for (id, encoded) in [("A", "A"), ("B /?#", "B%20%2F%3F%23")] {
            let url = bind_path(template, &map, &json!({"record":{"id":id}}), &|_| None).unwrap();
            assert_eq!(
                url,
                format!("https://example.invalid/api/{encoded}?q={{{{id}}}}")
            );
        }
        for id in [json!(null), json!(""), json!(".."), json!([])] {
            assert!(bind_path(template, &map, &json!({"record":{"id":id}}), &|_| None).is_err());
        }
        assert!(bind_path(
            "https://{{id}}/api",
            &map,
            &json!({"record":{"id":1}}),
            &|_| None
        )
        .is_err());
        assert_eq!(template, "https://example.invalid/api/{{id}}?q={{id}}");
        let map = json!({"id":"steps.source.output.body.id"});
        let url = bind_path(template, &map, &Value::Null, &|_| {
            Some(json!({"body":{"id":42}}))
        })
        .unwrap();
        assert!(url.contains("/api/42?"));
    }

    #[test]
    fn partial_body_cannot_drive_a_write_but_status_can_be_verified() {
        let response = json!({"status":200,"body":"prefix","truncated":true,"too_large":false});
        let error = condition("!has(body.approved)", response.clone(), &Value::Null).unwrap_err();
        assert!(error.to_string().contains("Inconclusive"));
        let (out, _) = condition("status == 200", response, &Value::Null).unwrap();
        assert_eq!(out["result"], true);
        assert!(crate::http::check_consumer("db_execute", &out).is_err());
        assert!(crate::http::check_consumer("channel_notify", &out).is_err());
        assert!(crate::http::check_consumer("condition", &out).is_ok());
    }

    #[test]
    fn saved_api_preflight_validates_mapping_paths_and_body_modes() {
        let validate = |params: Value| {
            let graph = serde_json::from_value(
                json!({"nodes":[{"id":"api", "kind":"api_run", "params":params}],"edges":[]}),
            )
            .unwrap();
            crate::validation::validate(&graph)
        };
        assert!(
            validate(json!({"request_id":"saved", "path_bindings":{"id":"input.id"}})).is_empty()
        );
        assert!(
            validate(json!({"request_id":"saved", "path_bindings":{"id":"input."}}))
                .iter()
                .any(|i| i.field == "path_bindings")
        );
        assert!(
            validate(json!({"url":"https://example.invalid","body_mode":"unknown"}))
                .iter()
                .any(|i| i.field == "body_mode")
        );
    }

    #[test]
    fn origin_aware_prompt_expands_once_and_preserves_literals() {
        let input = json!({"id":"A-9", "ok":false, "count":0});
        let output = |id: &str| (id == "a-1").then(|| json!({"reply":"keep {input.id}"}));
        let text = prompt(r#"For {input.id}, {steps.a-1.output.reply} {input.ok} {input.count} {"k":2} {{input.id}} \{input.id}"#, &input, &output).unwrap();
        assert_eq!(
            text,
            r#"For A-9, keep {input.id} false 0 {"k":2} {{input.id}} {input.id}"#
        );
        assert!(prompt("{steps.skipped.output.reply}", &input, &output)
            .unwrap_err()
            .to_string()
            .contains("steps.skipped"));
        assert!(prompt("{input.id}", &json!({"id":"  "}), &output).is_err());
    }
}
