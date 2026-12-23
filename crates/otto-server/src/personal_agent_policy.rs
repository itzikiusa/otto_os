//! Personal-agent permission enforcement at the **tool layer** — not just the
//! prompt. Three gates, all evaluated by the daemon on every governed `otto.*`
//! call ([`crate::mcp_outward::governed_invoke`]) and, for the read-only axis,
//! on every non-GET request an agent session's own token makes
//! ([`crate::feature_guard`]):
//!
//! 1. **Read-only sessions** (`meta.read_only = true` — every *Proactive* run
//!    and every run of a schedule whose permission set is `read_only`): any
//!    mutating tool, any send (room posts), memory writes and approval requests
//!    are refused outright. Auto-approve rules and token write grants do not
//!    apply — a read-only session cannot act, it can only report.
//! 2. **Sensitive actions** — account / credential / sharing changes — always
//!    need a human approval, whatever auto-approve rule or token grant would
//!    otherwise let the call through. Applies to every caller, not only
//!    personal agents.
//! 3. **Custom rules** — an agent's plain-language rule that names a target
//!    ("ask before touching prod") is enforced as an approval (or deny) policy
//!    for the agent's mutating calls that mention the target.
//!
//! The decision itself ([`decide`]) is pure and unit-tested; [`evaluate`] only
//! resolves the calling session's meta and the agent's rules.

use otto_core::auth::AuthContext;
use serde_json::Value;

use crate::state::ServerCtx;

pub use otto_assistant::policy::{
    bound_session, decide, derive_enforcement, meta_is_read_only, read_only_denies,
    read_only_route_allowed_method, rule_verdict, sensitive_reason, session_binding,
    session_read_only, unattended_automation, AgentGate, CallingAgent, SessionBinding,
};

/// Resolve the calling session (if the credential is session-bound) and the
/// personal agent behind it, then [`decide`] and record the call on the
/// agent's activity feed. A session-bound credential whose session row cannot
/// be read fails CLOSED for mutating tools.
pub async fn evaluate(
    ctx: &ServerCtx,
    auth: &AuthContext,
    bare: &str,
    args: &Value,
) -> (AgentGate, Option<CallingAgent>) {
    evaluate_with(ctx, auth, bare, args, None).await
}

/// [`evaluate`] reusing a calling-session row the caller already loaded this
/// request (the governed pipeline reads it for the audit workspace). Used
/// only when it IS the bound session; otherwise the row is read here, so the
/// verdict is identical either way.
pub async fn evaluate_with(
    ctx: &ServerCtx,
    auth: &AuthContext,
    bare: &str,
    args: &Value,
    preloaded: Option<&otto_core::domain::Session>,
) -> (AgentGate, Option<CallingAgent>) {
    let filled =
        otto_assistant::personal_agent_routines::with_stored_deliver(ctx, bare, None, args).await;
    let args = filled.as_ref().unwrap_or(args);
    if let Some(why) = otto_channels::slack_as_me::team_refusal(ctx, auth, bare, args).await {
        return (AgentGate::Deny(why), None);
    }
    let Some(sid) = bound_session(auth) else {
        return (decide(false, &[], bare, args), None);
    };
    let loaded = match preloaded.filter(|s| s.id == sid) {
        Some(s) => Some(SessionBinding::of(s)),
        None => session_binding(&ctx.pool, &sid).await,
    };
    let Some(binding) = loaded else {
        if read_only_denies(bare) {
            return (
                AgentGate::Deny(
                    "the calling session could not be resolved — refusing a mutating call".into(),
                ),
                None,
            );
        }
        return (decide(false, &[], bare, args), None);
    };
    let read_only = binding.read_only;
    let agent = binding.agent_id.as_ref().map(|a| CallingAgent {
        agent_id: a.clone(),
        workspace_id: binding.workspace_id.clone(),
        session_id: sid.clone(),
    });
    // Cached in the repo, invalidated on save/delete (perf N4).
    let rules = match &agent {
        Some(a) => otto_state::PersonalAgentsRepo::new(ctx.pool.clone())
            .autonomy(&a.agent_id)
            .await
            .map(|cfg| cfg.rules)
            .unwrap_or_default(),
        None => Vec::new(),
    };
    let mut gate = binding.hold(decide(read_only, &rules, bare, args), bare, args);
    // A scheduled-task / workflow session runs unattended on a schedule the
    // operator already configured (its results are delivered by the engine,
    // never through this gate): the sensitive-action gate would park it on an
    // approval nobody is there to give. It keeps the ordinary dangerous gate
    // + auto-approve rules instead. Personal agents (and their rules) are
    // never exempt.
    if agent.is_none()
        && binding.unattended
        && matches!(
            gate,
            AgentGate::ForceApproval {
                risk: "sensitive",
                ..
            }
        )
    {
        gate = AgentGate::Pass;
    }
    if let Some(a) = &agent {
        crate::personal_agent_activity::record_tool_call(
            ctx,
            &a.workspace_id,
            &a.agent_id,
            &a.session_id,
            bare,
            &gate,
        );
    }
    (gate, agent)
}

