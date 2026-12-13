//! Reconcile global switches against the same rule store as the detailed
//! editor. The host records each change immediately, including changes
//! already made if a later store operation fails.
use super::{is_active_catalog_toggle, SCOPE_GLOBAL, TARGET_TOOL};
use otto_core::domain::User;
use otto_state::{
    AutoApproveRulePatch, McpAutoApproveRepo, McpAutoApproveRule, NewAuditEntry, NewAutoApproveRule,
};

/// Make the GLOBAL per-tool rules match `next` (the catalog switch / the
/// `approval_exempt_tools` compatibility shim), and drop every per-tool rule —
/// any scope — whose tool is no longer `enabled` (re-enabling starts gated).
/// Disabled global rules for a listed tool are re-enabled rather than
/// duplicated. Irreversible tools have been validated by the caller.
pub async fn sync_toggles<F: std::future::Future<Output = ()>>(
    r: &McpAutoApproveRepo,
    user: &User,
    next: &[String],
    enabled: &[String],
    audit: impl Fn(NewAuditEntry) -> F,
) -> otto_core::Result<()> {
    let rules = r.list().await?;
    for rule in &rules {
        if rule.target_kind != TARGET_TOOL {
            continue;
        }
        let stale = !enabled.contains(&rule.target);
        let unlisted = is_active_catalog_toggle(rule) && !next.contains(&rule.target);
        if stale || unlisted {
            r.delete(&rule.id).await?;
            audit(change(user, "delete", rule)).await;
        }
    }
    let rules = r.list().await?;
    for t in next {
        // A narrowed rule (`args_match`) is not the catalog switch.
        let existing = rules.iter().find(|x| {
            x.scope == SCOPE_GLOBAL
                && x.target_kind == TARGET_TOOL
                && &x.target == t
                && x.args_match.is_none()
        });
        match existing {
            Some(x) if x.enabled => {}
            Some(x) => {
                let x = r
                    .update(
                        &x.id,
                        &AutoApproveRulePatch {
                            enabled: Some(true),
                            ..Default::default()
                        },
                    )
                    .await?;
                audit(change(user, "update", &x)).await;
            }
            None => {
                let created = r
                    .create(NewAutoApproveRule {
                        name: format!("otto.{t}"),
                        enabled: true,
                        scope: SCOPE_GLOBAL.into(),
                        workspace_id: None,
                        session_id: None,
                        target_kind: TARGET_TOOL.into(),
                        target: t.clone(),
                        allow_irreversible: false,
                        note: None,
                        args_match: None,
                        created_by: user.id.clone(),
                    })
                    .await?;
                audit(change(user, "create", &created)).await;
            }
        }
    }
    Ok(())
}

pub fn change(user: &User, verb: &str, rule: &McpAutoApproveRule) -> NewAuditEntry {
    NewAuditEntry {
        user_id: Some(user.id.clone()),
        action: format!("mcp.auto_approve.{verb}"),
        target: Some(rule.id.clone()),
        detail: serde_json::to_value(rule).ok(),
        ip: None,
    }
}
