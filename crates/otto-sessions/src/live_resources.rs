//! `resource_changed` — the generic "a listed object changed, refetch your
//! list" cue (ws.md § `resource_changed`), derived from successful HTTP writes.
//!
//! One route-keyed table ([`RESOURCE_RULES`]) names, per resource kind, the
//! exact route templates whose successful (2xx) non-GET call creates, edits,
//! reorders or deletes an object a list shows. [`notify_resource_changes`]
//! runs as a `route_layer` on the protected API router, so it sees axum's
//! `MatchedPath` (the `{param}` template) and the authenticated user; a new
//! route added to a listed resource's table emits without its handler doing
//! anything. `otto-server/tests/live_resources.rs` fails the build when a
//! mutating route is neither in this table nor explicitly classified as
//! "not a listed-resource write" there, and when a kind has no UI subscriber.
//!
//! The event carries ids only — never names, contents or secrets:
//! - a route under `/workspaces/{ws}/…` is workspace-scoped (that
//!   workspace's viewers, root) and names the object id when the route has one;
//! - a route without a workspace in its path goes to every authenticated
//!   client WITHOUT an id (the list refetch applies visibility, exactly like
//!   `connections_changed`), unless its rule is per-user, in which case it
//!   reaches only the acting user's own windows and devices.

use axum::extract::{MatchedPath, Request, State};
use axum::http::Method;
use axum::middleware::Next;
use axum::response::Response;
use otto_core::auth::AuthUser;
use otto_core::event::{Event, ResourceOp};
use tokio::sync::broadcast;

/// Who a rule's events reach.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleScope {
    /// The workspace in the path (viewers+); every client, id-less, when the
    /// route has no workspace segment.
    Path,
    /// As `Path`, but never with an id: the list also holds objects some of
    /// the workspace's viewers may not see.
    PathNoId,
    /// Every client, id-less — the workspace list itself (a deleted or
    /// left workspace has no members to scope to).
    Global,
    /// Only the acting user's windows/devices (their own tokens, devices…).
    Actor,
}

/// One listed resource: its kind and the routes that change its list.
pub struct ResourceRule {
    /// Wire `kind` (snake_case). Mirrored by `LIVE_RESOURCE_KINDS` in
    /// `ui/src/lib/api/types/events.ts`.
    pub kind: &'static str,
    /// Route templates without the `/api/v1` prefix; `{…}` matches any param.
    /// Every non-GET method registered on the template emits.
    pub routes: &'static [&'static str],
    pub scope: RuleScope,
}

use RuleScope::{Actor, Global, Path, PathNoId};

