//! RBAC route → `(Feature, Capability)` policy table (design spec §3.2/§3.4).
//!
//! The central feature-policy guard (Task 1.4) reads the Axum `MatchedPath` (the
//! `{id}`-templated route, **including** the `/api/v1` nest prefix) and the HTTP
//! method, then looks the pair up here to decide whether the *feature* axis
//! permits the request. This module is just that lookup — pure, allocation-free,
//! and exhaustively unit-tested. The guard layers the verdict on top of root
//! bypass + the orthogonal workspace-role / ownership gates (which stay in the
//! handlers); see the spec's three-gate model.
//!
//! ## Verdicts
//! - [`PolicyDecision::Exempt`] — the request is **not** feature-gated. This is an
//!   explicit allow-list: public routes, per-session-`?token=` ingest routes, and
//!   the cross-cutting *self-owned* routes (Auth/PAT self-management, `/auth/me`,
//!   Notifications, host filesystem access) plus the pure workspace-axis routes
//!   (workspace CRUD / members / MCP-server config) whose authorization is the
//!   `require_ws_role` gate the central guard can't replace. Static catalogs
//!   (`/swarm/presets`, `/workflows/node-types`) are exempt too.
//! - [`PolicyDecision::Require`]`(feature, capability)` — allow iff the caller is
//!   root or `capability_of(user, feature) >= capability`.
//! - [`PolicyDecision::Deny`] — **fail closed**. The default arm: any protected
//!   route with no matching rule is denied (403). The policy table is the
//!   allow-list; a newly-added route without an entry fails closed until someone
//!   maps it (backstopped by the Task 1.5 coverage test).
//!
//! ## Capability ladder (per feature, from §3.2)
//! Reads ⇒ `View`, writes/runs ⇒ `Edit`, management ⇒ `Admin`. The flagged
//! mismatches the spec calls out are encoded *exactly*:
//! - self-improvement **config** PUT = `SelfImprovement:Admin`, **run** = `:Edit`;
//! - workspace **context** PUT = `Context:Admin` (materialize = `:Edit`, read/preview = `:View`);
//! - **library** GET = `Skills:View`, library PUT/DELETE = `Skills:Admin`;
//! - skill-eval **promote** = `SkillEval:Admin`;
//! - usage/insights/settings/users/daemon-diagnostics = their feature at `Admin`
//!   (root-only today; now grantable through the feature grant).

use axum::http::Method;
use otto_core::domain::{Capability, Feature};

/// The feature-axis verdict for a `(method, matched-path)` pair.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PolicyDecision {
    /// Not feature-gated (public / token / self-owned / workspace-axis / catalog).
    Exempt,
    /// Allow iff root or `capability_of(user, feature) >= capability`.
    Require(Feature, Capability),
    /// Fail closed (unknown protected route, or an explicitly-denied one).
    Deny,
}

use Capability::{Admin, Edit, View};
use Feature::*;
use PolicyDecision::{Deny, Exempt, Require};

/// `/mcp/auto-approve[/{id}]` and `/mcp/profiles…`: View to read, Admin to
/// change (see [`policy_for`]).
fn is_mcp_rules_path(p: &str) -> bool {
    p == "/mcp/auto-approve"
        || p == "/mcp/auto-approve/{id}"
        || p == "/mcp/auto-approve/slack-preview"
        || p.starts_with("/mcp/profiles")
}

/// These MCP snapshots and controls are daemon-wide. Unlike server and
/// audit views they have no workspace or caller filter. Guard both axes,
/// including reads made with a root owner's agent credential.
fn is_mcp_global_control(p: &str) -> bool {
    matches!(
        p,
        "/mcp/catalog/refresh-queue"
            | "/mcp/catalog/refresh-queue/boundary"
            | "/mcp/clients/verification"
            | "/mcp/clients/verify-all"
            | "/mcp/clients/{id}/verify"
            | "/mcp/clients/transport-health"
            | "/mcp/clients/cert-rotation-preview"
            | "/mcp/clients/external-inventory"
            | "/mcp/clients/external-inventory/{id}/ack"
            | "/mcp/diagnostics/latency"
            | "/mcp/diagnostics/costs"
            | "/mcp/sessions/stale-revisions"
            | "/mcp/ui-control/activity-trail"
            | "/mcp/ui-control/driven-panes"
            | "/mcp/ui-control/focus-intent"
            | "/mcp/ui-control/reclaim-all"
            | "/mcp/ui-control/selection-state"
    )
}

/// These POSTs inspect the library without changing it.
fn is_library_preview(method: &Method, p: &str) -> bool {
    method == Method::POST
        && matches!(
            p,
            "/library/skills/explain-selection" | "/library/skills/preview-collisions"
        )
}

/// Preflights never submit a transition or publish to a tracker.
fn is_issue_preflight(p: &str) -> bool {
    matches!(
        p,
        "/issue/preflight/format-loss" | "/issue/{account_id}/{key}/transitions/preflight"
    )
}

/// Reads with no per-user data, safe for any signed-in user: static catalogs,
/// and the machine-load snapshot behind the status-bar chip (load, queue and
/// free disk of this Mac — not secret).
fn is_any_user_read(p: &str) -> bool {
    matches!(
        p,
        "/workflows/node-types" | "/lsp/capabilities" | "/walkthroughs/resolve" | "/machine/status"
    )
}

fn is_fs_host_path(p: &str) -> bool {
    matches!(
        p,
        "/fs/browse" | "/fs/read" | "/fs/raw" | "/fs/stat" | "/fs/resolve"
    )
}

/// Room-capability routes, authenticated in their handlers by the room token
/// (writes also by the driver grant, re-checked by `room_input`).
fn room_capability_route(p: &str) -> bool {
    matches!(p, "/room-join" | "/room-paste/{id}" | "/room-prompt/{id}")
        || p.starts_with("/room-transcript/")
}

/// Per-resource access routes (`routes/resource_access.rs`). Each handler
/// runs its own visibility/`manage_access` gates (self-scoped reads, policy
/// writes), so the feature table does not decide them. An explicit list, not
/// a prefix: a new `/access/{kind}/…` route must opt in here.
fn is_resource_access_route(p: &str) -> bool {
    matches!(
        p,
        "/access/{kind}/{id}"
            | "/access/{kind}/{id}/subjects"
            | "/access/{kind}/{id}/capabilities"
            | "/access/{kind}/{id}/capabilities/batch"
            | "/access/{kind}/capabilities/batch"
            | "/access/{kind}/{id}/effective"
            | "/access/{kind}/{id}/preview"
    )
}

/// Root-only daemon diagnostics (`Settings:Admin`).
const ROOT_DIAGNOSTICS: [&str; 3] = ["/capabilities", "/support-bundle", "/system/restart-impact"];

/// Workflows: View reads, Edit changes — except the read-shaped POSTs, a
/// validation and an Optimize preview, which save nothing (their handlers
/// gate at ws Viewer); `/optimize/apply` stays Edit.
fn workflows_tier(method: &Method, p: &str) -> Capability {
    let preview = matches!(p, "/workflows/{id}/validate" | "/workflows/{id}/optimize");
    if method == Method::GET || (method == Method::POST && preview) {
        Capability::View
    } else {
        Capability::Edit
    }
}

/// Map an `(method, matched_path)` pair to its feature-axis [`PolicyDecision`].
///
/// `matched_path` is the Axum route **template** with `{id}`-style placeholders,
/// including the `/api/v1` nest prefix the daemon mounts the API under — e.g.
/// `/api/v1/connections/{id}/db/query`. Root-mounted WebSocket / proxy routers
/// (`/ws/...`, `/browser/proxy`) self-authenticate via `?token=` / a single-use
/// `?ticket=` and never reach
/// the central guard, so they are not represented here.
pub fn policy_for(method: &Method, matched_path: &str) -> PolicyDecision {
    let p = matched_path.strip_prefix("/api/v1").unwrap_or(matched_path);
    let get = method == Method::GET;
    let post = method == Method::POST;
    let put = method == Method::PUT;
    let write = !get && method != Method::HEAD && method != Method::OPTIONS;
    let rw = if get { View } else { Edit };
    let first = p
        .strip_prefix('/')
        .and_then(|s| s.split('/').next())
        .unwrap_or("");

    // First-segment O(1) dispatch: avoids linearly scanning ~120 route rules on
    // every protected request while preserving the exact default-deny policy.
    match first {
        "room-join" | "room-paste" | "room-prompt" | "room-transcript"
            if room_capability_route(p) =>
        {
            Exempt
        }
        "phone" if otto_phone::policy::exempt(p) => Exempt,
        "room-recap-settings" | "room-settings"
            if matches!(p, "/room-recap-settings" | "/room-settings") =>
        {
            Require(Settings, Admin)
        }
        "room-recap-capabilities" | "room-recaps"
            if p == "/room-recap-capabilities" || p.starts_with("/room-recaps") =>
        {
            Require(Agents, rw)
        }
        "rooms" => match p {
            "/rooms" | "/rooms/{id}/recaps" => Require(Agents, rw),
            "/rooms/{id}" | "/rooms/{id}/invites" => Require(Agents, Edit),
            _ => Deny,
        },
        "health" | "meta" | "onboarding" | "client" | "ui" | "email-sender" | "share" | "refs"
        | "webhooks" | "lsp" | "walkthroughs" | "machine"
            if is_any_user_read(p)
                || matches!(
                    p,
                    "/health"
                        | "/meta"
                        | "/onboarding/root"
                        | "/client/errors"
                        | "/ui/commands/catalog"
                        | "/ui/commands/{id}/result"
                        | "/ui/commands/{id}/progress"
                        | "/email-sender"
                        | "/email-sender/verify"
                        | "/share/verify"
                        | "/share/extend"
                        | "/share/whoami"
                        | "/refs/directory"
                        | "/refs/resolve"
                        | "/webhooks/{workspace_id}"
                ) =>
        {
            Exempt
        }
        "notifications" if p == "/notifications" || p.starts_with("/notifications/") => Exempt,
        "ingest" if p.starts_with("/ingest/") => Exempt,
        "db-assist" if p.starts_with("/db-assist/") => Exempt,
        "auth"
            if matches!(
                p,
                "/auth/login"
                    | "/auth/me"
                    | "/auth/logout"
                    | "/auth/tokens"
                    | "/auth/capabilities"
                    | "/auth/provider-accounts"
            ) || p.starts_with("/auth/tokens/")
                || p.starts_with("/auth/provider-accounts/")
                || p.starts_with("/auth/shares") =>
        {
            Exempt
        }
        "plugin-host" | "plugins" | "plugin-admin" => {
            if p.starts_with("/plugin-host/") || p == "/plugins" {
                Exempt
            } else if p == "/plugin-admin"
                || p.starts_with("/plugin-admin/")
                || matches!(p, "/plugins/{slug}/restart" | "/plugins/{slug}/logs")
            {
                Require(Settings, Admin)
            } else {
                Deny
            }
        }
        "ide" => ide_policy_for(method, p).unwrap_or(Deny),
        "security-targets" | "security-profiles" => Require(Agents, rw),
        "fs" if is_fs_host_path(p) => Require(Agents, Edit),
        "database-changes"
            if p == "/database-changes"
                || p == "/database-changes/{id}"
                || p.strip_prefix("/database-changes/{id}/").is_some_and(|a| {
                    matches!(
                        a,
                        "validate"
                            | "rehearse"
                            | "review"
                            | "submit"
                            | "approve"
                            | "reject"
                            | "execute"
                            | "cancel"
                            | "reconcile"
                            | "executors"
                    )
                }) =>
        {
            Require(Database, View)
        }
        "mcp-servers" if p == "/mcp-servers/{id}" => Require(Mcp, if get { View } else { Admin }),
        "mcp"
            if post
                && matches!(
                    p,
                    "/mcp/clients/diagnose-connectivity"
                        | "/mcp/servers/{id}/catalog-compare"
                        | "/mcp/servers/{id}/tools/{name}/validate-args"
                ) =>
        {
            Require(Mcp, View)
        }
        // The handler binds the process lease to this credential and verifies
        // local transport. Disconnecting does not edit server configuration.
        "mcp" if p == "/mcp/sessions/{id}/retire" => {
            if post {
                Require(Mcp, View)
            } else {
                Deny
            }
        }
        "mcp" => mcp_policy(p, get),
        "self-improvement" => match p {
            "/self-improvement" => Require(SelfImprovement, if put { Admin } else { View }),
            "/self-improvement/run" => Require(SelfImprovement, Edit),
            _ => Deny,
        },
        "improvement"
            if get
                && matches!(
                    p,
                    "/improvement/edits/{eid}/hunks" | "/improvement/edits/{eid}/provenance"
                ) =>
        {
            Require(SelfImprovement, View)
        }
        "improvement" => {
            if p.contains("/improvement/runs") || p == "/improvement/edits" {
                Require(SelfImprovement, View)
            } else if p.starts_with("/improvement/edits/") {
                Require(SelfImprovement, Edit)
            } else {
                Deny
            }
        }
        "library" if is_library_preview(method, p) => Require(Skills, View),
        "library" if p.starts_with("/library/bundled") => Require(Skills, rw),
        "library" if p == "/library" || p.starts_with("/library/") => {
            Require(Skills, if get { View } else { Admin })
        }
        "skill-evaluations"
            if post
                && matches!(
                    p,
                    "/skill-evaluations/{id}/export-recipe"
                        | "/skill-evaluations/{id}/iterations/{iter_id}/minimal-failure"
                ) =>
        {
            Require(SkillEval, View)
        }
        "skill-evaluations" if p == "/skill-evaluations/{id}/promote" => Require(SkillEval, Admin),
        "skill-evaluations" | "golden-tasks" | "eval-matrices" | "skill-reviews"
            if matches!(
                p,
                "/skill-evaluations" | "/golden-tasks" | "/eval-matrices" | "/skill-reviews"
            ) || p.starts_with("/skill-evaluations/")
                || p.starts_with("/golden-tasks/")
                || p.starts_with("/eval-matrices/")
                || p.starts_with("/skill-reviews/") =>
        {
            Require(SkillEval, if write { Edit } else { View })
        }
        "access" => {
            if matches!(
                p,
                "/access/groups"
                    | "/access/groups/review"
                    | "/access/groups/{id}"
                    | "/access/groups/{id}/members"
                    | "/access/groups/{id}/members/{uid}"
                    | "/access/roles"
                    | "/access/roles/{id}"
            ) {
                Require(Users, Admin)
            } else if is_resource_access_route(p) {
                Exempt
            } else {
                Deny
            }
        }
        "connections" | "connection-sections" | "network-profiles" => connections_policy(p, get),
        "db" if p == "/db/mongosh" => Require(Database, View),
        "db" if p == "/db/history" => Require(Database, if get { View } else { Edit }),
        "db" if p.starts_with("/db/multi-run")
            || p.starts_with("/db/saved-queries")
            || p.starts_with("/db/dashboards")
            || p.starts_with("/db/widgets") =>
        {
            Require(Database, rw)
        }
        "sessions" => sessions_policy(p, get),
        "thread-flows" if post && p == "/thread-flows/{run_id}/direction-change/preview" => {
            Require(Agents, View)
        }
        "thread-flows" => Require(Agents, rw),
        "snips" | "scratches" | "projects" | "runtime-sessions" | "providers"
        | "secret-requests" | "app" | "name-themes" => agent_tools_policy(method, p, rw),
        "git" | "repos" | "pr-review-comments" | "reviews" | "findings" => {
            git_policy(method, p, rw)
        }
        "repo-rules" if p == "/repo-rules" || p.starts_with("/repo-rules/") => Require(Context, rw),
        "issue" if post && is_issue_preflight(p) => Require(Issues, View),
        "issue" if p == "/issue" || p.starts_with("/issue/") => Require(Issues, rw),
        "product" | "design" | "canvas" => creative_policy(method, p, rw),
        "vault" if p.starts_with("/vault/docs-agents/") => Require(Product, rw),
        "brokers" if p.starts_with("/brokers/cluster") => {
            let read = get || p.ends_with("/test") || p.ends_with("/consume");
            Require(Database, if read { View } else { Edit })
        }
        "goal-loops" if p == "/goal-loops/{id}/continue" => {
            Require(Workflows, workflows_tier(method, p))
        }
        "goal-loops"
            if p == "/goal-loops"
                || (p.starts_with("/goal-loops/") && !p.ends_with("/continue")) =>
        {
            Exempt
        }
        "api-client" => match p {
            "/api-client/oauth2/callback" => Exempt,
            "/api-client/import-curl" => Require(ApiClient, rw),
            _ => Deny,
        },
        "workflows" | "workflow-runs" | "workflow-triggers" => match p {
            "/workflows/node-types" | "/workflows/{id}/webhook/{token}" => Exempt,
            "/workflows/templates" => Require(Workflows, View),
            "/workflows" => Require(Workflows, workflows_tier(method, p)),
            _ if p.starts_with("/workflows/")
                || p.starts_with("/workflow-runs/")
                || p.starts_with("/workflow-triggers/") =>
            {
                Require(Workflows, workflows_tier(method, p))
            }
            _ => Deny,
        },
        "integrations" if p.starts_with("/integrations/slack/") => Require(Channels, rw),
        "insights" => match p {
            "/insights/config" => Require(Insights, if put { Admin } else { View }),
            "/insights/run" | "/insights/runs/{id}/cancel" => Require(Insights, Edit),
            "/insights/runs/active"
            | "/insights/reports"
            | "/insights/report"
            | "/insights/report-status" => Require(Insights, View),
            _ => Deny,
        },
        "telemetry" if p.starts_with("/telemetry/") => Require(Usage, Admin),
        "usage" => match p {
            "/usage/config" | "/usage/install" => Require(Usage, Admin),
            "/usage/budgets" | "/usage/budgets/unattended" => {
                Require(Usage, if get { View } else { Admin })
            }
            _ if p.starts_with("/usage/") => Require(Usage, View),
            _ => Deny,
        },
        "settings" => match p {
            "/settings/skill-eval" => Require(SkillEval, if put { Admin } else { View }),
            "/settings/pr-review" | "/settings/pr-review/presets" => Require(Git, rw),
            "/settings" | "/settings/export" | "/settings/import" => Require(Settings, Admin),
            _ => Deny,
        },
        "capabilities" | "support-bundle" | "system" | "state" | "audit-log"
        | "security-posture" | "logs"
            if ROOT_DIAGNOSTICS.contains(&p)
                || p.starts_with("/state/git/")
                || matches!(
                    p,
                    "/state/connections/export"
                        | "/state/connections/export/formats"
                        | "/state/backup"
                        | "/state/restore"
                        | "/state/archive"
                        | "/state/archive/preview"
                        | "/state/archive/restore"
                        | "/audit-log"
                        | "/security-posture"
                        | "/logs/daemon"
                ) =>
        {
            Require(Settings, Admin)
        }
        "admin" => match p {
            "/admin/impersonate/stop" => Exempt,
            "/admin/db/stats"
            | "/admin/db/compact"
            | "/admin/secrets/status"
            | "/admin/secrets/secure"
            | "/admin/secrets/reset-store" => Require(Settings, Admin),
            "/admin/sessions" => Require(Users, Admin),
            _ if p == "/admin/storage" || p.starts_with("/admin/storage/") => {
                Require(Settings, Admin)
            }
            _ if p.starts_with("/admin/sessions/") || p.starts_with("/admin/impersonate") => {
                Require(Users, Admin)
            }
            _ => Deny,
        },
        "users" if p == "/users" || p.starts_with("/users/") => Require(Users, Admin),
        "scheduled-tasks" => match p {
            "/scheduled-tasks/presets"
            | "/scheduled-tasks/{id}/runs"
            | "/scheduled-tasks/runs/{run_id}/deliveries"
            | "/scheduled-tasks/runs/{run_id}/report" => Require(ScheduledTasks, View),
            "/scheduled-tasks/preview" | "/scheduled-tasks/{id}" => Require(ScheduledTasks, rw),
            "/scheduled-tasks/{id}/run"
            | "/scheduled-tasks/runs/{run_id}/cancel"
            | "/scheduled-tasks/runs/{run_id}/deliveries/{index}/retry"
            | "/scheduled-tasks/{id}/stewardship"
            | "/scheduled-tasks/redactions"
            | "/scheduled-tasks/{id}/convert-to-workflow" => Require(ScheduledTasks, Edit),
            _ => Deny,
        },
        "personal-agents" | "agent-rooms" => personal_agents_policy(p, get).unwrap_or(Deny),
        "browser" => browser_policy(p, get),
        "simulators" => simulators_policy(p, get).unwrap_or(Deny),
        "aws" => aws_policy(p, method, get).unwrap_or(Deny),
        "k8s" => k8s_policy(p, get).unwrap_or(Deny),
        "containers" => containers_policy(p, get).unwrap_or(Deny),
        "jenkins" => otto_jenkins::route_capability(p, get).map_or(Deny, |c| Require(Ci, c)),
        "argocd" => otto_argocd::route_capability(p, get).map_or(Deny, |c| Require(Ci, c)),
        "gha" => otto_gha::route_capability(p, get).map_or(Deny, |c| Require(Ci, c)),
        "workspaces" => workspaces_policy(method, p, get, put, write),
        _ if p.contains("/__e2e/") => Exempt,
        _ if p.ends_with("/self-improvement") => {
            Require(SelfImprovement, if put { Admin } else { View })
        }
        _ if p.ends_with("/self-improvement/run") => Require(SelfImprovement, Edit),
        _ if p.contains("/improvement/runs") || p.ends_with("/improvement/edits") => {
            Require(SelfImprovement, View)
        }
        _ => Deny,
    }
}

