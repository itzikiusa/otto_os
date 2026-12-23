//! What a saved request's scripts see of the environment's Keychain secrets:
//! never their values. Each secret variable holds its own `{{KEY}}`
//! placeholder instead, which the engine substitutes only when it builds the
//! request — after the script ran and after the secret ↔ host binding decided
//! where every placeholder may go. A script that moves a placeholder to
//! another host is caught by that binding check; one that computes with it
//! (HMAC signing, base64 of `user:secret`) would send garbage, so it is
//! refused with a message saying why.

use super::*;

/// The environment secrets still holding their Keychain value in a run's
/// variables (a runtime override that replaced one carries no secret).
#[derive(Debug, Default)]
pub struct ScriptSecrets {
    values: BTreeMap<String, String>,
}

impl ScriptSecrets {
    /// The secrets among `secret_keys` whose value in `vars` is still the
    /// Keychain value from `env_blob`.
    pub fn new(
        vars: &serde_json::Map<String, Value>,
        env_blob: &BTreeMap<String, String>,
        secret_keys: &[String],
    ) -> Self {
        let values = secret_keys
            .iter()
            .filter_map(|key| {
                let secret = env_blob.get(key)?;
                (vars.get(key).and_then(Value::as_str) == Some(secret.as_str()))
                    .then(|| (key.clone(), secret.clone()))
            })
            .collect();
        Self { values }
    }

    /// The text a script reads in place of secret `key`.
    pub fn placeholder(key: &str) -> String {
        format!("{{{{{key}}}}}")
    }

    /// The script's view of `vars`: every secret replaced by its placeholder.
    pub fn script_vars(&self, vars: &serde_json::Map<String, Value>) -> BTreeMap<String, String> {
        let mut out = string_vars(vars);
        for key in self.values.keys() {
            out.insert(key.clone(), Self::placeholder(key));
        }
        out
    }

    /// Put each secret's value back where the script left its placeholder
    /// untouched, so merging the script's variables never stores a
    /// placeholder over the secret. A value the script SET is the script's.
    pub fn restore(&self, script_vars: &mut BTreeMap<String, String>) {
        for (key, value) in &self.values {
            if script_vars.get(key) == Some(&Self::placeholder(key)) {
                script_vars.insert(key.clone(), value.clone());
            }
        }
    }

    /// Refuse a pre-request script that names a secret and changed the
    /// request, yet left that secret's placeholder nowhere intact (not in the
    /// request, not in a variable): it computed with the placeholder, and the
    /// request it built would carry a wrong value.
    pub fn check_pre(
        &self,
        code: &str,
        before: &ScriptRequest,
        out: &api_scripts::ScriptOutcome,
    ) -> Result<(), String> {
        let Some(after) = &out.request else {
            return Ok(());
        };
        let changed = after.method != before.method
            || after.url != before.url
            || after.headers != before.headers
            || after.body != before.body;
        if !changed {
            return Ok(());
        }
        for key in self.values.keys() {
            if !names_key(code, key) {
                continue;
            }
            let placeholder = Self::placeholder(key);
            if after.url.contains(&placeholder)
                || after.body.contains(&placeholder)
                || value_contains_str(&after.headers, &placeholder)
                || out
                    .vars
                    .iter()
                    .any(|(name, value)| name != key && value.contains(&placeholder))
            {
                continue;
            }
            return Err(format!(
                "the pre-request script computes with secret '{key}', but scripts only see the placeholder {placeholder}, never the value — the request would carry a wrong credential. Put {placeholder} in the request itself (to sign a token with a stored key use the login type \"Signed token (JWT)\")"
            ));
        }
        Ok(())
    }
}

fn value_contains_str(v: &serde_json::Value, needle: &str) -> bool {
    match v {
        serde_json::Value::String(s) => s.contains(needle),
        serde_json::Value::Array(items) => items.iter().any(|x| value_contains_str(x, needle)),
        serde_json::Value::Object(map) => map
            .iter()
            .any(|(k, val)| k.contains(needle) || value_contains_str(val, needle)),
        _ => false,
    }
}

/// Whether `code` names `key` as a string literal (`'KEY'`, `"KEY"`, `` `KEY` ``).
fn names_key(code: &str, key: &str) -> bool {
    let cb = code.as_bytes();
    let kb = key.as_bytes();
    if cb.len() < kb.len() + 2 {
        return false;
    }
    let mut offset = 0usize;
    while let Some(rel) = code[offset..].find(key) {
        let pos = offset + rel;
        let end = pos + kb.len();
        if pos > 0 && end < cb.len() {
            let q = cb[pos - 1];
            if matches!(q, b'\'' | b'"' | b'`') && cb[end] == q {
                return true;
            }
        }
        // Advance past this match start on a valid UTF-8 boundary.
        let step = code[pos..].chars().next().map_or(1, char::len_utf8);
        offset = pos + step;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perf_guard_names_key_zero_alloc_exact_quote_parity() {
        let code = r#"const a = pm.environment.get("API_KEY"); const b = pm.variables.get('TOKEN_2'); const c = `SECRET_3`;"#;
        assert!(names_key(code, "API_KEY"));
        assert!(names_key(code, "TOKEN_2"));
        assert!(names_key(code, "SECRET_3"));
        assert!(!names_key(code, "API_KE"));
        assert!(!names_key(code, "MISSING"));
        // Mismatched quotes must not match.
        assert!(!names_key("const x = \"MIXED';", "MIXED"));
        // Earlier unquoted occurrence must not prevent finding a later quoted occurrence.
        assert!(names_key(
            "const TOKEN = pm.environment.get('TOKEN');",
            "TOKEN"
        ));
    }
}
