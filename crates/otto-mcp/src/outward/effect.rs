//! What happens when an agent calls one of Otto's own tools, stated per tool for
//! the catalog (CP24): the facts the governed path (`mcp_outward::governed_invoke`)
//! decides on, read from the same lists and functions it uses. The UI turns them
//! into words; nothing here is a gate.
use super::{
    call_is_person_only, tool_is_dangerous, tool_is_mutating, GOVERNED_AS_PERSON,
    NATIVE_SESSION_WRITERS,
};
use chrono::Utc;
use otto_core::{auth::McpScope, Result};
use otto_rbac::AuthRepo;
use otto_state::DbPool;
use serde_json::{json, Value};

/// The tools whose arguments decide whether a person must settle the call
/// ([`call_is_person_only`], plus a routine that posts outside the agent's
/// chat), with the case in words: "a person decides when <case>". A tool where
/// EVERY call is a person's is not listed (CP24's `person_only`).
pub const ASKS_WHEN: &[(&str, &str)] = &[
    ("k8s_action", "it carries a typed confirmation"),
    ("k8s_pod_http", "it carries a typed confirmation"),
    ("create_scheduled_task", "the task delivers outside Otto"),
    ("update_scheduled_task", "the task delivers outside Otto"),
    (
        "create_personal_agent",
        "it sets what the agent runs or where it reports",
    ),
    (
        "update_personal_agent",
        "it sets what the agent runs or where it reports",
    ),
    ("personality_set", "it sets the personality note"),
    (
        "add_personal_agent_schedule",
        "it sets a schedule's directive or permission",
    ),
    (
        "update_personal_agent_schedule",
        "it sets a schedule's directive or permission",
    ),
    (
        "set_personal_agent_autonomy",
        "it sets the agent's goals or rules",
    ),
    ("produce_broker_message", "it confirms a guarded cluster"),
    ("slack_post_message", "it posts as you"),
    ("slack_react", "it reacts as you"),
    ("update_flow_check", "it decides a check"),
    (
        "routine_create",
        "the routine posts outside the agent's chat",
    ),
    (
        "routine_update",
        "the routine posts outside the agent's chat",
    ),
];

/// The case in which a person decides a call to `bare` whatever the rules say.
pub fn asks_when(bare: &str) -> Option<&'static str> {
    ASKS_WHEN
        .iter()
        .find(|(tool, _)| *tool == bare)
        .map(|(_, case)| *case)
}

/// The access tokens outside clients hold, as the approval gate sees them.
pub struct TokenFacts {
    scopes: Vec<McpScope>,
    /// `mcp_trust_token_write_grant`: a write grant stands for the approval.
    trust_write_grant: bool,
}

impl TokenFacts {
    pub fn new(scopes: Vec<McpScope>, trust_write_grant: bool) -> Self {
        Self {
            scopes,
            trust_write_grant,
        }
    }

    /// Every token that has not expired.
    pub async fn load(pool: &DbPool) -> Result<Self> {
        let now = Utc::now();
        let scopes = AuthRepo::new(pool.clone())
            .list_mcp_tokens()
            .await?
            .into_iter()
            .filter(|t| t.expires_at > now)
            .map(|t| t.scope)
            .collect();
        Ok(Self::new(
            scopes,
            super::settings::trust_token_write_grant(pool).await,
        ))
    }

    /// How many tokens may call `bare` at all.
    pub fn allowed(&self, bare: &str) -> usize {
        self.reaching(bare).count()
    }

    /// How many of them run an approval-gated `bare` without the question,
    /// because their write grant already answered it. A workflow edit, a
    /// person's decision and the CI actions are never covered by a grant.
    pub fn skipping(&self, bare: &str) -> usize {
        if !self.trust_write_grant
            || !tool_is_dangerous(bare)
            || bare == "update_workflow"
            || GOVERNED_AS_PERSON.contains(&bare)
            || call_is_person_only(bare, &Value::Null)
        {
            return 0;
        }
        self.reaching(bare).filter(|s| s.allow_writes).count()
    }