/// Host-wide adapter state, quotas, account profiles and login diagnostics
/// are shared by the daemon. Even the workspace settings diff includes a
/// global profile. Apply the same protection to the feature and identity axes.
fn runtime_host_control(p: &str) -> bool {
    matches!(
        p,
        "/runtime-sessions/adapters/active"
            | "/runtime-sessions/adapters/executables"
            | "/runtime-sessions/adapters/rehearse"
            | "/runtime-sessions/providers/latency"
            | "/runtime-sessions/accounts/by-alias/{alias}"
            | "/runtime-sessions/accounts/quotas"
            | "/runtime-sessions/accounts/quotas/probe"
            | "/runtime-sessions/accounts/{account_id}/billing"
            | "/runtime-sessions/accounts/{account_id}/impact"
            | "/runtime-sessions/accounts/{account_id}/login-failure"
            | "/runtime-sessions/accounts/{account_id}/rename"
            | "/runtime-sessions/accounts/{account_id}/retire"
            | "/workspaces/{id}/runtime-sessions/accounts/{account_id}/settings-diff"
    )
}

fn agent_tools_policy(method: &Method, p: &str, rw: Capability) -> PolicyDecision {
    match p {
        _ if runtime_host_control(p) => Require(Settings, Admin),
        "/providers/models" => Require(Agents, View),
        "/providers/models/refresh" | "/app/kill-sessions" => Require(Agents, Edit),
        "/runtime-sessions/{id}/switch-check"
        | "/runtime-sessions/{id}/switch-preview"
        | "/runtime-sessions/{id}/children/compare-tools"
        | "/runtime-sessions/{id}/fallback-billing"
        | "/runtime-sessions/models/suggest-equivalent"
            if method == Method::POST =>
        {
            Require(Agents, View)
        }
        "/snips" | "/scratches" | "/secret-requests" | "/secret-requests/{id}" | "/name-themes" => {
            Require(Agents, rw)
        }
        _ if p.starts_with("/snips/")
            || p.starts_with("/scratches/")
            || p.starts_with("/projects/")
            || p.starts_with("/runtime-sessions")
            || p.starts_with("/name-themes/") =>
        {
            Require(Agents, rw)
        }
        _ => Deny,
    }
}

fn git_policy(method: &Method, p: &str, rw: Capability) -> PolicyDecision {
    match p {
        "/git/repos" | "/git/repos/directory" | "/git/repos/resolve" => Require(Git, View),
        // A rehearsal can write Git objects. Apply writes
        // to the caller's repositories and requires a person's confirmation.
        "/git/multi-repo/rehearse" | "/git/multi-repo/apply" => Require(Git, Edit),
        "/repos/{id}/recovery/plan" | "/repos/{id}/worktrees/delegated-inspect"
            if method == Method::POST =>
        {
            Require(Git, View)
        }
        _ if p.starts_with("/pr-review-comments/") => Require(Git, Edit),
        "/git/accounts" | "/git/focus/prs" => Require(Git, rw),
        _ if p.starts_with("/git/accounts/")
            || p.starts_with("/repos/")
            || p.starts_with("/reviews/")
            || p.starts_with("/findings/") =>
        {
            Require(Git, rw)
        }
        _ => Deny,
    }
}

/// Product, Design Hall and Canvas share the read/write split. Only named
/// previews and diagnostics use View on POST. Provider setup remains Admin.
fn creative_policy(method: &Method, p: &str, rw: Capability) -> PolicyDecision {
    let post = method == Method::POST;
    let manage = if method == Method::GET { View } else { Admin };
    match p {
        "/product/tts/providers"
        | "/product/tts/providers/{id}"
        | "/product/tts/providers/{id}/test" => Require(Product, manage),
        "/product/stories/{sid}/format-preview"
        | "/product/stories/{sid}/intelligence"
        | "/product/stories/{sid}/plan/impact"
        | "/product/stories/{sid}/redacted-preview"
        | "/product/stories/{sid}/release-notes-trace"
        | "/product/stories/{sid}/terminology-check"
        | "/product/versions/{vid}/merge-preview"
        | "/product/tts/diagnostics/loudness"
        | "/product/tts/diagnostics/viseme-coverage"
            if post =>
        {
            Require(Product, View)
        }
        _ if p.starts_with("/product/") => Require(Product, rw),
        _ if p.starts_with("/design/admin/") => Require(Design, Admin),
        "/design/3d/providers" | "/design/3d/providers/{id}" | "/design/3d/providers/{id}/test" => {
            Require(Design, manage)
        }
        "/design/artifacts/{id}/evidence/compare"
        | "/design/artifacts/{id}/review/mirror-divergence"
        | "/design/artifacts/{id}/review/reanchor-pins"
        | "/design/artifacts/{id}/review/sample-compare"
        | "/design/artifacts/{id}/review/sync-scroll"
        | "/design/artifacts/{id}/checks/colors"
        | "/design/artifacts/{id}/checks/component-spec"
        | "/design/artifacts/{id}/checks/contrast"
        | "/design/artifacts/{id}/checks/fonts"
        | "/design/artifacts/{id}/checks/i18n-clip"
        | "/design/3d/diagnostics/budget"
        | "/design/3d/diagnostics/export-preview"
        | "/design/3d/diagnostics/foot-slide"
        | "/design/3d/diagnostics/silhouette"
        | "/design/3d/diagnostics/usage"
            if post =>
        {
            Require(Design, View)
        }
        _ if p.starts_with("/design/") => Require(Design, rw),
        "/canvas/scenes/{id}/d2-preview" if post => Require(Canvas, View),
        _ if p.starts_with("/canvas/") => Require(Canvas, rw),
        _ => Deny,
    }
}

fn mcp_policy(p: &str, get: bool) -> PolicyDecision {
    if p == "/mcp/tool-calls" {
        return Exempt;
    }
    if matches!(
        p,
        "/mcp/gateway/tools" | "/mcp/gateway/invoke" | "/mcp/otto-server/search"
    ) {
        return Require(Mcp, View);
    }
    if p.starts_with("/mcp/") || p.starts_with("/workspaces/{wid}/mcp/") {
        if is_mcp_global_control(p)
            || p == "/mcp/tokens"
            || p == "/mcp/tokens/{id}"
            || p == "/mcp/policies"
            || p.starts_with("/mcp/policies/")
        {
            return Require(Mcp, Admin);
        }
        if is_mcp_rules_path(p) {
            return Require(Mcp, if get { View } else { Admin });
        }
        if (p == "/mcp/otto-server" && !get) || p.ends_with("/approvals/{id}/decide") {
            return Require(Mcp, Admin);
        }
        return Require(Mcp, if get { View } else { Edit });
    }
    Deny
}

fn connections_policy(p: &str, get: bool) -> PolicyDecision {
    if p.starts_with("/connections/{id}/db/assist") {
        return Require(Connections, Edit);
    }
    if p == "/connections/unsaved/db/test" {
        return Require(Database, Edit);
    }
    if p.starts_with("/connections/{id}/db/") {
        let read = get
            || p.ends_with("/db/schema/children")
            || p.ends_with("/db/search-objects")
            || p.ends_with("/db/object")
            || p.ends_with("/db/schema-graph")
            || p.ends_with("/db/query-plan")
            || p.ends_with("/db/test");
        return Require(Database, if read { View } else { Edit });
    }
    if matches!(
        p,
        "/connections/{id}/open"
            | "/connections/{id}/test"
            | "/connections/unsaved/test"
            | "/connections/{id}/pin"
    ) {
        return Require(Connections, Edit);
    }
    if p.starts_with("/connections/{id}/sftp/")
        || p.starts_with("/connection-sections/")
        || p.starts_with("/network-profiles/")
    {
        return Require(Connections, if get { View } else { Edit });
    }
    if p == "/connections/{id}" || p == "/connections/{id}/duplicate" {
        return Require(Connections, Admin);
    }
    Deny
}

fn sessions_policy(p: &str, get: bool) -> PolicyDecision {
    match p {
        "/sessions"
        | "/sessions/{id}/slash-commands"
        | "/sessions/{id}/screen"
        | "/sessions/{id}/transcript/touch"
        | "/sessions/{id}/wait" => Require(Agents, View),
        "/sessions/{id}/usage" => Require(Usage, View),
        "/sessions/{id}/network" => Require(Connections, if get { View } else { Edit }),
        "/sessions/{id}/evolve" => Require(SelfImprovement, Edit),
        "/sessions/{id}"
        | "/sessions/{id}/input-trail"
        | "/sessions/{id}/processes"
        | "/sessions/{id}/stay-awake"
        | "/sessions/{id}/shares"
        | "/sessions/{id}/files/browse"
        | "/sessions/{id}/files/read" => Require(Agents, if get { View } else { Edit }),
        "/sessions/{id}/room"
        | "/sessions/{id}/share"
        | "/sessions/{id}/tasks"
        | "/sessions/{id}/inbox"
        | "/sessions/{id}/ui-control" => Require(Agents, Edit),
        _ if p == "/sessions/{id}/transcript"
            || p.starts_with("/sessions/{id}/transcript/")
            || p == "/sessions/{id}/artifacts"
            || p.starts_with("/sessions/{id}/artifacts/") =>
        {
            Require(Agents, if get { View } else { Edit })
        }
        _ if p.contains("/canvas-refs") => Require(Canvas, if get { View } else { Edit }),
        _ if p.starts_with("/sessions/") => Require(Agents, Edit),
        _ => Deny,
    }
}

fn browser_policy(p: &str, get: bool) -> PolicyDecision {
    match p {
        "/workspaces/{wid}/browser/tabs"
        | "/workspaces/{wid}/browser/live/recovery"
        | "/workspaces/{wid}/browser/annotations"
        | "/browser/tabs/{id}/live" => Require(Browser, if get { View } else { Edit }),
        "/workspaces/{wid}/browser/auth-preflight" if get => Require(Browser, View),
        "/browser/live/status" | "/workspaces/{wid}/browser/live" => Require(Browser, View),
        "/browser/live/settings" | "/browser/live/install" => Require(Browser, Admin),
        "/browser/tabs/{id}"
        | "/browser/annotations/{id}"
        | "/browser/proxy-ticket"
        | "/workspaces/{wid}/browser/page"
        | "/workspaces/{wid}/browser/query"
        | "/workspaces/{wid}/browser/summarize"
        | "/workspaces/{wid}/browser/vault-save"
        | "/workspaces/{wid}/browser/annotations/{id}/verify"
        | "/workspaces/{wid}/browser/live/contain"
        | "/browser/tabs/{id}/live/recover"
        | "/workspaces/{wid}/browser/annotations/{id}/send"
        | "/workspaces/{wid}/browser/ask"
        | "/workspaces/{wid}/browser/credentials"
        | "/browser/credentials/{id}"
        | "/browser/credentials/{id}/reveal"
        | "/workspaces/{wid}/browser/login"
        | "/browser/tabs/{id}/live/nav"
        | "/browser/tabs/{id}/live/control"
        | "/browser/tabs/{id}/live/selection"
        | "/browser/tabs/{id}/live/screenshot"
        | "/browser/tabs/{id}/live/emulate" => Require(Browser, Edit),
        _ => Deny,
    }
}

