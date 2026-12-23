//! Following `$ref` inside one document.

use serde_json::{Map, Value};

/// Deepest nesting that is followed.
const MAX_DEPTH: usize = 60;
/// Most nodes one resolved copy may have; beyond it references stay as they are.
const MAX_NODES: usize = 60_000;

/// The target of a local reference such as `#/components/schemas/Order`.
pub(crate) fn resolve<'a>(spec: &'a Value, reference: &str) -> Option<&'a Value> {
    let mut at = spec;
    let path = reference.strip_prefix('#')?;
    for part in path.split('/').skip(1) {
        let key = decode(part);
        at = match at {
            Value::Object(map) => map.get(&key)?,
            Value::Array(items) => items.get(key.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(at)
}

/// Undo the escapes of a JSON pointer inside a URL fragment.
fn decode(part: &str) -> String {
    let bytes = part.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%')
            .then(|| part.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out)
        .replace("~1", "/")
        .replace("~0", "~")
}

/// A copy of `node` with every local `$ref` replaced by what it points to.
///
/// A type that contains itself keeps the inner `$ref`, which still resolves
/// against `spec`; so does everything past the depth and size limits.
pub fn deref(spec: &Value, node: &Value) -> Value {
    let mut left = MAX_NODES;
    expand(spec, node, &mut Vec::new(), 0, &mut left)
}

fn expand(
    spec: &Value,
    node: &Value,
    open: &mut Vec<String>,
    depth: usize,
    left: &mut usize,
) -> Value {
    if depth > MAX_DEPTH || *left == 0 {
        return node.clone();
    }
    *left -= 1;
    match node {
        Value::Object(map) => {
            if let Some(Value::String(reference)) = map.get("$ref") {
                if open.contains(reference) {
                    return node.clone();
                }
                let Some(target) = resolve(spec, reference) else {
                    return node.clone();
                };
                open.push(reference.clone());
                let out = expand(spec, target, open, depth + 1, left);
                open.pop();
                return out;
            }
            let mut out = Map::new();
            for (key, value) in map {
                // Sample data may hold a key called `$ref` of its own.
                let sample = matches!(key.as_str(), "example" | "default" | "enum");
                let value = if sample {
                    value.clone()
                } else {
                    expand(spec, value, open, depth + 1, left)
                };
                out.insert(key.clone(), value);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|v| expand(spec, v, open, depth + 1, left))
                .collect(),
        ),
        other => other.clone(),
    }
}
