//! Outward catalog projections and switches shared by v1 and Code Mode.
use super::{
    merge_enabled, otto_tool_specs_cached, tool_category, tool_is_dangerous, tool_is_irreversible,
    tool_is_mutating,
};
use crate::auto_approve as aa;
use otto_core::{auth::McpScope, Error, Result};
use otto_rbac::AuthRepo;
use otto_state::{DbPool, SettingsRepo};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// Settings key recording which `ui_*` tools existed when the operator last
/// saved the enabled-tool list (see [`merge_enabled`]).
pub const UI_TOOLS_KNOWN_KEY: &str = "mcp_otto_server_ui_tools_known";

/// How long the governed pipeline's settings reads may be served from the
/// per-process cache ([`SettingsRepo::get_cached`]). Every governed call read
/// 4–5 settings rows; a write through `SettingsRepo` (the `PATCH
/// /mcp/otto-server` and `PUT /settings` paths) invalidates at once, so this
/// only bounds staleness for out-of-process writes.
pub const SETTINGS_TTL: Duration = Duration::from_secs(2);

pub async fn enabled_tools(pool: &DbPool) -> Vec<String> {
    let settings = SettingsRepo::new(pool.clone());
    let stored = settings
        .get_cached("mcp_otto_server_tools", SETTINGS_TTL)
        .await
        .ok()
        .flatten()
        .and_then(|v| serde_json::from_value::<Vec<String>>(v).ok());
    let ui_known = settings
        .get_cached(UI_TOOLS_KNOWN_KEY, SETTINGS_TTL)
        .await
        .ok()
        .flatten()
        .and_then(|v| serde_json::from_value::<Vec<String>>(v).ok())
        .unwrap_or_default();
    merge_enabled(stored, &ui_known, &super::ui_commands::tool_names())
}

