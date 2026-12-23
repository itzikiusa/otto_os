//! Sample values that fit a schema.

use serde_json::{json, Map, Value};

use super::refs::resolve;

const MAX_DEPTH: usize = 12;

/// A value that matches `schema`, using its own examples where it has them.
pub fn example_for(spec: &Value, schema: &Value) -> Value {
    build(spec, schema, &mut Vec::new(), 0).unwrap_or(Value::Null)
}

/// `None` when the schema only leads back to itself.
fn build(spec: &Value, schema: &Value, open: &mut Vec<String>, depth: usize) -> Option<Value> {
    if depth > MAX_DEPTH {
        return None;
    }
    let map = schema.as_object()?;
    if let Some(reference) = map.get("$ref").and_then(Value::as_str) {
        if open.iter().any(|o| o == reference) {
            return None;
        }
        let target = resolve(spec, reference)?;
        open.push(reference.to_owned());
        let out = build(spec, target, open, depth + 1);
        open.pop();
        return out;
    }
    if let Some(example) = map.get("example") {
        return Some(example.clone());
    }
    if let Some(first) = map.get("examples").and_then(|e| e.get(0)) {
        return Some(first.clone());
    }
    if let Some(default) = map.get("default") {
        if !default.is_null() {
            return Some(default.clone());
        }
    }
    if let Some(first) = map.get("enum").and_then(|e| e.get(0)) {
        return Some(first.clone());
    }
    if let Some(parts) = map.get("allOf").and_then(Value::as_array) {
        let mut merged = Map::new();
        let mut plain = None;
        let own = Value::Object(
            map.iter()
                .filter(|(k, _)| k.as_str() != "allOf")
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        );
        for part in parts.iter().chain(std::iter::once(&own)) {
            if part.as_object().is_some_and(|p| {
                !p.contains_key("type")
                    && !p.contains_key("properties")
                    && !p.contains_key("$ref")
                    && !p.contains_key("allOf")
                    && !p.contains_key("anyOf")
                    && !p.contains_key("oneOf")
            }) {
                continue;
            }
            match build(spec, part, open, depth + 1)? {
                Value::Object(fields) => merged.extend(fields),
                other => plain = Some(other),
            }
        }
        return Some(match plain {
            Some(value) if merged.is_empty() => value,
            _ => Value::Object(merged),
        });
    }
    for key in ["oneOf", "anyOf"] {
        if let Some(options) = map.get(key).and_then(Value::as_array) {
            let found = options
                .iter()
                .find_map(|o| build(spec, o, open, depth + 1));
            if found.is_some() {
                return found;
            }
        }
    }
    let kind = map
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or(if map.contains_key("items") {
            "array"
        } else {
            "object"
        });
    Some(match kind {
        "string" => Value::String(text(map)),
        "integer" => json!(number(map, 1.0) as i64),
        "number" => {
            let value = number(map, 0.01);
            if value.fract() == 0.0 {
                json!(value as i64)
            } else {
                json!(value)
            }
        }
        "boolean" => json!(true),
        "array" => {
            let least = map.get("minItems").and_then(Value::as_u64).unwrap_or(0);
            let item = map
                .get("items")
                .and_then(|i| build(spec, i, open, depth + 1));
            match item {
                Some(item) => {
                    let most = map.get("maxItems").and_then(Value::as_u64).unwrap_or(50);
                    let count = least.max(1).min(most).min(50) as usize;
                    Value::Array(vec![item; count])
                }
                None if least == 0 => json!([]),
                None => return None,
            }
        }
        _ => {
            let required: Vec<&str> = map
                .get("required")
                .and_then(Value::as_array)
                .map(|r| r.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            let mut out = Map::new();
            for (name, property) in map
                .get("properties")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
            {
                match build(spec, property, open, depth + 1) {
                    Some(value) => {
                        out.insert(name.clone(), value);
                    }
                    // A field that leads back here is left out when it may be.
                    None if property.get("nullable") == Some(&json!(true)) => {
                        out.insert(name.clone(), Value::Null);
                    }
                    None if required.contains(&name.as_str()) => return None,
                    None => {}
                }
            }
            if out.is_empty() {
                if let Some(extra) = map.get("additionalProperties").filter(|a| a.is_object()) {
                    if let Some(value) = build(spec, extra, open, depth + 1) {
                        out.insert("key".to_owned(), value);
                    }
                }
            }
            Value::Object(out)
        }
    })
}

fn limit(map: &Map<String, Value>, key: &str) -> Option<f64> {
    map.get(key).and_then(Value::as_f64)
}

/// A number inside the limits, a multiple of `multipleOf` when there is one.
fn number(map: &Map<String, Value>, least_step: f64) -> f64 {
    let step = limit(map, "multipleOf")
        .filter(|s| *s > 0.0)
        .unwrap_or(least_step);
    let open_low = map.get("exclusiveMinimum") == Some(&json!(true));
    let open_high = map.get("exclusiveMaximum") == Some(&json!(true));
    let low = limit(map, "minimum");
    let high = limit(map, "maximum");
    let fits = |v: f64| {
        low.is_none_or(|l| if open_low { v > l } else { v >= l })
            && high.is_none_or(|h| if open_high { v < h } else { v <= h })
    };
    let whole = limit(map, "multipleOf").unwrap_or(1.0).max(1.0);
    if fits(whole) {
        return whole;
    }
    if let Some(low) = low {
        let first = (low / step).ceil() * step;
        return if fits(first) { first } else { first + step };
    }
    match high {
        Some(high) => {
            let last = (high / step).floor() * step;
            if fits(last) {
                last
            } else {
                last - step
            }
        }
        None => 1.0,
    }
}

fn text(map: &Map<String, Value>) -> String {
    if let Some(pattern) = map.get("pattern").and_then(Value::as_str) {
        if let Some(value) = from_pattern(pattern) {
            return value;
        }
    }
    let known = match map.get("format").and_then(Value::as_str).unwrap_or("") {
        "date-time" => "2025-01-31T12:00:00Z",
        "date" => "2025-01-31",
        "time" => "12:00:00",
        "uuid" => "3f2b8c1e-5a4d-4c6b-9e7f-1a2b3c4d5e6f",
        "email" => "name@example.com",
        "uri" | "url" => "https://example.com",
        "hostname" => "example.com",
        "ipv4" | "ip" => "192.0.2.1",
        "ipv6" => "2001:db8::1",
        "byte" => "dGV4dA==",
        "decimal" => "1.00",
        _ => "",
    };
    if !known.is_empty() {
        return known.to_owned();
    }
    let least = limit(map, "minLength").unwrap_or(0.0).min(10_000.0) as usize;
    let most = limit(map, "maxLength").map_or(usize::MAX, |m| m as usize);
    let mut out = "text".to_owned();
    while out.len() < least {
        out.push('x');
    }
    out.truncate(most);
    out
}

/// A string for the simple patterns specs use: literals, classes and counts.
fn from_pattern(pattern: &str) -> Option<String> {
    let chars: Vec<char> = pattern.trim_start_matches('^').chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let sample = match chars[i] {
            '$' if i + 1 == chars.len() => break,
            '[' => {
                let end = (i + 1..chars.len()).find(|e| chars[*e] == ']' && *e > i + 1)?;
                let class = &chars[i + 1..end];
                if class.first() == Some(&'^') {
                    return None;
                }
                i = end;
                match class.first()? {
                    '\\' => escape(*class.get(1)?)?,
                    c => *c,
                }
            }
            '\\' => {
                i += 1;
                escape(*chars.get(i)?)?
            }
            '.' => 'a',
            '(' | ')' | '|' | '*' | '+' | '?' | '{' => return None,
            c => c,
        };
        i += 1;
        let mut count = 1usize;
        match chars.get(i) {
            Some('*' | '?') => {
                count = 0;
                i += 1;
            }
            Some('+') => i += 1,
            Some('{') => {
                let end = (i..chars.len()).find(|e| chars[*e] == '}')?;
                let body: String = chars[i + 1..end].iter().collect();
                count = body.split(',').next()?.trim().parse().ok()?;
                i = end + 1;
            }
            _ => {}
        }
        if count > 1_000 {
            return None;
        }
        out.extend(std::iter::repeat_n(sample, count));
    }
    Some(out)
}

fn escape(c: char) -> Option<char> {
    match c {
        'd' => Some('1'),
        'w' => Some('a'),
        's' => Some(' '),
        'D' | 'W' | 'S' | 'b' | 'B' => None,
        c if c.is_alphanumeric() => None,
        c => Some(c),
    }
}