/// May a read-only session's token make this request? GET/HEAD/OPTIONS always;
/// any other method only for an allow-listed read route.
pub fn read_only_route_allowed(method: &axum::http::Method, template: &str) -> bool {
    read_only_route_allowed_method(method.as_str(), template)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Method;
    use otto_state::AgentRule;
    use serde_json::json;

    fn rule(text: &str) -> AgentRule {
        AgentRule {
            id: "r".into(),
            text: text.into(),
            enforce: derive_enforcement(text),
        }
    }

    #[test]
    fn a_collector_reads_the_database_within_its_limits() {
        use otto_assistant::policy::collector_refuses;
        let refused = |statement: &str| {
            collector_refuses("query_db_readonly", &json!({"statement": statement})).is_some()
        };
        for statement in [
            "SELECT * FROM t WHERE id = 1 LIMIT 100",
            "select a from t where id in (select 1) limit 5",
            "SELECT table_rows FROM information_schema.tables WHERE table_name = 't'",
            "SELECT COUNT(*) FROM information_schema.partitions WHERE table_name = 't'",
            "EXPLAIN SELECT * FROM t WHERE id = 1",
            "SHOW CREATE TABLE t",
            "SELECT @@version",
            "SELECT count FROM t WHERE id = 1 LIMIT 1",
        ] {
            assert!(!refused(statement), "{statement}");
        }
        for statement in [
            "SELECT * FROM t LIMIT 10",
            "SELECT * FROM t WHERE id > 1",
            "SELECT * FROM t WHERE id > 1 LIMIT 5000",
            "SELECT COUNT(*) FROM t WHERE a = 1 LIMIT 1",
            "select count (1) from t where a = 1 limit 1",
            "EXPLAIN ANALYZE SELECT * FROM t WHERE id = 1",
            "SELECT * FROM t WHERE id = 1 LIMIT 1 FOR UPDATE",
        ] {
            assert!(refused(statement), "{statement}");
        }
        assert!(collector_refuses("search_issues", &json!({"query": "x"})).is_none());
        // Every tool it has reads, and gets through the route guard.
        for bare in otto_assistant::policy::COLLECTOR_TOOLS {
            let spec = (crate::mcp_outward::otto_tool_specs().into_iter())
                .find(|s| s["name"] == format!("otto.{bare}").as_str())
                .unwrap_or_else(|| panic!("{bare}"));
            assert!(!read_only_denies(bare), "{bare}");
            let directory = otto_mcp::outward::refs::DIRECTORY_TOOLS;
            if directory.iter().any(|(t, _)| t == bare) {
                continue; // answered in the daemon, without a route
            }
            let mut args = sample_args(&spec["inputSchema"]);
            args["account_id"] = json!(SAMPLE);
            args["workspace_id"] = json!(SAMPLE);
            let call = crate::mcp_outward::route_for(bare, &args).unwrap();
            let get = call.method == crate::mcp_outward::Method::Get;
            let method = if get { "GET" } else { "POST" };
            assert!(
                otto_assistant::policy::collector_route(method, &templated(&call.path)),
                "{bare}: {}",
                call.path
            );
        }
    }

    #[test]
    fn read_only_refuses_every_mutating_tool_and_sends() {
        // Every DANGEROUS (mutating) catalog tool is refused in a read-only session.
        for spec in crate::mcp_outward::otto_tool_specs() {
            let name = spec["name"].as_str().unwrap();
            let bare = name.strip_prefix("otto.").unwrap_or(name);
            if crate::mcp_outward::tool_is_mutating(bare) {
                assert!(
                    matches!(decide(true, &[], bare, &json!({})), AgentGate::Deny(_)),
                    "{bare} must be denied in a read-only session"
                );
            }
        }
        // Sends / approval requests, though not "mutating".
        for bare in ["room_post", "ask_human_approval"] {
            assert!(matches!(
                decide(true, &[], bare, &json!({})),
                AgentGate::Deny(_)
            ));
        }
        // Explicit spot checks of the outward-facing ones.
        for bare in [
            "create_pr",
            "merge_pr",
            "comment_issue",
            "send_message",
            "k8s_action",
        ] {
            assert!(matches!(
                decide(true, &[], bare, &json!({})),
                AgentGate::Deny(_)
            ));
        }
    }

    #[test]
    fn read_only_still_reads() {
        for bare in [
            "list_prs",
            "get_pr",
            "search_issues",
            "vault_read",
            "room_read",
            "k8s_logs",
        ] {
            assert_eq!(
                decide(true, &[], bare, &json!({})),
                AgentGate::Pass,
                "{bare}"
            );
        }
    }

    #[test]
    fn read_only_is_not_bypassed_by_rules_or_sensitivity() {
        // A permissive-looking rule cannot re-open a mutating tool.
        let rules = vec![rule("Ask before touching prod")];
        assert!(matches!(
            decide(true, &rules, "create_pr", &json!({"title":"prod fix"})),
            AgentGate::Deny(_)
        ));
    }

    #[test]
    fn directed_sessions_keep_normal_governance() {
        assert_eq!(
            decide(false, &[], "create_pr", &json!({"title":"x"})),
            AgentGate::Pass
        );
        assert_eq!(
            decide(false, &[], "room_post", &json!({"text":"hi"})),
            AgentGate::Pass
        );
    }

    /// A routine that posts outside the agent's chat asks first; a chat-only
    /// one (and an edit that leaves the destination alone) never does.
    #[test]
    fn a_routine_that_posts_outward_needs_approval() {
        let slack = json!({"schedule":"daily 09:00","instruction":"brief",
            "deliver":{"type":"slack","channel":"#team"}});
        for bare in ["routine_create", "routine_update"] {
            let gate = decide(false, &[], bare, &slack);
            assert!(
                matches!(&gate, AgentGate::ForceApproval { reason, .. } if reason.contains("#team")),
                "{bare}: {gate:?}"
            );
        }
        let chat = json!({"schedule":"daily 09:00","instruction":"brief"});
        assert_eq!(decide(false, &[], "routine_create", &chat), AgentGate::Pass);
        let edit = json!({"routine_id":"r1","instruction":"shorter brief"});
        assert_eq!(decide(false, &[], "routine_update", &edit), AgentGate::Pass);
    }

    #[test]
    fn sensitive_actions_always_force_approval() {
        // By tool (credentials).
        assert!(matches!(
            decide(false, &[], "test_integration", &json!({"channel":"slack"})),
            AgentGate::ForceApproval {
                risk: "sensitive",
                ..
            }
        ));
        // Sharing: a scheduled task delivering outward; none stays normal.
        assert!(matches!(
            decide(
                false,
                &[],
                "create_scheduled_task",
                &json!({"name":"x","destination":{"type":"slack","channel":"C1"}})
            ),
            AgentGate::ForceApproval {
                risk: "sensitive",
                ..
            }
        ));
        assert_eq!(
            decide(
                false,
                &[],
                "create_scheduled_task",
                &json!({"name":"x","destination":{"type":"none"}})
            ),
            AgentGate::Pass
        );
        // By argument key (credential / sharing).
        let g = decide(
            false,
            &[],
            "api_upsert_request",
            &json!({"name":"x","headers":{"api_key":"…"}}),
        );
        assert!(matches!(
            g,
            AgentGate::ForceApproval {
                risk: "sensitive",
                ..
            }
        ));
        let g = decide(
            false,
            &[],
            "vault_write",
            &json!({"path":"a.md","visibility":"public"}),
        );
        assert!(matches!(
            g,
            AgentGate::ForceApproval {
                risk: "sensitive",
                ..
            }
        ));
        // By value (an API call to a password / collaborators endpoint).
        let g = decide(
            false,
            &[],
            "api_execute",
            &json!({"url":"https://api.example.com/users/42/password"}),
        );
        assert!(matches!(
            g,
            AgentGate::ForceApproval {
                risk: "sensitive",
                ..
            }
        ));
        let g = decide(
            false,
            &[],
            "api_execute",
            &json!({"url":"/repos/o/r/collaborators/bob"}),
        );
        assert!(matches!(
            g,
            AgentGate::ForceApproval {
                risk: "sensitive",
                ..
            }
        ));
    }

    #[test]
    fn sensitive_gate_ignores_reads_and_pagination_tokens() {
        assert_eq!(
            decide(
                false,
                &[],
                "list_prs",
                &json!({"page_token":"abc","password":"x"})
            ),
            AgentGate::Pass
        );
        assert_eq!(
            decide(
                false,
                &[],
                "comment_pr",
                &json!({"body":"lgtm","next_token":"t"})
            ),
            AgentGate::Pass
        );
        // Free text mentioning a password is not an account change.
        assert_eq!(
            decide(
                false,
                &[],
                "comment_pr",
                &json!({"body":"fixes the password reset bug"})
            ),
            AgentGate::Pass
        );
    }

    #[test]
    fn rules_derive_enforcement_from_plain_language() {
        let e = derive_enforcement("Ask before touching prod").unwrap();
        assert_eq!(e.kind, "approval");
        assert_eq!(e.terms, vec!["prod".to_string()]);
        let e = derive_enforcement("Never post in #general or Slack").unwrap();
        assert_eq!(e.kind, "deny");
        assert!(e.terms.contains(&"#general".to_string()));
        assert!(e.terms.contains(&"slack".to_string()));
        let e = derive_enforcement("Get my approval before changing \"billing-api\"").unwrap();
        assert!(e.terms.contains(&"billing-api".to_string()));
        assert!(e.terms.contains(&"billing".to_string()));
        // Instructions-only rules stay prompt-only.
        assert!(derive_enforcement("Be concise and friendly").is_none());
        assert!(derive_enforcement("Ask before doing anything weird").is_none());
    }

    #[test]
    fn rules_force_approval_or_deny_for_matching_mutations() {
        let rules = vec![rule("Ask before touching production")];
        let g = decide(
            false,
            &rules,
            "k8s_action",
            &json!({"cluster":"prod-eu","verb":"scale"}),
        );
        assert!(matches!(
            g,
            AgentGate::ForceApproval {
                risk: "agent_rule",
                ..
            }
        ));
        // No mention → normal governance.
        assert_eq!(
            decide(false, &rules, "k8s_action", &json!({"cluster":"staging"})),
            AgentGate::Pass
        );
        // Word boundary: "reproduce" is not prod.
        assert_eq!(
            decide(
                false,
                &rules,
                "comment_issue",
                &json!({"body":"cannot reproduce"})
            ),
            AgentGate::Pass
        );
        // Reads are never gated by rules.
        assert_eq!(
            decide(false, &rules, "k8s_logs", &json!({"cluster":"prod"})),
            AgentGate::Pass
        );
        // Deny wins.
        let rules = vec![
            rule("Ask before touching prod"),
            rule("Never merge to prod"),
        ];
        assert!(matches!(
            decide(false, &rules, "merge_pr", &json!({"repo_id":"prod-api"})),
            AgentGate::Deny(_)
        ));
    }

    #[test]
    fn read_only_http_allows_reads_and_listed_read_posts_only() {
        assert!(read_only_route_allowed(
            &Method::GET,
            "/api/v1/workspaces/{wid}/sessions"
        ));
        assert!(read_only_route_allowed(
            &Method::POST,
            "/api/v1/mcp/otto-tools/invoke"
        ));
        assert!(read_only_route_allowed(
            &Method::POST,
            "/api/v1/workspaces/{wid}/vault/vaults/{vid}/search"
        ));
        assert!(read_only_route_allowed(
            &Method::POST,
            "/api/v1/connections/{id}/db/mcp-query"
        ));
        for (m, t) in [
            (Method::POST, "/api/v1/agent-rooms/{id}/messages"),
            (Method::POST, "/api/v1/repos/{id}/prs/{n}/comments"),
            (Method::POST, "/api/v1/workspaces/{wid}/canvas/scenes"),
            (
                Method::PUT,
                "/api/v1/workspaces/{wid}/vault/vaults/{vid}/notes",
            ),
            (Method::DELETE, "/api/v1/sessions/{id}"),
            (Method::POST, "/api/v1/workspaces/{wid}/browser/login"),
            (Method::POST, "/api/v1/k8s/clusters/{id}/actions"),
            (Method::PATCH, "/api/v1/personal-agents/{id}"),
        ] {
            assert!(!read_only_route_allowed(&m, t), "{m} {t} must be refused");
        }
    }

    /// Catalog tools a read-only session may call (`!read_only_denies`) but
    /// whose self-call is a non-GET the allow-list deliberately does not
    /// cover, each with why the refusal changes nothing.
    const READ_ONLY_POST_EXEMPT: &[(&str, &str)] = &[];

    /// A sample value per input-schema type. Strings use one sentinel so the
    /// concrete self-call path can be turned back into its `{}` template.
    const SAMPLE: &str = "zzsample";

    fn sample_args(schema: &Value) -> Value {
        let mut args = serde_json::Map::new();
        let props = schema.get("properties").and_then(Value::as_object);
        for key in schema
            .get("required")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            let p = props.and_then(|m| m.get(key)).cloned().unwrap_or_default();
            let v = if let Some(first) = p.get("enum").and_then(|e| e.get(0)) {
                first.clone()
            } else {
                match p.get("type").and_then(Value::as_str) {
                    Some("integer" | "number") => json!(7),
                    Some("boolean") => json!(true),
                    Some("array") => json!([]),
                    Some("object") => json!({}),
                    _ => json!(SAMPLE),
                }
            };
            args.insert(key.to_string(), v);
        }
        Value::Object(args)
    }

    /// The `{}`-templated form of a concrete self-call path (query dropped).
    fn templated(path: &str) -> String {
        let path = path.split('?').next().unwrap_or(path);
        path.split('/')
            .map(|seg| {
                if seg == SAMPLE || seg == "7" {
                    "{v}"
                } else {
                    seg
                }
            })
            .collect::<Vec<_>>()
            .join("/")
    }

    /// access-control-1-01: every non-mutating catalog tool whose self-call
    /// is a non-GET must clear the read-only HTTP guard, or the tool is
    /// advertised and allowed by policy yet always 403s.
    #[test]
    fn read_only_allow_list_covers_every_non_mutating_post_tool() {
        use crate::mcp_outward::{otto_tool_specs, route_for};
        let mut checked = 0;
        let mut missing = Vec::new();
        for spec in otto_tool_specs() {
            let name = spec["name"].as_str().unwrap_or_default();
            let bare = name.strip_prefix("otto.").unwrap_or(name);
            if read_only_denies(bare) || READ_ONLY_POST_EXEMPT.iter().any(|(t, _)| *t == bare) {
                continue;
            }
            let Ok(call) = route_for(bare, &sample_args(&spec["inputSchema"])) else {
                continue; // handled before routing (UI commands, approvals)
            };
            if call.method == crate::mcp_outward::Method::Get {
                continue;
            }
            checked += 1;
            let t = templated(&call.path);
            if !read_only_route_allowed(&Method::POST, &t) {
                missing.push(format!("{bare}: {:?} {t}", call.method));
            }
        }
        assert!(checked >= 3, "the walk reached only {checked} POST reads");
        assert!(
            missing.is_empty(),
            "non-mutating tools a read-only session can never complete — add the \
             route to READ_ONLY_POST_ALLOW (or deny the tool):\n{}",
            missing.join("\n")
        );
        // The positive side of the three routes this pins.
        for t in [
            "/api/v1/workspaces/{wid}/mcp/context-packet",
            "/api/v1/brokers/clusters/{id}/topics/{topic}/consume",
            "/api/v1/aws/accounts/{id}/logs/insights",
        ] {
            assert!(read_only_route_allowed(&Method::POST, t), "{t}");
        }
        // Still refused: the broker PRODUCE beside the consume peek.
        assert!(!read_only_route_allowed(
            &Method::POST,
            "/api/v1/brokers/clusters/{id}/topics/{topic}/produce"
        ));
    }

    #[test]
    fn meta_flag_parsing() {
        assert!(meta_is_read_only(&json!({"read_only": true})));
        assert!(!meta_is_read_only(&json!({"read_only": "true"})));
        assert!(!meta_is_read_only(&json!({})));
    }
}