fn workspaces_policy(
    method: &Method,
    p: &str,
    get: bool,
    put: bool,
    write: bool,
) -> PolicyDecision {
    if p.contains("/__e2e/") {
        return Exempt;
    }
    if p == "/workspaces/scratch" {
        return Require(Agents, View);
    }
    if matches!(
        p,
        "/workspaces" | "/workspaces/{id}" | "/workspaces/{id}/members"
    ) {
        return Exempt;
    }
    if p == "/workspaces/{id}/self-improvement/privacy" {
        return Require(SelfImprovement, if get { View } else { Admin });
    }
    if p == "/workspaces/{id}/improvement/rejected-memory" {
        return Require(SelfImprovement, if get { View } else { Edit });
    }
    if p.ends_with("/self-improvement") {
        return Require(SelfImprovement, if put { Admin } else { View });
    }
    if p.ends_with("/self-improvement/run") {
        return Require(SelfImprovement, Edit);
    }
    if p.contains("/improvement/runs") || p.ends_with("/improvement/edits") {
        return Require(SelfImprovement, View);
    }
    let sub = p.split('/').nth(3).unwrap_or("");
    match sub {
        "mcp-servers" if p == "/workspaces/{id}/mcp-servers" => {
            Require(Mcp, if get { View } else { Admin })
        }
        "self-improvement"
            if matches!(
                p,
                "/workspaces/{id}/self-improvement/threads"
                    | "/workspaces/{id}/self-improvement/threads/{thread_id}/opt-in"
            ) =>
        {
            Require(SelfImprovement, if get { View } else { Edit })
        }
        "context" => match p {
            "/workspaces/{id}/context/request-budget" => {
                Require(Context, if get { View } else { Admin })
            }
            "/workspaces/{id}/context/launches"
            | "/workspaces/{id}/context/references/reads"
            | "/workspaces/{id}/context/sessions/{sid}/decision-delta/history"
            | "/workspaces/{id}/context/sessions/{sid}/omit-next-turn" => {
                Require(Context, if get { View } else { Edit })
            }
            // Reading a reference records a ledger entry. A delta check
            // can replace an outstanding approval packet. Rendering
            // consumes the pending one-turn omission.
            "/workspaces/{id}/context/references/read"
            | "/workspaces/{id}/context/conflicts/resolve"
            | "/workspaces/{id}/context/sessions/{sid}/decision-delta/approve"
            | "/workspaces/{id}/context/sessions/{sid}/decision-delta/check"
            | "/workspaces/{id}/context/sessions/{sid}/decision-delta/defer"
            | "/workspaces/{id}/context/sessions/{sid}/decision-delta/deliver-turn"
            | "/workspaces/{id}/context/sessions/{sid}/render-turn" => Require(Context, Edit),
            "/workspaces/{id}/context" => Require(Context, if put { Admin } else { View }),
            "/workspaces/{id}/context/materialize" => Require(Context, Edit),
            "/workspaces/{id}/context/audit"
            | "/workspaces/{id}/context/conflicts/check"
            | "/workspaces/{id}/context/compare-providers"
            | "/workspaces/{id}/context/cost-estimate"
            | "/workspaces/{id}/context/drift" => Require(
                Context,
                if method == Method::POST || get {
                    View
                } else {
                    Admin
                },
            ),
            "/workspaces/{id}/context/preview" => Require(Context, View),
            _ => Deny,
        },
        "skill-evaluations"
            if method == Method::POST && p == "/workspaces/{id}/skill-evaluations/diagnostics" =>
        {
            Require(SkillEval, View)
        }
        "skill-evaluations" | "skill-sources" | "golden-tasks" | "eval-matrices"
        | "skill-reviews"
            if p.starts_with("/workspaces/{id}/") =>
        {
            Require(SkillEval, if write { Edit } else { View })
        }
        "db" if p.starts_with("/workspaces/{wid}/db/") => {
            Require(Database, if get { View } else { Edit })
        }
        "connections"
            if p == "/workspaces/{id}/connections"
                || p.starts_with("/workspaces/{id}/connections/import/") =>
        {
            Require(Connections, if get { View } else { Edit })
        }
        "connection-sections" | "network-profiles"
            if p.starts_with("/workspaces/{id}/connection-sections")
                || p == "/workspaces/{id}/network-profiles" =>
        {
            Require(Connections, if get { View } else { Edit })
        }
        "projects" if p == "/workspaces/{id}/projects" => {
            Require(Agents, if get { View } else { Edit })
        }
        "agents" if p.starts_with("/workspaces/{wid}/agents/") => Require(Agents, Edit),
        "search" | "activity" | "transcript"
            if matches!(
                p,
                "/workspaces/{id}/search"
                    | "/workspaces/{wid}/activity/summary"
                    | "/workspaces/{wid}/transcript/touch"
            ) =>
        {
            Require(Agents, View)
        }
        "sessions" => match p {
            "/workspaces/{wid}/sessions/usage" => Require(Usage, View),
            "/workspaces/{id}/sessions"
            | "/workspaces/{wid}/sessions/{sid}/trail"
            | "/workspaces/{wid}/sessions/{sid}/tasks" => {
                Require(Agents, if get { View } else { Edit })
            }
            "/workspaces/{id}/sessions/open" => Require(Agents, Edit),
            _ => Deny,
        },
        "thread-flows" => Require(Agents, if get { View } else { Edit }),
        "security-targets" if p == "/workspaces/{wid}/security-targets" => {
            Require(Agents, if get { View } else { Edit })
        }
        "runtime-sessions" if runtime_host_control(p) => Require(Settings, Admin),
        "runtime-sessions" if p.starts_with("/workspaces/{id}/runtime-sessions") => {
            Require(Agents, if get { View } else { Edit })
        }
        "orchestrate" | "broadcast" | "relay" | "providers" | "lsp"
            if matches!(
                p,
                "/workspaces/{id}/orchestrate"
                    | "/workspaces/{id}/orchestrate/execute"
                    | "/workspaces/{id}/broadcast"
                    | "/workspaces/{id}/relay"
                    | "/workspaces/{id}/providers/update"
                    | "/workspaces/{id}/lsp/install"
            ) =>
        {
            Require(Agents, Edit)
        }
        "repos"
            if matches!(
                p,
                "/workspaces/{id}/repos" | "/workspaces/{id}/repos/detect"
            ) =>
        {
            Require(Git, if get { View } else { Edit })
        }
        "repo-rules" if p.ends_with("/repo-rules") => {
            Require(Context, if get { View } else { Edit })
        }
        "product"
            if p.starts_with("/workspaces/{ws}/product/")
                || p.starts_with("/workspaces/{id}/product/") =>
        {
            Require(Product, if get { View } else { Edit })
        }
        "canvas" if p.starts_with("/workspaces/{ws}/canvas/") => {
            Require(Canvas, if get { View } else { Edit })
        }
        s if s.starts_with("memories") || s == "memory" => {
            if p == "/workspaces/{ws}/memory/search"
                || (method == Method::POST && p == "/workspaces/{ws}/memory/rehearse")
            {
                Require(Product, View)
            } else if p.starts_with("/workspaces/{ws}/memories")
                || p.starts_with("/workspaces/{ws}/memory/")
            {
                Require(Product, if get { View } else { Edit })
            } else {
                Deny
            }
        }
        "vault" if p.starts_with("/workspaces/{ws}/vault/") => {
            // Only pure queries. Recording readership writes a timestamp,
            // and template/upgrade also accepts apply requests.
            let query = method == Method::POST
                && matches!(
                    p,
                    "/workspaces/{ws}/vault/vaults/{id}/api-diff"
                        | "/workspaces/{ws}/vault/vaults/{id}/coverage/packages"
                        | "/workspaces/{ws}/vault/vaults/{id}/export/offline-bundle"
                        | "/workspaces/{ws}/vault/vaults/{id}/export/validate-assets"
                        | "/workspaces/{ws}/vault/vaults/{id}/frontmatter/repair-preview"
                        | "/workspaces/{ws}/vault/vaults/{id}/graph/expand"
                        | "/workspaces/{ws}/vault/vaults/{id}/graph/move-impact"
                        | "/workspaces/{ws}/vault/vaults/{id}/okf/config-audit"
                        | "/workspaces/{ws}/vault/vaults/{id}/okf/impact"
                        | "/workspaces/{ws}/vault/vaults/{id}/rename/preview"
                        | "/workspaces/{ws}/vault/vaults/{id}/scan/classify-files"
                        | "/workspaces/{ws}/vault/vaults/{id}/search/scoped"
                );
            if query || p.ends_with("/search") || p.ends_with("/okf/validate") {
                Require(Product, View)
            } else {
                Require(Product, if get { View } else { Edit })
            }
        }
        "brokers" if p.starts_with("/workspaces/{wid}/brokers/cluster") => {
            let read = get || p.ends_with("/test") || p.ends_with("/consume");
            Require(Database, if read { View } else { Edit })
        }
        "mcp" if p.starts_with("/workspaces/{wid}/mcp/") => mcp_policy(p, get),
        "goal-loops" if p.starts_with("/workspaces/{id}/goal-loops") => Exempt,
        "api-client" if p.starts_with("/workspaces/{wid}/api-client/") => {
            Require(ApiClient, if get { View } else { Edit })
        }
        s if s.starts_with("workflow") || s == "goals" => {
            if p.starts_with("/workspaces/{wid}/workflow")
                || p.starts_with("/workspaces/{wid}/goals")
            {
                Require(Workflows, workflows_tier(method, p))
            } else {
                Deny
            }
        }
        "integrations" if p.starts_with("/workspaces/{id}/integrations") => {
            Require(Channels, if get { View } else { Edit })
        }
        "scheduled-tasks" if p == "/workspaces/{id}/scheduled-tasks" => {
            Require(ScheduledTasks, if get { View } else { Edit })
        }
        "personal-agents" | "agent-rooms" => personal_agents_policy(p, get).unwrap_or(Deny),
        "browser" => browser_policy(p, get),
        _ if p.ends_with("/repo-rules") => Require(Context, if get { View } else { Edit }),
        _ => Deny,
    }
}

// ---------------------------------------------------------------------------
// Credential class (S11-01/02/03, S8-01, S1-02, S3-01).
// ---------------------------------------------------------------------------

/// What KIND of credential a route needs — orthogonal to the feature axis
/// above. An agent session's own token (and a session's internal MCP
/// credential) authorizes AS ITS OWNER, often root, so `require_root` and the
/// feature grant alone cannot tell "the person" from "the person's agent".
/// The feature guard reads this tag and refuses every non-human credential
/// ([`crate::ui_bridge::is_human`] is false: agent-session, MCP-only and
/// share-link tokens) on [`RouteClass::Admin`] and [`RouteClass::Secret`]
/// routes. [`RouteClass::Outward`] is a tag only for now (the user's
/// `otto-pr` skill drives PRs with its session token); making the guard
/// refuse it too is a one-line change in `feature_guard::credential_class_gate`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RouteClass {
    /// Administers identity, policy or the daemon itself (users, grants,
    /// impersonation, settings, plugins, restores, MCP governance config,
    /// binaries installed and run by the daemon) or decides a human approval
    /// gate. A credential that can do this can make itself unconfined.
    Admin,
    /// Returns credential material in plaintext or mints a credential (saved
    /// passwords, connection passwords, tokens, share links, full state).
    Secret,
    /// Reaches outside the machine on the user's behalf (PR merge/approve,
    /// push, Jira/Confluence/Slack/Telegram writes, broker produce, SQS
    /// send/delete, k8s/EC2 actions). Tag only — not enforced yet.
    Outward,
}

/// Personal Agents (+ agent rooms). Same RBAC posture as Scheduled Tasks
/// (recurring unattended agents): the feature axis rides `ScheduledTasks`;
/// every handler additionally does the workspace-role check (flat routes load
/// the agent/run/room and `require_ws_role` on its workspace_id — IDOR guard).
/// Message posting is a write (agents post through their session identity;
/// users post directly). `team` (+ `/delegate`) are the main agent's team
/// tools, called as its session. `None` = not a personal-agents route.
fn personal_agents_policy(p: &str, get: bool) -> Option<PolicyDecision> {
    let rw = if get { View } else { Edit };
    match p {
        "/workspaces/{id}/personal-agents"
        | "/workspaces/{id}/agent-rooms"
        | "/personal-agents/{id}"
        | "/agent-rooms/{id}"
        | "/personal-agents/team"
        | "/personal-agents/routines"
        | "/personal-agents/routines/{schedule_id}"
        | "/personal-agents/self/personality"
        | "/personal-agents/self/instructions"
        | "/personal-agents/personalities"
        | "/personal-agents/{id}/routines"
        | "/personal-agents/{id}/personality"
        | "/personal-agents/{id}/instructions-proposal"
        | "/personal-agents/{id}/instructions-proposal/apply"
        | "/personal-agents/{id}/instructions-proposal/dismiss"
        | "/personal-agents/{id}/instructions/undo"
        | "/personal-agents/{id}/delegations"
        | "/personal-agents/{id}/autonomy"
        | "/personal-agents/{id}/activity"
        | "/personal-agents/{id}/memories"
        | "/personal-agents/{id}/slack-as-me"
        | "/personal-agents/{id}/overview"
        | "/personal-agents/templates"
        | "/personal-agents/{id}/memory"
        | "/personal-agents/{id}/context"
        | "/personal-agents/{id}/schedules"
        | "/agent-rooms/{id}/messages" => Some(Require(ScheduledTasks, rw)),
        "/personal-agents/{id}/memories/edit"
        | "/personal-agents/{id}/reset"
        | "/personal-agents/{id}/goals/{goal_id}/run"
        | "/personal-agents/schedules/{schedule_id}"
        | "/personal-agents/runs/{run_id}/cancel"
        | "/personal-agents/team/delegate"
        | "/personal-agents/{id}/run"
        | "/personal-agents/{id}/chat-session"
        | "/agent-rooms/{id}/members"
        | "/agent-rooms/{id}/members/{agent_id}" => Some(Require(ScheduledTasks, Edit)),
        "/personal-agents/{id}/runs" | "/personal-agents/runs/{run_id}/report" => {
            Some(Require(ScheduledTasks, View))
        }
        _ => None,
    }
}

/// Full IDE (`/ide/*`): guest collaboration routes are public capability-token
/// endpoints (`Exempt`), daemon-wide plugin mutations and host SDK installations
/// require `Settings:Admin`, and workspace IDE routes require `Agents:Edit`.
fn ide_policy_for(method: &Method, p: &str) -> Option<PolicyDecision> {
    if p.starts_with("/ide/collab/guest/") {
        return Some(Exempt);
    }
    let get = method == Method::GET || method == Method::HEAD;
    if !get && (p == "/ide/plugins" || p.starts_with("/ide/plugins/")) {
        return Some(Require(Settings, Admin));
    }
    if matches!(p, "/ide/toolchains/install" | "/ide/toolchains/local") {
        return Some(Require(Settings, Admin));
    }
    if p == "/ide" || p.starts_with("/ide/") {
        return Some(Require(Agents, Edit));
    }
    None
}

/// AWS console (`/aws/*`): seven sibling feature keys, mirroring the
/// Connections/Database split: `Aws` owns account (profile) management + the
/// CLI install/status plumbing; each service (`AwsS3`, `AwsSqs`, `AwsEc2`,
/// `AwsAthena`, `AwsEks`, `AwsRds`) has its own key so a role can e.g. browse
/// S3 without touching EC2. Per-service posture (`docs/features/aws-console.md`):
///   - S3: read-only by design except `download-to` (+ cancel), which writes a
///     file onto the daemon host (Edit, like SFTP download), and PUT/DELETE object.
///   - SQS: list/attributes are View; send/delete/purge/redrive/peek are Edit.
///   - EC2: describe is View; start/stop/reboot Edit.
///   - Athena: catalog/history/results/cancel View; executing a query Edit.
///   - EKS: describe is View; kubeconfig import Edit.
///   - RDS: read-only by design (list/describe instances are View).
///   - Metrics: `/metrics` (CloudWatch get-metric-data) is a read under `Aws`;
///     the handler additionally requires View on the namespace's own service
///     key (`SQS`/`EC2`/`RDS`), which the path alone cannot express.
///
/// Order: per-service sub-prefixes match before generic `/aws/accounts` routes.
fn aws_policy(p: &str, method: &Method, get: bool) -> Option<PolicyDecision> {
    if let Some(rest) = p.strip_prefix("/aws/accounts/{id}/") {
        if rest.starts_with("s3/") {
            // Host-file writes: a View-only S3 user must not be able to drop a
            // file on the daemon host (e.g. a LaunchAgent / shell rc).
            let host_write = !get
                && (rest.ends_with("/download-to")
                    || (rest.starts_with("s3/download-jobs/") && rest.ends_with("/cancel")));
            // Object writes: upload (PUT) and delete (DELETE) on `…/object`.
            // `presign` (POST) stays View: the link carries only the read the
            // caller already has (the handler audits it).
            let object_write = method == Method::PUT || method == Method::DELETE;
            return Some(Require(
                AwsS3,
                if host_write || object_write {
                    Edit
                } else {
                    View
                },
            ));
        }
        if rest.starts_with("sqs/") {
            // Every non-GET is Edit — `peek` included: a receive bumps each
            // message's receive count (enough to dead-letter it). For an
            // Enforced account the guard lowers this to View and the
            // account's own `sqs_receive` operation decides, so the handler
            // adds no global-tier check of its own.
            return Some(Require(AwsSqs, if get { View } else { Edit }));
        }
        if rest.starts_with("ec2/") {
            return Some(Require(AwsEc2, if get { View } else { Edit }));
        }
        if rest.starts_with("athena/") {
            // `cancel` is a POST that does not mutate user data, so grade it View.
            let read = get || rest.ends_with("/cancel");
            return Some(Require(AwsAthena, if read { View } else { Edit }));
        }
        if rest.starts_with("eks/") {
            return Some(Require(AwsEks, if get { View } else { Edit }));
        }
        if rest.starts_with("rds/") {
            return Some(Require(AwsRds, View));
        }
        // Metrics read under `Aws`; handler checks the target namespace's service key.
        if rest == "metrics" {
            return Some(Require(Aws, View));
        }
        // CloudWatch Logs: every route reads (Insights start/stop POSTs run
        // or cancel a read-only query), same key as metrics.
        if rest.starts_with("logs/") {
            return Some(Require(Aws, View));
        }
        // Account-level probes: `test` (`sts get-caller-identity`) and
        // `permissions` (per-service capability probe) are reads; `login`
        // spawns an `aws sso login` PTY session for the caller — an Edit.
        if rest == "test" || rest == "permissions" {
            return Some(Require(Aws, View));
        }
        if rest == "login" {
            return Some(Require(Aws, Edit));
        }
    }
    if p == "/aws/accounts" || p == "/aws/accounts/{id}" {
        return Some(Require(Aws, if get { View } else { Admin }));
    }
    // `status` = CLI presence/version + install-job state; `regions` = static.
    if matches!(p, "/aws/status" | "/aws/regions") {
        return Some(Require(Aws, View));
    }
    // Installing the CLI writes to the machine; `discover` enumerates `~/.aws/config` — Admin.
    if matches!(p, "/aws/install" | "/aws/discover") {
        return Some(Require(Aws, Admin));
    }
    None
}

/// Kubernetes console (`/k8s/*`): View = read everything; Edit = exec / k9s
/// PTY sessions and mutating actions; Admin = cluster registry & CLI install.
fn k8s_policy(p: &str, get: bool) -> Option<PolicyDecision> {
    use Capability::{Admin, Edit, View};
    use Feature::Kubernetes;
    use PolicyDecision::Require;
    if let Some(rest) = p.strip_prefix("/k8s/clusters/{id}/") {
        if rest == "refresh-kubeconfig" {
            return Some(Require(Kubernetes, Admin));
        }
        if rest == "test" {
            return Some(Require(Kubernetes, View));
        }
        if matches!(rest, "exec" | "k9s" | "actions") {
            return Some(Require(Kubernetes, Edit));
        }
        return Some(Require(Kubernetes, if get { View } else { Edit }));
    }
    if p == "/k8s/clusters" || p == "/k8s/clusters/{id}" {
        return Some(Require(Kubernetes, if get { View } else { Admin }));
    }
    if p == "/k8s/clusters/import" || matches!(p, "/k8s/install" | "/k8s/discover") {
        return Some(Require(Kubernetes, Admin));
    }
    if matches!(p, "/k8s/status" | "/k8s/monitor/overview") || p.starts_with("/k8s/monitor/fleet/")
    {
        return Some(Require(Kubernetes, View));
    }
    None
}

/// Mobile Simulators & Emulators (`/simulators/*`, Feature::Browser): reads
/// (status, catalog, install/status, device listing/get, screenshot, recent logs,
/// clipboard read, reverse port list) = View; creating/deleting simulators, installing
/// host .app/.apk bundles, or running/cancelling the built-in SDK/runtime
/// installer = Admin (matching `/browser/live/install`); lifecycle, open-url,
/// input, controls, app launch/terminate and port forwarding = Edit.
fn simulators_policy(p: &str, get: bool) -> Option<PolicyDecision> {
    use Capability::{Admin, Edit, View};
    use Feature::Browser;
    use PolicyDecision::Require;
    let rest = p.strip_prefix("/simulators/")?;
    Some(match rest {
        "devices" | "devices/{id}" | "install/status" => {
            Require(Browser, if get { View } else { Admin })
        }
        "devices/{id}/apps/install" | "install" | "install/cancel" => Require(Browser, Admin),
        "status"
        | "catalog"
        | "devices/{id}/screenshot"
        | "devices/{id}/logs"
        | "devices/{id}/clipboard"
        | "devices/{id}/ports" => Require(Browser, if get { View } else { Edit }),
        _ => Require(Browser, Edit),
    })
}

/// Containers console (`/containers/*`): View = daemon status, contexts,
/// lists, inspect, logs, stats; Edit = lifecycle, exec PTY, run, pull, delete,
/// prune; Admin = switch active Docker context & start/stop/restart embedded
/// Kiri runtime.
fn containers_policy(p: &str, get: bool) -> Option<PolicyDecision> {
    use Capability::{Admin, Edit, View};
    use Feature::Containers;
    use PolicyDecision::Require;
    if p == "/containers/contexts/select" || p.starts_with("/containers/runtime/") {
        return Some(Require(Containers, Admin));
    }
    if p == "/containers/{id}/secrets/reveal" {
        return Some(Require(Containers, Edit));
    }
    (p == "/containers" || p.starts_with("/containers/"))
        .then_some(Require(Containers, if get { View } else { Edit }))
}

