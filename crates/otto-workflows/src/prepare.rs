//! `prepare_context` workflow node: app-side Jira ticket fetch into
//! `jira-<KEY>.md` (the run's context dir), with an optional analysis-agent
//! phase layered on top (mirrors `agent_prompt` exactly when `params.prompt`
//! is set).
//!
//! Three pure/async building blocks, exercised by the `execute_node` arm in
//! `workflow_engine.rs`:
//! - [`extract_jira_key`] — find the ticket the step should act on.
//! - [`resolve_jira_accounts`] — which configured Jira accounts to fetch with, in order.
//! - [`render_issue_md`] — turn a fetched [`otto_issues::IssueFull`] into the
//!   markdown written to `jira-<KEY>.md`.

use otto_core::Id;
use serde_json::Value;

use crate::WorkflowCtx;

/// Resolve the Jira key a `prepare_context` step should fetch, in order:
/// `params.key` (the workflow author's, trusted verbatim) → the Jira key in
/// `input.jira_ticket` → the first Jira-key-shaped token found by scanning
/// `input.prompt`, then `input.msg` (free text — must be scanned).
///
/// `jira_ticket` comes from a chat field, so it is scanned too (case-folded;
/// a pasted issue URL yields its key): "N/A" / "none" used to be fetched as
/// `/issue/N/A` and written as `jira-N/A.md` (which failed, and with
/// `require: true` failed the run). A value with no key means "no ticket".
pub fn extract_jira_key(params: &Value, input: &Value) -> Option<String> {
    if let Some(k) = params
        .get("key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(k.to_string());
    }
    if let Some(k) = input
        .get("jira_ticket")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| otto_core::text::issue_key(&s.to_ascii_uppercase()))
    {
        return Some(k);
    }
    for field in ["prompt", "msg"] {
        if let Some(text) = input.get(field).and_then(Value::as_str) {
            if let Some(k) = otto_core::text::issue_key(text) {
                return Some(k);
            }
        }
    }
    None
}

/// The issue-tracker accounts (Jira or Linear — issue keys look alike) a
/// `prepare_context` fetch may use, in the order to try them: an explicit `params.account_id` alone; else every one of the run
/// user's own accounts (oldest first — with several Jira sites connected the
/// caller tries each until one knows the key, instead of failing on whichever
/// came first); else the daemon's accounts (single-user / admin-configured
/// setups). `Err` carries a human-readable reason.
pub async fn resolve_jira_accounts(
    ctx: &dyn WorkflowCtx,
    run_user: &Id,
    account_id: Option<&str>,
) -> std::result::Result<Vec<otto_core::domain::IssueAccount>, String> {
    if let Some(id) = account_id.map(str::trim).filter(|s| !s.is_empty()) {
        return ctx
            .issues_store()
            .get_account(&id.to_string())
            .await
            .map(|a| vec![a])
            .map_err(|e| e.to_string());
    }
    let is_jira = |a: &otto_core::domain::IssueAccount| {
        use otto_core::domain::IssueProviderKind as P;
        matches!(a.provider, P::Jira | P::Linear)
    };
    if let Ok(accounts) = ctx.issues_store().list_accounts(run_user).await {
        let mine: Vec<_> = accounts.into_iter().filter(is_jira).collect();
        if !mine.is_empty() {
            return Ok(mine);
        }
    }
    let all: Vec<_> = ctx
        .issues_store()
        .list_all_accounts()
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(is_jira)
        .collect();
    if all.is_empty() {
        return Err("no Jira account configured".to_string());
    }
    Ok(all)
}