/// The table. Keep each kind's routes to writes that change what its list or
/// open view shows — not runs, tests, previews or remote side effects.
pub static RESOURCE_RULES: &[ResourceRule] = &[
    ResourceRule {
        kind: "workspace",
        routes: &[
            "/workspaces",
            "/workspaces/{}",
            "/workspaces/scratch",
            "/workspaces/{}/members",
        ],
        scope: Global,
    },
    ResourceRule {
        kind: "repo",
        routes: &["/workspaces/{}/repos", "/repos/{}"],
        scope: Path,
    },
    ResourceRule {
        kind: "git_account",
        routes: &["/git/accounts", "/git/accounts/{}"],
        scope: Path,
    },
    ResourceRule {
        kind: "issue_account",
        routes: &["/issue/accounts", "/issue/accounts/{}"],
        scope: Path,
    },
    ResourceRule {
        kind: "broker_cluster",
        routes: &["/workspaces/{}/brokers/clusters", "/brokers/clusters/{}"],
        scope: Path,
    },
    ResourceRule {
        kind: "broker_lag_alert",
        routes: &[
            "/brokers/clusters/{}/lag-alerts",
            "/brokers/clusters/{}/lag-alerts/{}",
        ],
        scope: Path,
    },
    ResourceRule {
        kind: "jenkins_controller",
        routes: &[
            "/jenkins/controllers",
            "/jenkins/controllers/{}",
            "/jenkins/controllers/{}/env-link",
            "/jenkins/controllers/{}/env-presets",
        ],
        scope: Path,
    },
    ResourceRule {
        kind: "jenkins_pin",
        routes: &["/jenkins/pins"],
        scope: Actor,
    },
    ResourceRule {
        kind: "argocd_connection",
        routes: &["/argocd/connections", "/argocd/connections/{}"],
        scope: Path,
    },
    ResourceRule {
        kind: "gha_connection",
        routes: &[
            "/gha/connections",
            "/gha/connections/{}",
            "/gha/connections/{}/pins",
        ],
        scope: Path,
    },
    ResourceRule {
        kind: "mcp_server",
        routes: &[
            "/workspaces/{}/mcp/servers",
            "/mcp/servers/{}",
            "/mcp/servers/{}/oauth",
            "/mcp/servers/{}/discover",
            "/mcp/servers/{}/health",
            "/mcp/tools/{}",
            "/workspaces/{}/mcp-servers",
            "/mcp-servers/{}",
            "/workspaces/{}/mcp/allowlist",
        ],
        scope: Path,
    },
    ResourceRule {
        kind: "mcp_profile",
        routes: &[
            "/mcp/profiles",
            "/mcp/profiles/{}",
            "/mcp/profiles/{}/default",
        ],
        scope: Path,
    },
    ResourceRule {
        kind: "mcp_policy",
        routes: &["/mcp/policies", "/mcp/policies/import", "/mcp/policies/{}"],
        scope: Path,
    },
    ResourceRule {
        kind: "mcp_auto_approve",
        routes: &["/mcp/auto-approve", "/mcp/auto-approve/{}"],
        scope: Path,
    },
    ResourceRule {
        kind: "mcp_otto_server",
        routes: &["/mcp/otto-server", "/workspaces/{}/mcp/session-attach"],
        scope: Path,
    },
    // Sent by the MCP service itself (`otto-server/src/live_cues.rs`): no
    // route stands for a governed call's audit row.
    ResourceRule {
        kind: "mcp_audit",
        routes: &[],
        scope: Path,
    },
    ResourceRule {
        kind: "mcp_token",
        routes: &["/mcp/tokens", "/mcp/tokens/{}", "/mcp/tokens/{}/rotate"],
        scope: Path,
    },
    ResourceRule {
        kind: "workflow",
        routes: &[
            "/workspaces/{}/workflows",
            "/workspaces/{}/workflows/from-template",
            "/workflows/{}",
            "/workflows/{}/optimize/apply",
            "/workflows/{}/versions/{}/restore",
            "/scheduled-tasks/{}/convert-to-workflow",
            // A goal is a workflow.
            "/workspaces/{}/goals",
            "/workspaces/{}/goals/from-loop",
            "/goal-loops/{}/continue",
        ],
        scope: Path,
    },
    ResourceRule {
        kind: "goal_loop",
        routes: &["/goal-loops/{}", "/goal-loops/{}/continue"],
        scope: Path,
    },
    ResourceRule {
        kind: "insights_config",
        routes: &["/insights/config"],
        scope: Path,
    },
    // A run's start and end are announced by the engine itself, because the
    // schedule starts runs too (`otto_insights::run_insights`).
    ResourceRule {
        kind: "insight_report",
        routes: &["/insights/runs/{}/cancel"],
        scope: Path,
    },
    // Collection on or off, retention and analysis (Usage › Diagnostics).
    ResourceRule {
        kind: "telemetry_config",
        routes: &["/telemetry/config"],
        scope: Path,
    },
    // Budgets, retention, the engine and its binary: root writes them, and
    // everyone who may see Usage reads what they change.
    ResourceRule {
        kind: "usage_settings",
        routes: &[
            "/usage/budgets",
            "/usage/budgets/unattended",
            "/usage/config",
            "/usage/install",
        ],
        scope: Path,
    },
    // A login's plan-limit check, switched or run. The Mac's own logins are
    // shown to every root, so the cue is bare: a person's list holds only the
    // logins they may see.
    ResourceRule {
        kind: "usage_limits",
        routes: &[
            "/usage/limits/claude-check",
            "/usage/limits/claude-check/run",
        ],
        scope: Path,
    },
    // Daemon-wide, for root only: the public address, STUN / TURN and the local
    // recap engines. A cue says no more than "changed"; the TURN secret never
    // leaves the Keychain.
    ResourceRule {
        kind: "room_settings",
        routes: &["/room-settings", "/room-recap-settings"],
        scope: Path,
    },
    // The settings of one workspace, and an edit decided by a person: the runs
    // themselves send `improvement_*`, a decision sends nothing else.
    ResourceRule {
        kind: "self_improvement",
        routes: &[
            "/self-improvement",
            "/workspaces/{}/self-improvement",
            "/improvement/edits/reject",
            "/improvement/edits/{}/approve",
            "/improvement/edits/{}/reject",
            "/improvement/edits/{}/rollback",
        ],
        scope: Path,
    },
    // The lobby and the recap archives list the caller's own rooms only. What
    // the daemon changes by itself goes through `RoomsCtx::owner_cue`.
    ResourceRule {
        kind: "room",
        routes: &["/sessions/{}/room", "/rooms", "/rooms/{}"],
        scope: Actor,
    },
    ResourceRule {
        kind: "room_recap",
        routes: &["/rooms/{}/recaps", "/room-recaps/{}/summary"],
        scope: Actor,
    },
    ResourceRule {
        kind: "workflow_trigger",
        routes: &["/workflows/{}/triggers", "/workflow-triggers/{}"],
        scope: Path,
    },
    ResourceRule {
        kind: "scheduled_task",
        routes: &[
            "/workspaces/{}/scheduled-tasks",
            "/scheduled-tasks/{}",
            "/scheduled-tasks/{}/convert-to-workflow",
        ],
        scope: Path,
    },
    ResourceRule {
        kind: "agent_room",
        routes: &[
            "/workspaces/{}/agent-rooms",
            "/agent-rooms/{}",
            "/agent-rooms/{}/members",
            "/agent-rooms/{}/members/{}",
        ],
        scope: Path,
    },
    ResourceRule {
        kind: "skill",
        routes: &[
            "/library/skills",
            "/library/skills/import",
            "/library/skills/{}",
            "/library/skills/{}/file",
            "/library/bundled/install-all",
            "/library/bundled/{}/install",
            "/library/context/{}",
            "/library/souls/{}",
            "/library/default-soul",
            "/skill-evaluations/{}/promote",
        ],
        scope: Path,
    },
    ResourceRule {
        kind: "vault",
        routes: &[
            "/workspaces/{}/vault/vaults",
            "/workspaces/{}/vault/vaults/{}",
        ],
        scope: Path,
    },
    // Starts, stops, retries and deletes of docs runs. Progress of a run is
    // followed by the run view itself. A route without a workspace is id-less.
    ResourceRule {
        kind: "vault_docs_run",
        routes: &[
            "/workspaces/{}/vault/vaults/{}/docs-agents/run",
            "/workspaces/{}/vault/vaults/{}/docs-agents/refine",
            "/vault/docs-agents/runs/{}",
            "/vault/docs-agents/runs/{}/cancel",
            "/vault/docs-agents/runs/{}/resume",
            "/vault/docs-agents/runs/{}/resolve",
            "/vault/docs-agents/runs/{}/discard-drafts",
            "/vault/docs-agents/runs/{}/agents/{}/retry",
            "/vault/docs-agents/runs/{}/summarizer/retry",
            "/vault/docs-agents/runs/{}/review/rounds/{}/reviewers/{}/retry",
            "/vault/docs-agents/runs/{}/review/rounds/{}/revision/retry",
        ],
        scope: Path,
    },
    ResourceRule {
        kind: "ide_run_config",
        routes: &[
            "/ide/environments",
            "/ide/environments/python-venv",
            "/ide/run-configs",
            "/ide/run-configs/{}",
            "/ide/projects/folders",
            "/ide/projects/folders/bulk",
        ],
        scope: Path,
    },
    ResourceRule {
        kind: "ide_toolchain",
        routes: &[
            "/ide/toolchains/install",
            "/ide/toolchains/local",
            "/ide/toolchains/python-venv",
        ],
        scope: Path,
    },
    ResourceRule {
        kind: "ide_plugin",
        routes: &[
            "/ide/plugins/install",
            "/ide/plugins/{}",
            "/ide/plugins/{}/toggle",
        ],
        scope: Path,
    },
    ResourceRule {
        kind: "ide_security",
        routes: &[
            "/ide/projects/{}/security",
            "/ide/projects/{}/security/review-policy",
            "/ide/projects/{}/security/scans",
            "/ide/projects/{}/security/scans/{}",
            "/ide/projects/{}/security/scans/{}/review-task",
            "/ide/projects/{}/security/manage",
            "/ide/projects/{}/security/dast",
            "/ide/projects/{}/security/dast/run",
            "/ide/projects/{}/security/dast/schedule",
            "/ide/projects/{}/security/edge/{}",
        ],
        scope: Path,
    },
    // The live targets a Security Review may test, and their accounts (a login
    // test is kept on the account). Resolving a host changes nothing.
    ResourceRule {
        kind: "security_target",
        routes: &[
            "/workspaces/{}/security-targets",
            "/security-targets/{}",
            "/security-targets/{}/confirm",
            "/security-targets/{}/profiles",
            "/security-profiles/{}",
            "/security-profiles/{}/test",
        ],
        scope: Path,
    },
    // A debug session is its owner's: only their windows list it.
    ResourceRule {
        kind: "ide_debug_session",
        routes: &["/ide/debug/sessions"],
        scope: Actor,
    },
    ResourceRule {
        kind: "thread_flow_preset",
        routes: &["/thread-flows/presets", "/thread-flows/presets/{}"],
        scope: Path,
    },
    ResourceRule {
        kind: "factory_settings",
        routes: &["/workspaces/{}/factory/settings"],
        scope: Path,
    },
    ResourceRule {
        kind: "plugin",
        routes: &[
            "/plugin-admin/install",
            "/plugin-admin/{}",
            "/plugin-admin/{}/enable",
            "/plugin-admin/{}/disable",
            "/plugins/{}/restart",
        ],
        scope: Path,
    },
    ResourceRule {
        kind: "user",
        routes: &["/users", "/users/{}"],
        scope: Path,
    },
    ResourceRule {
        kind: "api_token",
        routes: &["/auth/tokens", "/auth/tokens/{}"],
        scope: Actor,
    },
    ResourceRule {
        kind: "settings",
        routes: &[
            "/settings",
            "/settings/import",
            "/settings/pr-review",
            "/settings/pr-review/presets",
            "/settings/skill-eval",
        ],
        scope: Path,
    },
    ResourceRule {
        // A review's drafts; the run itself sends `review_changed`.
        kind: "review_comment",
        routes: &[
            "/pr-review-comments/{}",
            "/pr-review-comments/{}/approve",
            "/pr-review-comments/{}/decline",
        ],
        scope: Path,
    },
    ResourceRule {
        kind: "review_config",
        routes: &["/repos/{}/review-config"],
        scope: Path,
    },
    ResourceRule {
        kind: "db_saved_query",
        routes: &["/workspaces/{}/db/saved-queries", "/db/saved-queries/{}"],
        scope: Path,
    },
    ResourceRule {
        kind: "db_dashboard",
        routes: &[
            "/workspaces/{}/db/dashboards",
            "/db/dashboards/{}",
            "/workspaces/{}/db/widgets",
            "/db/widgets/{}",
        ],
        scope: Path,
    },
    // Sent by the DB Explorer itself (`live_cues.rs`): agents, multi-runs and
    // imports write history and change schemas too, not only the query route.
    ResourceRule {
        kind: "db_history",
        routes: &[],
        scope: Path,
    },
    ResourceRule {
        kind: "db_schema",
        routes: &[],
        scope: Path,
    },
    ResourceRule {
        kind: "connection_check",
        routes: &["/connections/{}/test", "/connections/{}/db/test"],
        scope: Actor,
    },
    ResourceRule {
        kind: "api_cookie",
        routes: &["/workspaces/{}/api-client/cookies"],
        scope: Actor,
    },
    // RabbitMQ and ActiveMQ connections of the API client's messages.
    ResourceRule {
        kind: "message_connection",
        routes: &[
            "/workspaces/{}/api-client/message-connections",
            "/workspaces/{}/api-client/message-connections/{}",
            "/workspaces/{}/api-client/message-connections/{}/duplicate",
        ],
        scope: Path,
    },
    // A collection read from a repository; its readings and the "Fill gaps"
    // run send the same cue themselves while they work.
    ResourceRule {
        kind: "api_repo",
        routes: &[
            "/workspaces/{}/api-client/repo/jobs",
            "/workspaces/{}/api-client/repo/jobs/{}",
            "/workspaces/{}/api-client/repo/jobs/{}/apply",
            "/workspaces/{}/api-client/collections/{}/repo/gaps",
            "/workspaces/{}/api-client/collections/{}/repo/gaps/accept",
        ],
        scope: Path,
    },
    ResourceRule {
        kind: "snip",
        routes: &["/snips/{}", "/snips/{}/annotated"],
        scope: Path,
    },
    ResourceRule {
        kind: "network_profile",
        routes: &["/workspaces/{}/network-profiles", "/network-profiles/{}"],
        scope: Path,
    },
    ResourceRule {
        kind: "name_theme",
        routes: &["/name-themes", "/name-themes/active", "/name-themes/{}"],
        scope: Actor,
    },
    ResourceRule {
        kind: "channel",
        routes: &[
            "/workspaces/{}/integrations/{}",
            "/workspaces/{}/integrations/seed-from-loom",
        ],
        scope: Path,
    },
    ResourceRule {
        kind: "slack_identity",
        routes: &[
            "/integrations/slack/me",
            "/integrations/slack/me/{}",
            "/integrations/slack/as-me-default",
            "/workspaces/{}/integrations/slack/as-me-default",
        ],
        scope: Actor,
    },
    // A repo rule is written into its workspace's context file. Its routes name
    // no workspace: a bare cue, and the reader compares what it reads.
    ResourceRule {
        kind: "workspace_context",
        routes: &[
            "/workspaces/{}/context",
            "/findings/{}/repo-rule",
            "/repo-rules/{}",
            "/repo-rules/{}/toggle",
        ],
        scope: Path,
    },
    // A memory can be private to the person who saved it.
    ResourceRule {
        kind: "memory",
        routes: &[
            "/workspaces/{}/memories",
            "/workspaces/{}/memories/{}",
            "/workspaces/{}/memory/ingest-text",
            "/workspaces/{}/memory/import-graph",
            "/workspaces/{}/memory/import",
            "/workspaces/{}/memory/merge",
            "/workspaces/{}/memory/{}/state",
            "/workspaces/{}/memory/{}/forget",
            "/workspaces/{}/memory/{}/forget/undo",
            "/workspaces/{}/memory/{}/split",
            "/workspaces/{}/product/stories/{}/memory/ingest",
        ],
        scope: PathNoId,
    },
    ResourceRule {
        kind: "provider_account",
        routes: &["/auth/provider-accounts"],
        scope: Actor,
    },
    ResourceRule {
        kind: "share_link",
        routes: &[
            "/sessions/{}/share",
            "/auth/shares/{}",
            "/auth/shares/revoke-all",
        ],
        scope: Actor,
    },
    ResourceRule {
        kind: "email_sender",
        routes: &["/email-sender", "/email-sender/verify"],
        scope: Actor,
    },
    ResourceRule {
        kind: "phone",
        routes: &[
            "/phone/devices/{}",
            "/phone/devices/revoke-all",
            "/phone/device/me",
            "/phone/serve",
            "/phone/tunnel",
        ],
        scope: Actor,
    },
    // Computers, jobs and runs; the crate announces what they do meanwhile.
    ResourceRule {
        kind: "remote_work",
        routes: &[
            "/remote-work/host",
            "/remote-work/host/clients/{}",
            "/remote-work/host/control/stop",
            "/remote-work/host/control/allow",
            "/remote-work/computers/{}",
            "/remote-work/runs",
            "/remote-work/runs/{}",
        ],
        scope: Actor,
    },
    ResourceRule {
        kind: "storage",
        routes: &["/admin/storage/{}/retention"],
        scope: Path,
    },
    ResourceRule {
        kind: "database_storage",
        routes: &["/admin/db/compact"],
        scope: Path,
    },
    // A story and everything its tabs show; what an agent run or the watcher
    // writes comes as `product_changed` or from the daemon itself.
    ResourceRule {
        kind: "product_story",
        routes: &[
            "/workspaces/{}/product/stories",
            "/workspaces/{}/product/drafts",
            "/workspaces/{}/product/stories/{}/analyze",
            "/workspaces/{}/product/stories/{}/rewrite",
            "/workspaces/{}/product/stories/{}/plan",
            "/workspaces/{}/product/stories/{}/plan/generate",
            "/workspaces/{}/product/stories/{}/testcases/generate",
            "/product/stories/{}",
            "/product/stories/{}/refresh",
            "/product/stories/{}/children",
            "/product/stories/{}/draft",
            "/product/stories/{}/questions",
            "/product/stories/{}/questions/post",
            "/product/stories/{}/notes",
            "/product/stories/{}/attachments",
            "/product/stories/{}/transcripts",
            "/product/stories/{}/refinement-threads",
            "/product/stories/{}/discovery-chats",
            "/product/stories/{}/publish-as-rfc",
            "/product/stories/{}/publish-as-story",
            "/product/questions/{}",
            "/product/notes/{}",
            "/product/transcripts/{}",
            "/product/attachments/{}",
            "/product/attachments/{}/content",
            "/product/attachments/{}/annotations",
            "/product/annotations/{}",
            "/product/testcases/{}",
            "/product/testcase-runs/{}/publish",
            "/product/testcase-runs/{}/approve",
            "/product/testcase-runs/{}/testcases/bulk-approve",
            "/product/testcase-runs/{}/testcases/reorder",
            "/product/versions/{}/publish",
            "/product/refinement-threads/{}/messages",
            "/product/refinement-threads/{}/stop",
            "/product/refinement-threads/{}/apply",
            "/product/refinement-threads/{}/archive",
            "/product/discovery-chats/{}/messages",
            "/product/discovery-chats/{}/stop",
            "/product/discovery-chats/{}/apply",
            "/product/discovery-chats/{}/archive",
            "/product/analyses/{}/agents/{}/retry",
            "/product/analyses/{}/agents/{}/stop",
        ],
        scope: Path,
    },
    ResourceRule {
        kind: "product_learning",
        routes: &[
            "/workspaces/{}/product/learnings",
            "/product/learnings/{}",
            "/product/learnings/{}/accept",
        ],
        scope: Path,
    },
    ResourceRule {
        kind: "design_project",
        routes: &["/design/projects", "/design/projects/{}"],
        scope: Path,
    },
    ResourceRule {
        kind: "media_provider",
        routes: &[
            "/design/3d/providers",
            "/design/3d/providers/{}",
            "/product/tts/providers",
            "/product/tts/providers/{}",
        ],
        scope: Path,
    },
    ResourceRule {
        kind: "media_clip",
        routes: &["/product/tts/synthesize", "/product/tts/clips/{}"],
        scope: Path,
    },
    // Started, stopped or steered; a job that ends by itself sends its own cue.
    ResourceRule {
        kind: "media_job",
        routes: &[
            "/design/3d/jobs",
            "/design/3d/jobs/{}/cancel",
            "/product/audio/jobs",
            "/product/audio/jobs/{}/cancel",
            "/design/productions",
            "/design/productions/{}",
            "/design/productions/{}/start",
            "/design/productions/{}/cancel",
            "/design/productions/{}/steer",
            "/design/productions/{}/revert",
            "/design/productions/{}/scene",
            "/design/productions/{}/items/{}/redraw",
        ],
        scope: Path,
    },
    ResourceRule {
        kind: "golden_task",
        routes: &[
            "/workspaces/{}/golden-tasks",
            "/golden-tasks/{}",
            "/skill-evaluations/{}/iterations/{}/regression",
        ],
        scope: Path,
    },
    ResourceRule {
        kind: "eval_matrix",
        routes: &["/workspaces/{}/eval-matrices", "/eval-matrices/{}/cancel"],
        scope: Path,
    },
    ResourceRule {
        kind: "browser_tab",
        routes: &["/workspaces/{}/browser/tabs", "/browser/tabs/{}"],
        scope: Path,
    },
    ResourceRule {
        kind: "browser_annotation",
        routes: &[
            "/workspaces/{}/browser/annotations",
            "/browser/annotations/{}",
        ],
        scope: Path,
    },
    ResourceRule {
        kind: "browser_credential",
        routes: &[
            "/workspaces/{}/browser/credentials",
            "/browser/credentials/{}",
        ],
        scope: Path,
    },
    // Its runs, renewals and state changes announce themselves (otto-signin).
    ResourceRule {
        kind: "signin",
        routes: &[
            "/signins",
            "/signins/{}",
            "/signins/{}/sign-out",
            "/signins/bindings/{}/{}",
        ],
        scope: Actor,
    },
    ResourceRule {
        kind: "status_page",
        routes: &[
            "/workspaces/{}/browser/status-pages",
            "/browser/status-pages/{}",
        ],
        scope: Path,
    },
    ResourceRule {
        kind: "browser_settings",
        routes: &["/browser/live/settings"],
        scope: Path,
    },
];