/// The credential class of `(method, matched_path)`, or `None` for an
/// ordinary route. `matched_path` is the same `/api/v1`-prefixed template
/// [`policy_for`] takes. Credential minting and global controls can also be GETs.
pub fn route_class(method: &Method, matched_path: &str) -> Option<RouteClass> {
    use RouteClass::{Admin as A, Outward as O, Secret as S};
    let p = matched_path.strip_prefix("/api/v1").unwrap_or(matched_path);
    let read = method == Method::GET || method == Method::HEAD || method == Method::OPTIONS;
    let write = !read;

    // --- Secret: plaintext credentials / credential minting (any method). ---
    if matches!(
        p,
        "/browser/credentials/{id}/reveal"
            | "/plugins/{slug}/iframe-token"
            | "/containers/{id}/secrets/reveal"
            | "/state/connections/export"
            | "/state/archive"
            | "/admin/secrets/status"
            | "/admin/secrets/secure"
            | "/admin/secrets/reset-store"
            | "/ide/shell-env"
            | "/ide/shell-env/reload"
            | "/ide/environments"
    ) {
        return Some(S);
    }
    // Process listings can contain command arguments. The input trail
    // contains private keystrokes. A live selection may include unsubmitted
    // form text. Reserve all three reads for human callers.
    if is_mcp_global_control(p)
        || runtime_host_control(p)
        || matches!(
            p,
            "/sessions/{id}/processes"
                | "/sessions/{id}/input-trail"
                | "/browser/tabs/{id}/live/selection"
        )
    {
        return Some(A);
    }
    // An agent debug start's `ready_port`: a loopback port probe, people only.
    if p == "/ide/debug/sessions/{id}/port" {
        return Some(A);
    }
    // Security Review targets and accounts (any method): they authorize
    // requests to live systems and hold login secrets; a person's own.
    if p == "/workspaces/{wid}/security-targets"
        || p.starts_with("/security-targets/")
        || p.starts_with("/security-profiles/")
    {
        return Some(A);
    }
    // Minting: a PAT (a laundered human credential), MCP tokens, share links
    // (a share token passes `agent_attach_rule` on /ws/term — S1-02; an IDE
    // collab room share token grants guest read/write on the workspace root).
    if write
        && (p == "/auth/tokens"
            || p == "/mcp/tokens"
            || p.starts_with("/mcp/tokens/")
            || p == "/sessions/{id}/share"
            || p == "/ide/collab/rooms")
    {
        return Some(S);
    }

    // --- Admin: identity, policy and daemon administration (writes). ---
    if write {
        let admin = p == "/users"
            || p.starts_with("/users/")
            || p.starts_with("/access/groups")
            || p.starts_with("/access/roles")
            || p == "/access/{kind}/{id}"
            || p == "/workspaces/{id}/members"
            || (p.starts_with("/admin/") && p != "/admin/impersonate/stop")
            || p == "/plugin-admin"
            || p.starts_with("/plugin-admin/")
            || p == "/plugins/{slug}/restart"
            || p == "/ide/plugins"
            || p.starts_with("/ide/plugins/")
            || p == "/ide/run-configs"
            || p.starts_with("/ide/run-configs/")
            || p == "/ide/debug/sessions"
            || p.starts_with("/ide/debug/sessions/")
            || matches!(
                p,
                "/settings"
                    | "/settings/import"
                    | "/settings/skill-eval"
                    | "/settings/pr-review"
                    | "/settings/pr-review/presets"
                    // API-client environment writes move a bound secret's host (F5).
                    | "/workspaces/{wid}/api-client/environments"
                    | "/workspaces/{wid}/api-client/environments/{id}"
                    | "/room-settings"
                    | "/room-recap-settings"
                    // Kills every live session of every user (root-only in
                    // the handler, which an agent token of root passes).
                    | "/app/kill-sessions"
                    | "/state/restore"
                    | "/state/archive/restore"
                    | "/insights/config"
                    | "/telemetry/config"
                    | "/usage/config"
                    | "/usage/budgets"
                    | "/usage/budgets/unattended"
                    // Binaries the daemon downloads and runs.
                    | "/usage/install"
                    | "/aws/install"
                    | "/k8s/install"
                    | "/containers/run"
                    | "/containers/contexts/select"
                    | "/containers/runtime/install"
                    | "/containers/runtime/start"
                    | "/containers/runtime/stop"
                    | "/containers/runtime/restart"
                    | "/browser/live/install"
                    | "/browser/live/settings"
                    | "/simulators/install"
                    | "/simulators/install/cancel"
                    | "/simulators/devices"
                    | "/simulators/devices/{id}"
                    | "/simulators/devices/{id}/apps/install"
                    // 3D generation + TTS provider registration/modification/testing
                    // (can register local CLI binaries, HTTP endpoints, and Keychain keys).
                    | "/design/3d/providers"
                    | "/design/3d/providers/{id}"
                    | "/design/3d/providers/{id}/test"
                    | "/product/tts/providers"
                    | "/product/tts/providers/{id}"
                    | "/product/tts/providers/{id}/test"
                    | "/ide/toolchains/install"
                    | "/ide/toolchains/local"
                    | "/ide/toolchains/python-venv"
                    | "/ide/environments/bridge-test"
                    | "/ide/environments/python-venv"
                    | "/ide/deps/action"
                    // Go Optimization builds the project and runs its tests.
                    | "/ide/go-opt/escape"
                    | "/ide/go-opt/structs"
                    | "/ide/go-opt/profiles/capture"
                    | "/ide/go-opt/profiles/delete"
                    | "/ide/runs"
                    | "/ide/debug/sessions"
                    | "/ide/spring/devtools-restart"
                    | "/ide/notebooks/verify-reproducibility"
                    | "/ide/environments/ci-repro/save"
                    | "/ide/history/recover-folder"
                    | "/ide/notebooks/execute"
                    | "/ide/notebooks/input"
                    | "/ide/notebooks/interrupt"
                    | "/ide/notebooks/restart"
                    | "/ide/notebooks/shutdown"
                    | "/workspaces/{id}/lsp/install"
                    // MCP governance + the servers it spawns (`command`/`args`).
                    | "/mcp/otto-server"
                    | "/mcp/otto-server/search"
                    | "/mcp/auto-approve"
                    | "/mcp/auto-approve/slack-preview"
                    | "/mcp/auto-approve/{id}"
                    | "/mcp/policies"
                    | "/mcp/policies/{id}"
                    | "/mcp/policies/import"
                    | "/mcp-servers/{id}"
                    | "/workspaces/{id}/mcp-servers"
                    // Human approval gates: the agent the gate supervises
                    // must never pass it itself (S3-01).
                    // Session policy, evidence consent and decisions that may
                    // override or consume a pending human instruction.
                    | "/sessions/{id}/stop-processes"
                    | "/sessions/{id}/stay-awake"
                    | "/sessions/{id}/stay-awake/build-exit"
                    | "/workspaces/{id}/runtime-sessions/account-pins"
                    | "/workspaces/{id}/self-improvement/threads/{thread_id}/opt-in"
                    | "/workspaces/{id}/context/request-budget"
                    | "/workspaces/{id}/context/conflicts/resolve"
                    | "/workspaces/{id}/context/sessions/{sid}/decision-delta/check"
                    | "/workspaces/{id}/context/sessions/{sid}/decision-delta/defer"
                    | "/workspaces/{id}/context/sessions/{sid}/decision-delta/deliver-turn"
                    | "/workspaces/{id}/context/sessions/{sid}/omit-next-turn"
                    | "/workspaces/{id}/context/sessions/{sid}/render-turn"
                    | "/workspaces/{ws}/memories/{id}/quarantine/release"
                    // An untrusted caller cannot confirm a restore, suppress
                    // future review coverage, or post a reviewed batch.
                    | "/git/multi-repo/apply"
                    | "/repos/{id}/recovery/restore"
                    | "/repos/{id}/review-scope-hygiene"
                    | "/reviews/{review_id}/post/batch"
                    | "/improvement/edits/{eid}/approve-hunks"
                    | "/product/stories/{sid}/provenance/confirm"
                    | "/design/artifacts/{id}/brand/exceptions/{artifact_id}"
                    | "/design/artifacts/{id}/brand/propagate"
                    | "/thread-flows/{run_id}/checks/{cid}/defer"
                    | "/thread-flows/{run_id}/contest-verdict"
                    // Nomination counts as the first endorsement and may promote immediately.
                    | "/workspaces/{ws}/memories/{id}/canonical/nominate"
                    | "/workspaces/{ws}/memories/{id}/canonical/endorse"
                    | "/workspaces/{ws}/memories/{id}/transcript-correction/accept"
                    | "/mcp/approvals/{id}/decide"
                    | "/workflow-runs/{id}/approve"
                    | "/database-changes/{id}/approve"
                    | "/database-changes/{id}/review"
                    | "/runtime-sessions/{id}/requests/{request_id}"
            )
            // Every DAST write — confirm a target, start an active scan, allow
            // scheduled active checks — is a person's own decision, by prefix
            // so a future DAST route cannot be added without it.
            || p.starts_with("/ide/projects/{id}/security/dast")
            || p.starts_with("/state/git/")
            // MCP control-plane registry (S11-301): a server row names the
            // command the daemon spawns unsandboxed; a tool row / allowlist
            // switches the approval gate on governed outbound tools.
            || matches!(
                p,
                "/workspaces/{wid}/mcp/servers"
                    | "/mcp/servers/{id}"
                    | "/mcp/tools/{tool_id}"
                    | "/workspaces/{wid}/mcp/allowlist"
                    | "/mcp/otto-server/enabled"
            )
            || matches!(p, "/jenkins/controllers" | "/jenkins/controllers/{id}")
            || matches!(p, "/argocd/connections" | "/argocd/connections/{id}")
            || matches!(p, "/gha/connections" | "/gha/connections/{id}")
            // Kubeconfigs name an `exec` plugin the daemon runs (S11-303).
            || matches!(
                p,
                "/k8s/clusters"
                    | "/k8s/clusters/{id}"
                    | "/k8s/clusters/import"
                    | "/k8s/clusters/{id}/refresh-kubeconfig"
                    | "/aws/accounts/{id}/eks/clusters/{name}/import-kubeconfig"
            )
            // Channel bridges: tokens, allowed users and open_to_all decide
            // who can drive new agent sessions remotely (S11-306); so do Slack
            // as-me tokens + grants. `/test` stays Outward (matched below).
            || matches!(
                p,
                "/workspaces/{id}/integrations"
                    | "/workspaces/{id}/integrations/{channel}"
                    | "/workspaces/{id}/integrations/seed-from-loom"
            )
            || p.starts_with("/integrations/slack/me") || p == "/personal-agents/{id}/slack-as-me"
            // Which of your Slack teams as-me sends default to: the same
            // person-only posture as the tokens it picks between.
            || p == "/integrations/slack/as-me-default"
            || p == "/workspaces/{id}/integrations/slack/as-me-default"
            // Self-improvement autonomy flips edits to auto-apply into shared
            // skills (S8-304); the email sender carries share links + OTPs;
            // notification settings silence the owner; revoking the owner's
            // own tokens / shares is a credential administration act.
            || matches!(
                p,
                "/workspaces/{id}/self-improvement" | "/self-improvement"
                    | "/workspaces/{id}/self-improvement/privacy"
                    | "/email-sender"
                    | "/email-sender/verify"
                    | "/notifications/settings"
                    | "/auth/tokens/{id}"
                    | "/auth/shares/revoke-all"
                    | "/skill-reviews/{id}/apply"
            )
            // Human approval gates, structurally (S11-308, S8-304): every
            // write that approves / decides / rejects / rolls back is a
            // person's call — except a PR approve, an Outward act on the
            // remote that the `otto-pr` skill performs with its own token.
            || (is_gate_decision(p) && !p.starts_with("/repos/{id}/prs/"))
            // The shared skill/soul library is loaded into every session.
            || (p.starts_with("/library/") && !p.starts_with("/library/bundled")
                && !is_library_preview(method, p))
            || p == "/skill-evaluations/{id}/promote";
        if admin {
            return Some(A);
        }
    }

    // --- Outward (tag only; writes). ---
    if write {
        let outward = p == "/repos/{id}/push"
            || p == "/repos/{id}/tag/push"
            || p == "/repos/{id}/api-collections/push"
            || p == "/repos/{id}/prs"
            || (p.starts_with("/repos/{id}/prs/{number}")
                && !p.ends_with("/readiness")
                && !p.ends_with("/diff")
                && !p.ends_with("/commits")
                && !p.ends_with("/checks"))
            || (p.starts_with("/issue/")
                && !matches!(
                    p,
                    "/issue/search" | "/issue/confluence/search" | "/issue/my-work"
                )
                && !is_issue_preflight(p)
                && !p.starts_with("/issue/accounts"))
            || p == "/findings/{id}/jira"
            || p.starts_with("/product/stories/{sid}/publish")
            || p == "/product/testcase-runs/{rid}/publish"
            || p == "/product/versions/{vid}/publish"
            || p == "/workspaces/{id}/integrations/{channel}/test"
            || otto_channels::slack_tools::OUTWARD_ROUTES.contains(&p)
            || p == "/brokers/clusters/{id}/topics/{topic}/produce"
            || p == "/brokers/clusters/{id}/replay"
            || p == "/brokers/clusters/{id}/groups/{group}/reset"
            || matches!(
                p,
                "/aws/accounts/{id}/sqs/queues/send"
                    | "/aws/accounts/{id}/sqs/queues/delete-message"
                    | "/aws/accounts/{id}/sqs/queues/purge"
                    | "/aws/accounts/{id}/sqs/queues/redrive"
                    | "/aws/accounts/{id}/sqs/queues/redrive/cancel"
                    | "/aws/accounts/{id}/ec2/instances/{instance_id}/reboot"
                    | "/aws/accounts/{id}/ec2/instances/{instance_id}/start"
                    | "/aws/accounts/{id}/ec2/instances/{instance_id}/stop"
            )
            || matches!(
                p,
                "/k8s/clusters/{id}/actions"
                    | "/k8s/clusters/{id}/exec"
                    | "/k8s/clusters/{id}/pod-http"
                    | "/k8s/clusters/{id}/k9s"
            );
        if outward {
            return Some(O);
        }
    }
    None
}

/// The last path segment decides a human approval gate.
fn is_gate_decision(p: &str) -> bool {
    matches!(
        p.rsplit('/').next().unwrap_or(""),
        "approve" | "decide" | "reject" | "rollback"
    )
}

