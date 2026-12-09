//! Redaction applied to every response before it reaches an agent, the
//! request log or a report (docs/design/security-review-flow.md §b).

use std::collections::BTreeMap;

use reqwest::header::HeaderMap;
use serde_json::Value;

/// Removes credentials from traffic: the literal secrets it was given (raw,
/// JSON-escaped and percent-encoded) become `[credential:<profile>]`, and
/// credential-named headers and JSON fields lose their value.
#[derive(Default)]
pub(crate) struct Redactor {
    literals: Vec<(String, String)>,
}

impl Redactor {
    pub(crate) fn secret(&mut self, value: &str, profile: &str) {
        if value.len() < 4 {
            return;
        }
        let label = format!("[credential:{profile}]");
        let json = serde_json::to_string(value).unwrap_or_default();
        let encoded =
            percent_encoding::utf8_percent_encode(value, percent_encoding::NON_ALPHANUMERIC)
                .to_string();
        for form in [
            value.to_string(),
            json.trim_matches('"').to_string(),
            encoded,
        ] {
            if !self.literals.iter().any(|(l, _)| *l == form) {
                self.literals.push((form, label.clone()));
            }
        }
        // Longest first, so a secret that contains another is replaced whole.
        self.literals
            .sort_by_key(|(l, _)| std::cmp::Reverse(l.len()));
    }

    pub(crate) fn text(&self, text: &str) -> String {
        self.literals
            .iter()
            .fold(text.to_string(), |acc, (needle, label)| {
                acc.replace(needle, label)
            })
    }

    /// A body as text: JSON gets its credential-named fields blanked, then
    /// every body loses the literal secrets.
    pub(crate) fn body(&self, bytes: &[u8]) -> String {
        match serde_json::from_slice::<Value>(bytes) {
            Ok(mut json) => {
                blank_fields(&mut json);
                self.text(&json.to_string())
            }
            Err(_) => self.text(&String::from_utf8_lossy(bytes)),
        }
    }

    /// Headers with credential-bearing values replaced by their size;
    /// `inject` is the profile's own header (lower-case).
    pub(crate) fn headers(
        &self,
        headers: &HeaderMap,
        inject: Option<&str>,
    ) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for (name, value) in headers {
            let name = name.as_str();
            let value = if secret_header(name) || Some(name) == inject {
                format!("[redacted:{} bytes]", value.len())
            } else {
                self.text(&String::from_utf8_lossy(value.as_bytes()))
            };
            out.entry(name.to_string())
                .and_modify(|v: &mut String| {
                    v.push_str(", ");
                    v.push_str(&value)
                })
                .or_insert(value);
        }
        out
    }
}

fn secret_header(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    matches!(
        name.as_str(),
        "authorization" | "proxy-authorization" | "cookie" | "set-cookie"
    ) || ["token", "secret", "session", "key", "auth"]
        .iter()
        .any(|w| name.contains(w))
}

fn secret_field(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [
        "token", "secret", "password", "session", "refresh", "apikey", "api_key", "api-key",
    ]
    .iter()
    .any(|w| name.contains(w))
}

fn blank_fields(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                if secret_field(k) && !v.is_null() {
                    *v = Value::String("[redacted]".into());
                } else {
                    blank_fields(v);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(blank_fields),
        _ => {}
    }
}