fn is_param(seg: &str) -> bool {
    seg.starts_with('{')
}

/// Does `template` (no prefix, `{name}` params) match `rule` (`{}` params)?
fn template_matches(rule: &str, template: &str) -> bool {
    let mut r = rule.split('/');
    let mut t = template.split('/');
    loop {
        match (r.next(), t.next()) {
            (None, None) => return true,
            (Some(a), Some(b)) if a == b || (is_param(a) && is_param(b)) => {}
            _ => return false,
        }
    }
}

/// The rules a `(method, template)` write belongs to (a few routes change two
/// lists — converting a task makes a workflow). Empty for reads.
pub fn rules_for<'a>(
    method: &Method,
    template: &'a str,
) -> impl Iterator<Item = &'static ResourceRule> + 'a {
    let write = !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS);
    let template = template.strip_prefix("/api/v1").unwrap_or(template);
    RESOURCE_RULES
        .iter()
        .filter(move |r| write && r.routes.iter().any(|p| template_matches(p, template)))
}

/// What one successful write tells clients (before scoping by the actor).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceChange {
    pub kind: &'static str,
    pub op: ResourceOp,
    pub workspace_id: Option<String>,
    pub id: Option<String>,
    pub scope: RuleScope,
}

/// Classify a write. `template` and `path` are the matched route template and
/// the request path (both may carry `/api/v1`); their segments line up.
pub fn changes_for(method: &Method, template: &str, path: &str) -> Vec<ResourceChange> {
    let rules: Vec<_> = rules_for(method, template).collect();
    if rules.is_empty() {
        return Vec::new();
    }
    let t: Vec<&str> = template
        .strip_prefix("/api/v1")
        .unwrap_or(template)
        .split('/')
        .collect();
    let p: Vec<&str> = path
        .strip_prefix("/api/v1")
        .unwrap_or(path)
        .trim_end_matches('/')
        .split('/')
        .collect();
    // The workspace is the param right after a literal `workspaces` segment.
    let ws_at = t
        .windows(2)
        .position(|w| w[0] == "workspaces" && is_param(w[1]))
        .map(|i| i + 1);
    let workspace_id = ws_at.and_then(|i| p.get(i)).map(|s| s.to_string());
    // The object id: the first other param.
    let id = t
        .iter()
        .enumerate()
        .find(|(i, s)| is_param(s) && Some(*i) != ws_at)
        .and_then(|(i, _)| p.get(i))
        .map(|s| s.to_string());
    let op = if *method == Method::DELETE {
        ResourceOp::Deleted
    } else if *method == Method::POST && id.is_none() {
        ResourceOp::Created
    } else {
        ResourceOp::Updated
    };
    rules
        .into_iter()
        .map(|r| {
            let (workspace_id, id) = match r.scope {
                Global => (None, None),
                // Workspace-less: it reaches every client, so no id.
                Path | PathNoId if workspace_id.is_none() => (None, None),
                PathNoId => (workspace_id.clone(), None),
                Path | Actor => (workspace_id.clone(), id.clone()),
            };
            ResourceChange {
                kind: r.kind,
                op,
                workspace_id,
                id,
                scope: r.scope,
            }
        })
        .collect()
}