/// The reviewed allow-list of WRITES on which an agent credential keeps its
/// owner's root authority (S11 "flip the default"). Everywhere else the
/// feature guard withholds root from a non-human credential's write, so a
/// handler's `require_root` / `require_setup_authority` /
/// `otto_core::auth::root_authority` refuses it — a new root-gated route is
/// closed to agents until someone reviews it and adds it HERE.
///
/// Today the list is exactly the [`RouteClass::Outward`] routes: the user has
/// not decided whether an agent's own token may merge / push / post (the
/// `otto-pr` skill drives PRs with its session token), so those keep working.
/// No Admin / Secret route may ever appear here (a test pins that).
pub fn agent_root_write_allowed(method: &Method, matched_path: &str) -> bool {
    matches!(route_class(method, matched_path), Some(RouteClass::Outward))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Method;

    #[test]
    fn credential_classes_cover_the_findings_and_leave_ordinary_routes_alone() {
        let c = |m: Method, p: &str| route_class(&m, p);
        use RouteClass::{Admin as A, Outward as O, Secret as S};
        // S11-01 / S8-01: settings, plugins, users, grants, impersonation, restore.
        assert_eq!(c(Method::PUT, "/api/v1/settings"), Some(A));
        assert_eq!(c(Method::POST, "/api/v1/plugin-admin/install"), Some(A));
        assert_eq!(
            c(Method::POST, "/api/v1/plugin-admin/{slug}/enable"),
            Some(A)
        );
        assert_eq!(c(Method::POST, "/api/v1/plugins/{slug}/restart"), Some(A));
        assert_eq!(c(Method::GET, "/api/v1/plugins/{slug}/logs"), None);
        assert_eq!(
            c(Method::POST, "/api/v1/containers/runtime/install"),
            Some(A)
        );
        assert_eq!(c(Method::POST, "/api/v1/users"), Some(A));
        assert_eq!(c(Method::PATCH, "/api/v1/users/{id}"), Some(A));
        assert_eq!(c(Method::PUT, "/api/v1/users/{id}/grants"), Some(A));
        assert_eq!(
            c(Method::POST, "/api/v1/admin/impersonate/{user_id}"),
            Some(A)
        );
        assert_eq!(c(Method::POST, "/api/v1/state/archive/restore"), Some(A));
        assert_eq!(c(Method::PUT, "/api/v1/workspaces/{id}/members"), Some(A));
        // S3-01: human approval gates.
        assert_eq!(
            c(Method::POST, "/api/v1/workflow-runs/{id}/approve"),
            Some(A)
        );
        // S11-03 / S1-02: plaintext secrets and credential minting.
        assert_eq!(c(Method::POST, "/api/v1/state/connections/export"), Some(S));
        assert_eq!(
            c(Method::POST, "/api/v1/browser/credentials/{id}/reveal"),
            Some(S)
        );
        assert_eq!(c(Method::POST, "/api/v1/sessions/{id}/share"), Some(S));
        assert_eq!(c(Method::POST, "/api/v1/auth/tokens"), Some(S));
        // Outward: tagged, never Admin/Secret.
        assert_eq!(
            c(Method::POST, "/api/v1/repos/{id}/prs/{number}/merge"),
            Some(O)
        );
        assert_eq!(c(Method::POST, "/api/v1/repos/{id}/push"), Some(O));
        // Reads and ordinary work stay untagged.
        assert_eq!(c(Method::GET, "/api/v1/settings"), None);
        assert_eq!(c(Method::GET, "/api/v1/users"), None);
        assert_eq!(c(Method::GET, "/api/v1/repos/{id}/prs/{number}/diff"), None);
        assert_eq!(c(Method::POST, "/api/v1/sessions/{id}/input"), None);
        assert_eq!(c(Method::POST, "/api/v1/admin/impersonate/stop"), None);
        assert_eq!(c(Method::GET, "/api/v1/auth/tokens"), None);
        // S11-301 / 303 / 306 / 308, S8-304: root-gated writes the agent
        // could reach before, now person-only.
        for (m, p) in [
            (Method::POST, "/api/v1/workspaces/{wid}/mcp/servers"),
            (Method::PATCH, "/api/v1/mcp/servers/{id}"),
            (Method::DELETE, "/api/v1/mcp/servers/{id}"),
            (Method::PATCH, "/api/v1/mcp/tools/{tool_id}"),
            (Method::PUT, "/api/v1/workspaces/{wid}/mcp/allowlist"),
            (Method::PUT, "/api/v1/mcp/otto-server/enabled"),
            (Method::POST, "/api/v1/k8s/clusters"),
            (Method::POST, "/api/v1/k8s/clusters/import"),
            (
                Method::POST,
                "/api/v1/aws/accounts/{id}/eks/clusters/{name}/import-kubeconfig",
            ),
            (
                Method::PUT,
                "/api/v1/workspaces/{id}/integrations/{channel}",
            ),
            (
                Method::POST,
                "/api/v1/workspaces/{id}/integrations/seed-from-loom",
            ),
            (Method::POST, "/api/v1/improvement/edits/{eid}/approve"),
            (Method::POST, "/api/v1/improvement/edits/{eid}/rollback"),
            (Method::POST, "/api/v1/findings/{id}/approve"),
            (Method::POST, "/api/v1/pr-review-comments/{cid}/approve"),
            (Method::POST, "/api/v1/product/testcase-runs/{rid}/approve"),
            (Method::POST, "/api/v1/design/artifacts/{id}/approve"),
            (Method::POST, "/api/v1/database-changes/{id}/reject"),
            (Method::POST, "/api/v1/skill-reviews/{id}/apply"),
            (Method::PUT, "/api/v1/workspaces/{id}/self-improvement"),
            (Method::PUT, "/api/v1/self-improvement"),
            (Method::POST, "/api/v1/improvement/edits/reject"),
            (Method::PUT, "/api/v1/email-sender"),
            (Method::POST, "/api/v1/email-sender/verify"),
            (Method::PUT, "/api/v1/notifications/settings"),
            (Method::DELETE, "/api/v1/auth/tokens/{id}"),
            (Method::POST, "/api/v1/auth/shares/revoke-all"),
        ] {
            assert_eq!(c(m.clone(), p), Some(A), "{m} {p}");
        }
        // The PR approve stays Outward (the `otto-pr` skill), and the
        // integration `/test` send stays Outward too.
        assert_eq!(
            c(Method::POST, "/api/v1/repos/{id}/prs/{number}/approve"),
            Some(O)
        );
        assert_eq!(
            c(
                Method::POST,
                "/api/v1/workspaces/{id}/integrations/{channel}/test"
            ),
            Some(O)
        );
        // Reading the bridges / k8s clusters stays untagged.
        assert_eq!(c(Method::GET, "/api/v1/workspaces/{id}/integrations"), None);
        assert_eq!(c(Method::GET, "/api/v1/k8s/clusters"), None);
    }

    /// Security Review targets and accounts are a person's own: every route,
    /// reads included, refuses an agent, MCP or shared credential.
    #[test]
    fn security_targets_and_profiles_are_person_only() {
        for (m, p) in [
            (Method::GET, "/api/v1/workspaces/{wid}/security-targets"),
            (Method::POST, "/api/v1/workspaces/{wid}/security-targets"),
            (Method::PUT, "/api/v1/security-targets/{id}"),
            (Method::DELETE, "/api/v1/security-targets/{id}"),
            (Method::POST, "/api/v1/security-targets/{id}/resolve"),
            (Method::POST, "/api/v1/security-targets/{id}/confirm"),
            (Method::POST, "/api/v1/security-targets/{id}/profiles"),
            (Method::PUT, "/api/v1/security-profiles/{id}"),
            (Method::DELETE, "/api/v1/security-profiles/{id}"),
            (Method::POST, "/api/v1/security-profiles/{id}/test"),
        ] {
            assert_eq!(route_class(&m, p), Some(RouteClass::Admin), "{m} {p}");
            assert!(!agent_root_write_allowed(&m, p), "{m} {p}");
            assert!(matches!(policy_for(&m, p), Require(..)), "{m} {p}");
        }
        assert!(crate::feature_guard::credential_class_gate(RouteClass::Admin, false).is_err());
    }

    /// F5: an environment's variables decide where a bound secret may go, so
    /// an agent credential can't create, edit or delete one (403 from the
    /// feature guard); listing and switching the active one stay open.
    #[test]
    fn api_client_environment_writes_are_person_only() {
        let c = |m: Method, p: &str| route_class(&m, p);
        let list = "/api/v1/workspaces/{wid}/api-client/environments";
        let one = "/api/v1/workspaces/{wid}/api-client/environments/{id}";
        for (m, p) in [
            (Method::POST, list),
            (Method::PATCH, one),
            (Method::DELETE, one),
        ] {
            assert_eq!(c(m.clone(), p), Some(RouteClass::Admin), "{m} {p}");
            assert!(!agent_root_write_allowed(&m, p), "{m} {p}");
            assert!(crate::feature_guard::credential_class_gate(RouteClass::Admin, false).is_err());
            assert!(crate::feature_guard::credential_class_gate(RouteClass::Admin, true).is_ok());
        }
        assert_eq!(c(Method::GET, list), None);
        assert_eq!(
            c(Method::POST, &format!("{one}/activate")),
            None,
            "an agent may still select an environment"
        );
        assert_eq!(
            c(Method::POST, "/api/v1/workspaces/{wid}/api-client/requests"),
            None
        );
    }

    #[test]
    fn agent_root_write_allow_list_is_outward_only_and_never_admin_or_secret() {
        assert!(agent_root_write_allowed(
            &Method::POST,
            "/api/v1/repos/{id}/prs/{number}/merge"
        ));
        assert!(agent_root_write_allowed(
            &Method::POST,
            "/api/v1/repos/{id}/prs"
        ));
        assert!(!agent_root_write_allowed(&Method::PUT, "/api/v1/settings"));
        assert!(!agent_root_write_allowed(
            &Method::POST,
            "/api/v1/workspaces/{wid}/mcp/servers"
        ));
        assert!(!agent_root_write_allowed(
            &Method::POST,
            "/api/v1/sessions/{id}/input"
        ));
    }

    // Helper: every test path carries the `/api/v1` nest prefix the guard sees.
    fn pol(m: Method, path: &str) -> PolicyDecision {
        policy_for(&m, path)
    }

    // Exercise the feature and credential axes together on the actual methods.
    // Outward would also restore agent root authority, including on a preview.
    fn assert_routes(
        method: Method,
        expected: PolicyDecision,
        class: Option<RouteClass>,
        paths: &[&str],
    ) {
        for path in paths {
            let p = format!("/api/v1{path}");
            assert_eq!(policy_for(&method, &p), expected, "{method} {p}");
            assert_eq!(route_class(&method, &p), class, "{method} {p}");
            assert!(!agent_root_write_allowed(&method, &p), "{method} {p}");
        }
    }

    #[test]
    fn design_diagnostics_and_canvas_edits_have_distinct_tiers() {
        assert_routes(
            Method::DELETE,
            Require(Canvas, Edit),
            None,
            &["/canvas/scenes/{id}/region-links/{link_id}"],
        );
        assert_routes(
            Method::GET,
            Require(Canvas, View),
            None,
            &["/canvas/scenes/{id}/region-links"],
        );
        assert_routes(
            Method::GET,
            Require(Design, View),
            None,
            &["/design/artifacts/{id}/export/preflight"],
        );
        assert_routes(
            Method::POST,
            Require(Canvas, View),
            None,
            &["/canvas/scenes/{id}/d2-preview"],
        );
        assert_routes(
            Method::POST,
            Require(Canvas, Edit),
            None,
            &[
                "/canvas/scenes/{id}/merge-layout",
                "/canvas/scenes/{id}/region-links",
            ],
        );
        assert_routes(
            Method::POST,
            Require(Design, View),
            None,
            &[
                "/design/3d/diagnostics/budget",
                "/design/3d/diagnostics/export-preview",
                "/design/3d/diagnostics/foot-slide",
                "/design/3d/diagnostics/silhouette",
                "/design/3d/diagnostics/usage",
                "/design/artifacts/{id}/checks/colors",
                "/design/artifacts/{id}/checks/component-spec",
                "/design/artifacts/{id}/checks/contrast",
                "/design/artifacts/{id}/checks/fonts",
                "/design/artifacts/{id}/checks/i18n-clip",
                "/design/artifacts/{id}/review/reanchor-pins",
                "/design/artifacts/{id}/review/sample-compare",
                "/design/artifacts/{id}/review/sync-scroll",
            ],
        );
        assert_routes(
            Method::POST,
            Require(Product, View),
            None,
            &[
                "/product/tts/diagnostics/loudness",
                "/product/tts/diagnostics/viseme-coverage",
            ],
        );
    }

    #[test]
    fn ide_requires_edit_and_protects_execution_and_restore() {
        assert_routes(
            Method::GET,
            Require(Agents, Edit),
            None,
            &[
                "/ide/debug/sessions/{id}/source-binding",
                "/ide/debug/sessions/{id}/source-revision",
            ],
        );
        assert_routes(
            Method::POST,
            Require(Agents, Edit),
            Some(RouteClass::Admin),
            &[
                "/ide/debug/sessions/{id}/source-binding/ack",
                "/ide/environments/ci-repro/save",
                "/ide/history/recover-folder",
                "/ide/notebooks/verify-reproducibility",
            ],
        );
        assert_routes(
            Method::POST,
            Require(Agents, Edit),
            None,
            &[
                "/ide/environments/ci-repro/plan",
                "/ide/lsp/check-root",
                "/ide/lsp/format-config",
                "/ide/notebooks/active-kernels",
            ],
        );
    }

    #[test]
    fn helper_retirement_and_browser_status_are_method_scoped() {
        assert_routes(
            Method::POST,
            Require(Mcp, View),
            None,
            &["/mcp/sessions/{id}/retire"],
        );
        assert_routes(
            Method::GET,
            Require(Browser, View),
            None,
            &["/workspaces/{wid}/browser/auth-preflight"],
        );
        assert_eq!(pol(Method::GET, "/api/v1/mcp/sessions/{id}/retire"), Deny);
    }

    #[test]
    fn phone_uses_owner_or_device_authentication() {
        assert_routes(
            Method::GET,
            Exempt,
            None,
            &["/phone/uploads/{id}/content", "/phone/handoffs/by-entity"],
        );
        assert_routes(
            Method::POST,
            Exempt,
            None,
            &["/phone/handoffs/resolve", "/phone/notification-preview"],
        );
    }

    #[test]
    fn git_inspection_and_reviewed_changes_are_separate() {
        assert_routes(
            Method::GET,
            Require(Git, View),
            None,
            &[
                "/repos/{id}/bisect/insights",
                "/repos/{id}/branches/squash-matches",
                "/repos/{id}/commit-identity",
                "/repos/{id}/compare/cherry-aware",
                "/repos/{id}/conflicts/ancestor",
                "/repos/{id}/file-history/renames",
                "/repos/{id}/issues/{number}",
                "/repos/{id}/recovery/interrupted",
                "/repos/{id}/reflog/reachability",
                "/repos/{id}/remote-ref",
                "/repos/{id}/review-scope-hygiene",
                "/repos/{id}/staged-patch",
                "/repos/{id}/stashes/{sha}/analysis",
                "/repos/{id}/submodules/checkout-preflight",
                "/repos/{id}/submodules/pointer-preview",
                "/repos/{id}/worktrees/disk-usage",
                "/reviews/{review_id}/coverage",
                "/reviews/{review_id}/source-branch-status",
            ],
        );
        assert_routes(
            Method::POST,
            Require(Git, Edit),
            None,
            &[
                "/findings/{id}/link-test",
                "/findings/{id}/reopen",
                "/git/multi-repo/rehearse",
                "/reviews/{review_id}/post/preview",
                "/reviews/{review_id}/resume-gaps",
            ],
        );
        assert_routes(
            Method::POST,
            Require(Git, Edit),
            Some(RouteClass::Admin),
            &[
                "/git/multi-repo/apply",
                "/repos/{id}/recovery/restore",
                "/reviews/{review_id}/post/batch",
            ],
        );
        assert_routes(
            Method::POST,
            Require(Git, View),
            None,
            &[
                "/repos/{id}/recovery/plan",
                "/repos/{id}/worktrees/delegated-inspect",
            ],
        );
        assert_routes(
            Method::PUT,
            Require(Git, Edit),
            Some(RouteClass::Admin),
            &["/repos/{id}/review-scope-hygiene"],
        );
    }

    #[test]
    fn provider_controls_and_session_inspection() {
        assert_routes(
            Method::GET,
            Require(Settings, Admin),
            Some(RouteClass::Admin),
            &[
                "/runtime-sessions/accounts/by-alias/{alias}",
                "/runtime-sessions/accounts/quotas",
                "/runtime-sessions/accounts/{account_id}/login-failure",
                "/runtime-sessions/adapters/active",
                "/runtime-sessions/adapters/executables",
                "/runtime-sessions/providers/latency",
                "/workspaces/{id}/runtime-sessions/accounts/{account_id}/settings-diff",
            ],
        );
        assert_routes(
            Method::GET,
            Require(Agents, View),
            None,
            &[
                "/runtime-sessions/{id}/in-place-selection",
                "/runtime-sessions/{id}/lineage",
                "/runtime-sessions/{id}/reasoning-acks",
                "/workspaces/{id}/runtime-sessions/account-pins",
            ],
        );
        assert_routes(
            Method::POST,
            Require(Settings, Admin),
            Some(RouteClass::Admin),
            &[
                "/runtime-sessions/accounts/quotas/probe",
                "/runtime-sessions/accounts/{account_id}/impact",
                "/runtime-sessions/accounts/{account_id}/login-failure",
                "/runtime-sessions/accounts/{account_id}/rename",
                "/runtime-sessions/accounts/{account_id}/retire",
                "/runtime-sessions/adapters/rehearse",
            ],
        );
        assert_routes(
            Method::POST,
            Require(Agents, View),
            None,
            &[
                "/runtime-sessions/models/suggest-equivalent",
                "/runtime-sessions/{id}/children/compare-tools",
                "/runtime-sessions/{id}/fallback-billing",
                "/runtime-sessions/{id}/switch-check",
                "/runtime-sessions/{id}/switch-preview",
            ],
        );
        assert_routes(
            Method::PUT,
            Require(Settings, Admin),
            Some(RouteClass::Admin),
            &[
                "/runtime-sessions/accounts/{account_id}/billing",
                "/workspaces/{id}/runtime-sessions/accounts/{account_id}/settings-diff",
            ],
        );
        assert_routes(
            Method::PUT,
            Require(Agents, Edit),
            Some(RouteClass::Admin),
            &["/workspaces/{id}/runtime-sessions/account-pins"],
        );
    }

    #[test]
    fn session_observation_and_control() {
        assert_routes(
            Method::GET,
            Require(Agents, View),
            Some(RouteClass::Admin),
            &["/sessions/{id}/input-trail", "/sessions/{id}/processes"],
        );
        assert_routes(
            Method::GET,
            Require(Agents, View),
            None,
            &["/sessions/{id}/stay-awake"],
        );
        assert_routes(
            Method::POST,
            Require(Agents, Edit),
            Some(RouteClass::Admin),
            &[
                "/sessions/{id}/stay-awake",
                "/sessions/{id}/stay-awake/build-exit",
                "/sessions/{id}/stop-processes",
            ],
        );
    }

    #[test]
    fn context_inspection_ledger_and_consent() {
        assert_routes(
            Method::GET,
            Require(Context, View),
            None,
            &[
                "/workspaces/{id}/context/launches",
                "/workspaces/{id}/context/references/reads",
                "/workspaces/{id}/context/request-budget",
                "/workspaces/{id}/context/sessions/{sid}/decision-delta/history",
                "/workspaces/{id}/context/sessions/{sid}/omit-next-turn",
            ],
        );
        assert_routes(
            Method::POST,
            Require(Context, View),
            None,
            &["/workspaces/{id}/context/conflicts/check"],
        );
        assert_routes(
            Method::POST,
            Require(Context, Edit),
            Some(RouteClass::Admin),
            &[
                "/workspaces/{id}/context/conflicts/resolve",
                "/workspaces/{id}/context/sessions/{sid}/decision-delta/approve",
                "/workspaces/{id}/context/sessions/{sid}/decision-delta/check",
                "/workspaces/{id}/context/sessions/{sid}/decision-delta/defer",
                "/workspaces/{id}/context/sessions/{sid}/decision-delta/deliver-turn",
                "/workspaces/{id}/context/sessions/{sid}/omit-next-turn",
                "/workspaces/{id}/context/sessions/{sid}/render-turn",
            ],
        );
        assert_routes(
            Method::POST,
            Require(Context, Edit),
            None,
            &["/workspaces/{id}/context/references/read"],
        );
        assert_routes(
            Method::PUT,
            Require(Context, Admin),
            Some(RouteClass::Admin),
            &["/workspaces/{id}/context/request-budget"],
        );
    }

    #[test]
    fn memory_release_correction_and_evidence_consent() {
        assert_routes(
            Method::GET,
            Require(Product, View),
            None,
            &["/workspaces/{ws}/memory/quarantined"],
        );
        assert_routes(
            Method::GET,
            Require(SelfImprovement, View),
            None,
            &["/workspaces/{id}/self-improvement/threads"],
        );
        assert_routes(
            Method::POST,
            Require(Product, Edit),
            Some(RouteClass::Admin),
            &[
                "/workspaces/{ws}/memories/{id}/quarantine/release",
                "/workspaces/{ws}/memories/{id}/transcript-correction/reject",
            ],
        );
        assert_routes(
            Method::POST,
            Require(Product, Edit),
            None,
            &["/workspaces/{ws}/memory/freshness/sweep"],
        );
        assert_routes(
            Method::PUT,
            Require(SelfImprovement, Edit),
            Some(RouteClass::Admin),
            &["/workspaces/{id}/self-improvement/threads/{thread_id}/opt-in"],
        );
    }

    #[test]
    fn new_previews_do_not_grant_writes_or_open_unknown_siblings() {
        for path in [
            "/git/multi-repo/anything",
            "/workspaces/{id}/context/sessions/{sid}/decision-delta/anything",
            "/workspaces/{id}/self-improvement/threads/{thread_id}/anything",
        ] {
            assert_eq!(policy_for(&Method::POST, path), Deny, "{path}");
        }
        for (path, feature) in [
            ("/design/3d/diagnostics/usage", Design),
            ("/product/tts/diagnostics/loudness", Product),
            ("/canvas/scenes/{id}/d2-preview", Canvas),
            ("/runtime-sessions/{id}/switch-preview", Agents),
            ("/repos/{id}/recovery/plan", Git),
        ] {
            assert_eq!(
                policy_for(&Method::PUT, path),
                Require(feature, Edit),
                "{path}"
            );
        }
    }

    #[test]
    fn browser_recovery_reads_and_mutations_are_separate() {
        let recovery = "/api/v1/workspaces/{wid}/browser/live/recovery";
        assert_eq!(pol(Method::GET, recovery), Require(Browser, View));
        assert_eq!(pol(Method::DELETE, recovery), Require(Browser, Edit));
        for p in [
            "/api/v1/workspaces/{wid}/browser/live/contain",
            "/api/v1/workspaces/{wid}/browser/annotations/{id}/verify",
            "/api/v1/browser/tabs/{id}/live/recover",
            "/api/v1/simulators/devices/{id}/evidence",
            "/api/v1/simulators/devices/{id}/replay",
        ] {
            assert_eq!(pol(Method::POST, p), Require(Browser, Edit), "{p}");
        }
        assert_eq!(
            pol(Method::POST, "/api/v1/browser/tabs/{id}/live/unknown"),
            Deny
        );
    }

    #[test]
    fn context_inspection_and_improvement_review_are_reads() {
        for action in ["audit", "compare-providers", "cost-estimate", "drift"] {
            let p = format!("/api/v1/workspaces/{{id}}/context/{action}");
            assert_eq!(pol(Method::POST, &p), Require(Context, View), "{p}");
        }
        assert_eq!(
            pol(Method::POST, "/api/v1/workspaces/{id}/context/unknown"),
            Deny
        );
        for p in [
            "/api/v1/workspaces/{id}/improvement/rejected-memory",
            "/api/v1/workspaces/{id}/self-improvement/privacy",
            "/api/v1/improvement/edits/{eid}/hunks",
            "/api/v1/improvement/edits/{eid}/provenance",
        ] {
            assert_eq!(pol(Method::GET, p), Require(SelfImprovement, View), "{p}");
            assert_eq!(route_class(&Method::GET, p), None, "{p}");
        }
    }

    #[test]
    fn read_only_posts_neither_publish_nor_grant_agent_root() {
        for (feature, path) in [
            (Skills, "/library/skills/preview-collisions"),
            (Skills, "/library/skills/explain-selection"),
            (SkillEval, "/skill-evaluations/{id}/export-recipe"),
            (
                SkillEval,
                "/skill-evaluations/{id}/iterations/{iter_id}/minimal-failure",
            ),
            (SkillEval, "/workspaces/{id}/skill-evaluations/diagnostics"),
            (Issues, "/issue/preflight/format-loss"),
            (Issues, "/issue/{account_id}/{key}/transitions/preflight"),
            (Agents, "/thread-flows/{run_id}/direction-change/preview"),
            (Design, "/design/artifacts/{id}/evidence/compare"),
            (Product, "/product/versions/{vid}/merge-preview"),
            (Product, "/workspaces/{ws}/memory/rehearse"),
            (Product, "/workspaces/{ws}/vault/vaults/{id}/search/scoped"),
            (
                Product,
                "/workspaces/{ws}/vault/vaults/{id}/frontmatter/repair-preview",
            ),
            (Mcp, "/mcp/servers/{id}/tools/{name}/validate-args"),
        ] {
            let p = format!("/api/v1{path}");
            assert_eq!(pol(Method::POST, &p), Require(feature, View), "{p}");
            assert_eq!(route_class(&Method::POST, &p), None, "{p}");
            assert!(!agent_root_write_allowed(&Method::POST, &p), "{p}");
        }
        for (feature, path) in [
            (SkillEval, "/workspaces/{id}/skill-evaluations/blinded-pair"),
            (Agents, "/thread-flows/{run_id}/replan"),
            (Design, "/design/artifacts/{id}/trace/compare"),
            (
                Product,
                "/workspaces/{ws}/vault/vaults/{id}/frontmatter/repair-apply",
            ),
            (
                Product,
                "/workspaces/{ws}/vault/vaults/{id}/template/upgrade",
            ),
            (Product, "/workspaces/{ws}/vault/vaults/{id}/note/read"),
        ] {
            let p = format!("/api/v1{path}");
            assert_eq!(pol(Method::POST, &p), Require(feature, Edit), "{p}");
        }
    }

    #[test]
    fn approvals_and_privacy_require_the_person_even_for_root_owned_sessions() {
        for (method, path, feature, level) in [
            (
                Method::PUT,
                "/workspaces/{id}/self-improvement/privacy",
                SelfImprovement,
                Admin,
            ),
            (
                Method::POST,
                "/improvement/edits/{eid}/approve-hunks",
                SelfImprovement,
                Edit,
            ),
            (
                Method::POST,
                "/library/skills/{name}/rollback",
                Skills,
                Admin,
            ),
            (
                Method::POST,
                "/workspaces/{ws}/memories/{id}/canonical/nominate",
                Product,
                Edit,
            ),
            (
                Method::POST,
                "/workspaces/{ws}/memories/{id}/canonical/endorse",
                Product,
                Edit,
            ),
            (
                Method::POST,
                "/workspaces/{ws}/memories/{id}/transcript-correction/accept",
                Product,
                Edit,
            ),
            (
                Method::POST,
                "/product/stories/{sid}/provenance/confirm",
                Product,
                Edit,
            ),
            (
                Method::POST,
                "/design/artifacts/{id}/brand/propagate",
                Design,
                Edit,
            ),
            (
                Method::PUT,
                "/design/artifacts/{id}/brand/exceptions/{artifact_id}",
                Design,
                Edit,
            ),
            (
                Method::POST,
                "/thread-flows/{run_id}/checks/{cid}/defer",
                Agents,
                Edit,
            ),
            (
                Method::POST,
                "/thread-flows/{run_id}/contest-verdict",
                Agents,
                Edit,
            ),
        ] {
            let p = format!("/api/v1{path}");
            assert_eq!(policy_for(&method, &p), Require(feature, level), "{p}");
            assert_eq!(route_class(&method, &p), Some(RouteClass::Admin), "{p}");
            assert!(!agent_root_write_allowed(&method, &p), "{p}");
        }
    }

    #[test]
    fn global_mcp_controls_and_plugin_minting_guard_reads_too() {
        for (method, p) in [
            (Method::GET, "/api/v1/mcp/clients/external-inventory"),
            (Method::POST, "/api/v1/mcp/clients/{id}/verify"),
            (Method::GET, "/api/v1/mcp/sessions/stale-revisions"),
            (Method::POST, "/api/v1/mcp/catalog/refresh-queue/boundary"),
            (Method::GET, "/api/v1/mcp/ui-control/activity-trail"),
            (Method::POST, "/api/v1/mcp/ui-control/reclaim-all"),
        ] {
            assert_eq!(policy_for(&method, p), Require(Mcp, Admin), "{p}");
            assert_eq!(route_class(&method, p), Some(RouteClass::Admin), "{p}");
        }
        for method in [Method::GET, Method::HEAD, Method::POST] {
            let p = "/api/v1/plugins/{slug}/iframe-token";
            assert_eq!(route_class(&method, p), Some(RouteClass::Secret));
            // Only the plugin-specific branch may authorize these requests.
            assert_eq!(policy_for(&method, p), Deny);
        }
    }

    #[test]
    fn restart_impact_is_a_root_diagnostic() {
        for p in ["/capabilities", "/support-bundle", "/system/restart-impact"] {
            assert_eq!(
                pol(Method::GET, &format!("/api/v1{p}")),
                Require(Settings, Admin),
                "{p}"
            );
        }
    }

    #[test]
    fn recap_revision_requires_the_same_feature_permission_as_owner_detail() {
        for path in [
            "/api/v1/room-recaps/{id}",
            "/api/v1/room-recaps/{id}/revision",
        ] {
            assert_eq!(pol(Method::GET, path), Require(Agents, View));
        }
    }

    /// access-control-1-03: the Rooms module shows at Agents:View, so a View
    /// member reads their own rooms/recaps; recording, summarising, ending,
    /// inviting and hosting a SESSION room stay Edit.
    #[test]
    fn rooms_reads_are_view_writes_stay_edit() {
        for (m, p) in [
            (Method::GET, "/api/v1/rooms"),
            (Method::GET, "/api/v1/room-recaps"),
            (Method::GET, "/api/v1/room-recaps/{id}/export"),
            (Method::GET, "/api/v1/room-recaps/{id}/images/{image}"),
            (Method::GET, "/api/v1/room-recap-capabilities"),
        ] {
            assert_eq!(pol(m.clone(), p), Require(Agents, View), "{m} {p}");
        }
        for (m, p) in [
            (Method::POST, "/api/v1/sessions/{id}/room"),
            (Method::DELETE, "/api/v1/rooms/{id}"),
            (Method::POST, "/api/v1/rooms/{id}/invites"),
            (Method::POST, "/api/v1/rooms/{id}/recaps"),
            (Method::POST, "/api/v1/room-recaps/{id}/audio"),
            (Method::POST, "/api/v1/room-recaps/{id}/summary"),
            (Method::DELETE, "/api/v1/room-recaps/{id}/summary"),
        ] {
            assert_eq!(pol(m.clone(), p), Require(Agents, Edit), "{m} {p}");
        }
        assert_eq!(
            pol(Method::PUT, "/api/v1/room-settings"),
            Require(Settings, Admin)
        );
    }

    // ---- AWS S3 --------------------------------------------------------------

    #[test]
    fn s3_download_to_writes_the_host_so_view_is_not_enough() {
        // r3-10-01: `download-to` writes a file on the daemon host; a View-only
        // S3 user must be denied (policy grades it Edit, like SFTP download).
        assert_eq!(
            pol(
                Method::POST,
                "/api/v1/aws/accounts/{id}/s3/buckets/{bucket}/download-to"
            ),
            Require(AwsS3, Edit)
        );
        assert_eq!(
            pol(
                Method::POST,
                "/api/v1/aws/accounts/{id}/s3/download-jobs/{job}/cancel"
            ),
            Require(AwsS3, Edit)
        );
        assert!(
            Capability::View < Capability::Edit,
            "a View grant never meets Edit"
        );
        // Reads stay View: listing, the streamed browser download, job status.
        for path in [
            "/api/v1/aws/accounts/{id}/s3/buckets",
            "/api/v1/aws/accounts/{id}/s3/buckets/{bucket}/objects",
            "/api/v1/aws/accounts/{id}/s3/buckets/{bucket}/download",
            "/api/v1/aws/accounts/{id}/s3/download-jobs/{job}",
        ] {
            assert_eq!(pol(Method::GET, path), Require(AwsS3, View), "{path}");
        }
    }

    #[test]
    fn s3_object_writes_need_edit_and_presign_and_logs_stay_view() {
        let obj = "/api/v1/aws/accounts/{id}/s3/buckets/{bucket}/object";
        assert_eq!(pol(Method::PUT, obj), Require(AwsS3, Edit));
        assert_eq!(pol(Method::DELETE, obj), Require(AwsS3, Edit));
        assert_eq!(pol(Method::GET, obj), Require(AwsS3, View));
        assert_eq!(
            pol(
                Method::POST,
                "/api/v1/aws/accounts/{id}/s3/buckets/{bucket}/presign"
            ),
            Require(AwsS3, View)
        );
        for (m, path) in [
            (Method::GET, "/api/v1/aws/accounts/{id}/logs/groups"),
            (Method::GET, "/api/v1/aws/accounts/{id}/logs/events"),
            (Method::POST, "/api/v1/aws/accounts/{id}/logs/insights"),
            (
                Method::POST,
                "/api/v1/aws/accounts/{id}/logs/insights/{qid}/stop",
            ),
        ] {
            assert_eq!(pol(m, path), Require(Aws, View), "{path}");
        }
    }

    // ---- Design Hall ---------------------------------------------------------

    #[test]
    fn design_hall_routes_ride_the_design_feature() {
        assert_eq!(
            pol(Method::GET, "/api/v1/design/artifacts"),
            Require(Design, View)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/design/search"),
            Require(Design, View)
        );
        assert_eq!(
            pol(
                Method::GET,
                "/api/v1/design/artifacts/{id}/versions/{v}/content"
            ),
            Require(Design, View)
        );
        for path in [
            "/api/v1/design/artifacts/{id}/assist",
            "/api/v1/design/artifacts/{id}/variants",
            "/api/v1/design/learned",
            "/api/v1/design/links",
            "/api/v1/design/artifacts/{id}/thumbnail",
        ] {
            assert_eq!(pol(Method::GET, path), Require(Design, View), "{path}");
        }
        for (m, path) in [
            (Method::POST, "/api/v1/design/projects"),
            (Method::PATCH, "/api/v1/design/projects/{id}"),
            (Method::PUT, "/api/v1/design/artifacts/{id}/content"),
            (Method::PUT, "/api/v1/design/artifacts/{id}/thumbnail"),
            (Method::POST, "/api/v1/design/artifacts/{id}/versions"),
            (Method::POST, "/api/v1/design/artifacts/{id}/approve"),
            (Method::POST, "/api/v1/design/artifacts/{id}/links"),
            (
                Method::DELETE,
                "/api/v1/design/artifacts/{id}/links/{link_id}",
            ),
            (Method::POST, "/api/v1/design/signals"),
            // otto-design-assist — agent turns, variants, learned rules.
            (Method::POST, "/api/v1/design/artifacts/{id}/assist"),
            (Method::POST, "/api/v1/design/artifacts/{id}/variants"),
            (
                Method::POST,
                "/api/v1/design/artifacts/{id}/variants/{version}/accept",
            ),
            (Method::POST, "/api/v1/design/learned/extract"),
        ] {
            assert_eq!(pol(m.clone(), path), Require(Design, Edit), "{m} {path}");
        }
        // Import / prune are admin actions on the whole library.
        assert_eq!(
            pol(Method::POST, "/api/v1/design/admin/import"),
            Require(Design, Admin)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/design/admin/prune"),
            Require(Design, Admin)
        );
        // Canvas stays on its own feature (the legacy routes keep working).
        assert_eq!(
            pol(Method::GET, "/api/v1/canvas/scenes"),
            Require(Canvas, View)
        );
    }

    // ---- Vault docs-agents ---------------------------------------------------

    #[test]
    fn vault_docs_agent_routes_ride_the_product_feature() {
        // ws-scoped launch/refine routes ride the existing vault prefix rule.
        assert_eq!(
            pol(
                Method::POST,
                "/api/v1/workspaces/{ws}/vault/vaults/{id}/docs-agents/run"
            ),
            Require(Product, Edit),
        );
        assert_eq!(
            pol(
                Method::POST,
                "/api/v1/workspaces/{ws}/vault/vaults/{id}/docs-agents/refine"
            ),
            Require(Product, Edit),
        );
        assert_eq!(
            pol(
                Method::GET,
                "/api/v1/workspaces/{ws}/vault/vaults/{id}/docs-agents/refine-session"
            ),
            Require(Product, View),
        );
        // Reset (detach the note's refine session) is a mutation → Edit.
        assert_eq!(
            pol(
                Method::DELETE,
                "/api/v1/workspaces/{ws}/vault/vaults/{id}/docs-agents/refine-session"
            ),
            Require(Product, Edit),
        );
        assert_eq!(
            pol(
                Method::GET,
                "/api/v1/workspaces/{ws}/vault/vaults/{id}/docs-agents/runs"
            ),
            Require(Product, View),
        );
        // Non-ws run poll/cancel (the handlers re-check the run's ws role).
        assert_eq!(
            pol(Method::GET, "/api/v1/vault/docs-agents/runs/{run_id}"),
            Require(Product, View),
        );
        assert_eq!(
            pol(
                Method::POST,
                "/api/v1/vault/docs-agents/runs/{run_id}/cancel"
            ),
            Require(Product, Edit),
        );
        assert_eq!(
            pol(
                Method::POST,
                "/api/v1/vault/docs-agents/runs/{run_id}/review/rounds/{iteration}/reviewers/{index}/retry",
            ),
            Require(Product, Edit),
        );
        assert_eq!(
            pol(
                Method::POST,
                "/api/v1/vault/docs-agents/runs/{run_id}/review/rounds/{iteration}/revision/retry",
            ),
            Require(Product, Edit),
        );
    }

    #[test]
    fn vault_text_file_route_requires_product_edit() {
        assert_eq!(
            pol(
                Method::PUT,
                "/api/v1/workspaces/{ws}/vault/vaults/{id}/file"
            ),
            Require(Product, Edit),
        );
    }

    // ---- Scratch workspace (workspace-less sessions) --------------------------

    #[test]
    fn scratch_workspace_is_agents_view() {
        assert_eq!(
            pol(Method::GET, "/api/v1/workspaces/scratch"),
            Require(Agents, View)
        );
        // The static path also carries PATCH/DELETE (they only ever answer 409 —
        // `workspaces::reject_scratch_edit`), so the policy must let them through
        // to the handler rather than deny by default.
        assert_eq!(
            pol(Method::PATCH, "/api/v1/workspaces/scratch"),
            Require(Agents, View)
        );
        assert_eq!(
            pol(Method::DELETE, "/api/v1/workspaces/scratch"),
            Require(Agents, View)
        );
        // The `{id}` CRUD routes stay handler-gated (409 for scratch there).
        assert_eq!(pol(Method::PATCH, "/api/v1/workspaces/{id}"), Exempt);
        assert_eq!(pol(Method::DELETE, "/api/v1/workspaces/{id}"), Exempt);
    }

    #[test]
    fn mongosh_probe_is_database_view() {
        // Shipped without a policy entry, so `policy_for` denied it outright —
        // caught by the `policy_coverage` gate, not by anything at runtime.
        assert_eq!(
            pol(Method::GET, "/api/v1/db/mongosh"),
            Require(Database, View)
        );
    }

    #[test]
    fn all_connections_history_is_database_view() {
        // `GET /db/history` (All connections history) had no arm → fail-closed
        // `Deny` for every caller, root included.
        assert_eq!(
            pol(Method::GET, "/api/v1/db/history"),
            Require(Database, View)
        );
    }

    // ---- Dynamic model catalog ----------------------------------------------

    #[test]
    fn model_catalog_read_view_refresh_edit() {
        assert_eq!(pol(Method::GET, "/api/v1/walkthroughs/resolve"), Exempt);
        assert_eq!(
            pol(Method::GET, "/api/v1/providers/models"),
            Require(Agents, View)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/providers/models/refresh"),
            Require(Agents, Edit)
        );
    }

    // ---- Snips --------------------------------------------------------------

    #[test]
    fn snips_routes_ride_the_agents_feature() {
        assert_eq!(pol(Method::GET, "/api/v1/snips"), Require(Agents, View));
        assert_eq!(pol(Method::POST, "/api/v1/snips"), Require(Agents, Edit));
        assert_eq!(
            pol(Method::POST, "/api/v1/snips/capture"),
            Require(Agents, Edit)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/snips/{id}/image"),
            Require(Agents, View),
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/snips/{id}/annotated"),
            Require(Agents, Edit),
        );
        assert_eq!(
            pol(Method::DELETE, "/api/v1/snips/{id}"),
            Require(Agents, Edit),
        );
    }

    // ---- Security-critical mappings from the plan (Task 1.3 Step 1) ----------

    #[test]
    fn db_read_is_view_write_is_edit() {
        assert_eq!(
            pol(Method::GET, "/api/v1/connections/{id}/db/tables"),
            Require(Database, View),
            "db schema/table reads are View"
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/connections/{id}/db/history"),
            Require(Database, View)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/connections/{id}/db/query"),
            Require(Database, Edit),
            "running SQL is Edit"
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/connections/{id}/db/query-plan"),
            Require(Database, View),
            "query-plan is EXPLAIN-wrapped (read-only) → View"
        );
        // Saved-query mutations (create/update/delete) are Edit; the list is View.
        assert_eq!(
            pol(Method::GET, "/api/v1/workspaces/{wid}/db/saved-queries"),
            Require(Database, View)
        );
        assert_eq!(
            pol(Method::PATCH, "/api/v1/db/saved-queries/{qid}"),
            Require(Database, Edit),
            "renaming / updating a saved query is Edit"
        );
        assert_eq!(
            pol(Method::DELETE, "/api/v1/db/saved-queries/{qid}"),
            Require(Database, Edit)
        );
    }

    #[test]
    fn db_multi_run_reads_are_view_runs_are_edit() {
        assert_eq!(
            pol(Method::POST, "/api/v1/db/multi-run/plan"),
            Require(Database, Edit),
            "planning probes every target — Edit"
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/db/multi-runs"),
            Require(Database, Edit)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/db/multi-runs"),
            Require(Database, View)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/db/multi-runs/{rid}"),
            Require(Database, View)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/db/multi-runs/{rid}/items/{index}"),
            Require(Database, View)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/db/multi-runs/{rid}/cancel"),
            Require(Database, Edit)
        );
    }

    #[test]
    fn db_assist_routes_are_connections_edit_query_is_exempt() {
        // Connection-scoped assist turns (start / summary / close) = Connections:Edit,
        // and must win over the generic `/connections/{id}/db/` Database prefix.
        assert_eq!(
            pol(Method::POST, "/api/v1/connections/{id}/db/assist"),
            Require(Connections, Edit),
            "starting a DB Assistant turn is Connections:Edit"
        );
        assert_eq!(
            pol(
                Method::POST,
                "/api/v1/connections/{id}/db/assist/{aid}/summary"
            ),
            Require(Connections, Edit)
        );
        assert_eq!(
            pol(Method::DELETE, "/api/v1/connections/{id}/db/assist/{aid}"),
            Require(Connections, Edit)
        );
        // The `q`-tool query route is assist-key authed (NOT user bearer), like
        // `/ingest/*` — Exempt from the feature gate.
        assert_eq!(pol(Method::POST, "/api/v1/db-assist/{aid}/query"), Exempt);
    }

    #[test]
    fn connection_mgmt_is_admin() {
        // No workspace-less `/connections` route exists; it falls to Deny.
        assert_eq!(pol(Method::POST, "/api/v1/connections"), Deny);
        assert_eq!(
            pol(Method::DELETE, "/api/v1/connections/{id}"),
            Require(Connections, Admin)
        );
    }

    #[test]
    fn connection_open_is_edit() {
        assert_eq!(
            pol(Method::POST, "/api/v1/connections/{id}/open"),
            Require(Connections, Edit)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/connections/unsaved/test"),
            Require(Connections, Edit)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/workspaces/{id}/connections"),
            Require(Connections, View)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/workspaces/{id}/connections"),
            Require(Connections, Edit)
        );
        // Import connections from other DB tools: detect=View, scan/create=Edit.
        assert_eq!(
            pol(
                Method::GET,
                "/api/v1/workspaces/{id}/connections/import/sources"
            ),
            Require(Connections, View)
        );
        assert_eq!(
            pol(
                Method::POST,
                "/api/v1/workspaces/{id}/connections/import/scan"
            ),
            Require(Connections, Edit)
        );
        assert_eq!(
            pol(
                Method::POST,
                "/api/v1/workspaces/{id}/connections/import/create"
            ),
            Require(Connections, Edit)
        );
    }

    #[test]
    fn sftp_browse_is_view_transfer_is_edit() {
        // Browse/read the remote tree = Connections:View.
        assert_eq!(
            pol(Method::GET, "/api/v1/connections/{id}/sftp/list"),
            Require(Connections, View)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/connections/{id}/sftp/read"),
            Require(Connections, View)
        );
        // Transfers / mutations = Connections:Edit.
        assert_eq!(
            pol(Method::POST, "/api/v1/connections/{id}/sftp/download"),
            Require(Connections, Edit)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/connections/{id}/sftp/upload"),
            Require(Connections, Edit)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/connections/{id}/sftp/remove"),
            Require(Connections, Edit)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/connections/{id}/sftp/rename"),
            Require(Connections, Edit)
        );
    }

    #[test]
    fn users_and_settings_admin() {
        assert_eq!(pol(Method::POST, "/api/v1/users"), Require(Users, Admin));
        assert_eq!(
            pol(Method::PATCH, "/api/v1/users/{id}"),
            Require(Users, Admin)
        );
        // Task 2.1: grants endpoints fall under the /users/ prefix rule.
        assert_eq!(
            pol(Method::GET, "/api/v1/users/{id}/grants"),
            Require(Users, Admin)
        );
        assert_eq!(
            pol(Method::PUT, "/api/v1/users/{id}/grants"),
            Require(Users, Admin)
        );
        assert_eq!(
            pol(Method::PUT, "/api/v1/settings"),
            Require(Settings, Admin)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/settings"),
            Require(Settings, Admin)
        );
    }

    #[test]
    fn admin_sessions_overview_is_users_admin() {
        // Task 4.2: the cross-user overview + terminate are gated by Users:Admin
        // (root passes via the guard), NOT a separate root-only path.
        assert_eq!(
            pol(Method::GET, "/api/v1/admin/sessions"),
            Require(Users, Admin)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/admin/sessions/{id}/terminate"),
            Require(Users, Admin)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/admin/sessions/{id}/remove"),
            Require(Users, Admin)
        );
    }

    #[test]
    fn admin_impersonate_start_is_users_admin_stop_is_exempt() {
        // Task 5.2: START is gated by Users:Admin (root passes via the guard);
        // the handler enforces the anti-escalation guardrails on top.
        assert_eq!(
            pol(Method::POST, "/api/v1/admin/impersonate/{user_id}"),
            Require(Users, Admin)
        );
        // STOP is self-scoped (revokes the presented token) and must NOT require
        // Users:Admin — the effective user mid-impersonation is a plain user, so
        // an Admin gate would make "Exit" impossible.
        assert_eq!(pol(Method::POST, "/api/v1/admin/impersonate/stop"), Exempt);
    }

    #[test]
    fn public_routes_exempt() {
        assert_eq!(
            pol(Method::GET, "/api/v1/api-client/oauth2/callback"),
            Exempt
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/api-client/oauth2/authorize"),
            Deny
        );
        assert_eq!(pol(Method::POST, "/api/v1/auth/login"), Exempt);
        assert_eq!(pol(Method::GET, "/health"), Exempt);
        assert_eq!(pol(Method::GET, "/meta"), Exempt);
        assert_eq!(pol(Method::POST, "/api/v1/onboarding/root"), Exempt);
        assert_eq!(pol(Method::POST, "/api/v1/ingest/claude"), Exempt);
        assert_eq!(pol(Method::POST, "/api/v1/ingest/usage"), Exempt);
        // The status-bar machine chip: any signed-in user, not secret.
        assert_eq!(pol(Method::GET, "/api/v1/machine/status"), Exempt);
    }

    #[test]
    fn unknown_protected_path_denies() {
        assert_eq!(pol(Method::GET, "/api/v1/some/new/route"), Deny);
        assert_eq!(pol(Method::POST, "/api/v1/foo"), Deny);
    }

    // ---- Self-owned / cross-cutting exemptions -------------------------------

    #[test]
    fn host_filesystem_requires_agents_edit_not_any_signed_in_user() {
        assert_eq!(pol(Method::GET, "/api/v1/fs/browse"), Require(Agents, Edit));
        assert_eq!(pol(Method::GET, "/api/v1/fs/read"), Require(Agents, Edit));
        assert_eq!(pol(Method::GET, "/api/v1/fs/stat"), Require(Agents, Edit));
        assert_eq!(
            pol(Method::POST, "/api/v1/fs/resolve"),
            Require(Agents, Edit)
        );
    }

    #[test]
    fn self_owned_routes_exempt() {
        assert_eq!(pol(Method::GET, "/api/v1/auth/me"), Exempt);
        assert_eq!(pol(Method::POST, "/api/v1/auth/logout"), Exempt);
        assert_eq!(pol(Method::GET, "/api/v1/auth/tokens"), Exempt);
        assert_eq!(pol(Method::POST, "/api/v1/auth/tokens"), Exempt);
        assert_eq!(pol(Method::DELETE, "/api/v1/auth/tokens/{id}"), Exempt);
        // Effective-capabilities map: self-scoped, any authed user.
        assert_eq!(pol(Method::GET, "/api/v1/auth/capabilities"), Exempt);
        assert_eq!(pol(Method::GET, "/api/v1/notifications"), Exempt);
        assert_eq!(pol(Method::POST, "/api/v1/notifications/{id}/read"), Exempt);
        // Agent discovery: every lookup is a self-call re-authorized by the
        // listed kind's own route, so the discovery route itself is exempt.
        assert_eq!(pol(Method::GET, "/api/v1/refs/directory"), Exempt);
        assert_eq!(pol(Method::GET, "/api/v1/refs/resolve"), Exempt);
        // Agent UI control: catalog + a window's own result / progress reports.
        assert_eq!(pol(Method::GET, "/api/v1/ui/commands/catalog"), Exempt);
        assert_eq!(pol(Method::POST, "/api/v1/ui/commands/{id}/result"), Exempt);
        assert_eq!(
            pol(Method::POST, "/api/v1/ui/commands/{id}/progress"),
            Exempt
        );
        // …but nothing else under /ui/ is.
        assert_eq!(pol(Method::POST, "/api/v1/ui/commands/{id}"), Deny);
        // The grant is a session-control write.
        assert_eq!(
            pol(Method::POST, "/api/v1/sessions/{id}/ui-control"),
            Require(Agents, Edit)
        );
        // A private secret request is answered like a session-control write.
        assert_eq!(
            pol(Method::GET, "/api/v1/secret-requests"),
            Require(Agents, View)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/secret-requests/{id}"),
            Require(Agents, Edit)
        );
        // Per-user email sender (Gmail App Password → Keychain): self-owned.
        assert_eq!(pol(Method::GET, "/api/v1/email-sender"), Exempt);
        assert_eq!(pol(Method::PUT, "/api/v1/email-sender"), Exempt);
        assert_eq!(pol(Method::POST, "/api/v1/email-sender/verify"), Exempt);
    }

    #[test]
    fn workspace_axis_routes_exempt() {
        // Workspace CRUD / members / MCP config are pure workspace-role-axis.
        assert_eq!(pol(Method::GET, "/api/v1/workspaces"), Exempt);
        assert_eq!(pol(Method::POST, "/api/v1/workspaces"), Exempt);
        assert_eq!(pol(Method::PATCH, "/api/v1/workspaces/{id}"), Exempt);
        assert_eq!(pol(Method::PUT, "/api/v1/workspaces/{id}/members"), Exempt);
        assert_eq!(
            pol(Method::POST, "/api/v1/workspaces/{id}/mcp-servers"),
            Require(Mcp, Admin)
        );
        assert_eq!(
            pol(Method::DELETE, "/api/v1/mcp-servers/{id}"),
            Require(Mcp, Admin)
        );
    }

    #[test]
    fn mcp_control_plane_rbac() {
        // Reads = View.
        assert_eq!(
            pol(Method::GET, "/api/v1/workspaces/{wid}/mcp/servers"),
            Require(Mcp, View)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/mcp/servers/{id}/tools"),
            Require(Mcp, View)
        );
        assert_eq!(pol(Method::GET, "/api/v1/mcp/audit"), Require(Mcp, View));
        assert_eq!(pol(Method::GET, "/api/v1/mcp/stats"), Require(Mcp, View));
        assert_eq!(
            pol(Method::GET, "/api/v1/mcp/policies"),
            Require(Mcp, Admin)
        );
        // All `/mcp/policies*` routes (including export/evaluate) stay Admin.
        assert_eq!(
            pol(Method::GET, "/api/v1/mcp/policies/export"),
            Require(Mcp, Admin)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/mcp/policies/evaluate"),
            Require(Mcp, Admin)
        );
        // Mutations / invoke = Edit.
        assert_eq!(
            pol(Method::POST, "/api/v1/workspaces/{wid}/mcp/servers"),
            Require(Mcp, Edit)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/mcp/servers/{id}/discover"),
            Require(Mcp, Edit)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/mcp/servers/{id}/tools/{name}/invoke"),
            Require(Mcp, Edit)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/mcp/otto-tools/invoke"),
            Require(Mcp, Edit)
        );
        // Posture changes = Admin.
        assert_eq!(
            pol(Method::POST, "/api/v1/mcp/policies"),
            Require(Mcp, Admin)
        );
        assert_eq!(
            pol(Method::PATCH, "/api/v1/mcp/policies/{id}"),
            Require(Mcp, Admin)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/mcp/policies/import"),
            Require(Mcp, Admin)
        );
        assert_eq!(
            pol(Method::PATCH, "/api/v1/mcp/otto-server"),
            Require(Mcp, Admin)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/mcp/otto-server/enabled"),
            Require(Mcp, View)
        );
        // The bridge's own audit append: session-credential-only in the handler.
        assert_eq!(pol(Method::POST, "/api/v1/mcp/tool-calls"), Exempt);
        assert_eq!(
            pol(Method::GET, "/api/v1/mcp/approvals/count"),
            Require(Mcp, View)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/mcp/auto-approve"),
            Require(Mcp, View)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/mcp/auto-approve"),
            Require(Mcp, Admin)
        );
        assert_eq!(
            pol(Method::PATCH, "/api/v1/mcp/auto-approve/{id}"),
            Require(Mcp, Admin)
        );
        assert_eq!(
            pol(Method::DELETE, "/api/v1/mcp/auto-approve/{id}"),
            Require(Mcp, Admin)
        );
        // MCP profiles: View to read, Admin to change (like auto-approve).
        assert_eq!(pol(Method::GET, "/api/v1/mcp/profiles"), Require(Mcp, View));
        for (m, p) in [
            (Method::POST, "/api/v1/mcp/profiles"),
            (Method::PATCH, "/api/v1/mcp/profiles/{id}"),
            (Method::DELETE, "/api/v1/mcp/profiles/{id}"),
            (Method::POST, "/api/v1/mcp/profiles/{id}/default"),
        ] {
            assert_eq!(pol(m, p), Require(Mcp, Admin), "{p}");
        }
        assert_eq!(
            pol(Method::POST, "/api/v1/mcp/approvals/{id}/decide"),
            Require(Mcp, Admin)
        );
        // The legacy config CRUD is still Exempt (workspace-role axis only).
        assert_eq!(
            pol(Method::GET, "/api/v1/mcp-servers/{id}"),
            Require(Mcp, View)
        );
    }

    #[test]
    fn mcp_http_transport_and_tokens_rbac() {
        // The HTTP transport: a non-mcp caller (the UI's own token) reaching it
        // needs Mcp:Edit to POST; the GET 405-probe is a read (View). (A
        // kind='mcp' token never reaches policy_for — the feature guard
        // short-circuits it before this.)
        assert_eq!(pol(Method::POST, "/api/v1/mcp/http"), Require(Mcp, Edit));
        assert_eq!(pol(Method::GET, "/api/v1/mcp/http"), Require(Mcp, View));
        // MCP token management is Admin across EVERY method (mint/list/revoke a
        // credential that governs network-exposed tool access).
        assert_eq!(pol(Method::GET, "/api/v1/mcp/tokens"), Require(Mcp, Admin));
        assert_eq!(pol(Method::POST, "/api/v1/mcp/tokens"), Require(Mcp, Admin));
        assert_eq!(
            pol(Method::DELETE, "/api/v1/mcp/tokens/{id}"),
            Require(Mcp, Admin)
        );
    }

    #[test]
    fn static_catalogs_exempt() {
        assert_eq!(pol(Method::GET, "/api/v1/workflows/node-types"), Exempt);
        assert_eq!(pol(Method::GET, "/api/v1/lsp/capabilities"), Exempt);
    }

    // ---- Flagged mismatches (encode exactly) ---------------------------------

    #[test]
    fn self_improvement_config_admin_run_edit() {
        assert_eq!(
            pol(Method::PUT, "/api/v1/workspaces/{id}/self-improvement"),
            Require(SelfImprovement, Admin),
            "config write = Admin"
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/workspaces/{id}/self-improvement"),
            Require(SelfImprovement, View)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/workspaces/{id}/self-improvement/run"),
            Require(SelfImprovement, Edit),
            "run = Edit"
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/improvement/edits/{eid}/approve"),
            Require(SelfImprovement, Edit)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/workspaces/{id}/improvement/runs"),
            Require(SelfImprovement, View)
        );
        assert_eq!(
            pol(Method::PUT, "/api/v1/self-improvement"),
            Require(SelfImprovement, Admin)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/self-improvement"),
            Require(SelfImprovement, View)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/improvement/edits/reject"),
            Require(SelfImprovement, Edit)
        );
    }

    #[test]
    fn context_put_is_admin() {
        assert_eq!(
            pol(Method::PUT, "/api/v1/workspaces/{id}/context"),
            Require(Context, Admin),
            "context config write = Admin"
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/workspaces/{id}/context"),
            Require(Context, View)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/workspaces/{id}/context/materialize"),
            Require(Context, Edit)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/workspaces/{id}/context/preview"),
            Require(Context, View)
        );
    }

    #[test]
    fn library_get_view_write_admin() {
        assert_eq!(
            pol(Method::GET, "/api/v1/library/skills"),
            Require(Skills, View)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/library/skills/{name}"),
            Require(Skills, View)
        );
        assert_eq!(
            pol(Method::PUT, "/api/v1/library/skills/{name}"),
            Require(Skills, Admin)
        );
        assert_eq!(
            pol(Method::DELETE, "/api/v1/library/context/{name}"),
            Require(Skills, Admin)
        );
        // Bundled-skill install (bundled→local) = Edit.
        assert_eq!(
            pol(Method::POST, "/api/v1/library/bundled/{name}/install"),
            Require(Skills, Edit)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/library/bundled"),
            Require(Skills, View)
        );
    }

    /// S8-13: only the exact skill-eval template is SkillEval:Admin — another
    /// family's `…/promote` must not inherit it by suffix.
    #[test]
    fn promote_suffix_does_not_leak_into_other_families() {
        for path in [
            "/api/v1/vault/{id}/promote",
            "/api/v1/design/artifacts/{id}/promote",
            "/api/v1/memory/{id}/promote",
        ] {
            assert_ne!(
                pol(Method::POST, path),
                Require(SkillEval, Admin),
                "{path} must not be governed by SkillEval by suffix"
            );
        }
    }

    #[test]
    fn skill_eval_promote_is_admin() {
        assert_eq!(
            pol(Method::POST, "/api/v1/skill-evaluations/{id}/promote"),
            Require(SkillEval, Admin),
            "promote = Admin"
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/workspaces/{id}/skill-evaluations"),
            Require(SkillEval, Edit),
            "start eval = Edit"
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/skill-evaluations/{id}/cancel"),
            Require(SkillEval, Edit)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/skill-evaluations/{id}"),
            Require(SkillEval, View)
        );
        assert_eq!(
            pol(Method::PUT, "/api/v1/settings/skill-eval"),
            Require(SkillEval, Admin)
        );
        // promote-gate is a read (must NOT match the Admin promote rule).
        assert_eq!(
            pol(Method::GET, "/api/v1/skill-evaluations/{id}/promote-gate"),
            Require(SkillEval, View)
        );
        // eval-lab subroutes.
        assert_eq!(
            pol(
                Method::POST,
                "/api/v1/skill-evaluations/{id}/iterations/{iter_id}/rate"
            ),
            Require(SkillEval, Edit)
        );
        // golden tasks + matrices.
        assert_eq!(
            pol(Method::POST, "/api/v1/workspaces/{id}/golden-tasks"),
            Require(SkillEval, Edit)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/workspaces/{id}/golden-tasks"),
            Require(SkillEval, View)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/golden-tasks/{id}/run"),
            Require(SkillEval, Edit)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/workspaces/{id}/eval-matrices"),
            Require(SkillEval, Edit)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/eval-matrices/{id}"),
            Require(SkillEval, View)
        );
    }

    #[test]
    fn per_session_usage_is_a_usage_read() {
        assert_eq!(
            pol(Method::GET, "/api/v1/sessions/{id}/usage"),
            Require(Usage, View)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/workspaces/{wid}/sessions/usage"),
            Require(Usage, View)
        );
    }

    #[test]
    fn usage_insights_settings_admin_or_view() {
        assert_eq!(
            pol(Method::GET, "/api/v1/usage/summary"),
            Require(Usage, View)
        );
        assert_eq!(
            pol(Method::PUT, "/api/v1/usage/config"),
            Require(Usage, Admin)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/usage/install"),
            Require(Usage, Admin)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/insights/reports"),
            Require(Insights, View)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/insights/report-status"),
            Require(Insights, View)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/insights/run"),
            Require(Insights, Edit)
        );
        assert_eq!(
            pol(Method::PUT, "/api/v1/insights/config"),
            Require(Insights, Admin)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/audit-log"),
            Require(Settings, Admin)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/logs/daemon"),
            Require(Settings, Admin)
        );
    }

    // ---- Per-feature family smoke checks -------------------------------------

    #[test]
    fn agents_family() {
        assert_eq!(
            pol(Method::GET, "/api/v1/workspaces/{id}/sessions"),
            Require(Agents, View)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/workspaces/{id}/sessions"),
            Require(Agents, Edit)
        );
        assert_eq!(pol(Method::GET, "/api/v1/sessions"), Require(Agents, View));
        assert_eq!(
            pol(Method::GET, "/api/v1/sessions/{id}"),
            Require(Agents, View)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/sessions/{id}/restart"),
            Require(Agents, Edit)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/sessions/{id}/resume"),
            Require(Agents, Edit)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/sessions/{id}/input"),
            Require(Agents, Edit)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/workspaces/{id}/broadcast"),
            Require(Agents, Edit)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/workspaces/{id}/sessions/open"),
            Require(Agents, Edit)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/sessions/{id}/message"),
            Require(Agents, Edit)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/sessions/{id}/wait"),
            Require(Agents, View)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/workspaces/{wid}/sessions/{sid}/trail"),
            Require(Agents, View)
        );
        // Conversation view: reads = View, session writes = Edit; history is
        // View on GET and Edit on POST (import/rescan). Explicit arms, so they
        // are NOT swallowed by the `/sessions/` Edit catch-all.
        assert_eq!(
            pol(Method::GET, "/api/v1/sessions/{id}/transcript"),
            Require(Agents, View)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/sessions/{id}/transcript/touch"),
            Require(Agents, View)
        );
        // The UI's crash report is self-owned: any authed user, no feature gate.
        assert_eq!(pol(Method::POST, "/api/v1/client/errors"), Exempt);
        assert_eq!(
            pol(Method::GET, "/api/v1/sessions/{id}/slash-commands"),
            Require(Agents, View)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/workspaces/{wid}/transcript/touch"),
            Require(Agents, View)
        );
        assert_eq!(
            pol(
                Method::GET,
                "/api/v1/sessions/{id}/transcript/images/{img_id}"
            ),
            Require(Agents, View)
        );
        assert_eq!(
            pol(
                Method::GET,
                "/api/v1/sessions/{id}/transcript/tool/{tool_id}"
            ),
            Require(Agents, View)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/sessions/{id}/artifacts"),
            Require(Agents, View)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/sessions/{id}/artifacts/{artifact_id}"),
            Require(Agents, View)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/sessions/{id}/tasks"),
            Require(Agents, Edit)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/sessions/{id}/inbox"),
            Require(Agents, Edit)
        );
        assert_eq!(
            pol(
                Method::POST,
                "/api/v1/workspaces/{wid}/sessions/{sid}/trail"
            ),
            Require(Agents, Edit)
        );
    }

    #[test]
    fn git_family() {
        assert_eq!(
            pol(Method::GET, "/api/v1/repos/{id}/status"),
            Require(Git, View)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/repos/{id}/commit"),
            Require(Git, Edit)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/repos/{id}/push"),
            Require(Git, Edit)
        );
        assert_eq!(pol(Method::GET, "/api/v1/git/accounts"), Require(Git, View));
        assert_eq!(
            pol(Method::POST, "/api/v1/git/accounts"),
            Require(Git, Edit)
        );
        // Connection test (stored + draft-token variants) = Edit; the handlers
        // additionally enforce the S4 owner-or-root token guard.
        assert_eq!(
            pol(Method::POST, "/api/v1/git/accounts/{id}/test"),
            Require(Git, Edit)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/git/accounts/test"),
            Require(Git, Edit)
        );
        // Reviewer typeahead is a read (View); the handler's provider_ctx
        // enforces S4 on the bound token, mirroring pr_list.
        assert_eq!(
            pol(Method::GET, "/api/v1/repos/{id}/collaborators"),
            Require(Git, View)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/pr-review-comments/{cid}/approve"),
            Require(Git, Edit)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/settings/pr-review"),
            Require(Git, View)
        );
        // Named review presets + per-repo binding: GET=View, PUT/DELETE=Edit.
        assert_eq!(
            pol(Method::PUT, "/api/v1/settings/pr-review/presets"),
            Require(Git, Edit)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/repos/{id}/review-config"),
            Require(Git, View)
        );
        assert_eq!(
            pol(Method::DELETE, "/api/v1/repos/{id}/review-config"),
            Require(Git, Edit)
        );
        // Cleanup base branch (merged-branch indicators): GET=View, PUT=Edit.
        assert_eq!(
            pol(Method::GET, "/api/v1/repos/{id}/cleanup-base"),
            Require(Git, View)
        );
        assert_eq!(
            pol(Method::PUT, "/api/v1/repos/{id}/cleanup-base"),
            Require(Git, Edit)
        );
        // A1: new findings / merge-readiness routes — GET=View, POST=Edit.
        assert_eq!(
            pol(Method::GET, "/api/v1/reviews/{rid}/findings"),
            Require(Git, View)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/reviews/{rid}/findings/{fp}/state"),
            Require(Git, Edit)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/reviews/{rid}/merge-readiness"),
            Require(Git, View)
        );
        // Findings WORKFLOW (id-keyed): GET=View, action POSTs=Edit (Git feature).
        assert_eq!(
            pol(Method::GET, "/api/v1/findings/{id}"),
            Require(Git, View)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/findings/{id}/fix"),
            Require(Git, Edit)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/findings/{id}/verify"),
            Require(Git, Edit)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/findings/{id}/accept"),
            Require(Git, Edit)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/findings/{id}/jira"),
            Require(Git, Edit)
        );
        // Proof pack rides the /reviews/ rule: GET=View, export POST=Edit.
        assert_eq!(
            pol(Method::GET, "/api/v1/reviews/{rid}/proof-pack"),
            Require(Git, View)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/reviews/{rid}/proof-pack/export"),
            Require(Git, Edit)
        );
        // Repo rules feed the Context Engine (Context feature): GET=View, write=Edit.
        assert_eq!(
            pol(Method::GET, "/api/v1/workspaces/{ws}/repo-rules"),
            Require(Context, View)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/repo-rules/{id}/toggle"),
            Require(Context, Edit)
        );
        assert_eq!(
            pol(Method::DELETE, "/api/v1/repo-rules/{id}"),
            Require(Context, Edit)
        );
        // E2E seed route is exempt from the feature gate (handler env-gates it).
        assert_eq!(
            pol(Method::POST, "/api/v1/workspaces/{ws}/__e2e/findings"),
            Exempt
        );
    }

    #[test]
    fn issues_product_swarm_apiclient_families() {
        assert_eq!(
            pol(Method::GET, "/api/v1/issue/search"),
            Require(Issues, View)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/issue/my-work"),
            Require(Issues, View)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/issue/{account_id}/{key}/comment"),
            Require(Issues, Edit)
        );
        // Confluence pages: reads are View, every write (create/update/comment)
        // is Edit — these are outward-facing and must never fall to View.
        assert_eq!(
            pol(Method::GET, "/api/v1/issue/confluence/pages/{page_id}"),
            Require(Issues, View)
        );
        assert_eq!(
            pol(
                Method::GET,
                "/api/v1/issue/confluence/pages/{page_id}/comments"
            ),
            Require(Issues, View)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/issue/confluence/pages"),
            Require(Issues, Edit)
        );
        assert_eq!(
            pol(Method::PUT, "/api/v1/issue/confluence/pages/{page_id}"),
            Require(Issues, Edit)
        );
        assert_eq!(
            pol(
                Method::POST,
                "/api/v1/issue/confluence/pages/{page_id}/comments"
            ),
            Require(Issues, Edit)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/product/stories/{sid}"),
            Require(Product, View)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/workspaces/{ws}/product/stories"),
            Require(Product, Edit)
        );
        assert_eq!(
            pol(
                Method::GET,
                "/api/v1/workspaces/{wid}/api-client/collections"
            ),
            Require(ApiClient, View)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/workspaces/{wid}/api-client/execute"),
            Require(ApiClient, Edit)
        );
    }

    #[test]
    fn workflows_and_channels_families() {
        assert_eq!(
            pol(Method::GET, "/api/v1/workspaces/{wid}/workflows"),
            Require(Workflows, View)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/workflows/{id}/run"),
            Require(Workflows, Edit)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/workflows/templates"),
            Require(Workflows, View)
        );
        // Continuing an older loop starts a goal workflow (CR2-002); the
        // loop's read-only history stays on the workspace-role check.
        assert_eq!(
            pol(Method::POST, "/api/v1/goal-loops/{id}/continue"),
            Require(Workflows, Edit)
        );
        assert_eq!(pol(Method::GET, "/api/v1/goal-loops/{id}"), Exempt);
        // Run-scoped context files (PC-1) are reads at Workflows:View, NOT the
        // `/fs/*` Agents:Edit tier — a workspace Viewer opens their runs' files.
        for p in [
            "/api/v1/workflow-runs/{id}/context/browse",
            "/api/v1/workflow-runs/{id}/context/read",
        ] {
            assert_eq!(pol(Method::GET, p), Require(Workflows, View), "{p}");
            assert_eq!(route_class(&Method::GET, p), None, "{p}");
        }
        // Session-scoped working-folder files (PC-1, access-control-4-03):
        // Agents:View reads, gated per session in the handler.
        for p in [
            "/api/v1/sessions/{id}/files/browse",
            "/api/v1/sessions/{id}/files/read",
        ] {
            assert_eq!(pol(Method::GET, p), Require(Agents, View), "{p}");
            assert_eq!(route_class(&Method::GET, p), None, "{p}");
        }
        assert_eq!(
            pol(Method::GET, "/api/v1/workspaces/{id}/integrations"),
            Require(Channels, View)
        );
        assert_eq!(
            pol(
                Method::PUT,
                "/api/v1/workspaces/{id}/integrations/{channel}"
            ),
            Require(Channels, Edit)
        );
    }

    #[test]
    fn kill_sessions_is_agents() {
        // Mapped under Agents:Edit here; Task 3.3 additionally root-gates it.
        assert_eq!(
            pol(Method::POST, "/api/v1/app/kill-sessions"),
            Require(Agents, Edit)
        );
    }

    #[test]
    fn browser_summarize_send_and_vault_save_are_edit() {
        assert_eq!(
            pol(Method::POST, "/api/v1/workspaces/{wid}/browser/summarize"),
            Require(Browser, Edit)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/workspaces/{wid}/browser/vault-save"),
            Require(Browser, Edit)
        );
        assert_eq!(
            pol(
                Method::POST,
                "/api/v1/workspaces/{wid}/browser/annotations/{id}/send"
            ),
            Require(Browser, Edit)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/workspaces/{wid}/browser/ask"),
            Require(Browser, Edit)
        );
    }

    #[test]
    fn browser_proxy_ticket_mint_is_edit() {
        assert_eq!(
            pol(Method::POST, "/api/v1/browser/proxy-ticket"),
            Require(Browser, Edit)
        );
    }

    #[test]
    fn browser_live_routes_are_classified() {
        assert_eq!(
            pol(Method::GET, "/api/v1/browser/live/status"),
            Require(Browser, View)
        );
        assert_eq!(
            pol(Method::PUT, "/api/v1/browser/live/settings"),
            Require(Browser, Admin)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/browser/live/install"),
            Require(Browser, Admin)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/workspaces/{wid}/browser/live"),
            Require(Browser, View)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/browser/tabs/{id}/live"),
            Require(Browser, View)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/browser/tabs/{id}/live"),
            Require(Browser, Edit)
        );
        assert_eq!(
            pol(Method::DELETE, "/api/v1/browser/tabs/{id}/live"),
            Require(Browser, Edit)
        );
        let selection = "/api/v1/browser/tabs/{id}/live/selection";
        assert_eq!(pol(Method::GET, selection), Require(Browser, Edit));
        assert_eq!(
            route_class(&Method::GET, selection),
            Some(RouteClass::Admin)
        );
        for p in ["nav", "control", "screenshot", "emulate"] {
            assert_eq!(
                pol(
                    Method::POST,
                    &format!("/api/v1/browser/tabs/{{id}}/live/{p}")
                ),
                Require(Browser, Edit)
            );
        }
    }

    #[test]
    fn browser_query_is_edit_like_page() {
        assert_eq!(
            pol(Method::GET, "/api/v1/workspaces/{wid}/browser/query"),
            Require(Browser, Edit)
        );
    }

    #[test]
    fn browser_credentials_require_edit_even_to_list() {
        // Unlike tabs/annotations (View to list), credentials require Edit
        // for GET/list too — see the ruling in policy.rs's Browser block.
        assert_eq!(
            pol(Method::GET, "/api/v1/workspaces/{wid}/browser/credentials"),
            Require(Browser, Edit)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/workspaces/{wid}/browser/credentials"),
            Require(Browser, Edit)
        );
        assert_eq!(
            pol(Method::PATCH, "/api/v1/browser/credentials/{id}"),
            Require(Browser, Edit)
        );
        assert_eq!(
            pol(Method::DELETE, "/api/v1/browser/credentials/{id}"),
            Require(Browser, Edit)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/browser/credentials/{id}/reveal"),
            Require(Browser, Edit)
        );
    }

    #[test]
    fn browser_login_is_edit() {
        assert_eq!(
            pol(Method::POST, "/api/v1/workspaces/{wid}/browser/login"),
            Require(Browser, Edit)
        );
    }

    #[test]
    fn containers_run_and_secret_reveal_policies() {
        assert_eq!(
            pol(Method::POST, "/api/v1/containers/run"),
            Require(Containers, Edit)
        );
        assert_eq!(
            route_class(&Method::POST, "/api/v1/containers/run"),
            Some(RouteClass::Admin)
        );
        assert_eq!(
            pol(Method::GET, "/api/v1/containers/{id}/secrets/reveal"),
            Require(Containers, Edit)
        );
        assert_eq!(
            pol(Method::POST, "/api/v1/containers/{id}/secrets/reveal"),
            Require(Containers, Edit)
        );
        assert_eq!(
            route_class(&Method::POST, "/api/v1/containers/{id}/secrets/reveal"),
            Some(RouteClass::Secret)
        );
        assert_eq!(
            route_class(&Method::GET, "/api/v1/containers/{id}/secrets/reveal"),
            Some(RouteClass::Secret)
        );
    }
}

#[cfg(test)]
#[path = "policy_ide_tests.rs"]
mod policy_ide_tests;