/// Render a fetched issue (+ its comments/links/attachments) to markdown —
/// the body written to `jira-<KEY>.md`.
pub fn render_issue_md(issue: &otto_issues::IssueFull) -> String {
    use std::fmt::Write as _;
    let mut md =
        String::with_capacity(512 + issue.description_md.len() + issue.comments.len() * 128);
    let _ = writeln!(md, "# {}: {}\n", issue.key, issue.summary);
    let _ = writeln!(md, "- URL: {}", issue.url);
    let _ = writeln!(md, "- Status: {}", issue.status);
    let _ = writeln!(md, "- Type: {}", issue.issue_type);
    if let Some(a) = &issue.assignee {
        let _ = writeln!(md, "- Assignee: {}", a.display_name);
    }
    if let Some(r) = &issue.reporter {
        let _ = writeln!(md, "- Reporter: {}", r.display_name);
    }
    if let Some(p) = &issue.priority {
        let _ = writeln!(md, "- Priority: {p}");
    }
    if !issue.labels.is_empty() {
        md.push_str("- Labels: ");
        for (i, label) in issue.labels.iter().enumerate() {
            if i > 0 {
                md.push_str(", ");
            }
            md.push_str(label);
        }
        md.push('\n');
    }
    if let Some(e) = &issue.estimate {
        let _ = writeln!(md, "- Estimate: {e}");
    }
    md.push('\n');

    md.push_str("## Description\n\n");
    if issue.description_md.trim().is_empty() {
        md.push_str("_No description._\n\n");
    } else {
        md.push_str(&issue.description_md);
        md.push_str("\n\n");
    }

    let mut wrote_fields_hdr = false;
    for f in issue.fields.iter().filter(|f| !f.value.trim().is_empty()) {
        if !wrote_fields_hdr {
            md.push_str("## Fields\n\n");
            wrote_fields_hdr = true;
        }
        let _ = writeln!(md, "- **{}**: {}", f.name, f.value);
    }
    if wrote_fields_hdr {
        md.push('\n');
    }

    if !issue.comments.is_empty() {
        md.push_str("## Comments\n\n");
        for c in &issue.comments {
            let _ = writeln!(md, "**{}** ({}):\n{}\n", c.author, c.created, c.body_md);
        }
    }

    if !issue.links.is_empty() {
        md.push_str("## Links\n\n");
        for l in &issue.links {
            let _ = writeln!(
                md,
                "- {} {} — {} ({}, {})",
                l.rel, l.key, l.summary, l.issue_type, l.status
            );
        }
        md.push('\n');
    }

    if !issue.attachments.is_empty() {
        md.push_str("## Attachments\n\n");
        for a in &issue.attachments {
            let _ = writeln!(
                md,
                "- {} ({}, {} bytes) — {}",
                a.filename, a.mime, a.size, a.author
            );
        }
        md.push('\n');
    }

    md
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn key_extraction_order_and_shape() {
        assert_eq!(
            extract_jira_key(&json!({"key":"AB-1"}), &json!({})),
            Some("AB-1".into())
        );
        assert_eq!(
            extract_jira_key(&json!({}), &json!({"jira_ticket":"PROJ-9"})),
            Some("PROJ-9".into())
        );
        assert_eq!(
            extract_jira_key(&json!({}), &json!({"prompt":"please do PROJ-123 now"})),
            Some("PROJ-123".into())
        );
        assert_eq!(
            extract_jira_key(&json!({}), &json!({"msg":"see K2X-77."})),
            Some("K2X-77".into())
        );
        assert_eq!(
            extract_jira_key(&json!({}), &json!({"prompt":"lowercase ab-1 or A-2 or X9"})),
            None
        );
        assert_eq!(extract_jira_key(&json!({}), &json!({})), None);
    }

    /// A chat `Jira ticket:` value is validated, not trusted: placeholders
    /// mean "no ticket" (falling through to the prompt scan), a URL or a
    /// lowercase key yields the key.
    #[test]
    fn jira_ticket_field_must_hold_a_key() {
        for junk in ["N/A", "none", "-", "TBD"] {
            assert_eq!(
                extract_jira_key(&json!({}), &json!({ "jira_ticket": junk })),
                None,
                "{junk}"
            );
        }
        assert_eq!(
            extract_jira_key(
                &json!({}),
                &json!({"jira_ticket": "N/A", "prompt": "fix PROJ-5"})
            ),
            Some("PROJ-5".into())
        );
        assert_eq!(
            extract_jira_key(
                &json!({}),
                &json!({"jira_ticket": "https://acme.atlassian.net/browse/GS-16749"})
            ),
            Some("GS-16749".into())
        );
        assert_eq!(
            extract_jira_key(&json!({}), &json!({"jira_ticket": "gs-12"})),
            Some("GS-12".into())
        );
    }

    /// Order: params.key wins over input.jira_ticket, which wins over a
    /// scanned prompt/msg token.
    #[test]
    fn key_extraction_precedence() {
        assert_eq!(
            extract_jira_key(
                &json!({"key":"AB-1"}),
                &json!({"jira_ticket": "CD-2", "prompt": "do EF-3"})
            ),
            Some("AB-1".into())
        );
        assert_eq!(
            extract_jira_key(
                &json!({}),
                &json!({"jira_ticket": "CD-2", "prompt": "do EF-3"})
            ),
            Some("CD-2".into())
        );
        assert_eq!(
            extract_jira_key(&json!({}), &json!({"prompt": "do EF-3", "msg": "see GH-4"})),
            Some("EF-3".into()),
            "prompt scanned before msg"
        );
    }

    fn sample_issue_full() -> otto_issues::IssueFull {
        otto_issues::IssueFull {
            key: "AB-1".into(),
            id: "10001".into(),
            summary: "Sample issue summary".into(),
            status: "In Progress".into(),
            issue_type: "Story".into(),
            url: "https://example.atlassian.net/browse/AB-1".into(),
            description_md: "This is the **description**.".into(),
            assignee: Some(otto_issues::JiraUser {
                account_id: "u1".into(),
                display_name: "Alice Assignee".into(),
                avatar_url: None,
            }),
            reporter: Some(otto_issues::JiraUser {
                account_id: "u2".into(),
                display_name: "Bob Reporter".into(),
                avatar_url: None,
            }),
            priority: Some("High".into()),
            labels: vec!["backend".into(), "urgent".into()],
            fields: vec![otto_issues::JiraField {
                key: "customfield_10016".into(),
                name: "Story Points".into(),
                value: "5".into(),
            }],
            comments: vec![
                otto_issues::IssueComment {
                    id: "c1".into(),
                    author: "Carol Commenter".into(),
                    body_md: "First comment body.".into(),
                    created: "2026-06-01T10:00:00Z".into(),
                },
                otto_issues::IssueComment {
                    id: "c2".into(),
                    author: "Dave Commenter".into(),
                    body_md: "Second comment body.".into(),
                    created: "2026-06-02T11:00:00Z".into(),
                },
            ],
            history: vec![],
            attachments: vec![otto_issues::JiraAttachment {
                id: "a1".into(),
                filename: "diagram.png".into(),
                mime: "image/png".into(),
                size: 1024,
                created: "2026-06-01T09:00:00Z".into(),
                author: "Alice Assignee".into(),
            }],
            links: vec![otto_issues::JiraLink {
                rel: "blocks".into(),
                key: "AB-2".into(),
                summary: "Blocked issue".into(),
                status: "To Do".into(),
                issue_type: "Bug".into(),
            }],
            estimate: Some("5 pts".into()),
        }
    }

    #[test]
    fn issue_md_renders_everything() {
        let issue = sample_issue_full();
        let md = render_issue_md(&issue);
        assert!(md.contains(&issue.key) && md.contains(&issue.summary) && md.contains(&issue.url));
        assert!(md.contains(&issue.description_md));
        for c in &issue.comments {
            assert!(md.contains(&c.author) && md.contains(&c.body_md));
        }
        assert!(md.contains("Comments"));
    }

    #[test]
    fn issue_md_header_and_optional_sections() {
        let issue = sample_issue_full();
        let md = render_issue_md(&issue);
        assert!(md.contains("In Progress") && md.contains("Story"));
        assert!(md.contains("Alice Assignee") && md.contains("Bob Reporter"));
        assert!(md.contains("High"));
        assert!(md.contains("backend") && md.contains("urgent"));
        assert!(md.contains("5 pts"));
        assert!(md.contains("## Fields") && md.contains("Story Points"));
        assert!(md.contains("## Links") && md.contains("AB-2"));
        assert!(md.contains("## Attachments") && md.contains("diagram.png"));
    }

    #[test]
    fn issue_md_skips_empty_optional_sections() {
        let mut issue = sample_issue_full();
        issue.fields.clear();
        issue.links.clear();
        issue.attachments.clear();
        issue.comments.clear();
        issue.description_md.clear();
        let md = render_issue_md(&issue);
        assert!(!md.contains("## Fields"));
        assert!(!md.contains("## Links"));
        assert!(!md.contains("## Attachments"));
        assert!(!md.contains("## Comments"));
        assert!(md.contains("_No description._"));
    }
}