/// Header a client sets on its writes (`X-Otto-Origin`, an opaque per-window
/// token) so its own copy of the event can be told apart. Echoed as `origin`.
pub const ORIGIN_HEADER: &str = "x-otto-origin";

fn origin_of(req: &Request) -> Option<String> {
    let v = req.headers().get(ORIGIN_HEADER)?.to_str().ok()?;
    (!v.is_empty()
        && v.len() <= 64
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
    .then(|| v.to_string())
}

/// `route_layer` middleware: after a 2xx write on a listed resource's route,
/// send one `resource_changed` per matching rule.
pub async fn notify_resource_changes(
    State(tx): State<broadcast::Sender<Event>>,
    req: Request,
    next: Next,
) -> Response {
    if matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS) {
        return next.run(req).await;
    }
    let changes = match req.extensions().get::<MatchedPath>() {
        Some(m) => changes_for(req.method(), m.as_str(), req.uri().path()),
        None => Vec::new(),
    };
    if changes.is_empty() {
        return next.run(req).await;
    }
    let origin = origin_of(&req);
    let actor = req.extensions().get::<AuthUser>().map(|u| u.0.id.clone());
    let resp = next.run(req).await;
    if resp.status().is_success() {
        for c in changes {
            let user_id = match c.scope {
                Actor => match &actor {
                    Some(a) => Some(a.clone()),
                    None => continue, // no actor → nobody to tell
                },
                _ => None,
            };
            let _ = tx.send(Event::ResourceChanged {
                kind: c.kind.to_string(),
                op: c.op,
                workspace_id: c.workspace_id,
                id: c.id,
                user_id,
                origin: origin.clone(),
            });
        }
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(m: Method, template: &str, path: &str) -> ResourceChange {
        let mut v = changes_for(&m, template, path);
        assert_eq!(v.len(), 1, "{m} {template}: {v:?}");
        v.remove(0)
    }

    #[test]
    fn workspace_scoped_writes_carry_workspace_and_id() {
        let c = one(
            Method::POST,
            "/api/v1/workspaces/{wid}/brokers/clusters",
            "/api/v1/workspaces/w1/brokers/clusters",
        );
        assert_eq!(
            (c.kind, c.op, c.workspace_id.as_deref(), c.id.as_deref()),
            ("broker_cluster", ResourceOp::Created, Some("w1"), None)
        );
        let c = one(
            Method::DELETE,
            "/workspaces/{ws}/vault/vaults/{id}",
            "/workspaces/w2/vault/vaults/v9",
        );
        assert_eq!(
            (c.op, c.workspace_id.as_deref(), c.id.as_deref()),
            (ResourceOp::Deleted, Some("w2"), Some("v9"))
        );
    }

    #[test]
    fn workspace_less_writes_are_id_less_cues() {
        let c = one(
            Method::PATCH,
            "/api/v1/jenkins/controllers/{id}",
            "/jenkins/controllers/c1",
        );
        assert_eq!(c.kind, "jenkins_controller");
        assert_eq!(c.op, ResourceOp::Updated);
        assert_eq!((c.workspace_id, c.id), (None, None));
        // The workspace list itself never scopes to the (maybe gone) workspace.
        let c = one(Method::DELETE, "/workspaces/{id}", "/workspaces/w1");
        assert_eq!((c.kind, c.workspace_id, c.id), ("workspace", None, None));
    }

    #[test]
    fn jenkins_pins_and_lag_alerts_have_their_own_kinds() {
        // Pins are per person: only their own windows hear about them.
        for m in [Method::POST, Method::DELETE] {
            let c = one(m, "/jenkins/pins", "/jenkins/pins");
            assert_eq!((c.kind, c.scope), ("jenkins_pin", Actor));
            assert_eq!((c.workspace_id, c.id), (None, None));
        }
        // Alerts belong to a cluster everyone may see: a bare cue, no ids.
        let c = one(
            Method::POST,
            "/brokers/clusters/{id}/lag-alerts",
            "/brokers/clusters/c1/lag-alerts",
        );
        assert_eq!(
            (c.kind, c.workspace_id, c.id),
            ("broker_lag_alert", None, None)
        );
        let c = one(
            Method::DELETE,
            "/brokers/clusters/{id}/lag-alerts/{alert_id}",
            "/brokers/clusters/c1/lag-alerts/a1",
        );
        assert_eq!(
            (c.kind, c.op, c.workspace_id, c.id),
            ("broker_lag_alert", ResourceOp::Deleted, None, None)
        );
    }

    #[test]
    fn per_user_rules_keep_their_id() {
        let c = one(Method::DELETE, "/auth/tokens/{id}", "/auth/tokens/t1");
        assert_eq!((c.scope, c.id.as_deref()), (Actor, Some("t1")));
    }

    #[test]
    fn a_list_with_private_rows_names_its_workspace_but_no_id() {
        let c = one(
            Method::POST,
            "/api/v1/workspaces/{ws}/memory/{mid}/forget",
            "/api/v1/workspaces/w1/memory/m1/forget",
        );
        assert_eq!(
            (c.kind, c.workspace_id.as_deref(), c.id),
            ("memory", Some("w1"), None)
        );
        let c = one(
            Method::DELETE,
            "/workspaces/{ws}/memories/{id}",
            "/workspaces/w1/memories/m1",
        );
        assert_eq!((c.op, c.id), (ResourceOp::Deleted, None));
    }

    #[test]
    fn a_persons_own_settings_reach_only_that_person() {
        for (m, t, kind) in [
            (Method::PUT, "/email-sender", "email_sender"),
            (Method::POST, "/auth/provider-accounts", "provider_account"),
            (Method::POST, "/auth/shares/revoke-all", "share_link"),
            (Method::DELETE, "/phone/devices/{id}", "phone"),
            (
                Method::PUT,
                "/workspaces/{id}/integrations/slack/as-me-default",
                "slack_identity",
            ),
        ] {
            let c = one(m, t, t);
            assert_eq!((c.kind, c.scope), (kind, Actor), "{t}");
        }
    }

    #[test]
    fn self_improvement_settings_and_decisions_send_cues() {
        let c = one(
            Method::PUT,
            "/workspaces/{id}/self-improvement",
            "/workspaces/w1/self-improvement",
        );
        assert_eq!(
            (c.kind, c.workspace_id.as_deref(), c.id),
            ("self_improvement", Some("w1"), None)
        );
        for (m, t) in [
            (Method::PUT, "/self-improvement"),
            (Method::POST, "/improvement/edits/reject"),
            (Method::POST, "/improvement/edits/{eid}/approve"),
            (Method::POST, "/improvement/edits/{eid}/reject"),
            (Method::POST, "/improvement/edits/{eid}/rollback"),
        ] {
            let c = one(m, t, t);
            assert_eq!(
                (c.kind, c.workspace_id, c.id),
                ("self_improvement", None, None),
                "{t}"
            );
        }
        // Starting a run is announced by the run.
        let t = "/workspaces/{id}/self-improvement/run";
        assert!(changes_for(&Method::POST, t, t).is_empty());
    }

    #[test]
    fn security_targets_and_their_accounts_send_cues() {
        let c = one(
            Method::POST,
            "/workspaces/{wid}/security-targets",
            "/workspaces/w1/security-targets",
        );
        assert_eq!(
            (c.kind, c.op, c.workspace_id.as_deref(), c.id),
            ("security_target", ResourceOp::Created, Some("w1"), None)
        );
        for (m, t) in [
            (Method::PUT, "/security-targets/{id}"),
            (Method::DELETE, "/security-targets/{id}"),
            (Method::POST, "/security-targets/{id}/confirm"),
            (Method::POST, "/security-targets/{id}/profiles"),
            (Method::PUT, "/security-profiles/{id}"),
            (Method::DELETE, "/security-profiles/{id}"),
            (Method::POST, "/security-profiles/{id}/test"),
        ] {
            let c = one(m, t, t);
            assert_eq!(
                (c.kind, c.workspace_id, c.id),
                ("security_target", None, None),
                "{t}"
            );
        }
        let t = "/security-targets/{id}/resolve";
        assert!(changes_for(&Method::POST, t, t).is_empty());
    }

    #[test]
    fn daemon_wide_settings_are_bare_cues() {
        for (t, kind) in [
            ("/room-settings", "room_settings"),
            ("/room-recap-settings", "room_settings"),
            ("/telemetry/config", "telemetry_config"),
            ("/usage/budgets", "usage_settings"),
            ("/usage/budgets/unattended", "usage_settings"),
            ("/usage/config", "usage_settings"),
            ("/usage/limits/claude-check", "usage_limits"),
        ] {
            let c = one(Method::PUT, t, t);
            assert_eq!(
                (c.kind, c.op, c.workspace_id, c.id, c.scope),
                (kind, ResourceOp::Updated, None, None, Path),
                "{t}"
            );
        }
    }

    #[test]
    fn an_engine_install_and_a_limit_check_send_cues() {
        for (t, kind) in [
            ("/usage/install", "usage_settings"),
            ("/usage/limits/claude-check/run", "usage_limits"),
        ] {
            let c = one(Method::POST, t, t);
            assert_eq!((c.kind, c.workspace_id, c.id), (kind, None, None), "{t}");
        }
        for t in ["/usage/ccusage-check", "/usage/forecast"] {
            assert!(changes_for(&Method::POST, t, t).is_empty(), "{t}");
        }
    }

    #[test]
    fn a_repo_rule_changes_the_workspace_context() {
        for (m, t) in [
            (Method::POST, "/findings/{id}/repo-rule"),
            (Method::POST, "/repo-rules/{id}/toggle"),
            (Method::DELETE, "/repo-rules/{id}"),
        ] {
            let c = one(m, t, t);
            assert_eq!(
                (c.kind, c.workspace_id, c.id),
                ("workspace_context", None, None),
                "{t}"
            );
        }
    }

    #[test]
    fn vault_agent_runs_and_ide_objects_send_cues() {
        // A docs run started in another window, or over MCP.
        let base = "/workspaces/{ws}/vault/vaults/{id}/docs-agents";
        for (route, path) in [
            ("run", "/workspaces/w1/vault/vaults/7/docs-agents/run"),
            ("refine", "/workspaces/w1/vault/vaults/7/docs-agents/refine"),
        ] {
            let c = one(Method::POST, &format!("{base}/{route}"), path);
            assert_eq!(
                (c.kind, c.workspace_id.as_deref(), c.id.as_deref()),
                ("vault_docs_run", Some("w1"), Some("7"))
            );
        }
        for t in ["cancel", "resume", "resolve", "discard-drafts"] {
            let t = format!("/vault/docs-agents/runs/{{run_id}}/{t}");
            let c = one(Method::POST, &t, &t);
            assert_eq!(
                (c.kind, c.workspace_id, c.id),
                ("vault_docs_run", None, None)
            );
        }
        // /ide has no workspace in its path: bare cues, the refetch applies access.
        for (m, t, kind) in [
            (Method::PUT, "/ide/environments", "ide_run_config"),
            (Method::POST, "/ide/run-configs", "ide_run_config"),
            (Method::POST, "/ide/projects/folders", "ide_run_config"),
            (Method::DELETE, "/ide/projects/folders", "ide_run_config"),
            (Method::POST, "/ide/projects/folders/bulk", "ide_run_config"),
            (Method::DELETE, "/ide/run-configs/{id}", "ide_run_config"),
            (Method::POST, "/ide/toolchains/local", "ide_toolchain"),
            (Method::POST, "/ide/toolchains/install", "ide_toolchain"),
            (Method::POST, "/ide/plugins/{slug}/toggle", "ide_plugin"),
            (Method::DELETE, "/ide/plugins/{slug}", "ide_plugin"),
            (
                Method::POST,
                "/ide/projects/{id}/security/scans",
                "ide_security",
            ),
            (
                Method::POST,
                "/ide/projects/{id}/security/manage",
                "ide_security",
            ),
        ] {
            let c = one(m, t, t);
            assert_eq!((c.kind, c.workspace_id, c.id), (kind, None, None), "{t}");
        }
        // Debug sessions are the person's own.
        let c = one(Method::POST, "/ide/debug/sessions", "/ide/debug/sessions");
        assert_eq!((c.kind, c.scope), ("ide_debug_session", Actor));
        // Stepping, evaluating and saving files are not list changes.
        for (m, t) in [
            (Method::POST, "/ide/debug/sessions/{id}/command"),
            (Method::PUT, "/ide/fs/file"),
            (Method::POST, "/ide/environments/bridge-test"),
        ] {
            assert!(changes_for(&m, t, t).is_empty(), "{m} {t}");
        }
    }

    #[test]
    fn reads_actions_and_unknown_routes_emit_nothing() {
        for (m, t) in [
            (Method::GET, "/jenkins/controllers/{id}"),
            (Method::POST, "/jenkins/controllers/{id}/build"),
            (Method::POST, "/workflows/{id}/run"),
            (Method::POST, "/brokers/clusters/{id}/topics/{t}/produce"),
            (Method::POST, "/git/accounts/{id}/test"),
        ] {
            assert!(changes_for(&m, t, t).is_empty(), "{m} {t}");
        }
    }

    #[test]
    fn review_draft_and_review_config_writes_are_id_less_cues() {
        for (m, template, path, kind) in [
            (
                Method::POST,
                "/pr-review-comments/{cid}/approve",
                "/pr-review-comments/c1/approve",
                "review_comment",
            ),
            (
                Method::POST,
                "/pr-review-comments/{cid}/decline",
                "/pr-review-comments/c1/decline",
                "review_comment",
            ),
            (
                Method::PATCH,
                "/pr-review-comments/{cid}",
                "/pr-review-comments/c1",
                "review_comment",
            ),
            (
                Method::PUT,
                "/repos/{id}/review-config",
                "/repos/r1/review-config",
                "review_config",
            ),
        ] {
            let c = one(m, template, path);
            assert_eq!(c.kind, kind, "{template}");
            assert_eq!((c.workspace_id, c.id), (None, None), "{template}");
        }
    }

    #[test]
    fn rooms_and_recaps_are_their_owners_alone() {
        for (m, t, kind) in [
            (Method::POST, "/sessions/{id}/room", "room"),
            (Method::POST, "/rooms", "room"),
            (Method::DELETE, "/rooms/{id}", "room"),
            (Method::POST, "/rooms/{id}/recaps", "room_recap"),
            (Method::POST, "/room-recaps/{id}/summary", "room_recap"),
        ] {
            let c = one(m, t, t);
            assert_eq!((c.kind, c.scope), (kind, Actor), "{t}");
        }
        // A recap in progress uploads audio and screen samples all the time.
        for t in ["audio", "screen", "gap"].map(|p| format!("/room-recaps/{{id}}/{p}")) {
            assert!(changes_for(&Method::POST, &t, &t).is_empty(), "{t}");
        }
    }

    #[test]
    fn goals_and_older_loops_are_listed() {
        let c = one(Method::DELETE, "/goal-loops/{id}", "/goal-loops/l1");
        assert_eq!(
            (c.kind, c.op, c.id),
            ("goal_loop", ResourceOp::Deleted, None)
        );
        let c = one(
            Method::POST,
            "/workspaces/{id}/goals",
            "/workspaces/w1/goals",
        );
        assert_eq!(
            (c.kind, c.workspace_id.as_deref()),
            ("workflow", Some("w1"))
        );
    }

    #[test]
    fn insights_runs_and_schedule_are_listed() {
        let c = one(Method::PUT, "/insights/config", "/insights/config");
        assert_eq!((c.kind, c.id), ("insights_config", None));
        let c = one(
            Method::POST,
            "/insights/runs/{id}/cancel",
            "/insights/runs/s1/cancel",
        );
        assert_eq!((c.kind, c.id), ("insight_report", None));
    }

    #[test]
    fn a_route_two_lists_show_emits_twice() {
        let kinds: Vec<_> = changes_for(
            &Method::POST,
            "/scheduled-tasks/{id}/convert-to-workflow",
            "/scheduled-tasks/s1/convert-to-workflow",
        )
        .into_iter()
        .map(|c| c.kind)
        .collect();
        assert_eq!(kinds, ["workflow", "scheduled_task"]);
    }

    #[test]
    fn a_story_section_write_is_a_story_cue() {
        let c = one(
            Method::POST,
            "/workspaces/{ws_id}/product/stories/{sid}/plan",
            "/workspaces/w1/product/stories/s1/plan",
        );
        assert_eq!(
            (c.kind, c.op, c.workspace_id.as_deref(), c.id.as_deref()),
            ("product_story", ResourceOp::Updated, Some("w1"), Some("s1"))
        );
        // A story-less route has no workspace to scope to: no id either.
        for t in [
            "/product/notes/{nid}",
            "/product/questions/{qid}",
            "/product/attachments/{aid}",
            "/product/refinement-threads/{tid}/messages",
        ] {
            let c = one(Method::POST, t, t);
            assert_eq!(
                (c.kind, c.workspace_id, c.id),
                ("product_story", None, None)
            );
        }
    }

    #[test]
    fn origin_header_is_validated() {
        let req = |v: &str| {
            Request::builder()
                .header(ORIGIN_HEADER, v)
                .body(axum::body::Body::empty())
                .unwrap()
        };
        assert_eq!(origin_of(&req("ab12-_x")).as_deref(), Some("ab12-_x"));
        assert_eq!(origin_of(&req("bad value")), None);
        assert_eq!(origin_of(&req(&"a".repeat(65))), None);
    }
}