pub async fn outward_enabled(pool: &DbPool) -> bool {
    SettingsRepo::new(pool.clone())
        .get_cached("mcp_otto_server_enabled", SETTINGS_TTL)
        .await
        .ok()
        .flatten()
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

pub async fn require_approval_dangerous(pool: &DbPool) -> bool {
    SettingsRepo::new(pool.clone())
        .get_cached("mcp_require_approval_dangerous", SETTINGS_TTL)
        .await
        .ok()
        .flatten()
        .and_then(|v| v.as_bool())
        .unwrap_or(true)
}

/// Whether an explicit per-token write grant (`McpScope.allow_writes`) counts as
/// having already approved DANGEROUS tools for that token. Default **true**:
/// minting a read+write MCP token IS the approval decision, and asking again per
/// call strands automation without adding a real check. Set
/// `mcp_trust_token_write_grant: false` to restore the per-call prompt for
/// write-scoped tokens too.
pub async fn trust_token_write_grant(pool: &DbPool) -> bool {
    SettingsRepo::new(pool.clone())
        .get_cached("mcp_trust_token_write_grant", SETTINGS_TTL)
        .await
        .ok()
        .flatten()
        .and_then(|v| v.as_bool())
        .unwrap_or(true)
}

pub async fn enforce_invoke_profile(
    pool: &otto_state::DbPool,
    q: &std::collections::HashMap<String, String>,
    body_profile: Option<&str>,
    tool: &str,
) -> Result<()> {
    let q_profile = q
        .get("profile")
        .or_else(|| q.get("profiles"))
        .map(String::as_str);
    let raw = match (q_profile, body_profile) {
        (Some(a), Some(b)) if a.trim() != b.trim() => {
            return Err(Error::Invalid("conflicting profile parameters".into()));
        }
        (Some(a), _) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };
    if let Some(filter) = crate::profiles::resolve_param_strict(pool, raw).await? {
        if !filter.allows(tool) {
            return Err(Error::Forbidden(filter.denial(tool)));
        }
    }
    Ok(())
}

/// The MCP `tools/list` payload for a caller, as `[{name, description,
/// inputSchema}]`. A tool appears iff it is in the server's globally-enabled set
/// AND permitted by the caller's per-token [`McpScope`] (`None` ⇒ no per-token
/// narrowing — a normal token sees every enabled tool). This is what makes a
/// read-only token never even *see* a mutating tool, and a workspace/tool-scoped
/// token see only its slice. Listing is independent of the master on/off switch
/// (so clients can introspect); execution still honours it in `governed_invoke`.
pub async fn mcp_tools_list(pool: &DbPool, scope: Option<&McpScope>) -> Vec<Value> {
    let enabled = enabled_tools(pool).await;
    let enabled_set: HashSet<&str> = enabled.iter().map(String::as_str).collect();
    otto_tool_specs_cached()
        .iter()
        .filter(|s| {
            let name = s.get("name").and_then(Value::as_str).unwrap_or("");
            let bare = name.strip_prefix("otto.").unwrap_or(name);
            if !enabled_set.contains(bare) {
                return false;
            }
            match scope {
                None => true,
                Some(sc) => sc.deny_reason(bare, tool_is_mutating(bare), None).is_none(),
            }
        })
        .map(|s| json!({"name": s["name"], "description": s["description"], "inputSchema": s["inputSchema"]}))
        .collect()
}

/// v1 status projection, including control-plane rule badges.
pub async fn status(pool: &DbPool, user_id: &otto_core::Id) -> Result<Value> {
    let enabled = outward_enabled(pool).await;
    let on = enabled_tools(pool).await;
    let on_set: HashSet<&str> = on.iter().map(String::as_str).collect();
    let rules = otto_state::McpAutoApproveRepo::new(pool.clone())
        .cached_list()
        .await?;
    let exempt = aa::approval_exempt_tools(&rules);
    let exempt_set: HashSet<&str> = exempt.iter().map(String::as_str).collect();
    // Pre-bucket enabled auto-approve rules by target tool / category so each
    // gated tool does O(matching rules) lookups instead of scanning all rules.
    let mut tool_rules: HashMap<&str, Vec<(usize, bool, Value)>> = HashMap::new();
    let mut cat_rules: HashMap<&str, Vec<(usize, Value)>> = HashMap::new();
    for (idx, r) in rules.iter().enumerate() {
        if !r.enabled {
            continue;
        }
        match r.target_kind.as_str() {
            aa::TARGET_TOOL => {
                tool_rules.entry(r.target.as_str()).or_default().push((
                    idx,
                    r.allow_irreversible,
                    aa::personal::catalog_ref(r, user_id),
                ));
            }
            aa::TARGET_CATEGORY => {
                cat_rules
                    .entry(r.target.as_str())
                    .or_default()
                    .push((idx, aa::envelope_ref(r)));
            }
            _ => {}
        }
    }
    let tokens = super::effect::TokenFacts::load(pool).await?;
    let tools: Vec<Value> = otto_tool_specs_cached()
        .iter()
        .map(|t| {
            let name = t["name"].as_str().unwrap_or("");
            let short = name.strip_prefix("otto.").unwrap_or(name);
            let gated = tool_is_dangerous(short);
            let irreversible = tool_is_irreversible(short);
            let auto_approved_by = if gated {
                let mut matched: Vec<(usize, Value)> = Vec::new();
                if let Some(tr) = tool_rules.get(short) {
                    for (idx, allow_irrev, env_ref) in tr {
                        if !irreversible || *allow_irrev {
                            matched.push((*idx, env_ref.clone()));
                        }
                    }
                }
                if !irreversible && short != "update_workflow" {
                    if let Some(cat) = tool_category(short) {
                        if let Some(cr) = cat_rules.get(cat) {
                            for (idx, env_ref) in cr {
                                matched.push((*idx, env_ref.clone()));
                            }
                        }
                    }
                }
                matched.sort_unstable_by_key(|(idx, _)| *idx);
                matched.into_iter().map(|(_, v)| v).collect()
            } else {
                Vec::new()
            };
            let mut row = json!({
                "name": name,
                "description": t["description"],
                "mutating": t["mutating"],
                "category": t["category"],
                "enabled": on_set.contains(short),
                // Auto-approved EVERYWHERE (an enabled global per-tool rule —
                // the catalog's Auto-approve switch): calls skip the approval
                // gate and are audited `auto_approved`.
                "approval_exempt": exempt_set.contains(short),
                // The guardrail tier: no category rule reaches it; a per-tool
                // rule needs the second toggle (`allow_irreversible`).
                "irreversible": irreversible,
                // Even an argument-free agent call requires a human decision.
                "person_only": super::call_is_person_only(short, &Value::Null),
                // Every enabled rule (any scope) that auto-approves this tool
                // somewhere — what the catalog shows as badges.
                "auto_approved_by": auto_approved_by,
            });
            if let (Some(row), Value::Object(facts)) =
                (row.as_object_mut(), super::effect::facts(short, &tokens))
            {
                row.extend(facts);
            }
            row
        })
        .collect();
    let prefix = AuthRepo::new(pool.clone())
        .mcp_token_prefix(user_id)
        .await?;
    let require_dangerous = require_approval_dangerous(pool).await;
    Ok(json!({
        "enabled": enabled,
        "tools": tools,
        "has_token": prefix.is_some(),
        "token_prefix": prefix,
        // The global switch for ordinary dangerous calls. Forced approval
        // for personal actions and agent rules is independent of it.
        "require_approval_dangerous": require_dangerous,
        "approval_exempt_tools": exempt,
    }))
}
