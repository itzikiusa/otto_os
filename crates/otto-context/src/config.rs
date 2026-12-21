//! Read/write the per-workspace context config under `Workspace.settings`.
//!
//! Mirrors `otto-improve::config`: the `context` block lives alongside other
//! settings keys (`self_improvement`, `network_listener`, …) and is merged back
//! without disturbing them.

use std::path::PathBuf;

use otto_core::api::WorkspaceContextConfig;
use serde_json::Value;

use crate::inspect::RequestBudgetReservation;

/// Parse the `context` block out of `Workspace.settings`, falling back to
/// defaults when the key is absent or malformed.
pub fn from_settings(settings: &Value) -> WorkspaceContextConfig {
    settings
        .get("context")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

/// Extract an optional configured [`RequestBudgetReservation`] from
/// `Workspace.settings.context.request_budget` (or flat
/// `min_user_request_tokens` / `context_window_tokens` /
/// `response_headroom_tokens` fields inside `settings.context`) (OT-07.06).
pub fn request_budget_from_settings(settings: &Value) -> Option<RequestBudgetReservation> {
    let ctx = settings.get("context")?;
    if let Some(raw) = ctx.get("request_budget") {
        if raw.is_null() {
            return None;
        }
        if let Ok(parsed) = serde_json::from_value::<RequestBudgetReservation>(raw.clone()) {
            return Some(parsed);
        }
        if let Some(obj) = raw.as_object() {
            let defaults = RequestBudgetReservation::default();
            return Some(RequestBudgetReservation {
                context_window_tokens: obj
                    .get("context_window_tokens")
                    .and_then(Value::as_u64)
                    .map(|v| v as usize)
                    .unwrap_or(defaults.context_window_tokens),
                min_user_request_tokens: obj
                    .get("min_user_request_tokens")
                    .and_then(Value::as_u64)
                    .map(|v| v as usize)
                    .unwrap_or(defaults.min_user_request_tokens),
                response_headroom_tokens: obj
                    .get("response_headroom_tokens")
                    .and_then(Value::as_u64)
                    .map(|v| v as usize)
                    .unwrap_or(defaults.response_headroom_tokens),
            });
        }
    }
    let has_flat = ctx.get("min_user_request_tokens").is_some()
        || ctx.get("context_window_tokens").is_some()
        || ctx.get("response_headroom_tokens").is_some();
    if has_flat {
        let defaults = RequestBudgetReservation::default();
        return Some(RequestBudgetReservation {
            context_window_tokens: ctx
                .get("context_window_tokens")
                .and_then(Value::as_u64)
                .map(|v| v as usize)
                .unwrap_or(defaults.context_window_tokens),
            min_user_request_tokens: ctx
                .get("min_user_request_tokens")
                .and_then(Value::as_u64)
                .map(|v| v as usize)
                .unwrap_or(defaults.min_user_request_tokens),
            response_headroom_tokens: ctx
                .get("response_headroom_tokens")
                .and_then(Value::as_u64)
                .map(|v| v as usize)
                .unwrap_or(defaults.response_headroom_tokens),
        });
    }
    None
}

/// Merge a [`RequestBudgetReservation`] into `settings.context.request_budget`
/// while preserving every other context and workspace setting (OT-07.06).
pub fn write_request_budget_into_settings(
    settings: &Value,
    budget: Option<RequestBudgetReservation>,
) -> Value {
    let mut obj = settings.as_object().cloned().unwrap_or_default();
    let mut ctx_obj = obj
        .get("context")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    match budget {
        Some(b) => {
            ctx_obj.insert(
                "request_budget".to_string(),
                serde_json::to_value(b).unwrap_or(Value::Null),
            );
        }
        None => {
            ctx_obj.remove("request_budget");
            ctx_obj.remove("min_user_request_tokens");
            ctx_obj.remove("context_window_tokens");
            ctx_obj.remove("response_headroom_tokens");
        }
    }
    obj.insert("context".to_string(), Value::Object(ctx_obj));
    crate::bump_context_revision();
    Value::Object(obj)
}

/// Extract any registered Vault root paths stored in `Workspace.settings`
/// (`vault_root`, `vault_roots`, or `context.vault_root`) (OT-07.09).
pub fn vault_roots_from_settings(settings: &Value) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for raw in [
        settings.get("vault_root").and_then(Value::as_str),
        settings
            .get("context")
            .and_then(|c| c.get("vault_root"))
            .and_then(Value::as_str),
    ]
    .into_iter()
    .flatten()
    {
        let t = raw.trim();
        if !t.is_empty() {
            let p = PathBuf::from(t);
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    for arr in [
        settings.get("vault_roots").and_then(Value::as_array),
        settings
            .get("context")
            .and_then(|c| c.get("vault_roots"))
            .and_then(Value::as_array),
    ]
    .into_iter()
    .flatten()
    {
        for item in arr.iter().filter_map(Value::as_str) {
            let t = item.trim();
            if !t.is_empty() {
                let p = PathBuf::from(t);
                if !out.contains(&p) {
                    out.push(p);
                }
            }
        }
    }
    out
}

/// Merge a context config back into a settings JSON value under the `context`
/// key, leaving every other settings key (and any nested `request_budget` or
/// `vault_root` overrides inside `context`) untouched. Returns the new
/// settings object.
pub fn write_into_settings(settings: &Value, cfg: &WorkspaceContextConfig) -> Value {
    let mut obj = settings.as_object().cloned().unwrap_or_default();
    let prev_budget = settings
        .get("context")
        .and_then(|c| c.get("request_budget"))
        .cloned();
    let prev_vault_root = settings
        .get("context")
        .and_then(|c| c.get("vault_root"))
        .cloned();
    let mut next_ctx = serde_json::to_value(cfg).unwrap_or(Value::Null);
    if let Some(map) = next_ctx.as_object_mut() {
        if let Some(b) = prev_budget {
            map.insert("request_budget".to_string(), b);
        }
        if let Some(vr) = prev_vault_root {
            map.insert("vault_root".to_string(), vr);
        }
    }
    obj.insert("context".to_string(), next_ctx);
    crate::bump_context_revision();
    Value::Object(obj)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn missing_block_yields_defaults() {
        let cfg = from_settings(&json!({"other": 1}));
        assert!(cfg.skills.is_none());
        assert!(cfg.soul.is_none());
        assert_eq!(cfg.extra_context_md, "");
        assert!(cfg.include_memory);
    }

    #[test]
    fn null_skills_parses_to_none() {
        let cfg = from_settings(&json!({"context": {"skills": null, "soul": "otto"}}));
        assert!(cfg.skills.is_none());
        assert_eq!(cfg.soul.as_deref(), Some("otto"));
        // include_memory defaults to true when omitted.
        assert!(cfg.include_memory);
    }

    #[test]
    fn explicit_values_parse() {
        let cfg = from_settings(&json!({
            "context": {
                "skills": ["a", "b"],
                "soul": "otto",
                "extra_context_md": "hello",
                "include_memory": false
            }
        }));
        assert_eq!(
            cfg.skills.as_deref(),
            Some(&["a".to_string(), "b".to_string()][..])
        );
        assert_eq!(cfg.extra_context_md, "hello");
        assert!(!cfg.include_memory);
    }

    #[test]
    fn write_preserves_other_keys() {
        let settings = json!({"keep": "me", "self_improvement": {"enabled": true}});
        let cfg = WorkspaceContextConfig {
            soul: Some("otto".into()),
            ..Default::default()
        };
        let out = write_into_settings(&settings, &cfg);
        assert_eq!(out.get("keep").unwrap(), "me");
        assert!(out
            .get("self_improvement")
            .unwrap()
            .get("enabled")
            .unwrap()
            .as_bool()
            .unwrap());
        assert_eq!(
            out.get("context")
                .unwrap()
                .get("soul")
                .unwrap()
                .as_str()
                .unwrap(),
            "otto"
        );
    }
}