    fn reaching<'a>(&'a self, bare: &'a str) -> impl Iterator<Item = &'a McpScope> + 'a {
        let mutating = tool_is_mutating(bare);
        self.scopes
            .iter()
            .filter(move |s| s.deny_reason(bare, mutating, None).is_none())
    }
}

/// The facts for one catalog row, merged into its CP24 object.
pub fn facts(bare: &str, tokens: &TokenFacts) -> Value {
    json!({
        // Approval-gated by default (before any rule or token grant).
        "gated": tool_is_dangerous(bare),
        // A session in Otto reaches it even while it is switched off here.
        "session_writer": NATIVE_SESSION_WRITERS.contains(&bare),
        "asks_when": asks_when(bare),
        "tokens_allowed": tokens.allowed(bare),
        "tokens_skip_approval": tokens.skipping(bare),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outward::otto_tool_specs_cached;

    /// Arguments that set every key a person-only case looks at.
    fn every_case() -> Value {
        json!({
            "confirm": true, "confirm_name": "prod", "params": {"confirm_name": "prod"},
            "as": "me", "destination": {"type": "slack"}, "decision": "pass", "note": "n",
            "soul_md": "s", "directive": "d", "permission": "write", "goals": [], "rules": [],
        })
    }

    #[test]
    fn asks_when_names_exactly_the_tools_whose_arguments_decide() {
        for spec in otto_tool_specs_cached() {
            let name = spec["name"].as_str().unwrap();
            let bare = name.strip_prefix("otto.").unwrap_or(name);
            // Judged by the assistant crate, against the stored delivery too.
            if bare.starts_with("routine_") {
                continue;
            }
            let always = call_is_person_only(bare, &Value::Null);
            let sometimes = call_is_person_only(bare, &every_case());
            assert_eq!(
                asks_when(bare).is_some(),
                sometimes && !always,
                "{bare}: keep ASKS_WHEN in step with call_is_person_only"
            );
        }
        for (tool, _) in ASKS_WHEN {
            assert!(
                crate::outward::tool_category(tool).is_some(),
                "{tool} is not in the catalog"
            );
        }
    }

    fn scope(tools: Option<&[&str]>, allow_writes: bool) -> McpScope {
        McpScope {
            tools: tools.map(|t| t.iter().map(|s| s.to_string()).collect()),
            allow_writes,
            workspace_id: None,
        }
    }

    #[test]
    fn a_write_grant_skips_the_question_only_where_the_gate_lets_it() {
        let tokens = TokenFacts::new(
            vec![
                scope(None, true),
                scope(None, false),
                scope(Some(&["create_pr", "git_status"]), true),
                scope(Some(&["git_status"]), true),
            ],
            true,
        );
        assert_eq!(tokens.allowed("create_pr"), 2, "read-only is refused");
        assert_eq!(tokens.skipping("create_pr"), 2);
        assert_eq!(tokens.allowed("git_status"), 4);
        assert_eq!(tokens.skipping("git_status"), 0, "a read never asks");
        assert_eq!(tokens.skipping("merge_pr"), 1);
        for never in [
            "update_workflow",
            "argocd_action",
            "jenkins_build",
            "remote_run",
            "approve_improvement_edit",
            "slack_upload_file",
        ] {
            assert_eq!(tokens.skipping(never), 0, "{never}");
        }
    }

    #[test]
    fn without_trust_no_token_skips_the_question() {
        let tokens = TokenFacts::new(vec![scope(None, true)], false);
        assert_eq!(tokens.allowed("create_pr"), 1);
        assert_eq!(tokens.skipping("create_pr"), 0);
    }

    #[test]
    fn the_facts_follow_the_gate() {
        let none = TokenFacts::new(vec![], true);
        let pr = facts("create_pr", &none);
        assert_eq!(pr["gated"], true);
        assert_eq!(pr["session_writer"], false);
        assert!(pr["asks_when"].is_null());
        assert_eq!(facts("git_status", &none)["gated"], false);
        assert_eq!(facts("close_session", &none)["session_writer"], true);
        assert_eq!(facts("slack_react", &none)["asks_when"], "it reacts as you");
    }
}
