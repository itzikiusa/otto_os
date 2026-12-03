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
    p == "/mcp/auto-approve" || p == "/mcp/auto-approve/{id}" || p.starts_with("/mcp/profiles")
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
    // Strip the `/api/v1` nest prefix so the rules read against the
    // handler-relative templates (the form the route files declare). A path that
    // somehow lacks the prefix is matched as-is (defensive; in practice every
    // routed request carries it).
    let p = matched_path.strip_prefix("/api/v1").unwrap_or(matched_path);

    let get = method == Method::GET;
    let put = method == Method::PUT;
    // A "write" is anything that mutates: POST/PUT/PATCH/DELETE. (We only need to
    // distinguish reads from writes, plus PUT for the config-vs-read mismatches.)
    let write = !get && method != Method::HEAD && method != Method::OPTIONS;

    // ----------------------------------------------------------------------
    // 1. Exempt — public, per-session-token ingest, and self-owned / workspace-
    //    axis / catalog routes. This is an explicit allow-list (order matters:
    //    it precedes the feature families below).
    // ----------------------------------------------------------------------

    if room_capability_route(p) || otto_phone::policy::exempt(p) {
        return Exempt;
    }
    // perf2/10-mcp R7: an agent session's stdio bridge appends its OWN tool-call
    // audit rows here (it used to hold a writer connection to the live DB).
    // Not feature-gated — any agent session's tool calls are audited — but the
    // handler accepts only a session credential and stamps that session.
    if p == "/mcp/tool-calls" {
        return Exempt;
    }
    if p == "/room-recap-settings" {
        return Require(Settings, Admin);
    }
    // Rooms show at Agents:View (the sidebar's `agents` feature), so READING
    // your rooms and recaps is View: every read is owner-scoped in its handler
    // (`rooms::http::list` filters `room.owner`, recaps go through
    // `get_archive(…, owner)`) and `owner_auth` refuses agent, MCP, share and
    // impersonation credentials. Recording, summarising and ending stay Edit.
    if p == "/room-recap-capabilities" || p.starts_with("/room-recaps") || p == "/rooms/{id}/recaps"
    {
        return Require(Agents, if get { View } else { Edit });
    }
    if p == "/room-settings" {
        return Require(Settings, Admin);
    }
    if p == "/rooms" {
        return Require(Agents, if get { View } else { Edit });
    }
    // Hosting a session room needs a running session of your own (itself
    // Agents:Edit); ending one and inviting are writes.
    if p == "/rooms/{id}" || p == "/rooms/{id}/invites" || p == "/sessions/{id}/room" {
        return Require(Agents, Edit);
    }

    // Public (also served outside the bearer middleware, but the guard may still
    // see them — keep them exempt regardless).
    if matches!(p, "/health" | "/meta" | "/onboarding/root" | "/auth/login") {
        return Exempt;
    }
    // OAuth provider redirect: public GET only, authenticated by a one-use
    // PKCE state. The callback reloads the initiating user's workspace/feature
    // grants before exchanging or storing credentials. No adjacent route is exempt.
    if p == "/api-client/oauth2/callback" {
        return Exempt;
    }
    // Provider activity / usage / swarm-board ingest — gated by the per-session
    // token Otto sets on the agent PTY, not a user bearer token.
    if p.starts_with("/ingest/") {
        return Exempt;
    }
    // E2E-only test-seed routes (e.g. `/workspaces/{ws}/__e2e/findings`). The
    // handler itself returns 404 unless `OTTO_E2E` is set, so this is inert in
    // production; exempt from the feature gate so the hermetic E2E can seed state.
    if p.contains("/__e2e/") {
        return Exempt;
    }
    // DB Assistant `q` tool — the file-backed agent posts read-only SQL here with
    // its per-assist `x-assist-key` (validated in the handler), NOT a user bearer
    // token (the agent's PTY has no user session). Mounted in public_routes, like
    // `/ingest/*`; exempt from the feature gate. The connection-scoped assist
    // routes (`/connections/{id}/db/assist…`) are user-bearer gated below.
    if p.starts_with("/db-assist/") {
        return Exempt;
    }
    // Runtime custom plugins. The host API (`/plugin-host/*`) is sidecar-token
    // authed (like `/ingest/*`); the enabled-plugins list (`/plugins`) is a
    // self-scoped read any authed user may make for their sidebar. The reverse-
    // proxy routes (`/plugins/{slug}/…`) are NOT here — they are feature-gated by
    // the dedicated plugin branch in `feature_guard` before this table is reached
    // (and excluded from the policy-coverage test for that reason).
    if p.starts_with("/plugin-host/") || p == "/plugins" {
        return Exempt;
    }
    // Plugin management (install / enable / disable / remove / restart / logs):
    // every handler is `require_root` (plugins.rs), so the policy tier matches
    // the other root-only daemon settings — Settings:Admin, as the UI section
    // gate is (S17-303; it said Users:Admin, a third gate for the same routes).
    if p == "/plugin-admin"
        || p.starts_with("/plugin-admin/")
        || p == "/plugins/{slug}/restart"
        || p == "/plugins/{slug}/logs"
    {
        return Require(Settings, Admin);
    }
    // Auth / personal-access-token self-management + identity. Any authed user
    // manages their own session and tokens; never feature-gated.
    // `/auth/capabilities` is self-scoped (returns the caller's own grants) —
    // any authenticated user may call it; no feature gate needed.
    // Share revocation (`/auth/shares/*`) is self-owned, like `/auth/tokens/*`:
    // a user revokes their own shares; no feature grant needed.
    if matches!(
        p,
        "/auth/me" | "/auth/logout" | "/auth/tokens" | "/auth/capabilities"
    ) || p.starts_with("/auth/tokens/")
        || p == "/auth/provider-accounts"
        || p.starts_with("/auth/provider-accounts/")
        || p.starts_with("/auth/shares")
    {
        return Exempt;
    }
    // UI fatal-error report (`POST /client/errors`): any authenticated user's
    // own client may file it — it only writes a clipped line to the daemon log.
    if p == "/client/errors" {
        return Exempt;
    }
    // Per-user notifications (self-owned).
    if p == "/notifications" || p.starts_with("/notifications/") {
        return Exempt;
    }
    // Agent UI control: the static command catalog, and an Otto window
    // reporting the result / progress of a command sent to IT. Self-owned —
    // the handler requires a human credential, the command's target user and
    // the target window's connection id; the action itself already ran under
    // the module's own feature gate (the window calls the real endpoints).
    if p == "/ui/commands/catalog"
        || p == "/ui/commands/{id}/result"
        || p == "/ui/commands/{id}/progress"
    {
        return Exempt;
    }
    // Per-user email sender (Gmail App Password → Keychain; mobile plan Task
    // 7.1). Self-owned — any authed user configures/reads their OWN sender, like
    // `/auth/tokens`; no feature grant needed. The app password lives in the
    // Keychain, never the DB.
    if p == "/email-sender" || p == "/email-sender/verify" {
        return Exempt;
    }
    // Email-OTP share redemption (mobile plan Task 7.3). PUBLIC by design: the
    // share token in the request body is the auth, so it must be reachable while
    // the scoped token is still OTP-pending (the feature guard otherwise denies a
    // pending share everything). It is mounted as a public route and never reaches
    // this guard, but the coverage test still requires an explicit Exempt entry.
    if p == "/share/verify" {
        return Exempt;
    }
    // Email-OTP share EXTENSION (mobile plan Task 7.4). PUBLIC by design, same as
    // `/share/verify`: the share token in the request body is the auth, and extend
    // must be reachable even after the window elapses (when the scoped token is
    // OTP-pending and the feature guard denies everything else). The fresh OTP is
    // emailed to the LOCKED original recipient read from the row — never the
    // request — so there is no email field to validate here. Mounted as a public
    // route; the coverage test still requires this explicit Exempt entry.
    if p == "/share/extend" {
        return Exempt;
    }
    if let Some(d) = ide_policy_for(method, p) {
        return d;
    }
    // A share guest's own scope (session id + role). Authenticated; only a
    // share token gets an answer (the handler 400s a normal bearer) and a share
    // scope reaches it via `scope_allows` before this policy is consulted.
    if p == "/share/whoami" {
        return Exempt;
    }
    // Host filesystem access (browse + read anywhere the daemon's OS account
    // can). There is no separate "Files" feature: reading the host disk is the
    // same power as running an agent/shell session (which can `cat` anything),
    // so it requires Agents/Edit — a Viewer can no longer read the host disk.
    // Root bypasses; non-root callers additionally hit the secret deny list in
    // `routes/fs.rs` (Otto data dir, ~/.ssh & co., key files).
    if is_fs_host_path(p) {
        return Require(Agents, Edit);
    }
    // Agent discovery / friendly-reference resolution (`agent_refs`): GET-only
    // and not feature-gated HERE because it spans many features — every lookup
    // it performs is a self-call of that kind's own list route AS the caller,
    // which that route's policy entry + handler RBAC re-authorize, so it can
    // never show more than the caller could already list. Share-link and
    // MCP-restricted tokens are refused in-handler (and by the scope guards).
    // Only GET is mounted (other verbs 405 at the router).
    if p == "/refs/directory" || p == "/refs/resolve" {
        return Exempt;
    }
    if is_any_user_read(p) {
        return Exempt;
    }
    // Pure workspace-axis routes: workspace CRUD, membership, and per-workspace
    // MCP-server config are authorized solely by the `require_ws_role` gate the
    // central guard cannot replace (entity→workspace lookups live in the
    // handlers). They are not in the §3.1 feature set, so the feature axis is a
    // no-op for them. (Workspace creation is open to any authed user; the creator
    // becomes owner — preserved.)
    // The system-owned scratch workspace has no members to role-check (every
    // authed user is an implicit Editor), so its one read route rides the
    // Agents feature like the session lists it exists for. Must precede the
    // exempt arm below and is mandatory: the default is `Deny`.
    if p == "/workspaces/scratch" {
        return Require(Agents, View);
    }
    if p == "/workspaces" || p == "/workspaces/{id}" {
        return Exempt;
    }
    if p == "/workspaces/{id}/members" {
        return Exempt;
    }
    if p == "/database-changes"
        || p == "/database-changes/{id}"
        || [
            "validate",
            "submit",
            "approve",
            "reject",
            "execute",
            "cancel",
            "reconcile",
            "executors",
        ]
        .iter()
        .any(|action| p == format!("/database-changes/{{id}}/{action}"))
    {
        return Require(Database, View);
    }
    if p == "/mcp-servers/{id}" || p == "/workspaces/{id}/mcp-servers" {
        return Require(Mcp, if get { View } else { Admin });
    }
    if p == "/mcp/gateway/tools" || p == "/mcp/gateway/invoke" {
        return Require(Mcp, View);
    }

    // ----------------------------------------------------------------------
    // 2. Flagged mismatches — encode these *before* the generic prefix families
    //    so the special-cased capability wins.
    // ----------------------------------------------------------------------

    // Self-improvement: config GET=View / PUT=Admin; run=Edit; runs/edits read=View;
    // approve/reject/rollback=Edit. (§3.2: config=Admin, run=Edit.)
    if p.ends_with("/self-improvement") {
        return Require(SelfImprovement, if put { Admin } else { View });
    }
    if p.ends_with("/self-improvement/run") {
        return Require(SelfImprovement, Edit);
    }
    if p.contains("/improvement/runs") {
        return Require(SelfImprovement, View);
    }
    if p.ends_with("/improvement/edits") {
        return Require(SelfImprovement, View);
    }
    if p.starts_with("/improvement/edits/") {
        // approve / reject / rollback
        return Require(SelfImprovement, Edit);
    }

    // Workspace context: read GET=View, materialize POST=Edit, preview POST=View,
    // config PUT=Admin (§3.2 flagged: context PUT=Admin).
    if p == "/workspaces/{id}/context" {
        return Require(Context, if put { Admin } else { View });
    }
    if p == "/workspaces/{id}/context/materialize" {
        return Require(Context, Edit);
    }
    if p == "/workspaces/{id}/context/preview" {
        return Require(Context, View); // dry-run read
    }

    // Library (Skills feature): GET=View, PUT/DELETE=Admin (§3.2 flagged).
    // Covers /library/{skills,souls,context,default-soul} and the bundled-skills
    // install endpoints (install bundled→local = Edit, per the ladder).
    if p.starts_with("/library/bundled") {
        // GET /library/bundled lists bundled skills (read = View); the POST
        // install / install-all endpoints install bundled→local skills (Edit).
        return Require(Skills, if get { View } else { Edit });
    }
    if p.starts_with("/library/") || p == "/library" {
        return Require(Skills, if get { View } else { Admin });
    }

    // Skill-eval: reads=View, run/cancel=Edit, promote=Admin (§3.2 flagged),
    // config GET=View / PUT=Admin.
    if p == "/settings/skill-eval" {
        return Require(SkillEval, if put { Admin } else { View });
    }
    // Exact template only (S8-13): a bare `ends_with("/promote")` would have
    // silently put any future `…/promote` route (vault, design, memory) under
    // SkillEval:Admin.
    if p == "/skill-evaluations/{id}/promote" {
        return Require(SkillEval, Admin);
    }
    if p.starts_with("/workspaces/{id}/skill-evaluations")
        || p.starts_with("/workspaces/{id}/skill-sources")
        || p.starts_with("/skill-evaluations/")
        || p == "/skill-evaluations"
    {
        // start eval (POST) / cancel / retry / rate / regression = Edit;
        // list / get / diff / score / proof-pack / promote-gate = View.
        return Require(SkillEval, if write { Edit } else { View });
    }
    // Eval lab: per-repo golden tasks + provider×skill×prompt matrices — same
    // SkillEval feature. Reads=View, writes (create/update/delete/run/cancel)=Edit.
    if p.starts_with("/workspaces/{id}/golden-tasks")
        || p.starts_with("/golden-tasks/")
        || p == "/golden-tasks"
        || p.starts_with("/workspaces/{id}/eval-matrices")
        || p.starts_with("/eval-matrices/")
        || p == "/eval-matrices"
    {
        return Require(SkillEval, if write { Edit } else { View });
    }
    // Skills review: multi-agent audit of a skill package (Skills Lab). Same
    // SkillEval feature. start/cancel/delete/retry (write) = Edit; list/get = View.
    if p.starts_with("/workspaces/{id}/skill-reviews")
        || p.starts_with("/skill-reviews/")
        || p == "/skill-reviews"
    {
        return Require(SkillEval, if write { Edit } else { View });
    }

    // ----------------------------------------------------------------------
    // 3. Per-feature prefix families. Reads=View, writes=Edit, management=Admin.
    // ----------------------------------------------------------------------

    // ---- DB Assistant (file-backed agent over a connection) -------------------
    // The connection-scoped assist turns (start/summary/close) are gated on the
    // *Connections* feature at Edit — they spawn/resume a managed agent session
    // bound to the connection. (The `q`-tool query route is the assist-key-authed
    // PUBLIC `/db-assist/{id}/query` above, Exempt.) Checked BEFORE the generic
    // `/connections/{id}/db/` Database prefix so it wins. POST (start/summary) +
    // DELETE (close) are all writes ⇒ Edit.
    if p.starts_with("/connections/{id}/db/assist") {
        return Require(Connections, Edit);
    }

    // Resource management handlers resolve the resource and enforce its page,
    // workspace and management operation themselves. No prefix-wide exemption.
    if matches!(
        p,
        "/access/groups"
            | "/access/groups/{id}"
            | "/access/groups/{id}/members"
            | "/access/groups/{id}/members/{uid}"
            | "/access/roles"
            | "/access/roles/{id}"
    ) {
        return Require(Users, Admin);
    }
    if is_resource_access_route(p) {
        return Exempt;
    }

    // ---- Database (DB Explorer over a connection + saved queries/dashboards) --
    // Note: `/connections/{id}/db/...` is the *Database* feature, distinct from
    // *Connections* profile management below. Check the db sub-prefix first.
    // Unsaved-config connectivity probe (form "Test" button): no `{id}` — the
    // profile doesn't exist yet. Edit tier: it dials the target (and may open
    // an ephemeral SSH tunnel), same trust level as saving the profile.
    if p == "/connections/unsaved/db/test" {
        return Require(Database, Edit);
    }
    if p.starts_with("/connections/{id}/db/") {
        // Reads: capabilities / schema / history (GET). Schema browse via POST
        // (schema/children, object, schema-graph) is still a read. Mutating SQL,
        // DDL, query execution, cancel, completion, explain-with-agent = Edit.
        // Export (`db/export`) executes a full-result query — Edit tier.
        let read = get
            || p.ends_with("/db/schema/children")
            || p.ends_with("/db/search-objects") // catalog name lookup — read-only
            || p.ends_with("/db/object")
            || p.ends_with("/db/schema-graph")
            || p.ends_with("/db/query-plan") // EXPLAIN-wrapped, never executes the raw statement
            || p.ends_with("/db/test"); // connectivity probe — non-mutating
        return Require(Database, if read { View } else { Edit });
    }
    // Daemon-level `mongosh` CLI availability probe (no `{id}` — the binary is
    // per-machine). Read-only capability check the editor calls before running a
    // pasted mongosh script; View tier, whatever the method (only GET exists).
    if p == "/db/mongosh" {
        return Require(Database, View);
    }
    // Multi-target / parameterised runs ("Run on…", `/db/multi-run/plan`,
    // `/db/multi-runs…`): listing / polling a job / reading one run = View
    // (the item handler re-checks Editor on that run's connection); planning
    // (it probes the targets), starting and cancelling = Edit. The handlers
    // also require Editor on EVERY target connection.
    if p.starts_with("/db/multi-run") {
        return Require(Database, if get { View } else { Edit });
    }
    if p.starts_with("/workspaces/{wid}/db/")
        || p.starts_with("/db/saved-queries")
        || p.starts_with("/db/dashboards")
        || p.starts_with("/db/widgets")
    {
        // Saved queries / dashboards / widgets: list/get=View, CRUD/run=Edit.
        return Require(Database, if get { View } else { Edit });
    }

    // ---- Connections (profile management: list/open/create/edit/delete/sections)
    // Per §3.2: list=View, open/create/edit/sections=Edit, manage-all/global=Admin.
    // `POST /connections` (workspace-less create) and section management are
    // treated as Admin (global / management); `/workspaces/{id}/connections`
    // create is the per-workspace create = Edit.
    if p.starts_with("/workspaces/{id}/connections/import/") {
        // Import connection profiles from other DB tools (MySQL Workbench /
        // DBeaver / DataGrip / NoSQLBooster): detect/preview = View; scan reads
        // the local tool config + create creates connections = Edit. Matches the
        // per-workspace connection-create tier. (Must precede the exact-match
        // `/workspaces/{id}/connections` rule below.)
        return Require(Connections, if get { View } else { Edit });
    }
    if p == "/workspaces/{id}/connections" {
        // GET list = View, POST create = Edit.
        return Require(Connections, if get { View } else { Edit });
    }
    if p == "/connections/{id}/open" || p == "/connections/{id}/test" {
        return Require(Connections, Edit);
    }
    if p == "/connections/unsaved/test" {
        // SSH test-before-save (form "Test"): dials the unsaved host, same trust
        // as saving the profile; the handler additionally requires root.
        return Require(Connections, Edit);
    }
    if p == "/connections/{id}/pin" {
        // Toggle pin/recency-order — Edit tier (personal preference, not admin).
        return Require(Connections, Edit);
    }
    if p.starts_with("/connections/{id}/sftp/") {
        // SFTP file browser over an SSH connection: browse/read (GET) = View;
        // download/upload/mkdir/remove/rename (POST, mutate the user's disk or
        // the remote) = Edit. Distinct from the `/db/` (Database) prefix above.
        return Require(Connections, if get { View } else { Edit });
    }
    if p == "/connections/{id}" || p == "/connections/{id}/duplicate" {
        // PATCH / DELETE a connection profile — management tier (manage-all).
        return Require(Connections, Admin);
    }
    if p.starts_with("/workspaces/{id}/connection-sections")
        || p.starts_with("/connection-sections/")
    {
        // Section CRUD / reorder / move — organizing connection profiles.
        return Require(Connections, if get { View } else { Edit });
    }

    // ---- Snips (screenshot → annotate → clipboard) -----------------------------
    // Screen captures feed session prompts, so they ride the Agents feature:
    // list/fetch images = View; capture/upload/annotate/copy/delete = Edit.
    // Root bypasses.
    if p == "/snips" || p.starts_with("/snips/") {
        return Require(Agents, if get { View } else { Edit });
    }

    // ---- Scratches (each user's own scratch folder) ---------------------------
    // Rides the Agents feature like Snips (scratch scripts feed sessions, DB
    // runs and API requests): list/read = View; write = Edit. The handlers only
    // ever touch the caller's own folder. Root bypasses.
    if p == "/scratches" || p.starts_with("/scratches/") {
        return Require(Agents, if get { View } else { Edit });
    }

    if p == "/workspaces/{id}/network-profiles"
        || p.starts_with("/network-profiles/")
        || p == "/sessions/{id}/network"
    {
        return Require(Connections, if get { View } else { Edit });
    }

    // Shared project context is provider-independent; Swarm execution retains
    // its separate gate and endpoints.
    if p == "/workspaces/{id}/projects" || p.starts_with("/projects/") {
        return Require(Agents, if get { View } else { Edit });
    }

    // ---- Agents (sessions, orchestration, broadcast, handover, input, LSP) ----
    // §3.2: list/inspect own = View; create/restart/archive/input/broadcast/
    // orchestrate = Edit. No Admin tier.
    // Send-to-agent context packets (preview + send) inject into a session = Edit
    // (the handler additionally enforces session owner/admin).
    if p.starts_with("/workspaces/{wid}/agents/") {
        return Require(Agents, Edit);
    }
    // Cross-module workspace search (B5): broad read-only fan-out.
    if p == "/workspaces/{id}/search" {
        return Require(Agents, View);
    }
    if p == "/workspaces/{id}/sessions" {
        return Require(Agents, if get { View } else { Edit });
    }
    // Structured agent runtime (+ council): the handlers add owner-or-admin + person-only writes.
    if p.starts_with("/workspaces/{id}/runtime-sessions") || p.starts_with("/runtime-sessions") {
        return Require(Agents, if get { View } else { Edit });
    }
    if p == "/sessions" {
        // Cross-workspace live session list (tray / all-workspaces sidebar);
        // the handler owner-scopes each workspace exactly like the one above.
        return Require(Agents, View);
    }
    // Dynamic model catalog: reading the discovered model lists = Agents View
    // (every session surface's model picker needs it); forcing a refresh (an
    // outbound-fetch write) = Agents Edit.
    if p == "/providers/models" {
        return Require(Agents, View);
    }
    if p == "/providers/models/refresh" {
        return Require(Agents, Edit);
    }
    // Per-session tokens + cost (review A5): a usage read. The handlers add
    // the session-viewer / workspace-viewer gate.
    if p == "/sessions/{id}/usage" || p == "/workspaces/{wid}/sessions/usage" {
        return Require(Usage, View);
    }
    if p == "/sessions/{id}" {
        // GET inspect = View; PATCH/DELETE = Edit.
        return Require(Agents, if get { View } else { Edit });
    }
    // Share-link management (mobile plan Task 1.9): mint = Edit (owner/editor
    // action); list = View. Both require the caller to own/admin the session
    // (enforced in the handler by `require_session_owner_or_admin`). These
    // specific patterns are tested BEFORE the generic `/sessions/` prefix below.
    if p == "/sessions/{id}/shares" {
        return Require(Agents, if get { View } else { Edit });
    }
    if p == "/sessions/{id}/share" {
        // POST only (mint). A GET on this path would be a typo; map it Edit too.
        return Require(Agents, Edit);
    }
    // Conversation view (design docs/design/conversation-view.md §4.3) —
    // explicit arms ABOVE the `/sessions/{id}/*` catch-all: transcript /
    // images / artifacts are reads (`Agents:View`; the handler adds the
    // owner-or-admin gate); board tasks + the image inbox are writes into a
    // session (`Agents:Edit`). History is workspace-axis: GET = View, POST
    // (import / rescan) = Edit. Placeholder is `{wid}`, as `routes/activity.rs`.
    if p == "/sessions/{id}/slash-commands" || p == "/sessions/{id}/screen" {
        // Composer completions / live screen: the transcript's read gate.
        return Require(Agents, View);
    }
    if p == "/sessions/{id}/files/browse" || p == "/sessions/{id}/files/read" {
        // Session-scoped working-folder files (PC-1): a read of the session's
        // cwd, gated per session in the handler (owner-or-admin + ws Viewer).
        // Agent-session credentials are refused by the feature guard as on
        // `/fs/*`; share and MCP-only tokens never reach it. Non-GET: Edit.
        return Require(Agents, if get { View } else { Edit });
    }
    if p == "/sessions/{id}/transcript/touch" {
        // Keep-alive for an open chat: whoever may read the transcript may
        // keep its tail warm.
        return Require(Agents, View);
    }
    if p == "/sessions/{id}/transcript"
        || p.starts_with("/sessions/{id}/transcript/")
        || p == "/sessions/{id}/artifacts"
        || p.starts_with("/sessions/{id}/artifacts/")
    {
        return Require(Agents, if get { View } else { Edit });
    }
    if p == "/sessions/{id}/tasks" || p == "/sessions/{id}/inbox" {
        return Require(Agents, Edit);
    }
    if p == "/workspaces/{wid}/transcript/touch" {
        // Workspace-wide tail keep-alive: any member who can read chats.
        return Require(Agents, View);
    }
    if p == "/sessions/{id}/evolve" {
        // Manual trigger for the per-session live-evolve pass.
        // Requires SelfImprovement:Edit so it obeys the same gate as a workspace run.
        return Require(SelfImprovement, Edit);
    }
    // Session ↔ Canvas scene references (Task B): governed by the Canvas
    // feature (like the rest of Canvas Studio), NOT Agents — tested BEFORE the
    // generic `/sessions/` prefix below so it isn't shadowed. Matches both
    // `/sessions/{sid}/canvas-refs` (list/add) and `/sessions/{sid}/canvas-refs/
    // {scene_id}` (remove).
    if p.starts_with("/sessions/") && p.contains("/canvas-refs") {
        return Require(Canvas, if get { View } else { Edit });
    }
    if p == "/secret-requests" || p == "/secret-requests/{id}" {
        // A thread's private secret request: the handlers answer only the
        // owner's own sign-in, for the owner's own threads.
        return Require(Agents, if get { View } else { Edit });
    }
    if p == "/sessions/{id}/ui-control" {
        // Agent UI control grant / revoke: a session-control write (the
        // handler adds human-credential + owner / owner-or-admin checks).
        return Require(Agents, Edit);
    }
    if p == "/sessions/{id}/wait" {
        // A delegating lead blocking on a worker's status: reading, not driving.
        return Require(Agents, View);
    }
    if p.starts_with("/sessions/") {
        // restart / resume / archive / unarchive / input / handover / handover-brief /
        // attach-product — all session-control writes.
        return Require(Agents, Edit);
    }
    if p == "/app/kill-sessions" {
        // Kill-all is an Agents write here (Task 3.3 additionally root-gates it).
        return Require(Agents, Edit);
    }
    if matches!(
        p,
        "/workspaces/{id}/orchestrate"
            | "/workspaces/{id}/orchestrate/execute"
            | "/workspaces/{id}/broadcast"
            | "/workspaces/{id}/relay"
            | "/workspaces/{id}/sessions/open"
            | "/workspaces/{id}/providers/update"
            | "/workspaces/{id}/lsp/install"
    ) {
        return Require(Agents, Edit);
    }
    // Session name themes (auto-naming new sessions). Per-user library: reading
    // the theme list = Agents View; creating/editing/selecting a theme = Agents
    // Edit. The handlers add the per-theme owner guard.
    if p == "/name-themes" || p.starts_with("/name-themes/") {
        return Require(Agents, if get { View } else { Edit });
    }

    // ---- Git (repos, status/diff/log/PRs, commit/push/pull, accounts) ---------
    // §3.2: view repos/status/diff/log/PRs=View; commit/push/pull/PR ops/manage
    // own accounts=Edit. No Admin tier.
    if p == "/git/accounts" {
        return Require(Git, if get { View } else { Edit });
    }
    if p.starts_with("/git/accounts/") {
        // remote-repos (GET) = View; account update/delete = Edit.
        return Require(Git, if get { View } else { Edit });
    }
    if p == "/git/repos" || p == "/git/repos/directory" || p == "/git/repos/resolve" {
        // Workspace-independent global repo list / agent repo directory /
        // friendly-reference resolution (GET only) — read = View. The handlers
        // additionally filter to the workspaces the caller may see.
        return Require(Git, View);
    }
    if p == "/workspaces/{id}/repos" || p == "/workspaces/{id}/repos/detect" {
        // list workspace repos (GET=View); add/detect repo (POST=Edit).
        return Require(Git, if get { View } else { Edit });
    }
    if p.starts_with("/repos/") {
        // status/branches/refs/log/diff/prs (+ comments/commits) reads=View; the
        // PR review machinery, commit/push/pull/merge/stage etc. writes=Edit.
        return Require(Git, if get { View } else { Edit });
    }
    if p.starts_with("/pr-review-comments/") {
        // approve / decline a review comment: these are always writes.
        return Require(Git, Edit);
    }
    if p.starts_with("/reviews/") {
        // review handoff / agent retry / state mutations = Edit;
        // findings list + merge-readiness + proof-pack are read-only = View.
        // Specifically: GET .../findings, .../merge-readiness, .../proof-pack are
        // View; POST .../findings/{fp}/state, .../proof-pack/export, etc. are Edit.
        return Require(Git, if get { View } else { Edit });
    }
    if p.starts_with("/findings/") {
        // Findings WORKFLOW (id-keyed): GET .../{id} = View; every action
        // (accept/waive/fix/verify/jira/repo-rule/regression-test/…) = Edit.
        return Require(Git, if get { View } else { Edit });
    }
    if p == "/repo-rules" || p.starts_with("/repo-rules/") {
        // Repo rules feed the Context Engine — governed by the Context feature.
        return Require(Context, if get { View } else { Edit });
    }
    if p.starts_with("/workspaces/") && p.ends_with("/repo-rules") {
        // Workspace-scoped repo-rules list (Context feature).
        return Require(Context, if get { View } else { Edit });
    }
    if p == "/settings/pr-review" || p == "/settings/pr-review/presets" {
        // PR-review config + named presets — read=View, write=Edit (it's a
        // Git-feature setting, not a daemon Settings concern).
        return Require(Git, if get { View } else { Edit });
    }

    // ---- Issues (Jira / Confluence) -------------------------------------------
    // §3.2: read issues/search=View; comment/transition/assign/manage accounts=Edit.
    if p.starts_with("/issue/") || p == "/issue" {
        // accounts list/create/update/delete: list=View, mutate=Edit.
        // reads (projects/search/confluence spaces+search+page GET/page comments
        // GET/get/full/transitions GET/assignable/issue-types/attachment)=View;
        // comment/transition POST/assignee PUT=Edit, and likewise the Confluence
        // page writes (create POST / update PUT / page-comment POST).
        return Require(Issues, if get { View } else { Edit });
    }

    // ---- Product (stories / analyses / learnings / testcases / TTS) -----------
    // TTS provider registry mutations/tests register external endpoints and
    // Keychain API keys → Product:Admin (and RouteClass::Admin below); voice
    // reads = View, synthesis/clip management/export = Edit.
    if matches!(
        p,
        "/product/tts/providers"
            | "/product/tts/providers/{id}"
            | "/product/tts/providers/{id}/test"
    ) {
        return Require(Product, if get { View } else { Admin });
    }
    // §3.2: read stories/analyses=View; create/edit/run/publish=Edit.
    if p.starts_with("/product/")
        || p.starts_with("/workspaces/{ws}/product/")
        || p.starts_with("/workspaces/{id}/product/")
    {
        return Require(Product, if get { View } else { Edit });
    }

    // ---- Design Hall (the artifact graph: projects / artifacts / versions /
    // links / search / signals; otto-design + otto-media 3D providers) --------
    // Feature::Design (granted wherever Canvas was). Reads = View, every write
    // (create / content save / named commit / approve / link / signal) = Edit;
    // the legacy-import + opt-in retention-prune actions under `/design/admin/`
    // and 3D provider CRUD/test under `/design/3d/providers*` = Admin. All
    // routes are flat `/design/…` (workspace in the body / row); the handlers
    // add the workspace-role gate. Root bypasses.
    if p.starts_with("/design/admin/") {
        return Require(Design, Admin);
    }
    if matches!(
        p,
        "/design/3d/providers" | "/design/3d/providers/{id}" | "/design/3d/providers/{id}/test"
    ) {
        return Require(Design, if get { View } else { Admin });
    }
    if p.starts_with("/design/") {
        return Require(Design, if get { View } else { Edit });
    }

    // ---- Canvas (visual scenes: CRUD + agent assist) --------------------------
    // §3.2 analogue: read scenes=View; create/edit/delete/assist=Edit. Item
    // routes (`/canvas/scenes/{id}`, `/canvas/scenes/{id}/assist`, `/canvas/assist/
    // preview`) are covered by the `/canvas/` prefix; the collection route uses
    // the `{ws}` placeholder (see otto-canvas router) so it matches here. Root
    // bypasses.
    if p.starts_with("/canvas/") || p.starts_with("/workspaces/{ws}/canvas/") {
        return Require(Canvas, if get { View } else { Edit });
    }

    // ---- Memory (knowledge vault: memories / graph / recall / ingest) ---------
    // The memory layer has no dedicated Feature key; it is workspace knowledge
    // produced and consumed by the Product workflows (the per-story ingest route
    // is mounted under `/product/…` and already covered above). We gate the
    // standalone memory API on Product: read=View, mutate=Edit. Root bypasses.
    if p.starts_with("/workspaces/{ws}/memories") || p.starts_with("/workspaces/{ws}/memory/") {
        // Search is a read that travels as POST (query body) — gate it View,
        // mirroring the `/db/test` precedent.
        if p == "/workspaces/{ws}/memory/search" {
            return Require(Product, View);
        }
        return Require(Product, if get { View } else { Edit });
    }
    // ---- Vault v3 (the docs home: registered markdown vaults — notes, links,
    // tags, search, graph, OKF validation). Same knowledge layer as memory →
    // gated on Product: read=View, write=Edit. Read-shaped POSTs (search /
    // validate carry a query body, mutate nothing) are explicitly View. Root
    // bypasses.
    if p.starts_with("/workspaces/{ws}/vault/") {
        if p.ends_with("/search") || p.ends_with("/okf/validate") {
            return Require(Product, View);
        }
        return Require(Product, if get { View } else { Edit });
    }
    // Vault docs-agents run poll/cancel live OUTSIDE the ws prefix (the run id
    // carries its ws; the handlers re-check the caller's role against it —
    // same double-gate as `/proof-packs/{id}`). Same Product ladder: poll
    // (GET) = View, cancel (POST) = Edit. Root bypasses.
    if p.starts_with("/vault/docs-agents/") {
        return Require(Product, if get { View } else { Edit });
    }

    // ---- Message Brokers (Kafka viewer: clusters / topics / groups / schema) --
    // The brokers layer has no dedicated Feature key; it is data-infrastructure
    // browsing, a sibling of the DB Explorer (connect to a system, inspect/peek/
    // produce). We gate it on the *Database* feature: read=View, mutate=Edit.
    // Connectivity test and message consume/peek are non-mutating reads (View),
    // mirroring the `/db/test` precedent above. (Cluster sidebar grouping now
    // lives in the shared `/connection-sections` tree — the unified Connections
    // hub — so only `/brokers/clusters*` remains under this prefix.) Root
    // bypasses.
    if p.starts_with("/brokers/cluster") || p.starts_with("/workspaces/{wid}/brokers/cluster") {
        let read = get
            || p.ends_with("/test") // connectivity probe — non-mutating
            || p.ends_with("/consume"); // peek messages — does not mutate the topic
        return Require(Database, if read { View } else { Edit });
    }

    // ---- MCP Control Plane (Feature::Mcp) -------------------------------------
    // Governs registered MCP servers/tools + exposes Otto outward as an MCP
    // server. Distinct prefix from the legacy `/mcp-servers` config CRUD (Exempt,
    // above): the control plane lives under `/mcp/*` and `/workspaces/{wid}/mcp/*`.
    // Reads + non-mutating previews = View; mutations/invoke = Edit; security-
    // posture changes (policy writes/import, the outward-server config) = Admin.
    // (stdio-server registration additionally requires MCP Admin *in the handler*,
    // since it runs an arbitrary command as the daemon — see otto-mcp F10.)
    if p.starts_with("/mcp/") || p.starts_with("/workspaces/{wid}/mcp/") {
        // MCP token management (mint/list/revoke the scoped access tokens) is an
        // Admin surface across ALL methods: it is cross-user, hands out a
        // credential, and governs who can reach Otto's tools over the (optionally
        // network-exposed) HTTP transport. Gate it tightest, before the
        // read/posture split below.
        if p == "/mcp/tokens" || p == "/mcp/tokens/{id}" {
            return Require(Mcp, Admin);
        }
        if p == "/mcp/policies" || p.starts_with("/mcp/policies/") {
            return Require(Mcp, Admin);
        }
        // Auto-approve rules and MCP profiles: reading them is View, every
        // change is Admin (like policy writes).
        if is_mcp_rules_path(p) {
            return Require(Mcp, if get { View } else { Admin });
        }
        // Posture-changing routes → Admin: outward-server config and approval
        // decisions (separation of duties is additionally enforced in the
        // handler; `/mcp/policies*` is already gated Admin above).
        let posture = (p == "/mcp/otto-server" && !get) || p.ends_with("/approvals/{id}/decide");
        if posture {
            return Require(Mcp, Admin);
        }
        return Require(Mcp, if get { View } else { Edit });
    }

    // ---- Goal Loops -----------------------------------------------------------
    // Workspace-axis: handlers enforce ws Viewer/Editor (`require_ws_role`), so no
    // feature gate — except Continue, which starts a goal (Workflows, below).
    if (p.starts_with("/goal-loops/") && !p.ends_with("/continue"))
        || p == "/goal-loops"
        || p.starts_with("/workspaces/{id}/goal-loops")
    {
        return Exempt;
    }

    // ---- ApiClient ("Postman") ------------------------------------------------
    // §3.2: read collections/history=View; create/edit/execute/grpc/oauth=Edit.
    if p.starts_with("/workspaces/{wid}/api-client/") || p == "/api-client/import-curl" {
        return Require(ApiClient, if get { View } else { Edit });
    }

    // ---- Workflows ------------------------------------------------------------
    // §3.2: view=View; create/edit/run=Edit. (node-types catalog already exempt.)
    // Webhook trigger is PUBLIC-by-token (registered in public_routes); the handler
    // validates the path token against workflow_triggers — exempt from feature gate.
    if p == "/workflows/{id}/webhook/{token}" {
        return Exempt;
    }
    if p == "/workflows/templates" {
        return Require(Workflows, View);
    }
    // `/workflow-runs/{id}/context/{browse,read}` (PC-1) ride this rule: a run's
    // context files are a View read here, gated per run at ws Viewer in the
    // handler — unlike `/fs/*` (Agents:Edit), which refuses the data dir anyway.
    if p.starts_with("/workflows/")
        || p == "/workflows"
        || p.starts_with("/workflow-runs/")
        || p.starts_with("/workflow-triggers/")
        || p.starts_with("/workspaces/{wid}/workflow")
        || p.starts_with("/workspaces/{wid}/goals")
        || p == "/goal-loops/{id}/continue"
    {
        return Require(Workflows, workflows_tier(method, p));
    }

    // ---- Channels (Slack / Telegram / Webhook integrations) -------------------
    // §3.2: view integrations=View; configure=Edit.
    // Inbound channel webhook is PUBLIC-by-key (registered in public_routes); the
    // handler validates the `X-Otto-Webhook-Key` against the keychain — exempt
    // from the feature gate, like the workflow webhook trigger.
    if p == "/webhooks/{workspace_id}" {
        return Exempt;
    }
    if p.starts_with("/workspaces/{id}/integrations") || p.starts_with("/integrations/slack/") {
        return Require(Channels, if get { View } else { Edit });
    }

    // ---- Insights -------------------------------------------------------------
    // §3.2: read reports=View; trigger runs=Edit; configure scheduler=Admin.
    if p == "/insights/config" {
        return Require(Insights, if put { Admin } else { View });
    }
    if p == "/insights/run" || p == "/insights/runs/{id}/cancel" {
        return Require(Insights, Edit);
    }
    if p == "/insights/runs/active" {
        return Require(Insights, View);
    }
    if p == "/insights/reports" || p == "/insights/report" || p == "/insights/report-status" {
        return Require(Insights, View);
    }

    if p.starts_with("/telemetry/") {
        return Require(Usage, Admin);
    }

    // ---- Usage ----------------------------------------------------------------
    // §3.2: read summary/metrics=View; configure/install engine=Admin. Budgets are
    // spend-cap configuration ⇒ Admin (write) / View (read).
    if p == "/usage/config" || p == "/usage/install" {
        return Require(Usage, Admin);
    }
    if p == "/usage/budgets" {
        return Require(Usage, if get { View } else { Admin });
    }
    if p.starts_with("/usage/") {
        // status / summary / by-kind / metrics — reads.
        return Require(Usage, View);
    }

    // ---- Settings + daemon diagnostics (root-only today; now grantable) -------
    // §3.2: read/write daemon settings=Settings:Admin. The Trust & Safety Center
    // (audit-log, security-posture) and daemon logs are daemon-wide diagnostics —
    // map them to Settings:Admin (their `require_root` handler gate stays).
    if p == "/settings" {
        return Require(Settings, Admin);
    }
    // Capability/health registry, support bundle, restart impact — daemon
    // diagnostics (root), same tier as the audit log / security posture below.
    if ROOT_DIAGNOSTICS.contains(&p) {
        return Require(Settings, Admin);
    }
    if p.starts_with("/state/git/") {
        return Require(Settings, Admin);
    }
    // SQLite storage stats + the confirmed Compact database action — daemon
    // maintenance, same tier as the diagnostics above (handlers require root).
    if matches!(p, "/admin/db/stats" | "/admin/db/compact") {
        return Require(Settings, Admin);
    }
    // Secret-store status + the confirmed "Secure secrets…" migration — root
    // daemon maintenance (handlers require root).
    if matches!(
        p,
        "/admin/secrets/status" | "/admin/secrets/secure" | "/admin/secrets/reset-store"
    ) {
        return Require(Settings, Admin);
    }
    if matches!(
        p,
        "/state/connections/export" | "/state/connections/export/formats"
    ) {
        return Require(Settings, Admin);
    }
    // Settings export/import + state backup/restore (C3) — root diagnostics, same
    // tier as the audit log; handlers also enforce require_root.
    if matches!(
        p,
        "/settings/export"
            | "/settings/import"
            | "/state/backup"
            | "/state/restore"
            | "/state/archive"
            | "/state/archive/preview"
            | "/state/archive/restore"
    ) {
        return Require(Settings, Admin);
    }
    if matches!(p, "/audit-log" | "/security-posture" | "/logs/daemon") {
        return Require(Settings, Admin);
    }

    // ---- Users (user CRUD + grants + impersonation + session overview) --------
    // §3.2: Users:Admin only.
    if p == "/users" || p.starts_with("/users/") {
        return Require(Users, Admin);
    }
    // Admin active-sessions overview + terminate (Task 4.2) — the sanctioned
    // cross-user view. `Users:Admin` (or root) governs it, so a non-root admin
    // can also use it; the handlers deliberately do NOT add a root check.
    if p == "/admin/sessions" || p.starts_with("/admin/sessions/") {
        return Require(Users, Admin);
    }
    // Admin impersonation (Task 5.2). START (`/admin/impersonate/{user_id}`) is
    // gated `Users:Admin` (or root) so a granted admin — not only root — can
    // begin acting-as another user; the handler then enforces the anti-escalation
    // guardrails (never impersonate root or a fellow Users-admin, no nesting, no
    // self, …) on top of this feature gate.
    //
    // STOP (`/admin/impersonate/stop`) is **self-scoped** — it revokes the
    // *presented* token to end the overlay. Authorization here runs against the
    // EFFECTIVE user (the impersonation target, typically a plain non-admin), so
    // it cannot be `Users:Admin`-gated or "Exit" would be impossible. Treat it
    // like `/auth/logout`: Exempt (any authed session may end its own overlay).
    if p == "/admin/impersonate/stop" {
        return Exempt;
    }
    if p.starts_with("/admin/impersonate") {
        return Require(Users, Admin);
    }
    // Activity trail / tasks / summary are Agents reads/writes (per-session data),
    // owner-scoped in Phase 3. trail/tasks GET=View, append/put=Edit; summary=View.
    if p == "/workspaces/{wid}/sessions/{sid}/trail"
        || p == "/workspaces/{wid}/sessions/{sid}/tasks"
    {
        return Require(Agents, if get { View } else { Edit });
    }
    if p == "/workspaces/{wid}/activity/summary" {
        return Require(Agents, View);
    }

    // ---- Scheduled Tasks -------------------------------------------------
    // Workspace-axis list/create; flat by-id read/mutate; the report + presets are
    // reads. The handler does the orthogonal workspace-membership check (flat routes
    // load the task/run and `require_ws_role` on its workspace_id — IDOR guard).
    // Placeholders MUST match the route templates (`{id}`, `{run_id}`) verbatim.
    if p == "/workspaces/{id}/scheduled-tasks" {
        return Require(ScheduledTasks, if get { View } else { Edit });
    }
    if p == "/scheduled-tasks/presets" {
        return Require(ScheduledTasks, View);
    }
    // Schedule preview (pure computation, saves nothing) — gated like the
    // workflow trigger preview: writes need Edit (the form's author).
    if p == "/scheduled-tasks/preview" {
        return Require(ScheduledTasks, if get { View } else { Edit });
    }
    if p == "/scheduled-tasks/{id}" {
        return Require(ScheduledTasks, if get { View } else { Edit });
    }
    if p == "/scheduled-tasks/{id}/run" {
        return Require(ScheduledTasks, Edit);
    }
    if p == "/scheduled-tasks/{id}/runs" {
        return Require(ScheduledTasks, View);
    }
    if p == "/scheduled-tasks/runs/{run_id}/report" {
        return Require(ScheduledTasks, View);
    }
    if p == "/scheduled-tasks/runs/{run_id}/cancel" {
        return Require(ScheduledTasks, Edit);
    }
    if p == "/scheduled-tasks/{id}/convert-to-workflow" {
        return Require(ScheduledTasks, Edit);
    }

    // ---- Personal Agents (+ agent rooms) — see `personal_agents_policy`.
    if let Some(d) = personal_agents_policy(p, get) {
        return d;
    }

    // ---- Browser (reader/annotate tabs + on-demand page fetch) ---------------
    // Workspace-axis list/create + the page fetch; flat by-id routes read/mutate
    // a tab or annotation. `/page` fetches a caller-supplied URL on the daemon's
    // behalf (netguard-checked in the handler), so it's gated Edit like the other
    // mutations, not View. The handler does the orthogonal workspace-membership
    // check (flat routes load the row and `require_ws_role` on its
    // workspace_id — the IDOR guard, same as Scheduled Tasks above).
    if p == "/workspaces/{wid}/browser/tabs" || p == "/workspaces/{wid}/browser/annotations" {
        return Require(Browser, if get { View } else { Edit });
    }
    if p == "/browser/tabs/{id}" || p == "/browser/annotations/{id}" {
        return Require(Browser, Edit);
    }
    // Take-over proxy ticket: lets the root-level `/browser/proxy` fetch a
    // caller-supplied URL once, so it's gated like `/page` (Edit).
    if p == "/browser/proxy-ticket" {
        return Require(Browser, Edit);
    }
    if p == "/workspaces/{wid}/browser/page" || p == "/workspaces/{wid}/browser/query" {
        return Require(Browser, Edit);
    }
    // Summarize (agent turn over a fetched page), send-to-session (writes into
    // a managed session's input), and vault-save (writes a note) are all
    // mutations gated the same as the rest of the module.
    if p == "/workspaces/{wid}/browser/summarize"
        || p == "/workspaces/{wid}/browser/vault-save"
        || p == "/workspaces/{wid}/browser/annotations/{id}/send"
        || p == "/workspaces/{wid}/browser/ask"
    {
        return Require(Browser, Edit);
    }
    // Site credentials: sensitive enough that even LISTING (which never
    // returns a secret — the row type has no password field) requires Edit,
    // not View, unlike tabs/annotations above. Create/patch/delete/reveal are
    // Edit for the same reason the rest of the module's mutations are.
    if p == "/workspaces/{wid}/browser/credentials" {
        return Require(Browser, Edit);
    }
    if p == "/browser/credentials/{id}" || p == "/browser/credentials/{id}/reveal" {
        return Require(Browser, Edit);
    }
    // Governed agent sign-in: resolves + drives a stored credential, so it's
    // gated exactly like the rest of the module's mutations. The per-
    // credential `allow_agent_use` gate is enforced in the handler, not here
    // — this axis only answers "can this caller use the Browser feature at
    // all", same separation as everywhere else in this file.
    if p == "/workspaces/{wid}/browser/login" {
        return Require(Browser, Edit);
    }
    // Remote live view (daemon Chromium). Status + listing + reading a tab's
    // session are reads; opening/closing/driving/screenshotting a session are
    // Edit; the daemon-wide engine settings and the one-time engine download
    // (a ~100-180 MB binary into the data dir) are Admin. The handlers add the
    // workspace role on the tab's workspace and the owner/ws-Admin/root
    // session axis on top.
    if p == "/browser/live/status" || p == "/workspaces/{wid}/browser/live" {
        return Require(Browser, View);
    }
    if p == "/browser/live/settings" || p == "/browser/live/install" {
        return Require(Browser, Admin);
    }
    if p == "/browser/tabs/{id}/live" {
        return Require(Browser, if get { View } else { Edit });
    }
    if p == "/browser/tabs/{id}/live/nav"
        || p == "/browser/tabs/{id}/live/control"
        || p == "/browser/tabs/{id}/live/screenshot"
        || p == "/browser/tabs/{id}/live/emulate"
    {
        return Require(Browser, Edit);
    }

    // ---- Mobile Simulators & Emulators (`/simulators/*`, Feature::Browser) ---
    if let Some(d) = simulators_policy(p, get) {
        return d;
    }

    // ---- AWS console (`/aws/*`) -------------------------------------------
    if let Some(d) = aws_policy(p, method, get) {
        return d;
    }

    // ---- Kubernetes console (`/k8s/*`) ------------------------------------
    if let Some(d) = k8s_policy(p, get) {
        return d;
    }

    // ---- Containers console (`/containers/*`); Jenkins (`/jenkins/*`, its crate's table)
    let jenkins = || otto_jenkins::route_capability(p, get).map(|c| Require(Ci, c));
    if let Some(d) = containers_policy(p, get).or_else(jenkins) {
        return d;
    }

    // ----------------------------------------------------------------------
    // 4. Default — fail closed.
    // ----------------------------------------------------------------------
    Deny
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
    if p == "/workspaces/{id}/personal-agents" || p == "/workspaces/{id}/agent-rooms" {
        return Some(Require(ScheduledTasks, if get { View } else { Edit }));
    }
    if matches!(
        p,
        "/personal-agents/{id}" | "/agent-rooms/{id}" | "/personal-agents/team"
    ) {
        return Some(Require(ScheduledTasks, if get { View } else { Edit }));
    }
    // An agent's own scope (routines, personality, instruction proposals):
    // agent-facing calls run as its session; reads View, writes Edit (the
    // handlers add the workspace role + owner checks).
    if matches!(
        p,
        "/personal-agents/routines"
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
    ) {
        return Some(Require(ScheduledTasks, if get { View } else { Edit }));
    }
    // Autonomy (permission modes, standing goals, rules, primary), the live
    // activity feed and the memory inspector — same posture; reset and a
    // goal's "work on it now" are writes.
    if matches!(
        p,
        "/personal-agents/{id}/autonomy"
            | "/personal-agents/{id}/activity"
            | "/personal-agents/{id}/memories"
            | "/personal-agents/{id}/slack-as-me"
            | "/personal-agents/{id}/overview"
            | "/personal-agents/templates"
    ) {
        return Some(Require(ScheduledTasks, if get { View } else { Edit }));
    }
    if matches!(
        p,
        "/personal-agents/{id}/memories/edit"
            | "/personal-agents/{id}/reset"
            | "/personal-agents/{id}/goals/{goal_id}/run"
    ) {
        return Some(Require(ScheduledTasks, Edit));
    }
    if p == "/personal-agents/{id}/memory" || p == "/personal-agents/{id}/context" {
        return Some(Require(ScheduledTasks, if get { View } else { Edit }));
    }
    if p == "/personal-agents/{id}/schedules" {
        return Some(Require(ScheduledTasks, if get { View } else { Edit }));
    }
    if p == "/personal-agents/schedules/{schedule_id}" {
        return Some(Require(ScheduledTasks, Edit));
    }
    if p == "/personal-agents/runs/{run_id}/cancel" || p == "/personal-agents/team/delegate" {
        return Some(Require(ScheduledTasks, Edit));
    }
    if p == "/personal-agents/{id}/run" || p == "/personal-agents/{id}/chat-session" {
        return Some(Require(ScheduledTasks, Edit));
    }
    if p == "/personal-agents/{id}/runs" || p == "/personal-agents/runs/{run_id}/report" {
        return Some(Require(ScheduledTasks, View));
    }
    if p == "/agent-rooms/{id}/members" || p == "/agent-rooms/{id}/members/{agent_id}" {
        return Some(Require(ScheduledTasks, Edit));
    }
    if p == "/agent-rooms/{id}/messages" {
        return Some(Require(ScheduledTasks, if get { View } else { Edit }));
    }
    None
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
/// [`policy_for`] takes. Reads stay untagged unless they return secrets.
pub fn route_class(method: &Method, matched_path: &str) -> Option<RouteClass> {
    use RouteClass::{Admin as A, Outward as O, Secret as S};
    let p = matched_path.strip_prefix("/api/v1").unwrap_or(matched_path);
    let read = method == Method::GET || method == Method::HEAD || method == Method::OPTIONS;
    let write = !read;

    // --- Secret: plaintext credentials / credential minting (any method). ---
    if matches!(
        p,
        "/browser/credentials/{id}/reveal"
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
    // An agent debug start's `ready_port`: a loopback port probe, people only.
    if p == "/ide/debug/sessions/{id}/port" {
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
                    | "/ide/runs"
                    | "/ide/debug/sessions"
                    | "/ide/spring/devtools-restart"
                    | "/ide/notebooks/execute"
                    | "/ide/notebooks/input"
                    | "/ide/notebooks/interrupt"
                    | "/ide/notebooks/restart"
                    | "/ide/notebooks/shutdown"
                    | "/workspaces/{id}/lsp/install"
                    // MCP governance + the servers it spawns (`command`/`args`).
                    | "/mcp/otto-server"
                    | "/mcp/auto-approve"
                    | "/mcp/auto-approve/{id}"
                    | "/mcp/policies"
                    | "/mcp/policies/{id}"
                    | "/mcp/policies/import"
                    | "/mcp-servers/{id}"
                    | "/workspaces/{id}/mcp-servers"
                    // Human approval gates: the agent the gate supervises
                    // must never pass it itself (S3-01).
                    | "/mcp/approvals/{id}/decide"
                    | "/workflow-runs/{id}/approve"
                    | "/database-changes/{id}/approve"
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
            // Kubeconfigs name an `exec` plugin the daemon runs (S11-303).
            || matches!(
                p,
                "/k8s/clusters"
                    | "/k8s/clusters/{id}"
                    | "/k8s/clusters/import"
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
            || (p.starts_with("/library/") && !p.starts_with("/library/bundled"))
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
