//! Repo rules → Context Engine bridge.
//!
//! Repo rules (DB, `repo_rules` table) are the single source of truth. Whenever
//! they change we render all *enabled* rules for a workspace into the
//! per-workspace `WorkspaceContextConfig.repo_rules_md` field — a machine-managed
//! block kept SEPARATE from the user-owned `extra_context_md` (so a user context
//! edit never clobbers it; the `PUT /context` handler preserves it). The
//! Provisioner then injects that block into every future agent session's
//! instruction file (`build_block` renders a `## Repo Rules (from code review)`
//! section). Net effect: a lesson learned in review is enforced as context on
//! every subsequent agent run — review feeds the Context Engine.

use otto_core::finding::RepoRule;
use otto_core::Result;

use crate::state::ServerCtx;

/// Render the enabled repo rules into a compact markdown block injected into
/// agent instruction files. Empty when there are no enabled rules.
pub fn render_repo_rules_block(rules: &[RepoRule]) -> String {
    let mut out = String::with_capacity(rules.len() * 128);
    for r in rules.iter().filter(|r| r.enabled) {
        out.push_str("- **");
        out.push_str(r.title.trim());
        out.push_str("**");
        let cat = r
            .category
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let sev = r
            .severity
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let glob = r.glob.as_deref().map(str::trim).filter(|s| !s.is_empty());
        if cat.is_some() || sev.is_some() || glob.is_some() {
            out.push_str(" _(");
            let mut first = true;
            for tag in [cat, sev].into_iter().flatten() {
                if !first {
                    out.push_str(", ");
                }
                first = false;
                out.push_str(tag);
            }
            if let Some(g) = glob {
                if !first {
                    out.push_str(", ");
                }
                out.push_str("scope: ");
                out.push_str(g);
            }
            out.push_str(")_");
        }
        out.push('\n');
        for line in r.body.trim().lines() {
            out.push_str("  ");
            out.push_str(line);
            out.push('\n');
        }
    }
    let trimmed_len = out.trim_end().len();
    out.truncate(trimmed_len);
    out
}

/// Re-render the workspace's enabled repo rules into its `repo_rules_md` context
/// field (DB → Context Engine). Idempotent: always renders the full current set,
/// so it converges regardless of the order of concurrent rule mutations.
pub async fn apply_repo_rules_to_context(ctx: &ServerCtx, workspace_id: &str) -> Result<()> {
    let rules = ctx.repo_rules_store.list_enabled(workspace_id).await?;
    let block = render_repo_rules_block(&rules);
    ctx.workspaces
        .update_repo_rules(&workspace_id.to_string(), &block)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(title: &str, body: &str, enabled: bool) -> RepoRule {
        RepoRule {
            id: "r".into(),
            workspace_id: "ws".into(),
            title: title.into(),
            body: body.into(),
            category: Some("security".into()),
            severity: Some("high".into()),
            glob: None,
            source_finding_id: None,
            enabled,
            created_by: "u".into(),
            created_at: "now".into(),
            updated_at: "now".into(),
        }
    }

    #[test]
    fn renders_enabled_rules_only() {
        let rules = vec![
            rule(
                "Never build SQL with format!",
                "Use parameterized queries.",
                true,
            ),
            rule("Disabled rule", "should not appear", false),
        ];
        let block = render_repo_rules_block(&rules);
        assert!(block.contains("Never build SQL with format!"));
        assert!(block.contains("Use parameterized queries."));
        assert!(block.contains("security, high"));
        assert!(!block.contains("Disabled rule"));
    }

    #[test]
    fn empty_when_no_enabled() {
        assert_eq!(render_repo_rules_block(&[]), "");
        assert_eq!(render_repo_rules_block(&[rule("x", "y", false)]), "");
    }
}
